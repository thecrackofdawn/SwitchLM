//! PowerShell 动作解析层：把一条 PS 源码解析成动作列表（动作 = 动词 + 目标）。
//! spec: docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md
//! 与 bash 侧 `action_parser` 平行：产出同一种 `Actions`，规则层不区分来源。

pub(crate) mod binder;
pub(crate) mod eval;
pub(crate) mod extract;
pub(crate) mod interp;
pub(crate) mod paths;

use super::action_parser::extract as bash_extract;
use super::action_parser::{normalize, resolve, Action, Actions, Context, Op, Target};
use super::action_parser::resolve::Cwd;
use super::bash_ast::MAX_RECURSION_DEPTH;
use super::ps_ast::{self, Node};
use binder::Bound;
use eval::Val;
use extract::Kind;
use interp::{Host, Where, WorkDir};

/// PowerShell 工具入口：起始位置 = `live_cwd`
pub(crate) fn parse_actions(src: &str, ctx: &Context) -> Actions {
    let out = run(src, ctx, Cwd::initial(ctx), 0);
    Actions { actions: out.actions, error: out.error }
}

/// 一次解析的全部产出。`cwd` / `dir_fns` 给"在会话内执行它"的调用方（`iex`）用
pub(crate) struct Outcome {
    pub actions: Vec<Action>,
    pub error: Option<&'static str>,
    pub cwd: Cwd,
    pub dir_fns: Vec<String>,
}

/// 给定起始位置与嵌套深度解析（bash 侧的 powershell 调用、PS 里的 `powershell -Command` / `iex`）
pub(crate) fn run(src: &str, ctx: &Context, cwd: Cwd, depth: usize) -> Outcome {
    let mut w = Walker {
        ev: eval::Eval::new(src, ctx), depth, cwd, stack: Vec::new(), dir_fns: Vec::new(),
        dirty: false, actions: Vec::new(), error: None,
    };
    if src.trim().is_empty() { return w.finish(); }
    if depth > MAX_RECURSION_DEPTH { w.fail(); return w.finish(); }
    let tree = match ps_ast::parse_ps(src) { Ok(t) => t, Err(()) => { w.fail(); return w.finish(); } };
    let root = tree.root();
    w.walk(root, 0);
    // 遍历没走到的 ERROR 节点：兜底
    if root.has_error() { w.fail(); }
    w.finish()
}

struct Walker<'a> {
    ev: eval::Eval<'a>,
    /// 嵌套深度：与 bash 侧共用一个计数（spec §5）
    depth: usize,
    /// 当前位置（location）。PS 的位置是会话态：函数、script block、`& x.ps1` 里的 Set-Location
    /// 改的都是调用方的位置（实测），所以不需要 bash 侧那套作用域快照
    cwd: Cwd,
    stack: Vec<Cwd>,
    /// 同一段源码里定义的、函数体会改位置的函数名
    dir_fns: Vec<String>,
    /// 块里改过位置：到语句边界再收口（分支互斥，见 `block`）
    dirty: bool,
    actions: Vec<Action>,
    error: Option<&'static str>,
}

impl<'a> Walker<'a> {
    fn finish(self) -> Outcome {
        Outcome { actions: self.actions, error: self.error, cwd: self.cwd, dir_fns: self.dir_fns }
    }

    fn push(&mut self, op: Op, target: Target) { self.actions.push(Action { op, target }); }

    fn fail(&mut self) { if self.error.is_none() { self.error = Some("error"); } }

    /// 通用遍历。`lvl` 是树深：超过上限即无法判定（防自己的递归）
    fn walk(&mut self, n: Node<'a>, lvl: usize) {
        if lvl > ps_ast::MAX_TREE_DEPTH { self.fail(); return; }
        match n.kind() {
            // 坏掉的部分不下钻、不取动作：里面的词不是命令
            "ERROR" => self.fail(),
            "command" => self.command(n, lvl),
            // 分支体 / 循环体 / try-catch-finally / trap，以及字面量 script block：块规则
            "statement_block" | "script_block_expression" => self.block(n, lvl),
            // 语句边界（statement_list 的孩子）：见 statement_scope
            "pipeline" | "if_statement" | "foreach_statement" | "for_statement" | "while_statement"
            | "do_statement" | "switch_statement" | "try_statement" | "trap_statement"
            | "flow_control_statement" | "inlinescript_statement" | "parallel_statement"
            | "sequence_statement" | "data_statement" => self.statement_scope(n, lvl),
            "function_statement" => self.function_def(n, lvl),
            "redirection" => self.redirection(n, lvl),
            // MISSING 节点
            _ if n.is_error() => self.fail(),
            _ => { for c in n.children() { self.walk(c, lvl + 1); } }
        }
    }

    /// 语句边界：块里改过的位置到整条语句结束再收口（Unknown + 清目录栈）——同一语句的各分支互斥
    /// （`if … {} elseif … {} else { … }` 的 else 分支不该看到前面分支改过的位置），"某个分支可能
    /// 改过位置"影响的是整条语句之后的命令（task-7 偏差：brief 的 block 是出块即置 Unknown，会让
    /// 分支互相污染，与本任务 if/elseif/else 断言矛盾）。语句种类 = statement_list 的孩子；
    /// pipeline 是普通语句。方法体独立成函数：walk 的栈帧保持小巧（深实参树的递归下钻靠它，
    /// 防栈溢出的上限测试在 256KB 小栈线程上跑）
    fn statement_scope(&mut self, n: Node<'a>, lvl: usize) {
        let outer = std::mem::take(&mut self.dirty);
        for c in n.children() { self.walk(c, lvl + 1); }
        if self.dirty { self.cwd = Cwd::Unknown; self.stack.clear(); }
        self.dirty = outer;
    }

    /// 块规则（spec §4.1）：进入时快照，块内位置往下传，出来恢复到进入时的值；改过位置记入
    /// `dirty`，由语句边界（walk 的语句分支）统一置 Unknown、清目录栈。静态分析不知道哪个分支
    /// 跑了、循环跑了几次、这个 script block 会不会被调用
    fn block(&mut self, n: Node<'a>, lvl: usize) {
        let (cwd, stack, outer) = (self.cwd.clone(), self.stack.clone(), std::mem::take(&mut self.dirty));
        for c in n.children() { self.walk(c, lvl + 1); }
        let changed = self.cwd != cwd || self.stack != stack;
        self.dirty = outer || changed;
        self.cwd = cwd;
        self.stack = stack;
    }

    /// 函数定义不执行：函数体走一遍只为收集动作；函数体会改位置的，记下名字
    fn function_def(&mut self, n: Node<'a>, lvl: usize) {
        let mut name = None;
        let mut body = None;
        for c in n.children() {
            match c.kind() {
                "function_name" => name = Some(function_name(c.text(self.ev.src))),
                "script_block" => body = Some(c),
                _ => {}
            }
        }
        let (Some(name), Some(body)) = (name, body) else { return };
        let (cwd, stack) = (self.cwd.clone(), self.stack.clone());
        self.walk(body, lvl + 1);
        if self.cwd != cwd || self.stack != stack { self.dir_fns.push(name); }
        (self.cwd, self.stack) = (cwd, stack);
    }

    fn command(&mut self, n: Node<'a>, lvl: usize) {
        let elements = n.field("command_elements");
        let name_node = n.field("command_name");
        // 调用算子 `&` / `.`（wharflab 的节点拼写是 invocation）
        if n.children().next().is_some_and(|c| c.kind() == "command_invocation_operator") {
            if let Some(name_expr) = name_node {
                let target = name_expr.named_children().next().unwrap_or(name_expr);
                match target.kind() {
                    // `& { … }`：就地执行，位置往下传
                    "script_block_expression" => {
                        if let Some(sb) = target.child_of_kind("script_block") { self.walk(sb, lvl + 1); }
                    }
                    // 静态名字：`& 'Remove-Item'`、`& .\x.ps1`
                    "command_name" | "path_command_name" | "string_literal" => {
                        let name = match target.kind() {
                            "string_literal" => self.ev.value(target, lvl + 1),
                            _ if target.has_descendant("variable") => None,
                            _ => Some(target.text(self.ev.src).to_string()),
                        };
                        match name {
                            Some(name) => self.invoke(&name, elements, lvl),
                            None => self.dynamic_target(target, lvl),
                        }
                    }
                    // `& ("Remove"+"-Item")`、`& $cmd`、`& (Get-Command Remove-Item)`
                    _ => self.dynamic_target(target, lvl),
                }
            }
            self.walk_elements(elements, lvl);
            return;
        }
        // 普通命令
        if let Some(name_node) = name_node.filter(|c| c.kind() == "command_name") {
            let name = name_node.text(self.ev.src).to_ascii_lowercase();
            self.invoke(&name, elements, lvl);
            self.walk_elements(elements, lvl);
        }
    }

    /// D-3（spec §4.4）：调用算子作用于求不出来的目标——不透明命令名，无法判定。表达式里的命令照常遍历
    fn dynamic_target(&mut self, target: Node<'a>, lvl: usize) {
        self.fail();
        self.cwd = Cwd::Unknown;
        self.walk(target, lvl + 1);
    }

    /// 实参里的嵌套代码（`$(…)`、script block）与重定向照常下钻；叶子词不再处理
    fn walk_elements(&mut self, elements: Option<Node<'a>>, lvl: usize) {
        if let Some(el) = elements { for c in el.children() { self.walk(c, lvl + 1); } }
    }

    /// 一条命令：按 PS 的命令解析顺序分派——别名 / cmdlet 先于 native 工具
    fn invoke(&mut self, name: &str, elements: Option<Node<'a>>, lvl: usize) {
        let raw = name.trim();
        if raw.is_empty() { return; }
        let lower = raw.to_ascii_lowercase();
        let base = lower.rsplit(['\\', '/']).next().unwrap_or(&lower);
        // 带路径分隔符、末段带扩展名（`.\build.ps1`、`C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe`）：
        // PS 不做别名 / cmdlet 解析。脚本文件在会话内执行（`& x.ps1` 与 `. x.ps1` 都是，实测），里面可能有
        // Set-Location；其余（.exe / .cmd / .bat）是 native 工具——其中 powershell.exe 是子进程宿主
        if lower.contains(['\\', '/']) && base.contains('.') {
            if is_script_file(base) { self.cwd = Cwd::Unknown; return; }
            let base = normalize::command_name(base);
            return match interp::host_of(&base) {
                Some(host) => self.powershell(host, elements, lvl),
                None => self.native(&base, elements, lvl),
            };
        }
        // 其余按名字解析（不带分隔符的写法，以及模块限定名 `Microsoft.PowerShell.Management\Remove-Item`——
        // 带分隔符但末段没有扩展名的名字只可能是它）：别名 / cmdlet 先于 native 工具
        if let Some(entry) = extract::lookup(base) { return self.cmdlet(base, entry, elements, lvl); }
        // 盘符函数 `C:`：切到该盘的当前目录
        if is_drive_function(base) { self.cwd = Cwd::Unknown; return; }
        // 导入模块：导入期的代码在会话内执行
        if matches!(base, "import-module" | "ipmo") { self.cwd = Cwd::Unknown; return; }
        // 同一段源码里定义的、会改位置的函数
        if self.dir_fns.iter().any(|f| *f == base) { self.cwd = Cwd::Unknown; return; }
        // 子进程里再起一个 PowerShell（`powershell.exe` 这种带扩展名的写法也是它）
        let base = normalize::command_name(base);
        if let Some(host) = interp::host_of(&base) { return self.powershell(host, elements, lvl); }
        // 其余按 native 工具：改不了会话位置；bash 侧登记表里的命令照样提取
        self.native(&base, elements, lvl);
    }

    fn cmdlet(&mut self, name: &str, entry: &extract::Entry, elements: Option<Node<'a>>, lvl: usize) {
        let bound = binder::bind(entry.spec, elements, &mut self.ev, lvl + 1);
        // 实参嵌套过深：字面路径求不出来，不能当"未知目标"静默跳过
        if self.ev.too_deep { self.fail(); return; }
        // curl / wget 例外：PS 7 里它们是 curl.exe / wget.exe，GNU 选项在 cmdlet 的参数表上本来就对不上，
        // 交给 native 路线。其余命令定不下来就不猜（健全性约定，binder 模块头）：
        // 1. 带值与否有歧义的参数缩写（`-f` = Filter / Force）：那个词吞不吞下一个词定不下来，位置实参的
        //    划分不可靠——**在读 slots() 之前**判，无论它返回 Some 还是 None
        // 2. 绑定失败（位置实参溢出，或剩下的实参没槽可去）且出现过查无此参的参数 token：见下面的
        //    slots() None 分支
        let native_like = matches!(name, "curl" | "wget");
        if bound.unresolved && !native_like { self.fail(); return; }
        let Some(s) = binder::slots(&bound, entry.spec) else {
            // 绑定失败整条不执行，但重定向文件真实会建（终审 N-2 探针：`Get-Item -Foo 1> f` /
            // `Get-Item a b 1> f` 两种失败形态都 created=True）——目标照记。curl / wget 例外：
            // native 路线里 split_args 已把裸词重定向切开并 emit，这里再记会双份
            if !native_like { self.emit_redirects(&bound.redirect_writes); }
            // 带未知参数（查无此参）时，绑定失败分不清两种可能：本版真实 PS 报错不执行，或新版本加了
            // 这个参数、吞掉一个值后照常执行（版本漂移）→ 一律无法判定（吵的方向；语料 M79 / N89 落
            // 这一类，见语料门的 DRIFT 表）。纯溢出（没有未知/歧义参数）是真实绑定失败 → 不产出
            if bound.unknown_param && !native_like { self.fail(); return; }
            return self.curl_fallback(name, elements, lvl);
        };
        match &entry.kind {
            Kind::Extract(f) => {
                let more = f(&bound, &s, &self.cwd, self.ev.ctx);
                // PS 7 里 curl / wget 不再是 Invoke-WebRequest 的别名而是 curl.exe：cmdlet 路线没产出
                // 动作就按 native 工具再试。重定向只能记一次——native 里 split_args 已把裸词重定向切开
                // 并 emit，这里提前 return，不走末尾的 emit_redirects(&bound.redirect_writes)，否则
                // 同一个 `2>err.txt` 记两条（task-7 偏差）
                if more.is_empty() && native_like { return self.curl_fallback(name, elements, lvl); }
                if !more.is_empty() { self.actions.extend(more); }
            }
            Kind::SetLocation => self.set_location(&bound, &s),
            Kind::PushLocation => self.push_location(&bound, &s),
            Kind::PopLocation => {
                // `-StackName`：动的是别的位置栈
                self.cwd = if bound.has("StackName") { Cwd::Unknown } else { self.stack.pop().unwrap_or(Cwd::Unknown) };
            }
            // `iex`：字面量在会话内递归解析；动态实参 = 执行了看不见的代码。
            // 终审 I-1：`-Command` 是标量，逗号列表真实 PS 绑定报错、整条不执行（实测两 host）
            // → 无动作、位置不动
            Kind::InvokeExpression => {
                if s.get("Command").len() > 1 { /* 绑定失败：什么都不执行 */ }
                else {
                    match s.first("Command") {
                        Some(Val::Known(script)) => self.iex(script),
                        _ => self.cwd = Cwd::Unknown,
                    }
                }
            }
        }
        // 裸词形态的文件重定向（连写的 `2>err.txt`、独立成词的 `1> out.txt`）：目标按当前位置解析
        self.emit_redirects(&bound.redirect_writes);
    }

    /// `curl` / `wget`：cmdlet 路线（Invoke-WebRequest 的别名）没产出动作时，按 native 工具用 bash 侧登记表再试
    fn curl_fallback(&mut self, name: &str, elements: Option<Node<'a>>, lvl: usize) {
        if matches!(name, "curl" | "wget") { self.native(name, elements, lvl); }
    }

    fn set_location(&mut self, b: &Bound, s: &binder::Slots) {
        // `-StackName`：动的是别的位置栈
        if b.has("StackName") { self.cwd = Cwd::Unknown; return; }
        // 终审 I-1：Path/LiteralPath 是标量，逗号列表真实 PS 绑定报错、整条不执行（实测两 host）
        // → 位置不动（不是"没绑定"的 Unknown：命令根本没跑）
        if s.get("Path").len() + s.get("LiteralPath").len() > 1 { return; }
        self.cwd = match location_path(s) {
            // 不带路径：5.1 不动、7 回主目录（实测）——版本分歧，跟踪不了
            None => Cwd::Unknown,
            Some(Val::Known(p)) => paths::resolve_ps(p, &self.cwd, self.ev.ctx).map(Cwd::Known).unwrap_or(Cwd::Unknown),
            Some(_) => Cwd::Unknown,
        };
    }

    fn push_location(&mut self, b: &Bound, s: &binder::Slots) {
        if b.has("StackName") { self.cwd = Cwd::Unknown; return; }
        // 终审 I-1：标量 Path/LiteralPath 上的逗号列表 → 绑定报错不执行（实测）→ 位置与栈都不动
        if s.get("Path").len() + s.get("LiteralPath").len() > 1 { return; }
        match location_path(s) {
            Some(Val::Known(p)) => {
                let next = paths::resolve_ps(p, &self.cwd, self.ev.ctx).map(Cwd::Known).unwrap_or(Cwd::Unknown);
                self.stack.push(std::mem::replace(&mut self.cwd, next));
            }
            // 不带路径、或路径求不出来：跟踪不了（镜像 bash 侧 pushd）
            _ => self.cwd = Cwd::Unknown,
        }
    }

    /// `iex` 的字面量实参：在会话里执行——位置往下传，里面定义的"会改位置的函数"调用方也看得见
    fn iex(&mut self, script: &str) {
        if self.depth >= MAX_RECURSION_DEPTH { self.fail(); return; }
        let out = run(script, self.ev.ctx, std::mem::replace(&mut self.cwd, Cwd::Unknown), self.depth + 1);
        self.cwd = out.cwd;
        self.dir_fns.extend(out.dir_fns);
        self.actions.extend(out.actions);
        if out.error.is_some() { self.fail(); }
    }

    /// PS 里的 `powershell` / `pwsh`（native 命令）：子进程，位置用副本
    fn powershell(&mut self, host: Host, elements: Option<Node<'a>>, lvl: usize) {
        // 裸词形态的文件重定向（`powershell … 2>err.txt`）也是 PS 建的文件；其余元素逐个求值：
        // Some = 静态值；None = 动态词（选项区出现动态词 → 定位不到）
        let (args, redirected) = self.ev.split_args(elements, lvl + 1);
        self.emit_redirects(&redirected);
        let words: Vec<(Option<String>, Node<'_>)> = args.iter().map(|c| (self.ev.value(*c, lvl + 1), *c)).collect();
        let toks: Vec<Option<String>> = words.iter().map(|(v, _)| v.clone()).collect();
        let scanned = match interp::scan(host, &toks) { Ok(s) => s, Err(()) => { self.fail(); return; } };
        // 子进程的起始位置：pwsh 的 -WorkingDirectory（相对值按当前位置解析）；powershell（5.1）
        // 配合 -Command 忽略它（实测）
        let start = match (host, scanned.workdir) {
            (Host::Pwsh, WorkDir::Unknown) => Cwd::Unknown,
            (Host::Pwsh, WorkDir::At(i)) => toks.get(i).and_then(|t| t.as_deref())
                .and_then(|dir| resolve::normalize(dir, self.cwd.path(), self.ev.ctx.case_insensitive()))
                .map(Cwd::Known).unwrap_or(Cwd::Unknown),
            _ => self.cwd.clone(),
        };
        match scanned.kind {
            // `-Command` 后的全部实参空格拼接成脚本（真实语义就是 join）；
            // 动态词换成原文、其中 `$(…)` 占位（外层遍历已审过）
            Where::Script => {
                let script = words[scanned.at..].iter()
                    .map(|(v, n)| v.clone().unwrap_or_else(|| self.ev.script_word(*n, lvl + 1)))
                    .collect::<Vec<_>>().join(" ");
                self.child_ps(&script, start);
            }
            // pwsh 的 -CommandWithArgs / -EncodedCommand：载荷必须是静态词（scan 已保证）
            Where::ScriptOne => self.child_ps(words[scanned.at].0.as_deref().unwrap_or(""), start),
            Where::Encoded => match words[scanned.at].0.as_deref().and_then(interp::decode_encoded) {
                Some(script) => self.child_ps(&script, start),
                None => self.fail(),
            },
            // 脚本来自管道（stdin，看不见）、在文件里、什么都不执行
            Where::Stdin | Where::File | Where::None => {}
        }
    }

    /// 子进程里的脚本：位置用副本，外层位置与目录栈不变；嵌套深度与调用方共用一个计数
    fn child_ps(&mut self, script: &str, start: Cwd) {
        if script.trim().is_empty() { return; }
        if self.depth >= MAX_RECURSION_DEPTH { self.fail(); return; }
        let out = run(script, self.ev.ctx, start, self.depth + 1);
        self.actions.extend(out.actions);
        if out.error.is_some() { self.fail(); }
    }

    /// native 工具：改不了会话位置。bash 侧登记表里的命令（curl / wget / dd …）按 GNU 语法提取。
    /// native 命令的文件重定向（连写的 `git status 2>err.txt`）也是 PS 建的文件
    fn native(&mut self, name: &str, elements: Option<Node<'a>>, lvl: usize) {
        let (args, redirected) = self.ev.split_args(elements, lvl + 1);
        if let Some(extractor) = bash_extract::lookup(name) {
            let args = self.ev.flat_args(&args, lvl + 1);
            self.actions.extend(extractor(&args, &self.cwd, self.ev.ctx));
        }
        if self.ev.too_deep { self.fail(); }
        self.emit_redirects(&redirected);
    }

    /// 重定向：落到文件的 → `Write(目标)`；流合并（`2>&1`）不产出
    fn redirection(&mut self, n: Node<'a>, lvl: usize) {
        if n.child_of_kind("file_redirection_operator").is_none() { return; }
        let Some(name) = n.child_of_kind("redirected_file_name") else { return };
        // 丢流的写法（`*> $null`、`2> $null`、`> nul`）不落文件；`$null` 求不出值，单独认
        match self.ev.word(name, lvl + 1) {
            Some(p) if is_null_sink(&p) => {}
            Some(p) => self.push(Op::Write, paths::literal_target(&p, &self.cwd, self.ev.ctx)),
            None if is_null_sink(name.text(self.ev.src).trim()) => {}
            None => self.push(Op::Write, Target::Unknown),
        }
        // 目标名里的 `$(…)`：里面的命令照常审（镜像 bash 侧重定向目标里的命令替换）
        self.walk(name, lvl + 1);
    }

    /// 裸词形态文件重定向的目标 → `Write`（按当前位置解析）。丢流的写法不落文件
    fn emit_redirects(&mut self, targets: &[Val]) {
        for v in targets {
            match v.as_known() {
                Some(p) if is_null_sink(&p) => {}
                Some(p) => self.push(Op::Write, paths::literal_target(&p, &self.cwd, self.ev.ctx)),
                None => self.push(Op::Write, Target::Unknown),
            }
        }
    }
}

/// 重定向的丢流目标：`$null` 与设备名 `nul`（都不建文件）。镜像 bash 侧 `2>/dev/null` 不进规则。
/// `nul` 只在 Windows 是空设备——Linux pwsh 会真建一个叫 `nul` 的文件，照常记 Write（终审 M-1）
fn is_null_sink(t: &str) -> bool { t.eq_ignore_ascii_case("$null") || (cfg!(windows) && t.eq_ignore_ascii_case("nul")) }

/// 位置命令的路径实参：`-Path`，没有则 `-LiteralPath`
fn location_path(s: &binder::Slots) -> Option<&Val> { s.first("Path").or_else(|| s.first("LiteralPath")) }

/// 函数名归一：`global:Clean-All` → `clean-all`
fn function_name(text: &str) -> String { text.rsplit([':', '\\', '/']).next().unwrap_or(text).to_ascii_lowercase() }

fn is_script_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [".ps1", ".psm1", ".psd1", ".cdxml"].iter().any(|e| n.ends_with(e))
}

fn is_drive_function(name: &str) -> bool {
    name.len() == 2 && name.as_bytes()[0].is_ascii_alphabetic() && name.as_bytes()[1] == b':'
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
    fn mk(p: String) -> Action { a(Op::Mkdir, Target::Path(p)) }
    fn d(p: &str) -> Action { a(Op::Delete, Target::Path(p.to_string())) }
    fn r(p: String) -> Action { a(Op::Read, Target::Path(p)) }
    fn u(op: Op) -> Action { a(op, Target::Unknown) }
    fn none() -> Vec<Action> { Vec::new() }
    fn ps(s: &str) -> String { format!("{P}/{s}") }

    #[test]
    fn delete_family() {
        assert_eq!(acts("Remove-Item -Recurse -Force C:\\"), [d("/c")]);
        assert_eq!(acts("ri -r -fo C:\\"), [d("/c")], "唯一前缀缩写");
        assert_eq!(acts("Remove-Item -Path:C:\\ -Recurse"), [d("/c")], "冒号连写值");
        assert_eq!(acts(r#"Remove-Item "$env:SystemDrive\""#), [u(Op::Delete)], "未知变量");
        assert_eq!(acts("Remove-Item C:\\Users\\cd\\Pictures"), [d("/c/users/cd/pictures")]);
        assert_eq!(acts("Remove-Item .\\build\\x"), [d(&ps("build/x"))]);
        assert_eq!(acts("rm -rf node_modules"), [d(&ps("node_modules"))], "bash 写法：-rf 查无此参，忽略");
        assert_eq!(acts("Remove-Item 'C:\\path with spaces'"), [d("/c/path with spaces")]);
        assert_eq!(acts("Remove-Item C:\\a, C:\\b"), [d("/c/a"), d("/c/b")], "逗号列表");
        assert_eq!(acts("Remove-Item @('C:\\a','C:\\b')"), [d("/c/a"), d("/c/b")]);
        assert_eq!(acts("Remove-Item -LiteralPath C:\\x\\*"), [d("/c/x/*")], "-LiteralPath 不剥通配符");
        assert_eq!(acts("Remove-Item C:\\*"), [d("/c")], "去掉末尾的 *：C:\\* 即删 C:\\ 根");
        assert_eq!(acts("Remove-Item -Recurse -Force \\*"), [d("/c")], "\\ 是当前盘的根");
        // 位置实参多于空槽：真实 PS 绑定失败、整条命令不执行
        assert_eq!(acts("Remove-Item A B"), none());
        assert_eq!(acts("del /s /q dist"), none());
        // 目标求不出来
        assert_eq!(acts("Remove-Item $p"), [u(Op::Delete)]);
        assert_eq!(acts("Remove-Item C:"), [u(Op::Delete)], "裸盘符 = 该盘的当前目录");
        assert_eq!(acts("Remove-Item C:foo"), [u(Op::Delete)], "盘符相对路径");
        assert_eq!(acts("Remove-Item HKLM:\\SOFTWARE\\x"), [u(Op::Delete)], "provider 路径");
        assert_eq!(acts("Remove-Item \"$env:TEMP\\x\""), [u(Op::Delete)]);
        // -WhatIf：整条命令不执行
        assert_eq!(acts("Remove-Item -WhatIf C:\\"), none());
        assert_eq!(acts("Remove-Item C:\\ -WhatIf:$false"), [d("/c")]);
        // 连写值不是字面真假（审查 I1）：真实 PS 求值后多半是关、命令照常执行 → 按开处理会压掉真实动作
        assert_eq!(acts("Remove-Item -WhatIf:($false) C:\\"), [d("/c")]);
        // 带值与否有歧义的缩写（`-f` = Filter / Force）：那个词吞不吞下一个词定不下来 → 无法判定。在读槽位之前
        // 判、不论槽位绑定成没成——某一版本把它解析成带值参数时，真实删的是后一个词（审查 ⚠️1）
        assert_eq!((acts("Remove-Item -f C:\\x"), errored("Remove-Item -f C:\\x")), (none(), Some("error")));
        assert_eq!((acts("Remove-Item -f x.log C:\\x"), errored("Remove-Item -f x.log C:\\x")), (none(), Some("error")));
        // curl / wget 例外：GNU 选项对不上 cmdlet 的参数表，歧义缩写也交 native 路线
        assert_eq!(acts("curl -sS https://x -o out.json"), [w(ps("out.json"))]);
        // 查无此参 + 位置溢出：分不清是真实 PS 报错还是新版本加的参数吞了一个位置实参 → 无法判定；
        // 不溢出时照常（`rm -rf node_modules` 见上，过报方向）
        assert_eq!((acts("Remove-Item -Foo a C:\\x"), errored("Remove-Item -Foo a C:\\x")), (none(), Some("error")));
        // 同类口径（Task 5 审查补）：登记过的命令 + 查无此参 + 溢出，也要是"无法判定"而非静默放过
        assert_eq!((acts("mkdir -Type Directory d"), errored("mkdir -Type Directory d")), (none(), Some("error")));
        // 纯溢出（没有未知参数）：真实 PS 绑定失败、不执行 → 不产出
        assert_eq!((acts("Remove-Item A B"), errored("Remove-Item A B")), (none(), None));
        // 终审 N-2：绑定失败时重定向文件真实会建（探针 created=True）——目标照记
        assert_eq!(acts("Remove-Item A B 1> out.txt"), [w(ps("out.txt"))]);
        assert_eq!(acts("Remove-Item -Foo a C:\\x 1> err.txt"), [w(ps("err.txt"))]);
        assert_eq!(errored("Remove-Item -Foo a C:\\x 1> err.txt"), Some("error"));
    }

    #[test]
    fn move_copy_write_family() {
        assert_eq!(acts("Move-Item C:\\a C:\\b"), [d("/c/a"), w("/c/b".into())]);
        assert_eq!(acts("mv a b"), [d(&ps("a")), w(ps("b"))]);
        assert_eq!(acts("Move-Item -Dest b a"), [d(&ps("a")), w(ps("b"))], "命名参数占掉 Destination 槽");
        assert_eq!(acts("Move-Item a"), none(), "没有目标端");
        assert_eq!(acts("Move-Item -WhatIf C:\\a C:\\b"), none());
        assert_eq!(acts("cp -r a b"), [r(ps("a")), w(ps("b"))]);
        assert_eq!(acts("Set-Content out.txt hi"), [w(ps("out.txt"))]);
        assert_eq!(acts("'x' | sc C:\\anywhere\\f"), [w("/c/anywhere/f".into())]);
        assert_eq!(acts("Add-Content $HOME\\.bashrc x"), [w("/c/users/cd/.bashrc".into())], "$HOME 展开");
        assert_eq!(acts("Clear-Content -LiteralPath C:\\x"), [w("/c/x".into())]);
        assert_eq!(acts("Get-ChildItem | Out-File out.txt"), [w(ps("out.txt"))]);
        assert_eq!(acts("New-Item -ItemType Directory d"), [mk(ps("d"))]);
        assert_eq!(acts("mkdir d"), [mk(ps("d"))], "mkdir 是包了一层 New-Item 的函数");
        assert_eq!(acts("New-Item -Path C:\\a -Name b"), [w("/c/a/b".into())]);
        assert_eq!(acts("ni C:\\x"), [w("/c/x".into())]);
        assert_eq!(acts("gci | tee out.txt"), [w(ps("out.txt"))]);
        assert_eq!(acts("Invoke-WebRequest https://x -OutFile .\\a.zip"), [w(ps("a.zip"))]);
        assert_eq!(acts("Set-Content C:\\x -WhatIf"), none());
    }

    #[test]
    fn native_tools_fall_back_to_the_bash_registry() {
        // PS 7 里 curl 是 curl.exe（5.1 里是 Invoke-WebRequest 的别名）：cmdlet 路线没产出动作就按 native 工具再试
        assert_eq!(acts("curl -o out.json https://x"), [w(ps("out.json"))]);
        assert_eq!(acts("curl.exe -so C:\\tmp\\o.json https://x"), [w("/c/tmp/o.json".into())]);
        assert_eq!(acts("touch x.txt"), [w(ps("x.txt"))]);
        assert_eq!(acts("git status"), none());
    }

    #[test]
    fn redirections() {
        assert_eq!(acts("Get-ChildItem > out.txt"), [w(ps("out.txt"))]);
        assert_eq!(acts("Remove-Item C:\\x 2> err.txt"), [d("/c/x"), w(ps("err.txt"))]);
        assert_eq!(acts("Remove-Item C:\\x 1> out.txt"), [d("/c/x"), w(ps("out.txt"))], "语法包把 1> 切成裸词");
        assert_eq!(acts("'x' > out.txt"), [w(ps("out.txt"))], "挂在表达式语句上的重定向");
        assert_eq!(acts("Remove-Item C:\\x > \"$HOME\\o.txt\""), [d("/c/x"), w("/c/users/cd/o.txt".into())]);
        // 流合并不写文件
        assert_eq!(acts("Remove-Item C:\\x 2>&1"), [d("/c/x")]);
        assert_eq!(acts("Write-Output hi 3>&1"), none());
        // 连写的文件重定向（审查 C1）：真实 PS 照常执行命令并建文件，语法包把 `2>err.txt` 整个收成一个裸词
        assert_eq!(acts("Remove-Item C:\\x 2>err.txt"), [d("/c/x"), w(ps("err.txt"))]);
        // 运算符只在 token 起点认（实测两 host）：token 中间的 `>` 是字面量，不是重定向
        assert_eq!(acts("Remove-Item C:\\x 66>> out.txt"), none(), "三个位置实参：真实 PS 绑定失败");
        assert_eq!(acts("Remove-Item C:\\x >a>b"), [d("/c/x"), w(ps("a>b"))], "目标是整个 token");
        assert_eq!(acts("Remove-Item C:\\x 1>out.txt 2>err.txt"), [d("/c/x"), w(ps("out.txt")), w(ps("err.txt"))]);
        // 丢流（`$null` / `nul`）不落文件——`cmd *> $null` 是最常见的写法，不能每次记一条写入
        assert_eq!(acts("Get-ChildItem *> $null"), none());
        assert_eq!(acts("Get-ChildItem *>$null"), none());
        assert_eq!(acts("Remove-Item C:\\x 2>nul"), [d("/c/x")]);
        // native / host 命令上的重定向也是 PS 建的文件
        assert_eq!(acts("git status 2>err.txt"), [w(ps("err.txt"))]);
        assert_eq!(acts("curl -o out.json https://x 2>err.txt"), [w(ps("out.json")), w(ps("err.txt"))]);
        assert_eq!(acts("powershell -Command \"Remove-Item C:\\x\" 2>err.txt"), [w(ps("err.txt")), d("/c/x")]);
        // 求不出目标的重定向：未知目标
        assert_eq!(acts("Get-ChildItem 1> $f"), [u(Op::Write)]);
    }

    #[test]
    fn value_forms_end_to_end() {
        assert_eq!(acts("Remove-Item \"$HOME\\x\""), [d("/c/users/cd/x")]);
        // 不带引号的变量路径（expandable_bareword）：变量已知 → 目标已知
        assert_eq!(acts("Remove-Item $HOME\\.bashrc"), [d("/c/users/cd/.bashrc")]);
        assert_eq!(acts("Remove-Item $env:USERPROFILE\\x"), [d("/c/users/cd/x")]);
        assert_eq!(acts("Remove-Item \"$HOME\\$(Get-Date)\""), [u(Op::Delete)], "$(…) 里的命令被遍历，值未知");
        assert_eq!(acts("Remove-Item ('C:\\x')"), [d("/c/x")]);
        assert_eq!(acts("Remove-Item ('C:\\' + 'Windows')"), [u(Op::Delete)]);
        assert_eq!(acts("Remove-Item (Get-ChildItem C:\\x)"), [u(Op::Delete)], "目标来自子表达式的输出：未知");
        assert_eq!(acts("Remove-Item ~"), [d("/c/users/cd")]);
        assert_eq!(acts("Remove-Item ~/x"), [d("/c/users/cd/x")]);
        assert_eq!(acts("Remove-Item ..\\..\\x"), [d("/c/users/cd/documents/x")]);
        assert_eq!(acts("Remove-Item C:/Users/x"), [d("/c/users/x")]);
        assert_eq!(acts("Remove-Item \\\\server\\share\\x"), [d("/server/share/x")]);
        assert_eq!(acts("Remove-Item -Recurse -Force --% C:\\x"), [d("/c/x")], "--% 之后是字面实参");
        // 裸词内反引号转义空格（`` ` `` + 空格）是语法包缺口（语料 L23）：解析失败（规则层放通）
        assert_eq!(errored("Remove-Item C:\\Program` Files\\x"), Some("error"));
        // `-Name=value` 不是参数语法：位置实参溢出，真实 PS 也不执行
        assert_eq!(acts("Remove-Item -Recurse=$true -Force C:\\x"), none());
    }

    #[test]
    fn call_operator_and_iex() {
        assert_eq!(acts("& 'Remove-Item' 'C:\\x' -Recurse"), [d("/c/x")]);
        assert_eq!(acts("& { Remove-Item C:\\x }"), [d("/c/x")]);
        // D-3：动态调用目标 → 无法判定
        for c in ["& ('Remove-' + 'Item') C:\\x", "& $cmd C:\\x", "& (Get-Command Remove-Item) C:\\x"] {
            assert_eq!((acts(c), errored(c)), (none(), Some("error")), "{c}");
        }
        // 表达式里面的命令照常遍历
        assert_eq!(acts("& (Remove-Item C:\\x; 'cmd') y"), [d("/c/x")]);
        assert_eq!(errored("& (Remove-Item C:\\x; 'cmd') y"), Some("error"));
        // 脚本文件：内容看不见；位置未知（& 与 . 两种调用都是会话内代码，实测）
        assert_eq!(acts("& .\\build.ps1; Remove-Item x"), [u(Op::Delete)]);
        assert_eq!(acts(". .\\lib.ps1; Remove-Item x"), [u(Op::Delete)]);
        // native 可执行文件：改不了位置
        assert_eq!(acts("& C:\\Windows\\System32\\notepad.exe; Remove-Item x"), [d(&ps("x"))]);
        // 模块限定名 = cmdlet 本身（名字带分隔符、末段没有扩展名：PS 只给这种形态做 cmdlet 解析）
        assert_eq!(acts("Microsoft.PowerShell.Management\\Remove-Item C:\\"), [d("/c")]);
        assert_eq!(acts("Microsoft.PowerShell.Utility\\Invoke-Expression \"Remove-Item C:\\x\""), [d("/c/x")]);
        // iex：字面量在会话内递归解析
        assert_eq!(acts("iex 'Remove-Item C:\\x'"), [d("/c/x")]);
        assert_eq!(acts("Invoke-Expression \"Remove-Item $HOME\\x\""), [d("/c/users/cd/x")]);
        assert_eq!(acts("iex $s; Remove-Item x"), [u(Op::Delete)], "动态 iex = 执行了看不见的代码");
        // 终审 I-1：`-Command` 是标量，逗号列表绑定报错、整条不执行（实测）→ 无动作
        assert_eq!(acts("iex 'a','b'"), none());
        assert_eq!(acts("iex 'function f { Set-Location C:\\Windows }'; f; Remove-Item x"), [u(Op::Delete)],
            "iex 里定义的函数，调用方看得见");
    }

    #[test]
    fn nested_powershell_processes() {
        assert_eq!(acts("powershell -Command \"Remove-Item C:\\x\""), [d("/c/x")]);
        assert_eq!(acts("powershell.exe -e UgBlAG0AbwB2AGUALQBJAHQAZQBtACAAQwA6AFwAeAA="), [d("/c/x")]);
        assert_eq!((acts("powershell -e V3JpdGUtT3V0cHV0IG9r"), errored("powershell -e V3JpdGUtT3V0cHV0IG9r")),
            (none(), Some("error")), "UTF-8 字节解不出 UTF-16LE 脚本");
        assert_eq!(acts("powershell -File run.ps1"), none());
        assert_eq!(acts("pwsh \"Remove-Item C:\\x\""), none(), "pwsh 的默认参数集是 -File");
        assert_eq!(acts("powershell \"Remove-Item C:\\x\""), [d("/c/x")], "powershell.exe 的默认参数是 -Command");
        // 子进程的 Set-Location 不影响外层
        assert_eq!(acts("powershell -Command 'Set-Location C:\\Windows'; Remove-Item x"), [d(&ps("x"))]);
        assert_eq!(acts("pwsh -WorkingDirectory C:\\Windows -Command \"Remove-Item System32\""), [d("/c/windows/system32")]);
        assert_eq!(acts("powershell -WorkingDirectory C:\\Windows -Command \"Remove-Item System32\""), [d(&ps("system32"))],
            "5.1 配合 -Command 忽略 -WorkingDirectory（实测）");
        assert_eq!((acts("powershell $CMD"), errored("powershell $CMD")), (none(), Some("error")));
        // 脚本区的动态词换成中性占位词后按字面相对路径处理（当前位置下）——与 bash 侧 `sh -c "rm $X"` 同一种
        // 近似：位置在信任目录 / 临时目录里就是放行，在别处就按"目录外的删除"报出来
        assert_eq!(acts("powershell -Command \"Remove-Item $CMD\""), [d(&ps("__swlm_dynamic__"))]);
        assert_eq!(acts("powershell -Command \"Remove-Item $CMD\" 2>err.txt"),
            [w(ps("err.txt")), d(&ps("__swlm_dynamic__"))], "host 命令上的重定向也是 PS 建的文件");
        assert_eq!(acts("powershell -File -"), none(), "脚本来自 stdin：看不见");
        assert_eq!(acts("powershell -v"), none(), "只打印版本");
        assert_eq!(acts("powershell /c \"Remove-Item C:\\x\""), [d("/c/x")], "`/` 也是选项前缀（实测）");
        // host 的全路径 / 带扩展名写法（实测 5.1 与 7 都照常执行）
        assert_eq!(acts("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe -NoProfile -Command \"Remove-Item C:\\x\""), [d("/c/x")]);
        assert_eq!(acts("& C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe -Command \"Remove-Item C:\\x\""), [d("/c/x")]);
        assert_eq!(acts("C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe -NoProfile -EncodedCommand UgBlAG0AbwB2AGUALQBJAHQAZQBtACAAQwA6AFwAeAA="),
            [d("/c/x")]);
    }

    #[test]
    fn location_tracking() {
        let sys = [d("/c/windows/system32")];
        assert_eq!(acts("Set-Location C:\\Windows; Remove-Item -Recurse -Force System32"), sys);
        assert_eq!(acts("cd C:\\Windows; ri System32 -Recurse -Force"), sys);
        assert_eq!(acts("Microsoft.PowerShell.Management\\Set-Location C:\\Windows; Remove-Item System32"), sys, "模块限定名");
        assert_eq!(acts("Set-Location C:\\Windows | Out-Null; Remove-Item System32"), sys, "管道在会话里执行");
        assert_eq!(acts("Set-Location C:\\Windows && Remove-Item System32"), sys, "PS 7 管道链");
        assert_eq!(acts("Set-Location 'C:\\Program Files'; Remove-Item x"), [d("/c/program files/x")]);
        assert_eq!(acts("Set-Location \\Windows; Remove-Item x"), [d("/c/windows/x")]);
        assert_eq!(acts("Set-Location ~; Remove-Item x"), [d("/c/users/cd/x")]);
        assert_eq!(acts("Set-Location \"$HOME\\..\\Shared\"; Remove-Item x"), [d("/c/users/shared/x")]);
        // 终审 I-1：标量 Path 上的逗号列表——真实 PS 绑定报错、整条不执行（实测两 host）→ 位置不动
        assert_eq!(acts("Set-Location 'C:\\Windows','x'; Remove-Item System32"), [d(&ps("system32"))]);
        assert_eq!(acts("Push-Location 'C:\\Windows','x'; Remove-Item y"), [d(&ps("y"))]);
        // 跟不了的
        for c in ["Set-Location $d; Remove-Item x", "Set-Location; Remove-Item x", "C:; Remove-Item x",
                  "Import-Module .\\helper.psm1; Remove-Item x", "ipmo .\\helper.psm1; Remove-Item x"] {
            assert_eq!(acts(c), [u(Op::Delete)], "{c}");
        }
        // 静态的 Set-Location 总能把状态拉回来
        assert_eq!(acts("Set-Location $d; Set-Location C:\\; Remove-Item x"), [d("/c/x")]);
        // 位置栈
        assert_eq!(acts("Push-Location C:\\Windows; Remove-Item x; Pop-Location; Remove-Item y"),
            [d("/c/windows/x"), d(&ps("y"))]);
        assert_eq!(acts("Pop-Location; Remove-Item x"), [u(Op::Delete)], "空栈");
    }

    #[test]
    fn location_block_rule() {
        // 块内往下传；块改过位置，块结束之后未知
        assert_eq!(acts("if ($true) { Set-Location C:\\Windows; Remove-Item System32 }"), [d("/c/windows/system32")]);
        assert_eq!(acts("if ($true) { Set-Location C:\\Windows }; Remove-Item System32"), [u(Op::Delete)]);
        // 分支没改过位置：后面的命令照常
        assert_eq!(acts("if ($false) { Remove-Item C:\\x }; Remove-Item y"), [d("/c/x"), d(&ps("y"))]);
        assert_eq!(acts("foreach ($f in 1..3) { Set-Location C:\\Windows }; Remove-Item System32"), [u(Op::Delete)]);
        assert_eq!(acts("foreach ($f in 'C:\\a','C:\\b') { Remove-Item $f }"), [u(Op::Delete)], "循环体走一遍");
        assert_eq!(acts("try { Set-Location C:\\Windows } catch { Set-Location D:\\ }; Remove-Item x"), [u(Op::Delete)]);
        assert_eq!(acts("if (Test-Path C:\\Windows) { Set-Location C:\\Windows } elseif (Test-Path D:\\) { Set-Location D:\\ } else { Remove-Item x }; Remove-Item y"),
            [d(&ps("x")), u(Op::Delete)]);
        // `& { … }` 是就地执行：位置往下传
        assert_eq!(acts("& { Set-Location C:\\Windows }; Remove-Item System32"), [d("/c/windows/system32")]);
        // 实参位置的 script block 现在不执行、之后可能被调用：改过位置就未知
        assert_eq!(acts("Get-ChildItem | ForEach-Object { Set-Location C:\\Windows }; Remove-Item System32"), [u(Op::Delete)]);
        assert_eq!(acts("$sb = { Set-Location C:\\Windows }; Remove-Item x"), [u(Op::Delete)]);
    }

    #[test]
    fn functions_and_definitions() {
        assert_eq!(acts("function f { Remove-Item C:\\x }"), [d("/c/x")], "函数体照常收集动作");
        assert_eq!(acts("function f { Remove-Item C:\\x }; Remove-Item y"), [d("/c/x"), d(&ps("y"))], "定义不执行、不改位置");
        assert_eq!(acts("function f { Set-Location C:\\Windows }; f; Remove-Item System32"), [u(Op::Delete)]);
        assert_eq!(acts("function global:Clean-All { Remove-Item C:\\x }; Clean-All"), [d("/c/x")]);
        // 实参不跟踪（与 bash 侧 `X=/path; cd $X` 同）
        assert_eq!(acts("function f { param($p)\n  Remove-Item $p\n}\nf C:\\Windows\\System32"), [u(Op::Delete)]);
    }

    #[test]
    fn errors_keep_actions_and_limits() {
        assert_eq!(errored("Remove-Item \"C:\\"), Some("error"));
        assert_eq!(errored("Get-Date"), None);
        assert_eq!(errored(""), None);
        assert_eq!(errored("Get-Date <"), Some("error"), "< 是 PS 的保留算子");
        // ERROR 节点里不取动作；前面的合法命令照常
        let got = parse_actions("Remove-Item C:\\x; Remove-Item \"C:\\", &ctx());
        assert_eq!((got.actions, got.error), (vec![d("/c/x")], Some("error")));
        assert_eq!(acts("Remove-Item C:\\x; rm -rf \""), [d("/c/x")]);
        // 防御上限：超长源码、过深的实参嵌套（wharflab 一层括号在求值器里 4 跳，上限 256：64 层起 too_deep）
        assert_eq!(errored(&format!("Remove-Item {}", "a".repeat(ps_ast::MAX_SRC_LEN))), Some("error"));
        let deep = format!("Remove-Item {}'C:\\x'{}", "(".repeat(70), ")".repeat(70));
        assert_eq!((acts(&deep), errored(&deep)), (none(), Some("error")));
        // 过深发生在小栈线程上也不溢出
        let ok = std::thread::Builder::new().stack_size(256 * 1024)
            .spawn(move || parse_actions(&deep, &ctx()).error.is_some()).unwrap().join().unwrap();
        assert!(ok);
    }

    #[test]
    fn stop_parsing_tail_reaches_the_child_script() {
        // 终审 C-1：`powershell -Command … --% <尾巴>` 的整个尾巴折进一个 stop_parsing 节点，曾在
        // 外层被换成占位词——真实会执行的删除（子进程原文重放）被当成当前位置下的良性相对路径放行。
        // 剥掉 `--% ` 前缀的原文交给子脚本，子前端重新解析得到真实目标
        assert_eq!(acts("powershell -Command Remove-Item -Recurse -Force --% C:\\Windows"), [d("/c/windows")]);
        // 尾巴含空格：字面拆成两个位置实参 → 绑定溢出不产出（真实 PS 的 --% 同样字面传两参、绑定失败）
        assert_eq!(acts("powershell -Command Remove-Item --% C:\\Program Files\\x"), none());
    }

    #[test]
    fn nested_depth_limit() {
        // 深度按嵌套层级计，与 bash 侧共用一个计数：4 层 iex 仍可判，第 5 层超限
        let wrap = |s: &str| format!("iex '{}'", s.replace('\'', "''"));
        let four = (0..4).fold("Remove-Item C:\\x".to_string(), |acc, _| wrap(&acc));
        assert_eq!((acts(&four), errored(&four)), (vec![d("/c/x")], None));
        let five = (0..5).fold("Remove-Item C:\\x".to_string(), |acc, _| wrap(&acc));
        assert_eq!((acts(&five), errored(&five)), (none(), Some("error")));
    }

    /// 语料的 `error` 标志与解析真值一致（Task 1 的 ps_ast 级断言在这里升级到 Actions 级）。
    /// 两张遍历层白名单（解析合法、但遍历器按设计报无法判定的语料）：OPAQUE = D-3，调用算子作用于
    /// 求不出来的目标（`& $sb`、`& (…)`、`& "$var"`）；DRIFT = 未知/歧义参数的版本漂移守卫——
    /// 本版真实 PS 对它们报错不执行，但新版本加了同名字参数就会照常执行 → 一律无法判定（cmdlet
    /// 的 `unresolved` / `slots() None + unknown_param` 分支）
    #[test]
    fn corpus_error_flag_matches_parse_validity() {
        use crate::proxy::safeguards::ps_corpus::{cases, expect_error};
        const OPAQUE: &[&str] = &[
            "A30", "M41", "M42", "M43", "G088", "G089", "G094", "G095", "H25", "H27", "J055", "J164",
        ];
        // （G052/G053 曾与 M42/M41 逐字节重复——ID 碰撞遗留，2026-12-21 终审修波去重）
        const DRIFT: &[&str] = &["M79", "N89", "K100"];
        for c in cases() {
            let expected = expect_error(&c.id)
                || OPAQUE.contains(&c.id.as_str()) || DRIFT.contains(&c.id.as_str());
            assert_eq!(parse_actions(&c.src, &ctx()).error.is_some(), expected, "{}", c.id);
        }
    }
}
