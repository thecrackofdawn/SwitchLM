//! PowerShell 词求值（spec 2026-12-17 §4.3）：一个语法树节点 → 值。
//! 已知变量只有主目录相关的四个（与 bash 侧同一条线）；其余变量、子表达式、运算一律"未知"。
//! 文本一律取自原文（`src`；预扫描只改了树的形状，spec §2.1）。

use super::super::action_parser::Context;
use super::super::ps_ast::{Node, MAX_TREE_DEPTH};

/// 求值结果。`Bare` 是还没解码反引号转义的裸词：留到绑定结束再解码
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Val {
    Known(String),
    Bare(String),
    Unknown,
}

impl Val {
    /// 字符串值；未知 → None。裸词在这里解码反引号转义
    pub(crate) fn as_known(&self) -> Option<String> {
        match self {
            Val::Known(s) => Some(s.clone()),
            Val::Bare(s) => Some(decode_expands(s)),
            Val::Unknown => None,
        }
    }
}

/// 裸词按真实词法切开之后的片段（见 `split_redirects`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// 流合并之后剩下的那半个 token（`2>&1b` 的 `b`）：字面量实参。这种树是 ERROR，正常到不了这里
    Arg(String),
    /// 文件重定向：目标在同一个词里；`None` = 目标是紧跟其后的那个元素
    File(Option<String>),
}

/// 求值器：带着源码与上下文。`too_deep` = 实参嵌套超过树深上限、求不出来（调用方据此记 error：
/// 否则深嵌套会把一个字面路径变成"未知目标"而被静默跳过）
pub(crate) struct Eval<'a> {
    pub src: &'a str,
    pub ctx: &'a Context<'a>,
    pub too_deep: bool,
}

/// 透传节点：表达式层级链、括号、`@(...)`、`$(...)`——只有一个具名子节点时，值就是子节点的
const TRANSPARENT: &[&str] = &[
    "parenthesized_expression", "array_expression", "sub_expression", "statement_list", "pipeline",
    "pipeline_chain", "logical_expression", "bitwise_expression", "comparison_expression",
    "additive_expression", "multiplicative_expression", "format_expression", "range_expression",
    "unary_expression",
];

impl<'a> Eval<'a> {
    pub(crate) fn new(src: &'a str, ctx: &'a Context<'a>) -> Self { Self { src, ctx, too_deep: false } }

    /// 节点 → 单个值；未知（或值不止一个）→ None
    pub(crate) fn value(&mut self, n: Node<'a>, lvl: usize) -> Option<String> {
        match self.values(n, lvl).as_slice() {
            [one] => one.as_known(),
            _ => None,
        }
    }

    /// 节点 → 值列表：数组 / 裸词逗号列表展开成多个；未知值在列表里以 `Unknown` 占位（位置不丢）
    pub(crate) fn values(&mut self, n: Node<'a>, mut lvl: usize) -> Vec<Val> {
        let mut cur = n;
        loop {
            if lvl > MAX_TREE_DEPTH { self.too_deep = true; return vec![Val::Unknown]; }
            match cur.kind() {
                // `a, b, c`：逐个元素求值后拼成一个列表（数组与裸词逗号列表两种节点同型）
                "array_literal_expression" | "bareword_argument_list" => {
                    let mut out = Vec::new();
                    for c in cur.named_children() { out.extend(self.values(c, lvl + 1)); }
                    return out;
                }
                k if TRANSPARENT.contains(&k) => {
                    let kids: Vec<Node<'a>> = cur.named_children().collect();
                    match kids.as_slice() {
                        [one] => { cur = *one; lvl += 1; }
                        // 二元运算、管道、多个语句……
                        _ => return vec![Val::Unknown],
                    }
                }
                _ => return vec![self.leaf(cur)],
            }
        }
    }

    /// 叶子词：按种类取值
    fn leaf(&mut self, n: Node<'a>) -> Val {
        match n.kind() {
            // 裸词、参数名（`-Name=value` 整个词）、数字：文本即值
            "generic_token" | "command_parameter" | "simple_name" | "decimal_integer_literal" => {
                Val::Bare(strip_glued_quotes(n.text(self.src)))
            }
            // 不带引号的变量路径（`$HOME\.bashrc`、`$env:USERPROFILE\…`）：变量 + 尾部裸词一个实参
            "expandable_bareword" => {
                let mut kids = n.named_children();
                let (Some(v), Some(tail)) = (kids.next(), kids.next()) else { return Val::Unknown };
                match variable(v, self.src, self.ctx) {
                    Some(home) => Val::Bare(format!("{home}{}", tail.text(self.src))),
                    None => Val::Unknown,
                }
            }
            // 相邻无分隔的 token 拼接（`/flag:"$($x)"tail`）：片段求值拼接，任何动态片段 → 整体未知
            "concatenated_command_argument" => {
                let mut out = String::new();
                for c in n.children() {
                    match c.kind() {
                        "generic_token" | "escape_character" => out.push_str(&decode_expands(c.text(self.src))),
                        "string_literal" | "expandable_string_literal" => match self.string_value(c) {
                            Some(s) => out.push_str(&s),
                            None => return Val::Unknown,
                        },
                        _ => return Val::Unknown,
                    }
                }
                Val::Known(out)
            }
            // 裸词位置的反引号转义（`` `n ``）
            "escape_character" => Val::Known(decode_expands(n.text(self.src))),
            "string_literal" | "expandable_string_literal" | "verbatim_string_characters" => {
                match self.string_value(n) { Some(s) => Val::Known(s), None => Val::Unknown }
            }
            "variable" => variable(n, self.src, self.ctx).map_or(Val::Unknown, Val::Known),
            _ => Val::Unknown,
        }
    }

    /// 裸词 / 参数 token 的字面值（连写引号的值剥一层引号；`-Name=value` 整词落位置实参时用）；
    /// 其它节点 = 未知
    pub(crate) fn literal(&self, n: Node<'a>) -> Val {
        match n.kind() {
            "generic_token" | "command_parameter" => Val::Bare(strip_glued_quotes(n.text(self.src))),
            _ => Val::Unknown,
        }
    }

    /// 目标词节点（`redirected_file_name`）：跳过分隔符后，有具名子节点就是子节点的值，否则文本即值
    pub(crate) fn word(&mut self, n: Node<'a>, lvl: usize) -> Option<String> {
        match n.named_children().find(|c| c.kind() != "command_argument_sep") {
            Some(inner) => self.value(inner, lvl),
            None => Some(decode_expands(n.text(self.src))),
        }
    }

    /// 字符串字面量 → 值。入参是 `string_literal` 包装，或 wharflab 直接挂在拼接实参里的
    /// `expandable_string_literal` / 裸 token；节点文本含定界符
    fn string_value(&mut self, n: Node<'a>) -> Option<String> {
        let text = n.text(self.src);
        let inner = if n.kind() == "string_literal" { n.named_children().next()? } else { n };
        match inner.kind() {
            // '…'：'' 是转义的单引号
            "verbatim_string_characters" => Some(text.get(1..text.len().saturating_sub(1))?.replace("''", "'")),
            // @'…'@：verbatim，正文不做任何折叠（'' 字面保留；「'' → '」只适用于普通单引号字符串）。
            // 修复环 R1：brief 原文此处带 .replace("''", "'")，是 PS 语义错误，协调方裁定去掉。
            // 切片用 get：MISSING / 怪异节点不会 panic（修复环 R3，审查 ⚠️6）
            "verbatim_here_string_characters" => Some(here_body(text.get(2..text.len().saturating_sub(2))?).to_string()),
            // "…" / @"…"@
            "expandable_string_literal" | "expandable_here_string_literal" => self.expandable(inner, text, false),
            _ => None,
        }
    }

    /// 展开字符串（wharflab 形态）。子节点：匿名的 `"` / `""`（定界 / 转义引号）、`variable`、
    /// `$(…)`；字面正文在隐藏 token 里，靠相邻子节点的字节偏移切出来。
    /// 子节点的偏移按 `expandable_string_literal` 节点自身的起点算。
    /// `partial`（子脚本文本模式）：未知片段换成中性占位词，而不是整体未知
    fn expandable(&mut self, n: Node<'a>, full: &str, partial: bool) -> Option<String> {
        let here = full.starts_with("@\"");
        let open = if here { 2 } else { 1 };
        let close = if full.ends_with("\"@") { 2 } else { 1 };
        let mut end = full.len().checked_sub(close)?;
        // here-string：定界符后的首个换行与结尾换行不属于正文（普通字符串的首个换行是正文）
        let nl = match full.as_bytes().get(open..) {
            Some([b'\r', b'\n', ..]) if here => 2, Some([b'\n', ..]) if here => 1, _ => 0,
        };
        if here {
            end -= match &full.as_bytes()[..end] { [.., b'\r', b'\n'] => 2, [.., b'\n'] => 1, _ => 0 };
        }
        let base = n.start_byte();
        let (mut out, mut at) = (String::new(), open + nl);
        for c in n.children() {
            // 匿名定界符：开引号 / 收引号不占正文；`""` 是转义的双引号
            if c.kind() == "\"" { continue; }
            let s = c.start_byte().checked_sub(base)?;
            let e = c.end_byte().checked_sub(base)?;
            if s < at || e > end { return None; }
            out.push_str(&decode_expands(full.get(at..s)?));
            match c.kind() {
                "\"\"" => out.push('"'),
                "variable" => match variable(c, self.src, self.ctx) {
                    Some(v) => out.push_str(&v),
                    // partial（子脚本文本）：未知片段换成中性占位词
                    None if partial => out.push_str(super::interp::DYNAMIC),
                    None => return None,
                },
                _ if partial => out.push_str(super::interp::DYNAMIC),   // `$(…)`：占位
                _ => return None,      // `$(…)` 与其余具名子节点：值未知
            }
            at = e;
        }
        out.push_str(&decode_expands(full.get(at..end)?));
        Some(out)
    }

    /// 命令实参一刀切开（给不走绑定器的 native / host 命令用）：真正是实参的元素，与裸词形态的文件
    /// 重定向目标。去掉分隔符与 redirection 节点（隔空白 / 紧跟引号的形态归遍历器）；`--%` 之后原样保留
    /// （真实 PS 在那之后不做重定向）
    pub(crate) fn split_args(&mut self, elements: Option<Node<'a>>, lvl: usize) -> (Vec<Node<'a>>, Vec<Val>) {
        let (mut args, mut redirected, mut target_next) = (Vec::new(), Vec::new(), false);
        for c in elements.into_iter().flat_map(Node::children) {
            // 分隔符与 redirection 节点：不是任何东西的目标或值（`1>` 与它的目标之间就隔着空白）
            if matches!(c.kind(), "command_argument_sep" | "," | ":" | "redirection" | "redirections") { continue; }
            // 上一个元素是不带目标的裸词重定向（`1>`）：这个元素是它的目标
            if target_next {
                target_next = false;
                redirected.extend(self.values(c, lvl + 1));
                continue;
            }
            if c.kind() == "stop_parsing" { args.push(c); break; }
            let piece = (c.kind() == "generic_token").then(|| redirect_piece(c.text(self.src))).flatten();
            match piece {
                Some(Piece::File(Some(t))) => redirected.push(Val::Bare(t)),
                Some(Piece::File(None)) => target_next = true,
                _ => args.push(c),
            }
        }
        for v in &mut redirected {
            if matches!(v, Val::Bare(_)) { *v = v.as_known().map_or(Val::Unknown, Val::Known); }
        }
        (args, redirected)
    }

    /// native 命令的扁平实参表（给 bash 侧登记表的 GNU 语法提取函数用）：`None` = 求不出值的实参。
    /// 入参是 `split_args` 切出来的实参元素
    pub(crate) fn flat_args(&mut self, args: &[Node<'a>], lvl: usize) -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = Vec::new();
        for c in args {
            match c.kind() {
                // `--%` 之后的文本按空白切开，全是字面实参
                "stop_parsing" => {
                    out.extend(c.text(self.src).get(3..).unwrap_or("").split_whitespace()
                        .map(|w| Some(w.to_string())));
                }
                // 裸词逗号列表：逐元素
                "bareword_argument_list" => {
                    for el in c.named_children() { out.push(self.value(el, lvl)); }
                }
                _ => out.push(self.value(*c, lvl)),
            }
        }
        out
    }

    /// 子脚本文本的一个词（`powershell -Command` 的实参拼接用，spec §5；与 bash 侧的
    /// `eval_word_for_script` 同款）：静态部分照常求值，求不出来的片段换成中性占位词
    /// （外层遍历已经独立审过它们），引号剥掉——真实语义是"外层展开后把值交给子进程"
    pub(crate) fn script_word(&mut self, n: Node<'a>, lvl: usize) -> String {
        if let Some(v) = self.value(n, lvl) { return v; }
        // 实参在 command_elements 里包一层（实测：`unary_expression > string_literal / variable`，
        // 附录 A"值实参包一层"）；与 `values` 同一条 TRANSPARENT 链剥到叶子词再按种类拼
        let mut cur = n;
        let mut lvl = lvl;
        while TRANSPARENT.contains(&cur.kind()) {
            lvl += 1;
            match cur.named_children().collect::<Vec<_>>().as_slice() {
                [one] => cur = *one,
                _ => break,      // 多个子节点（二元运算、管道…）：整体未知
            }
        }
        match cur.kind() {
            // "…" / @"…"@：字面片段 + 变量（已知 → 值，未知 → 占位）+ `$(…)`（占位）
            "string_literal" | "expandable_string_literal" | "expandable_here_string_literal" => {
                let inner = if cur.kind() == "string_literal" { cur.named_children().next().unwrap_or(cur) } else { cur };
                self.expandable(inner, inner.text(self.src), true)
                    .unwrap_or_else(|| super::interp::DYNAMIC.to_string())
            }
            // 不带引号的变量路径：变量未知 → 占位 + 尾部裸词
            "expandable_bareword" => {
                let mut kids = cur.named_children();
                match (kids.next(), kids.next()) {
                    (Some(v), Some(tail)) => {
                        format!("{}{}", self.script_word(v, lvl + 1), tail.text(self.src))
                    }
                    _ => super::interp::DYNAMIC.to_string(),
                }
            }
            // 相邻拼接的实参：逐片段
            "concatenated_command_argument" => {
                cur.children().map(|c| self.script_word(c, lvl + 1)).collect()
            }
            // `--%` 起的字面尾巴：真实 PS 原文裸传（不解转义、不展开），整个尾巴折进一个节点。
            // 剥掉 `--% ` 前缀的**原文**交给子脚本，子前端重新解析得到真实目标——换成占位词会把
            // 真实会执行的目标变成当前位置下的良性相对路径（终审 C-1 的规则 1 绕过）
            "stop_parsing" => cur.text(self.src).get(3..).unwrap_or("").to_string(),
            _ => super::interp::DYNAMIC.to_string(),
        }
    }
}

/// 参数 token 的连写引号值剥一层引号（wharflab 把 `--output="my file.txt"` 整个收进
/// `command_parameter`；文本取自原文，引号剥掉后还原出真实值 `--output=my file.txt`）
fn strip_glued_quotes(text: &str) -> String {
    let Some(eq) = text.find('=') else { return text.to_string() };
    let val = &text[eq + 1..];
    for q in ['"', '\''] {
        if val.len() >= 2 && val.starts_with(q) && val.ends_with(q) {
            return format!("{}{}", &text[..eq + 1], &val[1..val.len() - 1]);
        }
    }
    text.to_string()
}

/// 裸词里的文件重定向。真实词法（实测两 host）：重定向运算符**只在 token 起点认**——词首（或流合并
/// 之后）的 `>` / `>>`，可带流号 `1`–`6` / `*`；`2>err.txt` = 运算符 + 目标，目标取到词尾（`>a>b` 的
/// 目标是 `a>b`），`2>&1` 是流合并（不落文件，后面按新 token 继续）。token 中间的 `>` 是字面量：
/// `a>b`、`C:\x>err.txt`、`66>> out.txt`、`7>x` 都是一个完整的实参、不建文件（修复环 R4，审查 I-1：
/// R3 把这些也切了）。wharflab 只在运算符后面隔着空白、或紧跟引号 / `$` 时才建 redirection 节点；
/// 词首连写的 `2>err.txt` / `>out.txt` / `6>>log.txt` 整个成了一个 generic_token（树里没有 ERROR），
/// `1>` / `1>>` 独立成词时也不建节点——这两类得在这里切开（审查 C1：不切开就被当成位置实参 →
/// 绑定溢出 → 真实会执行的删除整条漏掉）
pub(crate) fn split_redirects(word: &str) -> Vec<Piece> {
    let b = word.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < b.len() {
        // 流号只在 token 起点紧跟 `>` 时算（`2>err.txt`）；`7>x`、`a2>x`、`12>x` 都是字面量
        let stream = usize::from(matches!(b[start], b'1'..=b'6' | b'*') && b.get(start + 1) == Some(&b'>'));
        if b[start + stream] != b'>' {
            // 不是重定向：从这个 token 起点到词尾是一个实参
            out.push(Piece::Arg(word[start..].to_string()));
            break;
        }
        let after = start + stream + 1 + usize::from(b.get(start + stream + 1) == Some(&b'>'));
        match b.get(after) {
            // 流合并 `2>&1`：不落文件，后面按新 token 继续（真实 PS 只有 `N>&1` / `N>&2`）
            Some(b'&') if matches!(b.get(after + 1), Some(b'1' | b'2')) => start = after + 2,
            // 目标是紧跟其后的元素
            None => { out.push(Piece::File(None)); break; }
            // 目标是词的剩余部分
            Some(_) => { out.push(Piece::File(Some(word[after..].to_string()))); break; }
        }
    }
    out
}

/// 裸词里的文件重定向片段（没有 → None）
pub(crate) fn redirect_piece(word: &str) -> Option<Piece> {
    split_redirects(word).into_iter().find(|p| matches!(p, Piece::File(_)))
}

/// 已知变量：只有主目录相关的四个
fn variable(n: Node, src: &str, ctx: &Context) -> Option<String> {
    match n.text(src).to_ascii_lowercase().as_str() {
        "$home" | "${home}" | "$env:userprofile" | "${env:userprofile}" => {
            ctx.field("home_dir").map(str::to_string)
        }
        _ => None,
    }
}

/// here-string 正文：去掉首个换行与结尾换行
fn here_body(s: &str) -> &str {
    let s = s.strip_prefix("\r\n").or_else(|| s.strip_prefix('\n')).unwrap_or(s);
    s.strip_suffix("\r\n").or_else(|| s.strip_suffix('\n')).unwrap_or(s)
}

/// 反引号转义（展开字符串与裸词通用）。实测 `` `n `t `0 `" `$ `` `` ` `` 都还原成对应字符；
/// 反引号加换行是续行，什么都不留
fn decode_expands(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '`' { out.push(c); continue; }
        match it.next() {
            None => {}
            Some('\r') => { if it.as_str().starts_with('\n') { it.next(); } }
            Some('\n') => {}
            Some('n') => out.push('\n'), Some('r') => out.push('\r'), Some('t') => out.push('\t'),
            Some('a') => out.push('\x07'), Some('b') => out.push('\x08'), Some('f') => out.push('\x0C'),
            Some('v') => out.push('\x0B'), Some('0') => out.push('\0'), Some('e') => out.push('\x1B'),
            // 其余（`" `$ `` 等）：取出被转义的字符本身
            Some(other) => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::safeguards::ps_ast;

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"home_dir": "/c/Users/cd", "case_insensitive_paths": true})));
        Context::new(v)
    }

    /// `Write-Output <arg>` 的第一个值实参 → 值列表
    fn values(arg: &str) -> Vec<Val> { first_values(&format!("Write-Output {arg}")) }

    fn first_values(src: &str) -> Vec<Val> {
        let ctx = ctx();
        let tree = ps_ast::parse_ps(src).unwrap();
        let elements = tree.root().find("command_elements").expect("有实参");
        // wharflab 的 command_argument_sep 是具名节点（实测；计划附录 A 写的"匿名空白"有误），
        // 挑实参时它也要跳过
        let first = elements.named_children()
            .find(|c| c.kind() != "command_parameter" && c.kind() != "command_argument_sep")
            .expect("有值实参");
        Eval::new(src, &ctx).values(first, 0)
    }

    fn single(arg: &str) -> Option<String> {
        match values(arg).as_slice() { [one] => one.as_known(), _ => None }
    }

    /// `git <args>` 的扁平实参表
    fn flat(args: &str) -> Vec<Option<String>> {
        let src = format!("git {args}");
        let ctx = ctx();
        let tree = ps_ast::parse_ps(&src).unwrap();
        let elements = tree.root().find("command_elements").expect("有实参");
        let mut ev = Eval::new(&src, &ctx);
        let (args, _) = ev.split_args(Some(elements), 0);
        ev.flat_args(&args, 0)
    }

    /// `git <args>` 的扁平实参表 + 裸词形态的文件重定向目标
    fn parts(args: &str) -> (Vec<Option<String>>, Vec<Option<String>>) {
        let src = format!("git {args}");
        let ctx = ctx();
        let tree = ps_ast::parse_ps(&src).unwrap();
        let elements = tree.root().find("command_elements").expect("有实参");
        let mut ev = Eval::new(&src, &ctx);
        let (args, redirected) = ev.split_args(Some(elements), 0);
        let targets = redirected.iter().map(Val::as_known).collect();
        (ev.flat_args(&args, 0), targets)
    }

    #[test]
    fn value_forms() {
        let v = single;
        // 裸词、单引号（'' 是转义的单引号）
        assert_eq!(v("C:\\x"), Some("C:\\x".into()));
        assert_eq!(v("'C:\\path with spaces'"), Some("C:\\path with spaces".into()));
        assert_eq!(v("'it''s'"), Some("it's".into()));
        // 不带引号的变量路径（wharflab 的 expandable_bareword：变量 + 尾部裸词拼成一个实参）
        assert_eq!(v("$HOME\\.bashrc"), Some("/c/Users/cd\\.bashrc".into()));
        assert_eq!(v("$env:USERPROFILE\\x"), Some("/c/Users/cd\\x".into()));
        assert_eq!(v("$x\\y"), None, "未知变量的变量路径整体未知");
        // 展开字符串：反引号转义、"" 、已知变量
        assert_eq!(v("\"a`nb\""), Some("a\nb".into()));
        assert_eq!(v("\"say `\"hi`\"\""), Some("say \"hi\"".into()));
        assert_eq!(v("\"a\"\"b\""), Some("a\"b".into()));
        // 偏差记录（task-2 报告）：brief/计划原断言期望 "/c/Users/cd/x"（正斜杠），但 PS 双引号里
        // 反斜杠不是转义、字面保留（附录 B 转义表只有反引号与 ""），与上面 expandable_bareword
        // 两条断言（保留 `\`）同一条线；分隔符归一是 paths.rs 的事。实测树见报告，按 spec 语义改期望值
        assert_eq!(v("\"$HOME\\x\""), Some("/c/Users/cd\\x".into()));
        assert_eq!(v("\"${env:USERPROFILE}\\x\""), Some("/c/Users/cd\\x".into()));
        // here-string：定界符后的首个换行与结尾换行不属于正文
        assert_eq!(v("@'\nline1\n'@"), Some("line1".into()));
        // verbatim here-string 无任何转义：'' 字面保留（修复环 R1 钉住）
        assert_eq!(v("@'\nit''s\n'@"), Some("it''s".into()));
        assert_eq!(v("@\"\nline $HOME\n\"@"), Some("line /c/Users/cd".into()));
        // 括号里恰好一个表达式才是值
        assert_eq!(v("('C:\\x')"), Some("C:\\x".into()));
        // 未知：其余变量、$(…)、运算、命令
        assert_eq!(v("\"$env:TEMP\\x\""), None);
        assert_eq!(v("\"a$(Get-Date)b\""), None);
        assert_eq!(v("$x"), None);
        assert_eq!(v("('C:\\' + 'x')"), None);
        assert_eq!(v("(Get-ChildItem C:\\x)"), None);
        // 普通字符串的首个换行是正文（只有 here-string 才剥定界符后的换行）
        assert_eq!(v("\"\nabc\""), Some("\nabc".into()));
    }

    #[test]
    fn list_forms() {
        let k = |s: &str| Val::Known(s.to_string());
        assert_eq!(values("@('C:\\a','C:\\b')"), [k("C:\\a"), k("C:\\b")]);
        assert_eq!(values("'C:\\a', 'C:\\b'"), [k("C:\\a"), k("C:\\b")]);
        assert_eq!(values("@('C:\\a')"), [k("C:\\a")], "单元素数组就是一个值");
        // 裸词的逗号列表在 wharflab 里是 bareword_argument_list 节点：逐元素展开
        assert_eq!(values("C:\\a, $b"), [Val::Bare("C:\\a".into()), Val::Unknown]);
    }

    #[test]
    fn flat_args_forms() {
        let s = |x: &str| Some(x.to_string());
        assert_eq!(flat("-so out.json https://x"), [s("-so"), s("out.json"), s("https://x")]);
        assert_eq!(flat("-o $OUT https://x"), [s("-o"), None, s("https://x")], "求不出来的实参是 None");
        assert_eq!(flat("--% -c core.x=1 status"), [s("-c"), s("core.x=1"), s("status")], "--% 之后按空白切开");
        assert_eq!(flat("a b > out.txt"), [s("a"), s("b")], "重定向不进实参表");
        // 连写引号值（预扫描后是一个 command_parameter）：文本取自原文，引号剥一层、空格还在
        assert_eq!(flat("--output=\"my file.txt\" https://x"), [s("--output=my file.txt"), s("https://x")]);
        assert_eq!(flat("--name='my app' alpine"), [s("--name=my app"), s("alpine")]);
        // 独立 `--`（预扫描改了树、文本取原文）
        assert_eq!(flat("-- file.txt"), [s("--"), s("file.txt")]);
        // 词首连写 / 独立成词的文件重定向不进实参表（目标见 bare_redirects_are_split_from_args）
        assert_eq!(flat("-so out.json https://x 2>err.txt"), [s("-so"), s("out.json"), s("https://x")]);
        assert_eq!(flat("status 1> out.txt"), [s("status")]);
        // token 中间的 `>` 是字面量（修复环 R4，审查 I-1；实测两 host 都不建文件）
        assert_eq!(flat("a.txt>b.txt"), [s("a.txt>b.txt")]);
        assert_eq!(flat("status 66>> out.txt"), [s("status"), s("66>>"), s("out.txt")]);
    }

    /// 裸词里的重定向切分（真实词法：运算符只在 token 起点认）
    #[test]
    fn redirect_lexer() {
        use Piece::{Arg, File};
        assert_eq!(split_redirects("C:\\x"), [Arg("C:\\x".into())]);
        // 词首连写 = 运算符 + 目标，目标取到词尾
        assert_eq!(split_redirects("2>err.txt"), [File(Some("err.txt".into()))]);
        assert_eq!(split_redirects(">a>b"), [File(Some("a>b".into()))]);
        assert_eq!(split_redirects("1>"), [File(None)]);
        assert_eq!(split_redirects("*>>log.txt"), [File(Some("log.txt".into()))]);
        assert_eq!(split_redirects("2>&1"), []);
        assert_eq!(split_redirects("2>&1b"), [Arg("b".into())], "流合并之后按新 token 起算");
        assert_eq!(split_redirects("2>&2x"), [Arg("x".into())]);
        // 流合并的目标流号只有 1 / 2（真实 PS 同）：`2>&3x` 按普通重定向处理（真实 PS 报错、wharflab 是 ERROR 树，到不了这里）
        assert_eq!(split_redirects("2>&3x"), [File(Some("&3x".into()))]);
        // token 中间的 `>` 是字面量，不是分隔符
        for word in ["C:\\x>err.txt", "a2>x", "66>>", "7>x", "12>x", "a>>>b", "中文>x.txt"] {
            assert_eq!(split_redirects(word), [Arg(word.into())], "{word}");
        }
        assert!(redirect_piece("a>b").is_none() && redirect_piece("C:\\x").is_none());
    }

    /// 裸词形态的文件重定向：实参表里剔除，目标单独交出（真实 PS 照常建文件）
    #[test]
    fn bare_redirects_are_split_from_args() {
        let s = |x: &str| Some(x.to_string());
        let v = |xs: &[&str]| xs.iter().map(|x| s(x)).collect::<Vec<_>>();
        assert_eq!(parts("status 2>err.txt"), (v(&["status"]), v(&["err.txt"])));
        assert_eq!(parts("a.txt>b.txt"), (v(&["a.txt>b.txt"]), vec![]), "token 中间的 `>` 是字面量");
        assert_eq!(parts("x 1> out.txt"), (v(&["x"]), v(&["out.txt"])), "独立成词的 1>：下一个元素是目标");
        assert_eq!(parts("x 1> a>b"), (v(&["x"]), v(&["a>b"])), "目标是整个 token");
        assert_eq!(parts("x 1> $f"), (v(&["x"]), vec![None]), "目标求不出来");
        assert_eq!(parts("x 2>&1"), (v(&["x"]), vec![]), "流合并不落文件");
        assert_eq!(parts("x 2> err.txt"), (v(&["x"]), vec![]), "隔空白的形态是 redirection 节点，归遍历器");
        assert_eq!(parts("--% -c 2>err.txt"), (v(&["-c", "2>err.txt"]), vec![]), "--% 之后是字面量");
    }

    /// `powershell -Command <词>`：静态部分照常、未知片段换占位词、引号剥掉
    #[test]
    fn script_word_keeps_static_parts_and_placeholders() {
        let sw = |arg: &str| {
            let src = format!("powershell -Command {arg}");
            let ctx = ctx();
            let tree = ps_ast::parse_ps(&src).unwrap();
            let el = tree.root().find("command_elements").unwrap();
            let last = el.children().filter(|c| c.kind() != "command_argument_sep").last().unwrap();
            Eval::new(&src, &ctx).script_word(last, 0)
        };
        assert_eq!(sw("\"Remove-Item $CMD\""), "Remove-Item __SWLM_DYNAMIC__");
        assert_eq!(sw("\"Remove-Item $(Get-Date)\""), "Remove-Item __SWLM_DYNAMIC__");
        // 已知变量展开成 home_dir 原值（本模块的 ctx 用 bash 侧形态 "/c/Users/cd"，与 value_forms 的
        // `"$HOME\x"` 断言同一条线；R2 修复环记录：协调方原文写成 "C:\\Users\\cd\\x"，是笔误——
        // 把 home_dir 转成盘符形态是 paths.rs 的事，eval 只做替换）
        assert_eq!(sw("\"Remove-Item $HOME\\x\""), "Remove-Item /c/Users/cd\\x");
        assert_eq!(sw("'Remove-Item C:\\x'"), "Remove-Item C:\\x");
        assert_eq!(sw("$CMD"), "__SWLM_DYNAMIC__");
    }
}
