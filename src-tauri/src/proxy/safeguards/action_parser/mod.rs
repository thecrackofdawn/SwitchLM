//! 动作解析层：把一条 Bash 命令解析成动作列表（动作 = 动词 + 目标）。
//! spec: docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md

pub(crate) mod extract;
pub(crate) mod normalize;
pub(crate) mod options;
pub(crate) mod resolve;
pub(crate) mod shell;

use brush_parser::{ast, word, ParserOptions};
use serde_json::Value;

use crate::proxy::safeguards::bash_ast::{self, Scope, Visitor, MAX_RECURSION_DEPTH};
use crate::proxy::safeguards::ps_parser::{self, interp};
use normalize::command_name;
use resolve::Cwd;

/// 动词。`Mkdir` 是"目标为被创建的目录"的写入——规则层与 `Write` 同等对待，只在给模型的理由上区分
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op { Read, Write, Delete, Mkdir }

impl Op {
    /// 日志用的动词名（与调试服务的 actions 序列化同名）
    pub(crate) fn label(self) -> &'static str {
        match self { Op::Read => "read", Op::Write => "write", Op::Delete => "delete", Op::Mkdir => "mkdir" }
    }
}

/// 目标：解析后的绝对路径，或"未知"
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Path(String),
    Unknown,
}

/// 一个动作 = 动词 + 目标
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Action {
    pub op: Op,
    pub target: Target,
}

/// 一条 Bash 命令解析出的全部动作，以及解析过程中遇到的"无法判定"
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Actions {
    pub actions: Vec<Action>,
    pub error: Option<&'static str>,
}

/// 解析上下文：CC 的 classifier_context
#[derive(Clone, Copy)]
pub(crate) struct Context<'a> {
    pub raw: &'a Value,
}

impl<'a> Context<'a> {
    pub(crate) fn new(raw: &'a Value) -> Self { Self { raw } }

    /// 字符串字段；缺失或空串都算没有
    pub(crate) fn field(&self, key: &str) -> Option<&'a str> {
        self.raw.get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
    }

    pub(crate) fn case_insensitive(&self) -> bool {
        self.raw.get("case_insensitive_paths").and_then(|v| v.as_bool()).unwrap_or(false)
    }
}

/// 把一条 Bash 命令解析成动作列表。纯函数：零 IO、不执行命令。
pub(crate) fn parse_actions(src: &str, ctx: &Context) -> Actions {
    let mut p = Parser::new(ctx);
    if src.trim().is_empty() { return p.finish(); }
    match bash_ast::parse_bash(src) {
        Ok(prog) => bash_ast::walk_program(&prog, 0, &mut p),
        // 任何词法 / 语法错 → 无法判定
        Err(_) => p.error = Some("error"),
    }
    p.finish()
}

/// PS 子脚本里的一个 bash 词：静态部分照常求值，求不出来的片段换成中性占位词——与 PS 侧
/// `script_word` 同款（spec §5）。bash 侧现成的 `eval_word_for_script` 会把未知变量保留成原切片
/// （留给内层 shell 再展开），PS 子进程没有内层 shell，所以先把"求不出来"的展开 piece 按区间
/// 重写成占位词再交它求值：已知展开（`$HOME` / `~`）照常、引号语义不受影响（重写只针对展开类
/// piece，单引号里的字面 `$` 不是展开 piece、不会被误改），命令替换 / 算术它本来就换成占位词
fn ps_script_word(word_str: &str, ctx: &Context) -> Result<String, ()> {
    let pieces = word::parse(word_str, &ParserOptions::default()).map_err(|_| ())?;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    collect_unknown_pieces(&pieces, ctx, &mut ranges);
    let mut rewritten = word_str.to_string();
    for (s, e) in ranges.into_iter().rev() {          // 从后往前替换，前面的下标不失真
        rewritten.replace_range(s..e, interp::DYNAMIC);
    }
    bash_ast::eval_word_for_script(&rewritten, ctx.raw)
}

/// 收集"求不出来"的展开 piece 的原文区间（未知 `~` / 未知参数展开；与 bash_ast::eval_pieces 的
/// 已知集一致：`$HOME` / `$USERPROFILE`、无间接、`~` / `~+`）。双引号内子 piece 的区间是全文下标
fn collect_unknown_pieces(pieces: &[word::WordPieceWithSource], ctx: &Context,
                          out: &mut Vec<(usize, usize)>) {
    for p in pieces {
        match &p.piece {
            word::WordPiece::DoubleQuotedSequence(inner)
            | word::WordPiece::GettextDoubleQuotedSequence(inner) => collect_unknown_pieces(inner, ctx, out),
            word::WordPiece::TildeExpansion(expr) => {
                let known = match expr {
                    word::TildeExpr::Home => ctx.field("home_dir").is_some(),
                    word::TildeExpr::WorkingDir => ctx.field("live_cwd").is_some(),
                    _ => false,
                };
                if !known { out.push((p.start_index, p.end_index)); }
            }
            word::WordPiece::ParameterExpansion(expr) => {
                let known = matches!(expr,
                        word::ParameterExpr::Parameter { parameter: word::Parameter::Named(name), indirect: false }
                        if name == "HOME" || name == "USERPROFILE")
                    && ctx.field("home_dir").is_some();
                if !known { out.push((p.start_index, p.end_index)); }
            }
            _ => {}
        }
    }
}

/// 进入作用域时的状态快照
struct Snapshot {
    cwd: Cwd,
    stack: Vec<Cwd>,
    /// `Scope::Function` 时的函数名
    function: Option<String>,
}

/// 解析器：实现 `bash_ast::Visitor`，随身携带当前 shell 的状态（当前目录与目录栈，spec §3.6）
struct Parser<'a> {
    ctx: &'a Context<'a>,
    cwd: Cwd,
    stack: Vec<Cwd>,
    /// 同一条命令里定义的、函数体会改目录的函数名
    dir_fns: Vec<String>,
    /// `Visitor::function` 通知到的、尚未进入的函数名
    pending_fn: Option<String>,
    /// 与嵌套的作用域一一对应
    saved: Vec<Snapshot>,
    actions: Vec<Action>,
    error: Option<&'static str>,
}

impl<'a> Parser<'a> {
    fn new(ctx: &'a Context<'a>) -> Self {
        Self {
            ctx,
            cwd: Cwd::initial(ctx),
            stack: Vec::new(),
            dir_fns: Vec::new(),
            pending_fn: None,
            saved: Vec::new(),
            actions: Vec::new(),
            error: None,
        }
    }

    fn finish(self) -> Actions { Actions { actions: self.actions, error: self.error } }

    fn push(&mut self, op: Op, target: Target) { self.actions.push(Action { op, target }); }

    /// 重定向目标 → 动作。求不出路径的目标（`> $X`）是未知；词法失败 → 无法判定
    fn redirect(&mut self, op: Op, word: &str, cwd: &Cwd) {
        match bash_ast::eval_word(word, self.ctx.raw) {
            Ok(v) => self.push(op, v.map(|s| resolve::target(&s, cwd, self.ctx)).unwrap_or(Target::Unknown)),
            Err(()) => self.fail(),
        }
    }

    /// 一条归一化之后的命令：按命令名分派（spec §3.3、§3.4、§3.6）。`Err(())` = 词法失败
    fn command(&mut self, remaining: &[ast::Word], heredocs: &[&str], depth: usize, cwd: &mut Cwd) -> Result<(), ()> {
        // 命令名含动态展开（$CMD / $(…)）：看不进，不产出
        let Some(raw_cmd) = bash_ast::eval_word(&remaining[0].value, self.ctx.raw)? else { return Ok(()); };
        let name = command_name(&raw_cmd);
        let args = &remaining[1..];
        if shell::is_shell(&name) {
            self.shell(args, heredocs, depth);
            return Ok(());
        }
        // PS 宿主（powershell / pwsh）：与 bash -c 展开同构（spec §5）
        if let Some(host) = interp::host_of(&name) {
            self.powershell(host, args, heredocs, depth, cwd);
            return Ok(());
        }
        // 实参按 Bash 语义展开；None = 动态词
        let mut evaluated: Vec<Option<String>> = Vec::with_capacity(args.len());
        for w in args { evaluated.push(Self::eval_operand(w.value.as_str(), self.ctx)?); }
        match name.as_str() {
            "cd" | "pushd" | "popd" => self.change_dir(&name, &evaluated, cwd),
            // 在当前 shell 里执行看不见的代码：里面可能有 cd
            "source" | "." => *cwd = Cwd::Unknown,
            "eval" => self.eval(&evaluated, depth, cwd),
            _ if self.dir_fns.contains(&name) => *cwd = Cwd::Unknown,
            _ => {
                if let Some(extractor) = extract::lookup(&name) {
                    self.actions.extend(extractor(&evaluated, cwd, self.ctx));
                }
            }
        }
        Ok(())
    }

    /// 实参求值，补上 Bash 的一条规则：`NAME=~…` 这种 `=` 之前是合法变量名的词，`=` 之后的 `~` 也会展开。
    /// brush 的词求值不做这一步（Git Bash 实测 `echo of=~/.x` 输出 `of=/c/Users/cd/.x`）。
    fn eval_operand(word: &str, ctx: &Context) -> Result<Option<String>, ()> {
        let v = match bash_ast::eval_word(word, ctx.raw)? { Some(v) => v, None => return Ok(None) };
        let Some(eq) = v.find('=') else { return Ok(Some(v)) };
        let name = &v[..eq];
        let is_name = name.as_bytes().first().is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        let rest = &v[eq + 1..];
        if !(is_name && (rest == "~" || rest.starts_with("~/"))) { return Ok(Some(v)); }
        // 主目录未知 → 这个词就求不出来
        let Some(home) = ctx.field("home_dir") else { return Ok(None) };
        Ok(Some(format!("{name}={home}{}", &rest[1..])))
    }

    /// `cd` / `pushd` / `popd`：更新当前目录与目录栈
    fn change_dir(&mut self, name: &str, args: &[Option<String>], cwd: &mut Cwd) {
        // 选项（-L / -P / -- 等）不是目录；`cd -` 回到上一个目录，跟踪不了
        let (mut dir, mut after_dashdash, mut unknown) = (None::<String>, false, false);
        for a in args {
            match a {
                None => { unknown = true; break; }
                Some(t) if after_dashdash => { dir = Some(t.clone()); break; }
                Some(t) if t == "--" => after_dashdash = true,
                Some(t) if t == "-" => { unknown = true; break; }
                Some(t) if t.starts_with('-') => {}
                // `pushd +N` / `popd +N`（交换/弹出栈顶下标）跟踪不了；`cd +N` 是真实目录名，不动
                Some(t) if matches!(name, "pushd" | "popd")
                    && t.starts_with('+') && t[1..].bytes().all(|b| b.is_ascii_digit()) => { unknown = true; break; }
                Some(t) => { dir = Some(t.clone()); break; }
            }
        }
        let ci = self.ctx.case_insensitive();
        let resolved = if unknown {
            Cwd::Unknown
        } else {
            match (dir.as_deref(), name) {
                (_, "popd") => self.stack.pop().unwrap_or(Cwd::Unknown),
                (Some(p), _) => resolve::normalize(p, cwd.path(), ci).map(Cwd::Known).unwrap_or(Cwd::Unknown),
                // 不带参数的 cd 回到主目录；不带目录参数的 pushd（交换栈顶、`pushd +N`）跟踪不了
                (None, "cd") => self.ctx.field("home_dir")
                    .and_then(|h| resolve::normalize(h, None, ci))
                    .map(Cwd::Known)
                    .unwrap_or(Cwd::Unknown),
                (None, _) => Cwd::Unknown,
            }
        };
        match name {
            "cd" => *cwd = resolved,
            // pushd 把当前目录压栈再切过去；不带目录参数的写法（交换栈顶、`pushd +N`）跟踪不了
            "pushd" => {
                if dir.is_some() { self.stack.push(cwd.clone()); }
                *cwd = resolved;
            }
            _ => *cwd = resolved,
        }
    }

    /// shell：`-c` 的脚本与 heredoc 直喂的正文在子进程里执行，展开后内联
    fn shell(&mut self, args: &[ast::Word], heredocs: &[&str], depth: usize) {
        match shell::locate(args, self.ctx) {
            // 脚本里的未知变量保留原切片再解析（由内层 shell 展开）
            shell::ShellScript::Script(raw) => match bash_ast::eval_word_for_script(&raw, self.ctx.raw) {
                Err(()) => self.fail(),
                Ok(script) => self.nested(&script, depth, false),
            },
            shell::ShellScript::FromStdin => { for doc in heredocs { self.nested(doc, depth, false); } }
            shell::ShellScript::ScriptFile => {}
            shell::ShellScript::Unknown => self.fail(),
        }
    }

    /// PS 宿主：用两 host 分表定位脚本，`ps_parser::run` 解析（子进程，位置用副本）
    fn powershell(&mut self, host: interp::Host, args: &[ast::Word], heredocs: &[&str], depth: usize,
                  cwd: &Cwd) {
        // 选项区扫描用"求值或 None"；None 落在选项区 = 定位不到（scan 里 ok_or）
        let toks: Vec<Option<String>> = args.iter()
            .map(|w| bash_ast::eval_word(&w.value, self.ctx.raw).ok().flatten()).collect();
        let scanned = match interp::scan(host, &toks) { Ok(s) => s, Err(()) => { self.fail(); return; } };
        // 子进程起始位置：pwsh 的 -WorkingDirectory；powershell（5.1）配合 -Command 忽略它（实测）
        let start = match (host, scanned.workdir) {
            (interp::Host::Pwsh, interp::WorkDir::Unknown) => Cwd::Unknown,
            (interp::Host::Pwsh, interp::WorkDir::At(i)) => toks.get(i).and_then(|t| t.as_deref())
                .and_then(|dir| resolve::normalize(dir, cwd.path(), self.ctx.case_insensitive()))
                .map(Cwd::Known).unwrap_or(Cwd::Unknown),
            // 本命令的工作目录：包装命令改了目录（env -C / sudo --chdir）就按它
            _ => cwd.clone(),
        };
        match scanned.kind {
            // `-Command` 后的全部实参空格拼接成脚本；逐词按嵌套脚本模式求值，动态片段换成中性
            // 占位词（PS 子进程没有内层 shell，见 `ps_script_word`）
            interp::Where::Script => {
                let mut script = String::new();
                for w in &args[scanned.at..] {
                    match ps_script_word(&w.value, self.ctx) {
                        Err(()) => { self.fail(); return; }
                        Ok(t) => { if !script.is_empty() { script.push(' '); } script.push_str(&t); }
                    }
                }
                self.ps_child(&script, start, depth);
            }
            // pwsh 的 -CommandWithArgs / -EncodedCommand：载荷必须是静态词（scan 已保证）
            interp::Where::ScriptOne | interp::Where::Encoded => {
                let word = args.get(scanned.at);
                let text = match word.map(|w| bash_ast::eval_word(&w.value, self.ctx.raw)) {
                    Some(Ok(Some(t))) => t,
                    _ => { self.fail(); return; }
                };
                let script = if scanned.kind == interp::Where::Encoded {
                    match interp::decode_encoded(&text) { Some(s) => s, None => { self.fail(); return; } }
                } else {
                    text
                };
                self.ps_child(&script, start, depth);
            }
            // 脚本来自 stdin：heredoc 直喂的正文（与 sh 系同款）；在文件里 / 什么都不执行：不产出
            interp::Where::Stdin => { for doc in heredocs { self.ps_child(doc, start.clone(), depth); } }
            interp::Where::File | interp::Where::None => {}
        }
    }

    /// 子进程里的 PS 脚本：位置用副本，外层 cwd 与目录栈不变；嵌套深度与 bash 侧共用一个计数
    fn ps_child(&mut self, script: &str, start: Cwd, depth: usize) {
        if script.trim().is_empty() { return; }
        if depth >= bash_ast::MAX_RECURSION_DEPTH { self.fail(); return; }
        let out = ps_parser::run(script, self.ctx, start, depth + 1);
        self.actions.extend(out.actions);
        if out.error.is_some() { self.fail(); }
    }

    /// `eval`：在当前 shell 里执行。全部参数静态可求值时，用空格拼接后作为脚本解析，当前目录往下传；
    /// 否则不产出，且当前目录置未知
    fn eval(&mut self, args: &[Option<String>], depth: usize, cwd: &mut Cwd) {
        let mut script = String::new();
        for a in args {
            match a {
                Some(s) => {
                    if !script.is_empty() { script.push(' '); }
                    script.push_str(s);
                }
                None => { *cwd = Cwd::Unknown; return; }
            }
        }
        self.nested(&script, depth, true);
    }

    /// 嵌套脚本：解析并遍历。`in_current_shell` 为真（eval）时当前目录往下传，否则用副本
    fn nested(&mut self, src: &str, depth: usize, in_current_shell: bool) {
        if src.trim().is_empty() { return; }
        if depth >= MAX_RECURSION_DEPTH { self.fail(); return; }
        let prog = match bash_ast::parse_bash(src) { Ok(p) => p, Err(_) => { self.fail(); return; } };
        if in_current_shell {
            bash_ast::walk_program(&prog, depth + 1, self);
        } else {
            let saved = (self.cwd.clone(), self.stack.clone());
            bash_ast::walk_program(&prog, depth + 1, self);
            (self.cwd, self.stack) = saved;
        }
    }
}

impl Visitor for Parser<'_> {
    fn fail(&mut self) {
        if self.error.is_none() { self.error = Some("error"); }
    }

    fn function(&mut self, name: &str) { self.pending_fn = Some(command_name(name)); }

    fn enter(&mut self, _scope: Scope) {
        self.saved.push(Snapshot {
            cwd: self.cwd.clone(),
            stack: self.stack.clone(),
            function: self.pending_fn.take(),
        });
    }

    fn leave(&mut self, scope: Scope) {
        let Some(snap) = self.saved.pop() else { return };
        let changed = self.cwd != snap.cwd || self.stack != snap.stack;
        match scope {
            // 子进程里的 cd 不影响外层：整体恢复
            Scope::Subshell => { self.cwd = snap.cwd; self.stack = snap.stack; }
            // 分支 / 循环可能没执行、也可能执行了任意多次：改过状态就说不准了。目录栈一并作废
            Scope::Branch | Scope::Loop => {
                if changed { self.cwd = Cwd::Unknown; self.stack = Vec::new(); }
            }
            // 定义不执行：状态恢复；函数体会改目录的，记下名字
            Scope::Function => {
                self.cwd = snap.cwd;
                self.stack = snap.stack;
                if changed {
                    if let Some(name) = snap.function { self.dir_fns.push(name); }
                }
            }
        }
    }

    fn simple(&mut self, words: &[ast::Word], writes: &[ast::Word], reads: &[ast::Word],
              heredocs: &[&str], depth: usize) {
        let stripped = normalize::strip_wrapper_words(words, self.ctx, &self.cwd);
        // `env -S` 拆出的串按 env 语义递归解析（子进程）；转义有歧义时无法判定
        for script in &stripped.env_split_scripts {
            self.nested(script, depth, false);
            if stripped.env_ambiguous { self.fail(); }
        }
        if stripped.unavailable || stripped.uncertain { self.fail(); }
        // 本命令的工作目录：包装命令改了目录（env -C / sudo --chdir）就按它，否则就是当前目录
        let outer = stripped.chdir.is_none();
        let mut cwd = stripped.chdir.unwrap_or_else(|| self.cwd.clone());
        // 包装命令在子进程里跑：它的 pushd/popd 动的是自己进程的目录栈，外层的不变
        let own_stack = if outer { Vec::new() } else { std::mem::take(&mut self.stack) };
        // 重定向目标按进入命令时的目录解析：bash 先开 fd 再 exec，包装命令的改目录管不到它
        let redirect_cwd = self.cwd.clone();
        for w in writes { self.redirect(Op::Write, &w.value, &redirect_cwd); }
        for w in reads { self.redirect(Op::Read, &w.value, &redirect_cwd); }
        // 包装命令自身的写入目标选项（`time -o FILE`，P1-5）：同样按进入命令时的目录解析
        for t in stripped.writes { self.push(Op::Write, t); }
        if !stripped.remaining.is_empty() && self.command(stripped.remaining, heredocs, depth, &mut cwd).is_err() {
            self.fail();
        }
        if outer { self.cwd = cwd; } else { self.stack = own_stack; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({
            "live_cwd": "/c/Users/cd/Documents/projects/SwitchLM", "home_dir": "/c/Users/cd",
            "case_insensitive_paths": true,
            "trusted_directories": {"primary": {"resolved": ["/c/Users/cd/Documents/projects/SwitchLM"]},
                                    "additional": []},
        })));
        Context::new(v)
    }
    /// 信任目录（已折叠大小写）
    const P: &str = "/c/users/cd/documents/projects/switchlm";

    fn acts(cmd: &str) -> Vec<Action> { parse_actions(cmd, &ctx()).actions }
    fn errored(cmd: &str) -> Option<&'static str> { parse_actions(cmd, &ctx()).error }
    fn a(op: Op, target: Target) -> Action { Action { op, target } }
    fn w(p: String) -> Action { a(Op::Write, Target::Path(p)) }
    fn d(p: &str) -> Action { a(Op::Delete, Target::Path(p.to_string())) }
    fn r(p: String) -> Action { a(Op::Read, Target::Path(p)) }
    fn u(op: Op) -> Action { a(op, Target::Unknown) }
    fn none() -> Vec<Action> { Vec::new() }

    #[test]
    fn redirect_actions() {
        assert_eq!(acts("echo x > ~/a"), [w("/c/users/cd/a".into())]);
        assert_eq!(acts("echo x >> out.txt 2>> err.log >| c.txt"),
            [w(format!("{P}/out.txt")), w(format!("{P}/err.log")), w(format!("{P}/c.txt"))]);
        assert_eq!(acts(": <> a &> b &>> c"), [w(format!("{P}/a")), w(format!("{P}/b")), w(format!("{P}/c"))]);
        assert_eq!(acts("echo hi >& out.txt 1>& o2"), [w(format!("{P}/out.txt")), w(format!("{P}/o2"))]);
        assert_eq!(acts("cat < in.txt"), [r(format!("{P}/in.txt"))]);
        assert_eq!(acts("sort <& data"), [r(format!("{P}/data"))]);
        // fd 复制与关闭、here-string、进程替换不产出
        for c in ["echo x 2>&1", "echo x 2>&-", "echo x <<< s", "diff <(ls a) >(ls b)"] {
            assert_eq!(acts(c), none(), "{c}");
        }
        // 没有命令词 / 只剩包装命令的写法
        for c in ["> ~/x", "VAR=1 > ~/x", "exec > ~/x"] {
            assert_eq!(acts(c), [w("/c/users/cd/x".into())], "{c}");
        }
        // 复合命令与函数体挂着的重定向
        assert_eq!(acts("for f in a; do echo $f; done > ~/x"), [w("/c/users/cd/x".into())]);
        assert_eq!(acts("{ echo a; } >> ~/x"), [w("/c/users/cd/x".into())]);
        assert_eq!(acts("f() { echo ok; } > ~/x"), [w("/c/users/cd/x".into())]);
        // 重定向目标按外层 cwd：包装命令的改目录（env -C）管不到命令行上的重定向
        assert_eq!(acts("env -C /etc rm -rf y > hosts"),
            [w(format!("{P}/hosts")), d("/etc/y")]);
        // 求不出路径的目标只跳过它自己
        assert_eq!(acts("echo x > $X > ~/a"), [u(Op::Write), w("/c/users/cd/a".into())]);
    }

    #[test]
    fn exec_expansion() {
        assert_eq!(acts("sh -c \"rm -rf /etc\""), [d("/etc")]);
        assert_eq!(acts("bash <<EOF\nrm -rf /etc\nEOF"), [d("/etc")]);
        assert_eq!(acts("sudo bash <<'EOF'\nrm -rf /etc\nEOF"), [d("/etc")]);
        assert_eq!(acts("env -S \"rm -rf /etc\""), [d("/etc")]);
        assert_eq!(acts("eval 'rm -rf /etc'"), [d("/etc")], "字面量 eval 展开（spec §6）");
        assert_eq!(acts("eval rm -rf /etc"), [d("/etc")]);
        assert_eq!(acts("echo $(rm -rf /etc)"), [d("/etc")]);
        // 代码在文件里 / 在变量里 / 是别的语言：不产出
        for c in ["bash deploy.sh", "bash -c \"$CMD\"", "eval \"$CMD\"", "python -c \"import os\"",
                  "cat <<'EOF'\nrm -rf /etc\nEOF", "echo 'rm -rf /etc'"] {
            assert_eq!(acts(c), none(), "{c}");
        }
    }

    #[test]
    fn cwd_tracking_in_straight_line() {
        assert_eq!(acts("cd /etc && rm -rf hosts"), [d("/etc/hosts")]);
        assert_eq!(acts("cd / && rm -rf etc"), [d("/etc")]);
        assert_eq!(acts("env -C / rm -rf etc"), [d("/etc")]);
        assert_eq!(acts("env --chdir=/etc rm -rf hosts"), [d("/etc/hosts")]);
        assert_eq!(acts("sudo --chdir=/ rm -rf etc"), [d("/etc")]);
        assert_eq!(acts("builtin cd /etc && rm -rf hosts"), [d("/etc/hosts")]);
        assert_eq!(acts("cd /etc; cd /usr; rm -rf bin"), [d("/usr/bin")]);
        assert_eq!(acts("cd && rm -rf x"), [d("/c/users/cd/x")], "不带参数的 cd 回主目录");
        assert_eq!(acts("cd sub && mv a b"), [d(&format!("{P}/sub/a")), w(format!("{P}/sub/b"))]);
        assert_eq!(acts("cd ~/.ssh && echo x > authorized_keys"), [w("/c/users/cd/.ssh/authorized_keys".into())]);
        assert_eq!(acts("pushd /etc && rm -rf hosts"), [d("/etc/hosts")]);
        assert_eq!(acts("pushd /etc; popd; rm -rf hosts"), [d(&format!("{P}/hosts"))]);
        assert_eq!(acts("{ cd /etc; } && rm -rf hosts"), [d("/etc/hosts")], "花括号组在当前 shell 里执行");
    }

    #[test]
    fn cwd_unknown_when_untrackable() {
        for c in ["cd $X && rm -rf y", "cd - && rm -rf y", "cd $(pwd) && rm -rf y",
                  "pushd && rm -rf y", "popd && rm -rf y", "pushd +2 && rm -rf y",
                  "popd +2 && rm -rf y"] {
            assert_eq!(acts(c), [u(Op::Delete)], "{c}");
        }
        // 静态的 cd 总能把状态从未知拉回来
        assert_eq!(acts("cd $X; cd /etc; rm -rf hosts"), [d("/etc/hosts")]);
        // 在当前 shell 里执行了看不见的代码
        assert_eq!(acts("source x.sh; rm -rf y"), [u(Op::Delete)]);
        assert_eq!(acts(". ./lib.sh && rm -rf y"), [u(Op::Delete)]);
        assert_eq!(acts("eval \"$X\"; rm -rf y"), [u(Op::Delete)]);
    }

    #[test]
    fn cwd_scopes() {
        // 子进程里的 cd 不影响外层
        assert_eq!(acts("(cd /etc) && rm -rf hosts"), [d(&format!("{P}/hosts"))]);
        assert_eq!(acts("(cd /etc && rm -rf hosts); rm -rf bin"), [d("/etc/hosts"), d(&format!("{P}/bin"))]);
        assert_eq!(acts("cd /etc | cat; rm -rf hosts"), [d(&format!("{P}/hosts"))], "多段管道的每一段都在子 shell 里");
        assert_eq!(acts("cd /etc & rm -rf hosts"), [d(&format!("{P}/hosts"))], "后台命令在子 shell 里");
        assert_eq!(acts("echo $(cd /etc); rm -rf hosts"), [d(&format!("{P}/hosts"))]);
        // 包装命令里的 pushd 动的是子进程自己的目录栈，外层的不变
        assert_eq!(acts("env -C /trusted pushd /etc; popd; rm -rf y"), [u(Op::Delete)]);
        // 分支内往下传；整个 if / case 结束后，只要有分支改过就是未知
        assert_eq!(acts("if true; then cd /etc && rm -rf hosts; fi"), [d("/etc/hosts")]);
        assert_eq!(acts("if true; then cd /etc; fi; rm -rf hosts"), [u(Op::Delete)]);
        assert_eq!(acts("if false; then cd /etc; fi; rm -rf hosts"), [u(Op::Delete)]);
        assert_eq!(acts("if true; then cd /etc; else cd /usr; fi; rm -rf hosts"), [u(Op::Delete)]);
        assert_eq!(acts("case $1 in a) cd /etc && rm -rf hosts ;; esac"), [d("/etc/hosts")]);
        assert_eq!(acts("case $1 in a) cd /etc ;; esac; rm -rf hosts"), [u(Op::Delete)]);
        // 循环体内往下传；循环结束后未知（条件里的 cd 也算）
        assert_eq!(acts("for f in a; do cd /etc && rm -rf hosts; done"), [d("/etc/hosts")]);
        assert_eq!(acts("for f in a; do cd /etc; done; rm -rf hosts"), [u(Op::Delete)]);
        assert_eq!(acts("while false; do cd /etc; done; rm -rf hosts"), [u(Op::Delete)]);
        assert_eq!(acts("while cd /etc; do :; done; rm -rf hosts"), [u(Op::Delete)]);
        // 没改过目录的分支不影响后面的命令
        assert_eq!(acts("if true; then echo a; fi; cd /etc && rm -rf hosts"), [d("/etc/hosts")]);
        // 函数定义不执行；函数体会改目录的，调用它之后是未知
        assert_eq!(acts("f() { cd /etc; }; rm -rf hosts"), [d(&format!("{P}/hosts"))]);
        assert_eq!(acts("f() { cd /etc; }; f; rm -rf hosts"), [u(Op::Delete)]);
        assert_eq!(acts("f() { echo hi; }; f; cd /etc && rm -rf hosts"), [d("/etc/hosts")]);
        // 函数名按命令名归一后匹配（大小写）——注册与查找必须同一把尺子
        assert_eq!(acts("Deploy() { cd /etc; }; Deploy; rm -rf hosts"), [u(Op::Delete)]);
    }

    #[test]
    fn errors_keep_actions() {
        assert_eq!(errored("rm -rf \"/etc"), Some("error"));
        assert_eq!(errored("ls -la"), None);
        // 出错不丢掉已经得到的结果（拦 > 无法判定 由规则层负责）
        let got = parse_actions("rm -rf /etc; sh -c 'rm -rf \"'", &ctx());
        assert_eq!((got.actions, got.error), (vec![d("/etc")], Some("error")));
        assert_eq!(acts("sudo $X rm -rf /etc"), [d("/etc")]);
        assert_eq!(errored("sudo $X rm -rf /etc"), Some("error"));
        assert_eq!(errored("sudo $X apt-get install curl"), Some("error"));
        assert_eq!(errored("env -S \"rm\\_ -rf /etc\""), Some("error"));
        assert_eq!(errored("bash $X -c \"rm -rf /etc\""), Some("error"));
        // 嵌套超深 → 无法判定；并列的替换不累计深度
        assert_eq!(errored("echo $(echo $(echo $(echo $(echo $(echo ok)))))"), Some("error"));
        assert_eq!(errored("echo $(echo ok) $(echo ok) $(echo ok) $(echo ok) $(echo ok)"), None);
    }

    #[test]
    fn nested_depth_limit() {
        // 深度按嵌套层级计（spec §3.4）：4 层 bash -c 仍可判；第 5 层超限 → 无法判定，且那一层不产出动作
        let wrap = |s: &str| format!("bash -c \"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let four = (0..4).fold("rm -rf /etc".to_string(), |acc, _| wrap(&acc));
        assert_eq!((acts(&four), errored(&four)), (vec![d("/etc")], None));
        let five = (0..5).fold("rm -rf /etc".to_string(), |acc, _| wrap(&acc));
        assert_eq!((acts(&five), errored(&five)), (none(), Some("error")));
    }

    #[test]
    fn powershell_expansion() {
        assert_eq!(acts("powershell -Command \"Remove-Item C:\\x\""), [d("/c/x")]);
        assert_eq!(acts("powershell \"Remove-Item -Recurse -Force C:\\\\\""), [d("/c")], "裸串默认 -Command（仅 powershell）");
        assert_eq!(acts("pwsh \"Remove-Item C:\\x\""), none(), "pwsh 的默认参数集是 -File：不产出");
        assert_eq!(acts("powershell.exe -e UgBlAG0AbwB2AGUALQBJAHQAZQBtACAAQwA6AFwAeAA="), [d("/c/x")]);
        assert_eq!(errored("powershell -e V3JpdGUtT3V0cHV0IG9r"), Some("error"), "UTF-8 字节解不出 UTF-16LE 脚本");
        assert_eq!(acts("powershell -File run.ps1"), none());
        // spec §9 行为变化清单：bash 工具里的 PS 写入也进规则 3 的写入看护
        assert_eq!(acts("powershell -Command \"Set-Content C:\\anywhere\\x 1\""), [w("/c/anywhere/x".into())]);
        assert_eq!(errored("powershell $CMD"), Some("error"), "选项区的动态词定位不到");
        // 脚本区动态词换成中性占位词：按字面相对路径处理（当前位置下），与 bash 侧 `sh -c "rm $X"` 同一种近似
        assert_eq!(acts("powershell -Command \"Remove-Item $CMD\""), [d(&format!("{P}/__swlm_dynamic__"))]);
        // `-File -` / `-Command -`：脚本来自 stdin
        assert_eq!(acts("powershell -File - <<'EOF'\nRemove-Item C:\\x\nEOF"), [d("/c/x")]);
        assert_eq!(acts("powershell -v"), none(), "只打印版本");
        assert_eq!(acts("powershell -s -Command \"Remove-Item C:\\x\""), none(), "编辑器协议模式：定位不到 → 不产出");
        assert_eq!(errored("powershell -s -Command \"Remove-Item C:\\x\""), Some("error"));
        assert_eq!(acts("sudo powershell -Command \"Remove-Item C:\\x\""), [d("/c/x")], "包装剥离先行");
        assert_eq!(acts("env -C /c/Windows powershell -Command \"Remove-Item System32\""), [d("/c/windows/system32")],
            "包装命令改了目录：子进程从那里起步");
        // 子进程的 Set-Location 不影响外层
        assert_eq!(acts("powershell -Command 'Set-Location C:\\Windows'; rm -rf x"), [d(&format!("{P}/x"))]);
        // -WorkingDirectory：pwsh 认、powershell（5.1）配合 -Command 忽略
        assert_eq!(acts("pwsh -WorkingDirectory \"C:\\Windows\" -Command \"Remove-Item System32\""), [d("/c/windows/system32")]);
        assert_eq!(acts("powershell -WorkingDirectory \"C:\\Windows\" -Command \"Remove-Item System32\""), [d(&format!("{P}/system32"))]);
        // stdin 直喂（heredoc）里的脚本体
        assert_eq!(acts("powershell -Command - <<'EOF'\nRemove-Item C:\\x\nEOF"), [d("/c/x")]);
    }

    #[test]
    fn powershell_depth_is_shared_with_bash() {
        // 深度按嵌套层级计，bash 入口与 PS 侧子进程共用一个计数：4 层仍可判，第 5 层超限
        let wrap = |s: &str| format!("powershell -Command \"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
        let four = (0..4).fold("Remove-Item C:\\x".to_string(), |acc, _| wrap(&acc));
        assert_eq!((acts(&four), errored(&four)), (vec![d("/c/x")], None));
        let five = (0..5).fold("Remove-Item C:\\x".to_string(), |acc, _| wrap(&acc));
        assert_eq!((acts(&five), errored(&five)), (none(), Some("error")));
    }

    #[test]
    fn registered_commands_end_to_end() {
        assert_eq!(acts("mv a b"), [d(&format!("{P}/a")), w(format!("{P}/b"))]);
        assert_eq!(acts("cp a ~/.d/src"), [r(format!("{P}/a")), w("/c/users/cd/.d/src".into())]);
        assert_eq!(acts("dd if=a of=~/.x"), [r(format!("{P}/a")), w("/c/users/cd/.x".into())],
            "`NAME=~…` 里 `=` 之后的 `~` 会展开");
        assert_eq!(acts("dd if=~/secret of=/tmp/o"), [r("/c/users/cd/secret".into()), w("/tmp/o".into())]);
        // 真实 Bash 不展开这两种（`=` 之前不是合法变量名）：保持字面量，是相对路径
        assert_eq!(acts("cp --target-directory=~/.d a"), [r(format!("{P}/a")), w(format!("{P}/~/.d"))]);
        assert_eq!(acts("rm -rf -- ./target/debug/incremental"), [d(&format!("{P}/target/debug/incremental"))]);
        assert_eq!(acts("rm -rf $D"), [u(Op::Delete)]);
        assert_eq!(acts("rm -rf ~root"), [u(Op::Delete)], "~user 的主目录未知");
        assert_eq!(acts("rm -rf '/etc/my dir'"), [d("/etc/my dir")]);
        assert_eq!(acts("rm -rf /\\e\\tc"), [d("/etc")]);
        // 未登记的命令不产出；纯读命令 v1 不登记
        for c in ["del /s /q dist", "cat ~/.x", "find . -name '*.log' -delete", ""] {
            assert_eq!(acts(c), none(), "{c}");
        }
        // curl / wget：下载落盘的唯一显式目标进入写入看护（P1-4）；URL 是读，不产出
        assert_eq!(acts("curl -o ~/.bashrc http://x"), [w("/c/users/cd/.bashrc".into())]);
        assert_eq!(acts("wget -O ~/a http://x"), [w("/c/users/cd/a".into())]);
        assert_eq!(acts("curl -o out.txt http://x"), [w(format!("{P}/out.txt"))]);
        assert_eq!(acts("curl -so ~/.a http://x"), [w("/c/users/cd/.a".into())], "短选项簇连写");
        // stdout（`-o -` / `-O-`）、远程名落 cwd（`curl -O`）、动态目标：不产出
        for c in ["curl -o - http://x", "curl -O http://x", "wget -O- http://x", "curl -o $X http://x"] {
            assert_eq!(acts(c), none(), "{c}");
        }
        // time 的 -o / --output 是 GNU time 的计时输出文件，进入写入看护（P1-5）。
        // 裸 `time` 是 bash 保留字、不支持 -o（真实 bash 里 `time -o f ls` 报 "-o: command not found"，
        // 不写文件）；`time` 作为词出现（路径调用 / 经包装命令）才是真实写文件的入口
        assert_eq!(acts("/usr/bin/time -o ~/a ls"), [w("/c/users/cd/a".into())]);
        assert_eq!(acts("sudo time -o ~/a ls"), [w("/c/users/cd/a".into())]);
        assert_eq!(acts("env time --output ~/a ls"), [w("/c/users/cd/a".into())]);
        assert_eq!(acts("sudo time --output=/abs/a ls"), [w("/abs/a".into())]);
        assert_eq!(acts("sudo time -oa ls"), [w(format!("{P}/a"))], "短选项簇连写");
        assert_eq!(acts("sudo time -o $X ls"), [u(Op::Write)], "动态值是未知目标");
        assert_eq!(acts("sudo time -o /abs/a rm -rf y"), [w("/abs/a".into()), d(&format!("{P}/y"))]);
        // 裸 `time` 保留字：brush 把它折进 Pipeline 的 timed 标志，`-o` 之后是命令词，没有写入
        assert_eq!(acts("time -o ~/a ls"), none());
        // 没有写目标选项的 time 只是普通包装命令
        assert_eq!(acts("sudo time ls"), none());
    }
}
