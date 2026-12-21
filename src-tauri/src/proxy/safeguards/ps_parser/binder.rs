//! PowerShell 参数绑定器（spec 2026-12-17 §6）。
//! 按实测的 PS 绑定语义：`-Name value` / `-Name:value`、唯一前缀缩写、参数别名（通用参数的 + 登记表的）、
//! 位置实参每槽一个、逗号列表、`--%`；`-Name=value` 不是参数语法；位置实参多于空槽 = 绑定失败
//! （真实 PS 整条命令不执行）。
//!
//! 两条健全性约定（修复环 R3，审查 ⚠️1/⚠️2）——`slots()` 返回 None 必须真的对应"真实 PS 不执行"：
//! 1. 登记表的参数表是两版本全量参数的并集：我们查无此参 ⟹ 真实 PS 也找不到 ⟹ 不执行；
//! 2. 实参里不是实参的东西（裸词形态的文件重定向）必须先剔掉，不能凑成位置实参。
//!
//! 定不下来的地方不猜：带值与否有歧义的参数缩写 → `Bound::unresolved`，由遍历器判无法判定。

use super::super::ps_ast::Node;
use super::eval::{redirect_piece, Eval, Piece, Val};

/// 参数种类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum P { Switch, Value }

/// 一个 cmdlet 的参数声明
pub(crate) struct Cmdlet {
    /// 全部参数名（位置上的与命名的都在内；通用参数由绑定器另行并入）
    pub params: &'static [(&'static str, P)],
    /// 位置槽：第 i 个位置实参绑到 `positional[i]`
    pub positional: &'static [&'static str],
    /// 常规参数的别名：(别名, 参数全名)，**两版本并集**（实测 `(Get-Command <cmdlet>).Parameters` 的
    /// `Aliases`，Windows PowerShell 5.1 + pwsh 7.7.1）。仅一版有的别名也收：另一版上真实 PS 报错不执行，
    /// 这里按绑定上处理（多报不少报）。别名按前缀命中后落到规范名上
    pub aliases: &'static [(&'static str, &'static str)],
}

/// 通用参数（每个 cmdlet 都有）。唯一前缀缩写要对照它们判歧义：实测 `Get-Item -p` 报
/// "参数名 p 有歧义：-Path -PipelineVariable -LiteralPath"
pub(crate) const COMMON: &[(&str, P)] = &[
    ("Debug", P::Switch), ("ErrorAction", P::Value), ("ErrorVariable", P::Value),
    ("InformationAction", P::Value), ("InformationVariable", P::Value), ("OutVariable", P::Value),
    ("OutBuffer", P::Value), ("PipelineVariable", P::Value), ("Verbose", P::Switch),
    ("WarningAction", P::Value), ("WarningVariable", P::Value), ("WhatIf", P::Switch),
    ("Confirm", P::Switch), ("ProgressAction", P::Value),
];

/// 通用参数的别名（实测 `(Get-Command Remove-Item).Parameters` 的 `Aliases`：Windows PowerShell 5.1 与
/// pwsh 7.7.1 一致，`proga` 仅 pwsh 7 有——5.1 没有 `ProgressAction` 这个参数）。真实 PS 里 `-wi` 能当
/// `-WhatIf` 用，靠的是别名：常规参数的缩写就是纯前缀（实测普通函数的 `$WhatIf` 不认 `-wi`、
/// `$LiteralPath` 不认 `-lp`，只认 `-wh` / `-literalp`）
const COMMON_ALIASES: &[(&str, &str)] = &[
    ("db", "Debug"), ("ea", "ErrorAction"), ("ev", "ErrorVariable"), ("infa", "InformationAction"),
    ("iv", "InformationVariable"), ("ov", "OutVariable"), ("ob", "OutBuffer"), ("pv", "PipelineVariable"),
    ("vb", "Verbose"), ("wa", "WarningAction"), ("wv", "WarningVariable"), ("wi", "WhatIf"),
    ("cf", "Confirm"), ("proga", "ProgressAction"),
];

impl Cmdlet {
    /// 参数 token（去掉前导 `-`）→ 参数。查无此参 → None（真实 PS 报错、不执行；这里按"忽略该词"过近似：
    /// 登记表是两版本全量参数的并集，我们查无此参真实 PS 一定也找不到）。有歧义时看候选的"是否带值"：
    /// 一致就还认得它（只是不知道是哪一个，记成无名参数）；不一致 → `Mixed`——那个词吞不吞下一个词
    /// 定不下来（两版本各自唯一命中的参数种类可能不同），不猜。对照的名字 = 本 cmdlet 的参数 ∪ 通用参数
    /// ∪ 通用参数的别名 ∪ 本 cmdlet 参数的别名（登记表给的），一律唯一前缀匹配
    fn resolve(&self, tok: &str) -> Option<Resolved> {
        if tok.is_empty() { return None; }
        // 精确名（或精确别名）优先：`-Type` 在 `Type` / `TypeX` 之间直接绑 `Type`，`-Typ` 才算歧义（实测）。
        // 精确名与"另一个参数的精确别名"撞车时真实 PS 也报歧义——不提前返回，落到下面的分类
        let by_name = self.params.iter().chain(COMMON)
            .filter(|(name, _)| name.eq_ignore_ascii_case(tok)).copied();
        let by_alias = COMMON_ALIASES.iter().chain(self.aliases)
            .filter(|(alias, _)| alias.eq_ignore_ascii_case(tok))
            .filter_map(|(_, name)| {
                self.params.iter().chain(COMMON).find(|(n, _)| n == name).map(|(_, kind)| (*name, *kind))
            });
        let mut hits = by_name.chain(by_alias);
        if let Some((name, kind)) = hits.next() {
            if hits.all(|(other, _)| other == name) { return Some(Resolved::Param(name, kind)); }
        }
        let mut found: Option<(&'static str, P)> = None;
        let mut same = false;
        let mut mixed = false;
        let mut record = |hit: (&'static str, P)| match found {
            Some(prev) if prev.0 == hit.0 => {}
            Some(prev) if prev.1 == hit.1 => same = true,
            Some(_) => mixed = true,
            None => found = Some(hit),
        };
        for (name, kind) in self.params.iter().chain(COMMON) {
            if is_prefix(name, tok) { record((*name, *kind)); }
        }
        for (alias, name) in COMMON_ALIASES {
            if is_prefix(alias, tok) {
                if let Some((_, kind)) = COMMON.iter().find(|(n, _)| n == name) { record((*name, *kind)); }
            }
        }
        // 登记表参数的别名（如 New-Item 的 `-Type` = ItemType）：别名前缀命中 → 规范名；规范名不在 params 里 → 跳过
        for (alias, name) in self.aliases {
            if is_prefix(alias, tok) {
                if let Some((_, kind)) = self.params.iter().find(|(n, _)| n == name) { record((*name, *kind)); }
            }
        }
        found.map(|(name, kind)| {
            if mixed { Resolved::Mixed } else if same { Resolved::Same(kind) } else { Resolved::Param(name, kind) }
        })
    }
}

/// 参数 token 的解析结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved {
    /// 唯一命中
    Param(&'static str, P),
    /// 多个候选，但"是否带值"一致：认得它带不带值，不知道是哪一个
    Same(P),
    /// 多个候选且带值与否不一致：那个词吞不吞下一个词定不下来
    Mixed,
}

/// 唯一前缀匹配（大小写无关）
fn is_prefix(name: &str, tok: &str) -> bool {
    name.get(..tok.len()).is_some_and(|head| head.eq_ignore_ascii_case(tok))
}

/// 绑定结果
#[derive(Debug, Default)]
pub(crate) struct Bound {
    /// 命名参数：全名 → 值。开关参数的值是空列表，关掉的开关不出现
    pub named: Vec<(&'static str, Vec<Val>)>,
    /// 位置实参：每个元素是一个实参（逗号列表的多个值在同一个元素里）
    pub positional: Vec<Vec<Val>>,
    /// `-WhatIf` 出现且没被 `:$false` 关掉
    pub what_if: bool,
    /// 裸词形态的文件重定向（连写的 `2>err.txt`、独立成词的 `1> out.txt`）的目标收在这里；
    /// 隔空白 / 紧跟引号的形态是 redirection 节点，归遍历器
    pub redirect_writes: Vec<Val>,
    /// 出现过"带值与否有歧义"的参数缩写（如 Remove-Item 的 `-f` = Filter / Force）：位置实参的划分不可靠
    pub unresolved: bool,
    /// 出现过查无此参的参数 token：在已测的两个版本上真实 PS 报错不执行；但位置实参溢出与它同时出现时，
    /// 分不清是"真实 PS 报错"还是"新版本加的参数吞了一个位置实参"——由遍历器判无法判定
    pub unknown_param: bool,
}

impl Bound {
    /// 开关参数是否出现且没被关掉
    pub(crate) fn has(&self, name: &str) -> bool { self.named.iter().any(|(n, _)| *n == name) }
}

/// 位置绑定之后的参数表：命名参数 + 位置实参填进去的槽
pub(crate) struct Slots(Vec<(&'static str, Vec<Val>)>);

impl Slots {
    /// 某个参数的值（没绑定 → 空切片）
    pub(crate) fn get(&self, name: &str) -> &[Val] {
        self.0.iter().find(|(n, _)| *n == name).map_or(&[], |(_, v)| v.as_slice())
    }
    pub(crate) fn first(&self, name: &str) -> Option<&Val> { self.get(name).first() }
}

/// 位置绑定：位置实参按声明顺序填还没被命名参数占用的槽，每槽一个实参。
/// 位置实参多于空槽 → 真实 PS 绑定失败、整条命令不执行 → None（实测 `Remove-Item A B`）
pub(crate) fn slots(b: &Bound, spec: &Cmdlet) -> Option<Slots> {
    let free: Vec<&'static str> = spec.positional.iter().copied()
        .filter(|p| !b.named.iter().any(|(n, _)| **n == **p)).collect();
    if b.positional.len() > free.len() { return None; }
    let mut out = b.named.clone();
    for (vals, name) in b.positional.iter().zip(free) { out.push((name, vals.clone())); }
    Some(Slots(out))
}

/// 最近填过的值列表：逗号续接落在它上面
#[derive(Clone, Copy, PartialEq)]
enum Last { Named(usize), Positional }

/// 一个值元素的落点
#[derive(Clone, Copy, PartialEq)]
enum Mode { Fresh, Comma, Redirect, Into }

pub(crate) fn bind<'a>(spec: &Cmdlet, elements: Option<Node<'a>>, ev: &mut Eval<'a>, lvl: usize) -> Bound {
    let mut b = Bound::default();
    let Some(elements) = elements else { return b };
    let mut pending: Option<(&'static str, P)> = None;   // 刚见到、还没取值的参数
    let mut unknown = false;      // 刚见到的参数查无此参或有歧义：它若带连写值，要一起跳过
    let mut colon = false;        // 参数后紧跟 `:`：下一个元素是它的连写值
    let mut comma = false;        // 当前元素之前是 `,`（wharflab 的裸词逗号列表是单节点，用不到）
    let mut redirect = false;     // 当前元素之前是不带目标的裸词重定向（`1>`）：它是重定向目标
    let mut unresolved = false;   // 出现过带值与否有歧义的参数缩写
    let mut unknown_param = false; // 出现过查无此参的参数 token
    let mut last: Option<Last> = None;
    for el in elements.children() {
        // 裸词形态的文件重定向片段（词首连写的 `2>err.txt`、独立成词的 `1>`），不是实参
        let bare_redirect = (el.kind() == "generic_token").then(|| redirect_piece(el.text(ev.src))).flatten();
        match el.kind() {
            "command_argument_sep" => {
                colon = el.text(ev.src) == ":" && (pending.is_some() || unknown);
                continue;
            }
            "," => { comma = true; continue; }
            // 重定向节点由遍历器处理
            "redirection" | "redirections" => continue,
            "command_parameter" => {
                let text = el.text(ev.src);
                flush(&mut b, pending.take());
                if text == "--" {
                    // `--` 结束参数区，被 PS 参数绑定吞掉（实测 `f -- C:\x` → 实参就是 C:\x）。预扫描把它改成
                    // `-q` 建树，文本取原文所以认得出；它不是"查无此参"，不要置 unknown_param
                    unknown = false;
                    last = None;
                } else if text.contains('=') {
                    // `-Name=value` 不是参数语法（实测）：整个词是位置实参（连写引号的值剥一层引号）
                    unknown = false;
                    store(&mut b, &mut last, vec![ev.literal(el)], Mode::Fresh);
                } else {
                    // MISSING 节点的文本可能为空：判定热路径上不能有 panic 面（空 token → 查无此参）
                    match spec.resolve(text.get(1..).unwrap_or("")) {
                        Some(Resolved::Param(name, kind)) => { pending = Some((name, kind)); unknown = false; }
                        // 有歧义但带值与否一致：当成一个无名的同种参数（值照常吞掉，不记名）
                        Some(Resolved::Same(kind)) => { pending = Some(("", kind)); unknown = false; }
                        Some(Resolved::Mixed) => { unknown = true; unresolved = true; }
                        None => { unknown = true; unknown_param = true; }
                    }
                    last = None;
                }
                redirect = false;
            }
            "stop_parsing" => {
                // `--%` 之后按空白切开，全部是位置实参
                flush(&mut b, pending.take());
                for w in el.text(ev.src).get(3..).unwrap_or("").split_whitespace() {
                    store(&mut b, &mut last, vec![Val::Bare(w.to_string())], Mode::Fresh);
                }
                break;
            }
            // 裸词形态的文件重定向：词首连写的 `2>err.txt` / `2>nul`——真实 PS 照常执行命令并建文件，wharflab
            // 却把整个词收成一个裸词（树里没有 ERROR）；以及独立成词的 `1>`（1 号流的运算符是语法包缺口，
            // 目标是下一个元素）。不切开就会被当成位置实参 → 绑定溢出 → 整条命令漏判。
            // token 中间的 `>` 是字面量（`a>b`），不是重定向——eval::redirect_piece 只认 token 起点
            "generic_token" if bare_redirect.is_some() => {
                flush(&mut b, pending.take());
                redirect = false;
                // 查无此参的参数的连写值（`-Foo:2>err.txt`）：真实 PS 报错不执行，不记目标
                let skip = unknown && colon;
                unknown = false;
                if !skip {
                    match bare_redirect {
                        Some(Piece::File(Some(t))) => b.redirect_writes.push(Val::Bare(t)),
                        Some(Piece::File(None)) => redirect = true,
                        _ => {}
                    }
                }
                last = None;
            }
            _ => {
                // 值元素
                let vals = ev.values(el, lvl + 1);
                let hit = pending.take();
                let skip = hit.is_none() && unknown;     // 查无此参的参数：它的连写值要跳过
                unknown = false;
                match hit {
                    // 带值参数的值（`-Path C:\x` / `-Path:C:\x`）
                    Some((name, P::Value)) => {
                        b.named.push((name, Vec::new()));
                        last = Some(Last::Named(b.named.len() - 1));
                        store(&mut b, &mut last, vals, Mode::Into);
                    }
                    // 开关的连写值：`-Recurse:$false` 关、其余开。`-WhatIf` 反着来：只有字面的 `$true` / `1`
                    // 才算开——`-WhatIf:($false)`、`-wi:$off` 这类值真实 PS 求值后多半是关、命令照常执行，
                    // 按开处理会把真实会执行的动作整条压掉（审查 I1）
                    Some((name, P::Switch)) if colon => {
                        let on = if name == "WhatIf" { is_true(el, ev.src) } else { !is_false(el, ev.src) };
                        if on { b.named.push((name, Vec::new())); }
                    }
                    // 开关后面隔着分隔符跟着的值不归它：开关算开，值另算
                    Some((name, P::Switch)) => {
                        b.named.push((name, Vec::new()));
                        last = None;
                        store(&mut b, &mut last, vals, mode(redirect, comma));
                    }
                    None if skip && colon => {}
                    None => store(&mut b, &mut last, vals, mode(redirect, comma)),
                }
                redirect = false;
            }
        }
        // 分隔信息只对下一个元素有效
        colon = false;
        comma = false;
    }
    flush(&mut b, pending.take());
    for arg in &mut b.positional { settle(arg); }
    settle(&mut b.redirect_writes);
    for (_, vals) in &mut b.named { settle(vals); }
    b.what_if = b.has("WhatIf");
    b.unresolved = unresolved;
    b.unknown_param = unknown_param;
    b
}

/// 当前值元素的落点
fn mode(redirect: bool, comma: bool) -> Mode {
    if redirect { Mode::Redirect } else if comma { Mode::Comma } else { Mode::Fresh }
}

/// 把一个值元素放进它该去的列表
fn store(b: &mut Bound, last: &mut Option<Last>, vals: Vec<Val>, mode: Mode) {
    match mode {
        Mode::Redirect => { b.redirect_writes.extend(vals); *last = None; }
        Mode::Fresh => { b.positional.push(vals); *last = Some(Last::Positional); }
        Mode::Comma | Mode::Into => {
            match *last {
                Some(Last::Named(i)) => b.named[i].1.extend(vals),
                // 逗号续接：并进上一个位置实参的值列表（数组绑进一个参数）
                Some(Last::Positional) if mode == Mode::Comma => {
                    if let Some(prev) = b.positional.last_mut() { prev.extend(vals); }
                }
                _ => { b.positional.push(vals); *last = Some(Last::Positional); }
            }
        }
    }
}

/// 没等到值就结束的参数：开关算开，带值参数记成空列表
fn flush(b: &mut Bound, pending: Option<(&'static str, P)>) {
    if let Some((name, _)) = pending { b.named.push((name, Vec::new())); }
}

/// 值解码成定值（绑定结束后统一做）
fn settle(vals: &mut [Val]) {
    for v in vals {
        if matches!(v, Val::Bare(_)) { *v = v.as_known().map_or(Val::Unknown, Val::Known); }
    }
}

/// 开关参数连写值的字面真假（实测字面量只认 `$true` / `$false` / `1` / `0`；变量、括号表达式由 PS 求值）
fn switch_literal(el: Node, src: &str) -> Option<bool> {
    match el.text(src).trim().to_ascii_lowercase().as_str() {
        "$true" | "1" => Some(true), "$false" | "0" => Some(false), _ => None,
    }
}
fn is_true(el: Node, src: &str) -> bool { switch_literal(el, src) == Some(true) }
fn is_false(el: Node, src: &str) -> bool { switch_literal(el, src) == Some(false) }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::safeguards::action_parser::Context;
    use crate::proxy::safeguards::ps_ast;

    /// 两个形态：单槽（Remove-Item）与双槽（Move-Item）
    const RI: Cmdlet = Cmdlet {
        params: &[("Path", P::Value), ("LiteralPath", P::Value), ("Filter", P::Value), ("Recurse", P::Switch),
                  ("Force", P::Switch)],
        positional: &["Path"],
        aliases: &[("PSPath", "LiteralPath"), ("LP", "LiteralPath")],
    };
    const MV: Cmdlet = Cmdlet {
        params: &[("Path", P::Value), ("LiteralPath", P::Value), ("Destination", P::Value), ("Force", P::Switch)],
        positional: &["Path", "Destination"],
        aliases: &[("PSPath", "LiteralPath"), ("LP", "LiteralPath")],
    };
    /// New-Item 形状：`-Type` / `-Target` 是 ItemType / Value 的别名（修复环 R1）
    const NI: Cmdlet = Cmdlet {
        params: &[("Path", P::Value), ("ItemType", P::Value), ("Value", P::Value), ("Name", P::Value),
                  ("Force", P::Switch)],
        positional: &["Path"],
        aliases: &[("Type", "ItemType"), ("Target", "Value")],
    };

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"home_dir": "/c/Users/cd"})));
        Context::new(v)
    }

    /// 绑定 `X <args>`（`X` 只是占位的命令名），连同 `too_deep` 一起返回
    fn bound(spec: &'static Cmdlet, args: &str) -> (Bound, bool) {
        let src = format!("X {args}");
        let ctx = ctx();
        let tree = ps_ast::parse_ps(&src).unwrap();
        let mut ev = Eval::new(&src, &ctx);
        let bound = bind(spec, tree.root().find("command_elements"), &mut ev, 0);
        (bound, ev.too_deep)
    }
    fn text(vals: &[Val]) -> Vec<Option<String>> { vals.iter().map(Val::as_known).collect() }
    fn args_text(args: &[Vec<Val>]) -> Vec<Vec<Option<String>>> { args.iter().map(|v| text(v)).collect() }
    fn slot(s: &Slots, name: &str) -> Vec<Option<String>> { text(s.get(name)) }
    fn some(s: &str) -> Option<String> { Some(s.to_string()) }

    #[test]
    fn bind_table() {
        // 命名参数、开关、位置实参
        let (b, _) = bound(&RI, "-Recurse -Force C:\\x");
        assert!(b.has("Recurse") && b.has("Force"));
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        // 命名参数的值隔着空格
        let (b, _) = bound(&RI, "-Path C:\\x -Recurse");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        // 唯一前缀缩写
        let (b, _) = bound(&RI, "-r -fo C:\\x");
        assert!(b.has("Recurse") && b.has("Force"));
        let (b, _) = bound(&MV, "-Dest b a");
        assert_eq!(slot(&slots(&b, &MV).unwrap(), "Destination"), [some("b")]);
        assert_eq!(slot(&slots(&b, &MV).unwrap(), "Path"), [some("a")], "命名参数占掉 Destination 槽，位置实参填 Path");
        // 冒号连写值
        let (b, _) = bound(&RI, "-Path:C:\\ -Recurse");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\")]);
        let (b, _) = bound(&RI, "-Recurse:$false C:\\x");
        assert!(!b.has("Recurse"));
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        let (b, _) = bound(&RI, "-Recurse: $false C:\\x");
        assert!(b.has("Recurse"), "冒号后隔着空格不是连写值（真实 PS 报错）");
        assert!(slots(&b, &RI).is_none(), "于是 $false 成了位置实参，溢出");
        // 带值与否有歧义的缩写（`-F` = Filter / Force）：那个词吞不吞下一个词定不下来 → 忽略该词、不吞下一个
        // 词（真实 PS 报"参数名有歧义"），并标 unresolved——位置实参溢出时遍历器据此判无法判定，而不是当成
        // "真实 PS 绑定失败"静默放过
        let (b, _) = bound(&RI, "-F x.log C:\\x");
        assert!(!b.has("Force") && !b.has("Filter"));
        assert_eq!(args_text(&b.positional), [vec![some("x.log")], vec![some("C:\\x")]]);
        assert!(slots(&b, &RI).is_none());
        assert!(b.unresolved);
        // 带值与否一致的歧义（`-e` 落在 ErrorAction / ErrorVariable 之间；在 Out-File 这类有 Encoding 的 cmdlet
        // 上还可能落到 Encoding——真 cmdlet 上真实 PS 按自己的规则取一个，`[CmdletBinding()]` 函数上才报歧义）：
        // 各种解释都是"吞掉下一个词"，所以值照常吞、记成无名参数，不标 unresolved
        let (b, _) = bound(&RI, "-e utf8 C:\\x");
        assert_eq!(b.named, vec![("", vec![Val::Known("utf8".into())])]);
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        assert!(!b.unresolved);
        // `-Name=value` 不是参数语法：整个词是位置实参
        let (b, _) = bound(&RI, "-Recurse=$true -Force C:\\x");
        assert!(b.has("Force") && !b.has("Recurse"));
        assert_eq!(args_text(&b.positional), [vec![some("-Recurse=$true")], vec![some("C:\\x")]]);
        assert!(slots(&b, &RI).is_none());
        // 逗号列表 = 一个实参、多个值（PS 把数组绑进一个参数）
        for args in ["-Path a, b -Recurse", "-Path a,b -Recurse", "-Path 'C:\\a', 'C:\\b'"] {
            let (b, _) = bound(&RI, args);
            let got = slot(&slots(&b, &RI).unwrap(), "Path");
            assert_eq!(got.len(), 2, "{args}");
        }
        assert_eq!(slot(&slots(&bound(&RI, "-Path 'C:\\a', 'C:\\b'").0, &RI).unwrap(), "Path"), [some("C:\\a"), some("C:\\b")]);
        let (b, _) = bound(&RI, "C:\\a, C:\\b");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\a"), some("C:\\b")], "裸词的逗号列表");
        // 位置实参多于空槽：绑定失败（真实 PS 整条命令不执行）
        let (b, _) = bound(&RI, "A B");
        assert!(slots(&b, &RI).is_none());
        let (b, _) = bound(&RI, "-Path -Recurse C:\\x");
        assert!(slots(&b, &RI).is_none(), "带值参数没等到值就来了下一个参数");
        // --%
        let (b, _) = bound(&RI, "-Recurse -Force --% C:\\x");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        // 动态值
        let (b, _) = bound(&RI, "-Path $null");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [None]);
        // 没有实参
        let (b, _) = bound(&RI, "");
        assert!(b.named.is_empty() && b.positional.is_empty());
    }

    #[test]
    fn what_if_switch() {
        assert!(bound(&RI, "-WhatIf C:\\x").0.what_if);
        // `-wi` 在真实 PS 里是通用参数 `-WhatIf` 的别名（实测 5.1 / 7.7.1），不是前缀缩写
        assert!(bound(&RI, "-wi C:\\x").0.what_if, "-wi 是通用参数 -WhatIf 的别名");
        assert!(!bound(&RI, "-WhatIf:$false C:\\x").0.what_if);
        // 连写值不是字面真假（审查 I1）：真实 PS 求值后多半是关、命令照常执行——WhatIf 只有字面的 `$true` / `1` 才算开
        assert!(!bound(&RI, "-WhatIf:($false) C:\\x").0.what_if);
        assert!(!bound(&RI, "-wi:$off C:\\x").0.what_if);
        assert!(bound(&RI, "-WhatIf:$true C:\\x").0.what_if);
        // 其余通用参数别名同样生效
        let (b, _) = bound(&RI, "-cf C:\\x");
        assert!(b.has("Confirm") && bound(&RI, "-ob 1 C:\\x").0.has("OutBuffer"));
        // 常规参数的缩写只是纯前缀（别名另算，见 registry_aliases_bind_to_the_canonical_name）：
        // `-litp` 既不是 -LiteralPath 的前缀也不是别名 → 查无此参 → 忽略该词，值落成位置实参
        let (b, _) = bound(&RI, "-litp C:\\x");
        assert!(!b.has("LiteralPath"));
        assert_eq!(args_text(&b.positional), [vec![some("C:\\x")]]);
    }

    #[test]
    fn registry_aliases_bind_to_the_canonical_name() {
        // 别名命中 → 规范名；Directory 不占位置槽，d 落到 Path
        let (b, _) = bound(&NI, "-Type Directory d");
        let s = slots(&b, &NI).unwrap();
        assert_eq!(slot(&s, "ItemType"), [some("Directory")]);
        assert_eq!(slot(&s, "Path"), [some("d")]);
        // 名字前缀（LiteralPath）与别名（LP）指向同一个参数：各中一次算一个，不是歧义
        let (b, _) = bound(&RI, "-l C:\\x");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "LiteralPath"), [some("C:\\x")]);
        // `-t` 落在 ItemType（别名 Type）与 Value（别名 Target）之间 → 歧义，但都是带值参数：值照常吞掉、
        // 不记名（真实 PS 报"参数名有歧义"不执行；这里把 d 绑到 Path 是过报方向，不是漏报）
        let (b, _) = bound(&NI, "-t Directory d");
        assert!(!b.unresolved);
        assert_eq!(slot(&slots(&b, &NI).unwrap(), "Path"), [some("d")]);
        assert!(!b.has("ItemType") && !b.has("Value"));
    }

    #[test]
    fn bare_redirect_word_and_deep_argument() {
        // 语法包把 `1> out.txt` 切成裸词：后一个词是重定向目标，不占位置槽
        let (b, _) = bound(&RI, "C:\\x 1> out.txt");
        assert_eq!(text(&b.redirect_writes), [some("out.txt")]);
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        // 常规重定向节点不归绑定器
        assert!(bound(&RI, "C:\\x 2>> err.txt").0.redirect_writes.is_empty());
        // 实参嵌套过深：求不出来要上报，不能当"未知目标"静默跳过
        // 偏差记录（task-4 报告·偏差 3）：计划写的是 30 层括号（airbus 时代 12 层/括号的数）；wharflab 一层括号
        // 在求值器里走 4 跳（unary → parenthesized → pipeline → pipeline_chain），上限 256 → 实测 63 层不够
        // （too_deep=false、值照常求出）、64 层起才上报。这里用 70 层
        let arg = format!("{}'C:\\x'{}", "(".repeat(70), ")".repeat(70));
        assert!(bound(&RI, &arg).1);
    }

    /// 审查 C1：词首连写的文件重定向在 wharflab 里整个是一个裸词，真实 PS 照常执行命令并建文件
    #[test]
    fn glued_file_redirections_are_not_arguments() {
        for args in ["C:\\x 2>err.txt", "C:\\x 2>nul", "C:\\x >out.txt", "C:\\x *>out.txt", "C:\\x 1>out.txt",
                     "C:\\x 6>>log.txt"] {
            let (b, _) = bound(&RI, args);
            let s = slots(&b, &RI).unwrap_or_else(|| panic!("绑定不该失败：{args}"));
            assert_eq!(slot(&s, "Path"), [some("C:\\x")], "{args}");
        }
        let writes = |args: &str| text(&bound(&RI, args).0.redirect_writes);
        assert_eq!(writes("C:\\x 2>err.txt"), [some("err.txt")]);
        assert_eq!(writes("C:\\x >a>b"), [some("a>b")], "目标是整个 token");
        assert_eq!(writes("C:\\x 1>out.txt 2>err.txt"), [some("out.txt"), some("err.txt")]);
        assert_eq!(writes("C:\\x 1> $f"), [None], "目标求不出来");
        assert_eq!(writes("C:\\x 1> a>b"), [some("a>b")]);
        assert!(writes("C:\\x 2>&1").is_empty(), "流合并不落文件");
        // token 中间的 `>` 是字面量（审查 I-1；实测两 host 都不建文件）：整个词是一个实参
        assert!(writes("C:\\x>err.txt").is_empty());
        assert_eq!(slot(&slots(&bound(&RI, "C:\\x>err.txt").0, &RI).unwrap(), "Path"), [some("C:\\x>err.txt")]);
        assert_eq!(slot(&slots(&bound(&RI, "-Path C:\\x>err.txt -Recurse").0, &RI).unwrap(), "Path"), [some("C:\\x>err.txt")]);
        assert!(writes("C:\\x 66>> out.txt").is_empty(), "`66>>` 不是运算符（流号只有 1–6）");
        assert!(slots(&bound(&RI, "C:\\x 66>> out.txt").0, &RI).is_none(), "三个位置实参，溢出");
        // 查无此参的参数的连写值（`-Foo:2>err.txt`）：真实 PS 报错不执行，不记目标
        assert!(writes("-Foo:2>err.txt C:\\x").is_empty());
        // 其余开关的连写值不是字面量：算开（过报方向）；-WhatIf 见 what_if_switch
        assert!(bound(&RI, "-Recurse:($false) C:\\x").0.has("Recurse"));
        // `-Name=value` 整词是位置实参：连写引号的值剥一层引号（与 Eval::leaf 一致）
        assert_eq!(args_text(&bound(&RI, "-Path=\"C:\\x\"").0.positional), [vec![some("-Path=C:\\x")]]);
    }

    /// 精确名优先（审查 M-1）与 `unknown_param`（版本漂移兜底的依据）
    #[test]
    fn exact_name_wins_and_unknown_param_is_recorded() {
        const EX: Cmdlet = Cmdlet {
            params: &[("Type", P::Value), ("TypeX", P::Value)], positional: &[], aliases: &[("Ty", "TypeX")],
        };
        assert_eq!(slot(&slots(&bound(&EX, "-Type v").0, &EX).unwrap(), "Type"), [some("v")]);
        assert_eq!(slot(&slots(&bound(&EX, "-Ty v").0, &EX).unwrap(), "TypeX"), [some("v")], "精确别名同样优先");
        // `-Typ` 才是歧义：都是带值参数 → 无名参数吞掉 v，不标 unresolved
        let (b, _) = bound(&EX, "-Typ v");
        assert_eq!(b.named, vec![("", vec![Val::Known("v".into())])]);
        assert!(!b.unresolved);
        // 查无此参的参数 token 被记下来；不溢出时照常绑定（`rm -rf x` 这种 bash 写法）
        let (b, _) = bound(&RI, "A B");
        assert!(slots(&b, &RI).is_none() && !b.unknown_param && !b.unresolved, "纯溢出：真实 PS 绑定失败");
        let (b, _) = bound(&RI, "-rf C:\\x");
        assert!(b.unknown_param && !b.unresolved);
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        let (b, _) = bound(&RI, "-Foo a C:\\x");
        assert!(b.unknown_param && slots(&b, &RI).is_none(), "查无此参 + 溢出：由遍历器判无法判定");
        // 精确名与"另一个参数的精确别名"撞车（审查 M-A）：真实 PS 报歧义 → 落到分类里（同为带值 → 无名参数）
        const CLASH: Cmdlet = Cmdlet {
            params: &[("Ty", P::Value), ("Other", P::Value)], positional: &[], aliases: &[("Ty", "Other")],
        };
        let (b, _) = bound(&CLASH, "-Ty v");
        assert_eq!(b.named, vec![("", vec![Val::Known("v".into())])]);
        // `--` 结束参数区、被参数绑定吞掉（审查 M-E）：不是查无此参
        let (b, _) = bound(&RI, "-- C:\\x");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        assert!(!b.unknown_param);
        let (b, _) = bound(&RI, "-Recurse -- C:\\x");
        assert!(b.has("Recurse") && !b.unknown_param);
        let (b, _) = bound(&RI, "-- A B");
        assert!(slots(&b, &RI).is_none() && !b.unknown_param, "纯溢出：不因 `--` 变成无法判定");
    }
}
