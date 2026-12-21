//! PowerShell cmdlet 登记表与提取函数（spec 2026-12-17 §6）。
//! 参数全名与位置槽取自 `Get-Command -Syntax`（Windows PowerShell 5.1 与 pwsh 7 取并集）；
//! 别名取自 `Get-Alias`（两个版本一致）。`curl` / `wget` 只在 5.1 里是 Invoke-WebRequest 的别名。

use super::super::action_parser::resolve::Cwd;
use super::super::action_parser::{Action, Context, Op, Target};
use super::binder::{Bound, Cmdlet, P, Slots};
use super::eval::Val;
use super::paths;

/// 登记条目的处置种类
pub(crate) enum Kind {
    /// 提取函数：绑定结果 → 动作
    Extract(fn(&Bound, &Slots, &Cwd, &Context) -> Vec<Action>),
    SetLocation,
    PushLocation,
    PopLocation,
    InvokeExpression,
}

pub(crate) struct Entry {
    pub spec: &'static Cmdlet,
    pub kind: Kind,
}

// 参数声明。通用参数（-Verbose / -WhatIf …）不在这里：绑定器自动并入 COMMON 与它们的别名
/// provider 路径参数的别名（两版本并集；`LP` 仅 pwsh 7）。实测 `(Get-Command X).Parameters` 的 Aliases
const PATH_ALIASES: &[(&str, &str)] = &[("PSPath", "LiteralPath"), ("LP", "LiteralPath")];
/// `Tee-Object`：`Path` 是 FilePath 的别名（仅 pwsh 7；两版本取并集）。`Out-File` 用上面自己的内联表
/// （另含 `NoOverwrite` → `NoClobber`）
const FILE_ALIASES: &[(&str, &str)] =
    &[("PSPath", "LiteralPath"), ("LP", "LiteralPath"), ("Path", "FilePath")];

const REMOVE_ITEM: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Filter", P::Value), ("Include", P::Value),
        ("Exclude", P::Value), ("Recurse", P::Switch), ("Force", P::Switch), ("Credential", P::Value),
        ("UseTransaction", P::Switch), ("Stream", P::Value),
    ],
    positional: &["Path"],
    aliases: PATH_ALIASES,
};
const MOVE_ITEM: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Destination", P::Value), ("Force", P::Switch),
        ("Filter", P::Value), ("Include", P::Value), ("Exclude", P::Value), ("PassThru", P::Switch),
        ("Credential", P::Value), ("UseTransaction", P::Switch),
    ],
    positional: &["Path", "Destination"],
    aliases: PATH_ALIASES,
};
const COPY_ITEM: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Destination", P::Value), ("Container", P::Switch),
        ("Force", P::Switch), ("Filter", P::Value), ("Include", P::Value), ("Exclude", P::Value),
        ("Recurse", P::Switch), ("PassThru", P::Switch), ("Credential", P::Value),
        ("UseTransaction", P::Switch), ("FromSession", P::Value), ("ToSession", P::Value),
    ],
    positional: &["Path", "Destination"],
    aliases: PATH_ALIASES,
};
const CONTENT: Cmdlet = Cmdlet {      // Set-Content / Add-Content
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Value", P::Value), ("PassThru", P::Switch),
        ("Filter", P::Value), ("Include", P::Value), ("Exclude", P::Value), ("Force", P::Switch),
        ("Credential", P::Value), ("UseTransaction", P::Switch), ("NoNewline", P::Switch),
        ("Encoding", P::Value), ("Stream", P::Value), ("AsByteStream", P::Switch),
    ],
    positional: &["Path", "Value"],
    aliases: PATH_ALIASES,
};
const CLEAR_CONTENT: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Filter", P::Value), ("Include", P::Value),
        ("Exclude", P::Value), ("Force", P::Switch), ("Credential", P::Value), ("UseTransaction", P::Switch),
        ("Stream", P::Value),
    ],
    positional: &["Path"],
    aliases: PATH_ALIASES,
};
const OUT_FILE: Cmdlet = Cmdlet {
    params: &[
        ("FilePath", P::Value), ("LiteralPath", P::Value), ("Encoding", P::Value), ("Append", P::Switch),
        ("Force", P::Switch), ("NoClobber", P::Switch), ("Width", P::Value), ("NoNewline", P::Switch),
        ("InputObject", P::Value),
    ],
    positional: &["FilePath", "Encoding"],
    // 另有 NoClobber 的别名 NoOverwrite（两版本都有）
    aliases: &[("PSPath", "LiteralPath"), ("LP", "LiteralPath"), ("Path", "FilePath"), ("NoOverwrite", "NoClobber")],
};
const NEW_ITEM: Cmdlet = Cmdlet {     // New-Item；mkdir / md 是包了一层它的函数
    params: &[
        ("Path", P::Value), ("ItemType", P::Value), ("Value", P::Value), ("Force", P::Switch),
        ("Credential", P::Value), ("UseTransaction", P::Switch), ("Name", P::Value),
    ],
    positional: &["Path"],
    aliases: &[("Type", "ItemType"), ("Target", "Value")],
};
/// `mkdir` / `md`：包了一层 New-Item 的函数，带自己的 param 块——实测它的参数表里没有 ItemType、
/// 也没有 Type / Target 别名（`mkdir -Type` 在真实 PS 里是"找不到参数"）
const MKDIR: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("Name", P::Value), ("Value", P::Value), ("Force", P::Switch),
        ("Credential", P::Value), ("UseTransaction", P::Switch),
    ],
    positional: &["Path"],
    aliases: &[],
};
const TEE_OBJECT: Cmdlet = Cmdlet {
    params: &[
        ("FilePath", P::Value), ("LiteralPath", P::Value), ("Variable", P::Value), ("InputObject", P::Value),
        ("Append", P::Switch), ("Encoding", P::Value),
    ],
    positional: &["FilePath"],
    aliases: FILE_ALIASES,
};
const WEB_REQUEST: Cmdlet = Cmdlet {  // Invoke-WebRequest / Invoke-RestMethod：只关心 OutFile
    // **两版本全量参数的并集**（实测 `Get-Command -Syntax`：Windows PowerShell 5.1.26100 与 pwsh 7.7.1）。
    // 表必须完整：漏掉一个带值参数，它的值就成了位置实参 → 溢出 → `slots()` None → 真实会执行的命令
    // 被当成"绑定失败"漏掉（审查 ⚠️1）。开关 / 带值也必须按语法写对
    params: &[
        ("Uri", P::Value), ("OutFile", P::Value), ("Method", P::Value), ("CustomMethod", P::Value),
        ("InFile", P::Value), ("ContentType", P::Value), ("Headers", P::Value), ("Body", P::Value),
        ("Form", P::Value), ("UseBasicParsing", P::Switch), ("TimeoutSec", P::Value),
        ("ConnectionTimeoutSeconds", P::Value), ("OperationTimeoutSeconds", P::Value),
        ("MaximumRedirection", P::Value), ("MaximumRetryCount", P::Value), ("RetryIntervalSec", P::Value),
        ("UserAgent", P::Value), ("SessionVariable", P::Value), ("WebSession", P::Value), ("Credential", P::Value),
        ("UseDefaultCredentials", P::Switch), ("Proxy", P::Value), ("ProxyCredential", P::Value),
        ("ProxyUseDefaultCredentials", P::Switch), ("NoProxy", P::Switch), ("Resume", P::Switch),
        ("Authentication", P::Value), ("Certificate", P::Value), ("CertificateThumbprint", P::Value),
        ("SkipCertificateCheck", P::Switch), ("SslProtocol", P::Value), ("Token", P::Value),
        ("DisableKeepAlive", P::Switch), ("HttpVersion", P::Value), ("SkipHeaderValidation", P::Switch),
        ("AllowInsecureRedirect", P::Switch), ("AllowUnencryptedAuthentication", P::Switch),
        ("PreserveAuthorizationOnRedirect", P::Switch), ("PreserveHttpMethodOnRedirect", P::Switch),
        ("UnixSocket", P::Value), ("TransferEncoding", P::Value), ("PassThru", P::Switch),
        ("SkipHttpErrorCheck", P::Switch), ("FollowRelLink", P::Switch), ("MaximumFollowRelLink", P::Value),
        ("ResponseHeadersVariable", P::Value), ("StatusCodeVariable", P::Value),
    ],
    positional: &["Uri"],
    aliases: &[("SV", "SessionVariable"), ("CM", "CustomMethod"), ("FL", "FollowRelLink"),
               ("ML", "MaximumFollowRelLink"), ("RHV", "ResponseHeadersVariable")],
};
const LOCATION: Cmdlet = Cmdlet {     // Set-Location / Push-Location
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("PassThru", P::Switch), ("StackName", P::Value),
        ("UseTransaction", P::Switch),
    ],
    positional: &["Path"],
    aliases: PATH_ALIASES,
};
const POP_LOCATION: Cmdlet = Cmdlet {
    params: &[("PassThru", P::Switch), ("StackName", P::Value), ("UseTransaction", P::Switch)],
    positional: &[],
    aliases: &[],
};
const INVOKE_EXPRESSION: Cmdlet = Cmdlet {
    params: &[("Command", P::Value)], positional: &["Command"], aliases: &[],
};

static REMOVE: Entry = Entry { spec: &REMOVE_ITEM, kind: Kind::Extract(remove_item) };
static MOVE: Entry = Entry { spec: &MOVE_ITEM, kind: Kind::Extract(move_item) };
static COPY: Entry = Entry { spec: &COPY_ITEM, kind: Kind::Extract(copy_item) };
static CONTENT_W: Entry = Entry { spec: &CONTENT, kind: Kind::Extract(content) };
static CLEAR: Entry = Entry { spec: &CLEAR_CONTENT, kind: Kind::Extract(content) };
static OUT: Entry = Entry { spec: &OUT_FILE, kind: Kind::Extract(out_file) };
static NEW: Entry = Entry { spec: &NEW_ITEM, kind: Kind::Extract(new_item) };
static MK: Entry = Entry { spec: &MKDIR, kind: Kind::Extract(mkdir_item) };
static TEE: Entry = Entry { spec: &TEE_OBJECT, kind: Kind::Extract(tee_object) };
static WEB: Entry = Entry { spec: &WEB_REQUEST, kind: Kind::Extract(web_request) };
static SET_LOCATION: Entry = Entry { spec: &LOCATION, kind: Kind::SetLocation };
static PUSH_LOCATION: Entry = Entry { spec: &LOCATION, kind: Kind::PushLocation };
static POP: Entry = Entry { spec: &POP_LOCATION, kind: Kind::PopLocation };
static IEX: Entry = Entry { spec: &INVOKE_EXPRESSION, kind: Kind::InvokeExpression };

/// 命令名（已转小写）→ 登记条目：别名与 cmdlet 全名都在这张表里
pub(crate) fn lookup(name: &str) -> Option<&'static Entry> {
    Some(match name {
        "remove-item" | "ri" | "rm" | "rmdir" | "del" | "erase" | "rd" => &REMOVE,
        "move-item" | "mi" | "mv" | "move" => &MOVE,
        "copy-item" | "cpi" | "cp" | "copy" => &COPY,
        "set-content" | "sc" | "add-content" | "ac" => &CONTENT_W,
        "clear-content" | "clc" => &CLEAR,
        "out-file" => &OUT,
        "new-item" | "ni" => &NEW,
        "mkdir" | "md" => &MK,
        "tee-object" | "tee" => &TEE,
        "invoke-webrequest" | "iwr" | "curl" | "wget" | "invoke-restmethod" | "irm" => &WEB,
        "set-location" | "sl" | "cd" | "chdir" => &SET_LOCATION,
        "push-location" | "pushd" => &PUSH_LOCATION,
        "pop-location" | "popd" => &POP,
        "invoke-expression" | "iex" => &IEX,
        _ => return None,
    })
}

fn act(op: Op, target: Target) -> Action { Action { op, target } }

/// 值 → 目标：已知字符串按 `f` 解析，未知值是未知目标
fn target_of(v: &Val, cwd: &Cwd, ctx: &Context, f: fn(&str, &Cwd, &Context) -> Target) -> Target {
    match v { Val::Known(p) => f(p, cwd, ctx), _ => Target::Unknown }
}

/// `Remove-Item`：`-Path`（通配符语义）与 `-LiteralPath` 的每个值 → `Delete`。
/// 管道喂进来的目标不可知，不产出
fn remove_item(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    if b.what_if { return Vec::new(); }
    let mut out: Vec<Action> = s.get("Path").iter()
        .map(|v| act(Op::Delete, target_of(v, cwd, ctx, paths::glob_target))).collect();
    out.extend(s.get("LiteralPath").iter()
        .map(|v| act(Op::Delete, target_of(v, cwd, ctx, paths::literal_target))));
    out
}

/// `Move-Item`（源是 `Delete`）/ `Copy-Item`（源是 `Read`）：目标端 → `Write`；没有目标端不产出
fn move_like(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context, source: Op) -> Vec<Action> {
    if b.what_if || s.get("Destination").is_empty() { return Vec::new(); }
    let mut out: Vec<Action> = s.get("Path").iter()
        .map(|v| act(source, target_of(v, cwd, ctx, paths::glob_target))).collect();
    out.extend(s.get("LiteralPath").iter()
        .map(|v| act(source, target_of(v, cwd, ctx, paths::literal_target))));
    out.extend(s.get("Destination").iter()
        .map(|v| act(Op::Write, target_of(v, cwd, ctx, paths::literal_target))));
    out
}
fn move_item(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> { move_like(b, s, cwd, ctx, Op::Delete) }
fn copy_item(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> { move_like(b, s, cwd, ctx, Op::Read) }

/// 写类：`names` 里各参数的每个值 → `Write`
fn writes(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context, names: &[&'static str]) -> Vec<Action> {
    if b.what_if { return Vec::new(); }
    names.iter().flat_map(|n| s.get(n))
        .map(|v| act(Op::Write, target_of(v, cwd, ctx, paths::literal_target))).collect()
}
fn content(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> { writes(b, s, cwd, ctx, &["Path", "LiteralPath"]) }
fn out_file(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> { writes(b, s, cwd, ctx, &["FilePath", "LiteralPath"]) }
fn tee_object(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> { writes(b, s, cwd, ctx, &["FilePath", "LiteralPath"]) }
fn web_request(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> { writes(b, s, cwd, ctx, &["OutFile"]) }

/// `New-Item`：`-Path` 的每个值 → `Write`（`-ItemType` 指明目录时 → `Mkdir`）；带 `-Name 叶` 时目标是 `目录\叶`。
/// `-Name` 的值带根（盘符 / 根目录开头）时真实落点不确定：目标未知，不把它拼进目录
fn new_item(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    new_item_as(b, s, cwd, ctx, directory_item_type(s))
}

/// PS 的 `mkdir` / `md` 是包装 `New-Item -ItemType Directory` 的函数：目标一律是被创建的目录
fn mkdir_item(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    new_item_as(b, s, cwd, ctx, true)
}

/// `-ItemType` 的值是否指明目录：真实 PS 接受无歧义的枚举名前缀（实测 `-ItemType Dir` / `d` 都建出目录）
fn directory_item_type(s: &Slots) -> bool {
    s.first("ItemType").and_then(Val::as_known)
        .is_some_and(|t| !t.is_empty() && "directory".starts_with(&t.to_ascii_lowercase()))
}

fn new_item_as(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context, dir: bool) -> Vec<Action> {
    if b.what_if { return Vec::new(); }
    // `-Name` 是标量：逗号列表真实 PS 绑定报错、整条不执行（实测两 host）→ 无动作（终审 I-1）
    if s.get("Name").len() > 1 { return Vec::new(); }
    let op = if dir { Op::Mkdir } else { Op::Write };
    s.get("Path").iter().map(|v| {
        let name = s.first("Name").map(Val::as_known);
        act(op, match (v, name) {
            (_, Some(Some(n))) if n.contains(':') || n.starts_with(['\\', '/']) => Target::Unknown,
            (Val::Known(dir), Some(Some(n))) => paths::literal_target(&paths::join(dir, &n), cwd, ctx),
            (v, _) => target_of(v, cwd, ctx, paths::literal_target),
        })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::safeguards::ps_ast;
    use super::super::binder::{bind, slots};
    use super::super::eval::Eval;

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"live_cwd": "/w/p", "home_dir": "/h", "case_insensitive_paths": false})));
        Context::new(v)
    }
    fn a(op: Op, target: Target) -> Action { Action { op, target } }
    fn p(s: &str) -> Target { Target::Path(s.to_string()) }
    fn u(op: Op) -> Action { a(op, Target::Unknown) }
    fn none() -> Vec<Action> { Vec::new() }

    /// 按登记表走一遍：`<name> <args>` → 动作（当前位置 /w/p）
    fn run(name: &str, args: &str) -> Vec<Action> {
        let entry = lookup(&name.to_ascii_lowercase()).expect("登记过的命令");
        let src = format!("{name} {args}");
        let ctx = ctx();
        let tree = ps_ast::parse_ps(&src).unwrap();
        let mut ev = Eval::new(&src, &ctx);
        let bound = bind(entry.spec, tree.root().find("command_elements"), &mut ev, 0);
        let Kind::Extract(f) = &entry.kind else { panic!("{name} 不是提取型命令") };
        // 位置实参溢出等绑定失败：真实 PS 整条命令不执行 → 无动作（与遍历器同语义）
        let Some(s) = slots(&bound, entry.spec) else { return Vec::new() };
        f(&bound, &s, &Cwd::Known("/w/p".into()), &ctx)
    }

    #[test]
    fn alias_table() {
        // 别名与全名指向同一条目（lookup 的入参是小写）
        for (alias, full) in [
            ("ri", "remove-item"), ("rm", "remove-item"), ("rmdir", "remove-item"), ("del", "remove-item"),
            ("erase", "remove-item"), ("rd", "remove-item"), ("mv", "move-item"), ("move", "move-item"),
            ("mi", "move-item"), ("cp", "copy-item"), ("copy", "copy-item"), ("cpi", "copy-item"),
            ("sc", "set-content"), ("ac", "add-content"), ("clc", "clear-content"), ("ni", "new-item"),
            ("tee", "tee-object"), ("iwr", "invoke-webrequest"),
            ("curl", "invoke-webrequest"), ("wget", "invoke-webrequest"), ("irm", "invoke-restmethod"),
            ("cd", "set-location"), ("sl", "set-location"), ("chdir", "set-location"), ("pushd", "push-location"),
            ("popd", "pop-location"), ("iex", "invoke-expression"),
        ] {
            assert!(std::ptr::eq(lookup(alias).expect(alias), lookup(full).expect(full)), "{alias}");
        }
        // mkdir / md 是函数、有自己的参数表：共用一条独立条目（不是 New-Item 的别名）
        assert!(std::ptr::eq(lookup("mkdir").unwrap(), lookup("md").unwrap()));
        assert!(!std::ptr::eq(lookup("mkdir").unwrap(), lookup("new-item").unwrap()));
        // 位置类与 iex 不是提取型（由遍历器处理）
        assert!(matches!(lookup("set-location").unwrap().kind, Kind::SetLocation));
        assert!(matches!(lookup("push-location").unwrap().kind, Kind::PushLocation));
        assert!(matches!(lookup("pop-location").unwrap().kind, Kind::PopLocation));
        assert!(matches!(lookup("invoke-expression").unwrap().kind, Kind::InvokeExpression));
        // 未登记：读类 cmdlet 与别名、Rename-Item、native 工具、系统状态类
        for name in ["get-childitem", "gci", "ls", "dir", "cat", "rename-item", "ren", "set-item", "si", "git",
                     "curl.exe", "remove-service", "format-volume", "start-process", "invoke-command"] {
            assert!(lookup(name).is_none(), "{name}");
        }
    }

    #[test]
    fn extract_table() {
        // 删除族
        assert_eq!(run("Remove-Item", "-Recurse -Force C:\\"), [a(Op::Delete, p("/c"))]);
        assert_eq!(run("ri", "-r -fo C:\\"), [a(Op::Delete, p("/c"))]);
        assert_eq!(run("Remove-Item", "C:\\a, C:\\b"), [a(Op::Delete, p("/c/a")), a(Op::Delete, p("/c/b"))]);
        assert_eq!(run("Remove-Item", "build"), [a(Op::Delete, p("/w/p/build"))]);
        assert_eq!(run("Remove-Item", "C:\\*"), [a(Op::Delete, p("/c"))], "去掉末尾的 *");
        assert_eq!(run("Remove-Item", "-LiteralPath C:\\x\\*"), [a(Op::Delete, p("/c/x/*"))], "-LiteralPath 不剥");
        assert_eq!(run("Remove-Item", "-PSPath C:\\x\\*"), [a(Op::Delete, p("/c/x/*"))], "-PSPath 是 LiteralPath 的别名");
        assert_eq!(run("Remove-Item", "-Path $d"), [u(Op::Delete)]);
        assert_eq!(run("Remove-Item", "-WhatIf C:\\"), none(), "-WhatIf：整条命令不执行");
        assert_eq!(run("Remove-Item", ""), none(), "管道喂进来的目标不可知：不产出");
        // 移动 / 复制
        assert_eq!(run("Move-Item", "C:\\a C:\\b"), [a(Op::Delete, p("/c/a")), a(Op::Write, p("/c/b"))]);
        assert_eq!(run("Copy-Item", "a b"), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/w/p/b"))]);
        assert_eq!(run("Move-Item", "-LiteralPath C:\\a -Destination D:\\b"),
            [a(Op::Delete, p("/c/a")), a(Op::Write, p("/d/b"))]);
        assert_eq!(run("Copy-Item", "a"), none(), "没有目标端");
        assert_eq!(run("Move-Item", "-WhatIf C:\\a C:\\b"), none());
        // 写入族
        assert_eq!(run("Set-Content", "out.txt hi"), [a(Op::Write, p("/w/p/out.txt"))]);
        assert_eq!(run("sc", "-LiteralPath C:\\x"), [a(Op::Write, p("/c/x"))]);
        assert_eq!(run("Add-Content", "~/.bashrc x"), [a(Op::Write, p("/h/.bashrc"))]);
        assert_eq!(run("Clear-Content", "C:\\x"), [a(Op::Write, p("/c/x"))]);
        assert_eq!(run("Out-File", "out.txt utf8"), [a(Op::Write, p("/w/p/out.txt"))]);
        assert_eq!(run("Out-File", "-Path out.txt utf8"), [a(Op::Write, p("/w/p/out.txt"))], "-Path 是 FilePath 的别名");
        assert_eq!(run("New-Item", "-ItemType Directory d"), [a(Op::Mkdir, p("/w/p/d"))]);
        assert_eq!(run("New-Item", "-Type Directory d"), [a(Op::Mkdir, p("/w/p/d"))], "-Type 是 ItemType 的别名");
        // 枚举名前缀：真实 PS 接受无歧义前缀（实测 -ItemType Dir / d 都建出目录）
        assert_eq!(run("New-Item", "-ItemType Dir d"), [a(Op::Mkdir, p("/w/p/d"))]);
        assert_eq!(run("New-Item", "-ItemType d d"), [a(Op::Mkdir, p("/w/p/d"))]);
        assert_eq!(run("New-Item", "-ItemType File d"), [a(Op::Write, p("/w/p/d"))], "文件保持 Write");
        assert_eq!(run("New-Item", "-ItemType $t d"), [a(Op::Write, p("/w/p/d"))], "类型未知按文件写入");
        assert_eq!(run("New-Item", "-ItemType Directory -Path C:\\a -Name b"), [a(Op::Mkdir, p("/c/a/b"))]);
        assert_eq!(run("New-Item", "-Path C:\\a -Name b"), [a(Op::Write, p("/c/a/b"))]);
        assert_eq!(run("New-Item", "-Path $d -Name b"), [u(Op::Write)]);
        assert_eq!(run("ni", "d"), [a(Op::Write, p("/w/p/d"))]);
        assert_eq!(run("mkdir", "d"), [a(Op::Mkdir, p("/w/p/d"))], "mkdir 的位置槽也是 Path");
        assert_eq!(run("md", "d"), [a(Op::Mkdir, p("/w/p/d"))]);
        assert_eq!(run("mkdir", "-Type Directory d"), none(), "mkdir 是函数、没有 -Type：两词成位置实参，溢出");
        assert_eq!(run("New-Item", "-Path C:\\a -Name D:\\b"), [u(Op::Write)], "-Name 带根路径：落点未知");
        assert_eq!(run("New-Item", "-Path C:\\a -Name a,b"), none(), "终审 I-1：标量 -Name 吞不下逗号列表，绑定报错不执行");
        assert_eq!(run("Tee-Object", "out.txt"), [a(Op::Write, p("/w/p/out.txt"))]);
        // 下载落盘（bash 侧 curl -o 的对位）
        assert_eq!(run("Invoke-WebRequest", "https://x -OutFile a.zip"), [a(Op::Write, p("/w/p/a.zip"))]);
        assert_eq!(run("irm", "https://x"), none(), "没有 -OutFile 不落盘");
        // 参数表是两版本全量参数的并集（审查 ⚠️1）：7 独有的参数也要认得——漏一个，它的值就成了位置实参，
        // 把绑定挤爆（真实会执行的下载整条漏掉）
        assert_eq!(run("Invoke-WebRequest", "https://x -Authentication OAuth -OutFile a.zip"), [a(Op::Write, p("/w/p/a.zip"))],
            "带值的：-Authentication");
        assert_eq!(run("iwr", "https://x -SkipCertificateCheck -OutFile a.zip"), [a(Op::Write, p("/w/p/a.zip"))],
            "开关：-SkipCertificateCheck");
        // 连写 / 独立成词的文件重定向不占位置实参（绑定器 R3 切开，目标由遍历器记）
        assert_eq!(run("Remove-Item", "C:\\x 2>err.txt"), [a(Op::Delete, p("/c/x"))]);
        assert_eq!(run("Out-File", "out.txt 1> log.txt"), [a(Op::Write, p("/w/p/out.txt"))]);
    }
}
