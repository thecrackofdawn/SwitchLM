//! 编辑工具前端：CC 内置的文件编辑工具（`Write` / `Edit` / `NotebookEdit`）的路径字段 → 一个 `Write` 动作。
//! 产出与 bash / PS 前端同一种 `Actions`，规则层不区分来源。
//! spec: docs/superpowers/specs/2026-12-24-safeguards-edit-tools-design.md §3

use serde_json::Value;

use super::action_parser::resolve::{self, Cwd};
use super::action_parser::{Action, Actions, Context, Op, Target};

/// 工具的路径字段（CC 的必填入参；`NotebookEdit` 的三种 `edit_mode` 改写的都是这一个文件）
fn path_field(tool: &str) -> Option<&'static str> {
    match tool {
        "Write" | "Edit" => Some("file_path"),
        "NotebookEdit" => Some("notebook_path"),
        _ => None,
    }
}

/// 归一化路径的盘符：`/c/…`、`/c` → `c`；其余（`/home/…`、UNC `//host/…`、根 `/`）→ None
fn drive_of(cwd: &str) -> Option<&str> {
    let first = cwd.strip_prefix('/')?.split('/').next()?;
    (first.len() == 1 && first.as_bytes()[0].is_ascii_alphabetic()).then_some(first)
}

/// 一次编辑工具调用 → 动作列表（至多一个 `Write`）。纯函数：零 IO，不读文件内容。
/// 路径字段缺失 / 空串 / 非字符串 → 没有动作（目标求不出来，不硬猜）。
///
/// 求值抄 CC 文件工具的真实落点（spec §3.1 实测），路径不是 shell 词，不走 bash 侧的词求值：
/// - `~` 本身与前导 `~/` → 主目录（`~\x`、`~zz/x`、`%X%\x`、`$X/x` 都是字面量）；
/// - `platform` 为 `windows` 时：反斜杠也是分隔符，不带盘符的根路径（`\x`、`/x`）挂在当前盘的盘符根下；
/// - 其余原样交给 `resolve::target`。
pub(crate) fn parse_actions(tool: &str, input: &Value, ctx: &Context) -> Actions {
    let mut out = Actions::default();
    let Some(field) = path_field(tool) else { return out };
    let Some(raw) = input.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()) else { return out };
    let ci = ctx.case_insensitive();
    let cwd = Cwd::initial(ctx);
    // 按"必须是绝对路径"归一：归一不了（home_dir 是相对路径、盘符求不出来）→ 目标未知，不拼 live_cwd
    let absolute = |p: String| resolve::normalize(&p, None, ci).map(Target::Path).unwrap_or(Target::Unknown);
    let target = if raw == "~" || raw.starts_with("~/") {
        // `~/` 之后的反斜杠与裸路径同规则（M-10/M-11 实测）：Windows 上是分隔符
        let rest = if ctx.field("platform") == Some("windows") { raw[1..].replace('\\', "/") } else { raw[1..].to_string() };
        ctx.field("home_dir").map(|home| absolute(format!("{}{}", home, rest))).unwrap_or(Target::Unknown)
    } else if ctx.field("platform") == Some("windows") && resolve::win_to_bash(raw).is_none() {
        // 不处理的话 `..\..\x`、`\Users\…\x` 都会被算成项目内
        let p = raw.replace('\\', "/");
        if p.starts_with('/') {
            cwd.path().and_then(drive_of).map(|d| absolute(format!("/{d}{p}"))).unwrap_or(Target::Unknown)
        } else {
            resolve::target(&p, &cwd, ctx)
        }
    } else {
        resolve::target(raw, &cwd, ctx)
    };
    out.actions.push(Action { op: Op::Write, target });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PROJ: &str = "/c/Users/cd/Documents/projects/SwitchLM";
    const P: &str = "/c/users/cd/documents/projects/switchlm";

    /// 上下文对象泄漏成 `'static`（与 `rules.rs` 的 `ctx()` 同款写法）
    fn ctx(v: serde_json::Value) -> Context<'static> { Context::new(Box::leak(Box::new(v))) }
    /// 标准测试语境（cwd 深 5 层、路径不分大小写）叠上给定字段
    fn with(extra: serde_json::Value) -> Context<'static> {
        let mut v = json!({ "case_insensitive_paths": true, "live_cwd": PROJ, "home_dir": "/c/Users/cd" });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        ctx(v)
    }
    /// 标准测试语境 + Windows
    fn win() -> Context<'static> { with(json!({ "platform": "windows" })) }
    /// POSIX 语境：大小写敏感，路径里没有盘符
    fn posix(platform: &str) -> Context<'static> {
        ctx(json!({ "platform": platform, "live_cwd": "/home/alice/proj", "home_dir": "/home/alice" }))
    }
    /// 动作列表的 "动词:目标"（未知目标记 unknown）
    fn shape(a: &Actions) -> Vec<String> {
        a.actions.iter().map(|a| match &a.target {
            Target::Path(p) => format!("{}:{p}", a.op.label()),
            Target::Unknown => format!("{}:unknown", a.op.label()),
        }).collect()
    }
    /// `raw` 作为 Write 的 file_path，经 `c` 求值后应是唯一的动作 `write:<want>`
    fn yields(c: &Context, raw: &str, want: &str) {
        let a = parse_actions("Write", &json!({ "file_path": raw, "content": "x" }), c);
        let want = format!("write:{want}");
        assert_eq!(shape(&a), [want.as_str()], "{raw:?} @ {}", c.raw);
    }

    /// 工具 → 路径字段：Write / Edit 读 `file_path`、NotebookEdit 读 `notebook_path`（三种 `edit_mode` 同解）；
    /// 其余入参不参与；不认识的工具不产出动作
    #[test]
    fn each_tool_reads_its_own_path_field() {
        let c = win();
        let inside = format!("write:{P}/src/a.rs");
        assert_eq!(shape(&parse_actions("Write", &json!({"file_path": "src/a.rs", "content": "x\n"}), &c)),
            [inside.as_str()]);
        assert_eq!(shape(&parse_actions("Edit", &json!({"file_path": "src/a.rs", "old_string": "a", "new_string": "b"}), &c)),
            [inside.as_str()]);
        let nb = format!("write:{P}/nb/a.ipynb");
        for mode in ["replace", "insert", "delete"] {
            assert_eq!(shape(&parse_actions("NotebookEdit", &json!({"notebook_path": "nb/a.ipynb", "new_source": "print(1)",
                "cell_id": "c1", "cell_type": "code", "edit_mode": mode}), &c)), [nb.as_str()], "{mode}");
        }
        // Write / Edit 不读 notebook_path，NotebookEdit 不读 file_path
        for (tool, input) in [("Write", json!({"notebook_path": "nb/a.ipynb"})), ("NotebookEdit", json!({"file_path": "nb/a.ipynb"}))] {
            assert!(parse_actions(tool, &input, &c).actions.is_empty(), "{tool} {input}");
        }
        // 不认识的工具不读任何字段（大小写不同、名字相近都不算）
        for tool in ["Read", "write", "EDIT", "mcp__srv__Write"] {
            assert!(parse_actions(tool, &json!({"file_path": "src/a.rs"}), &c).actions.is_empty(), "{tool}");
        }
    }

    /// 带盘符的绝对路径、UNC / verbatim：与 bash 侧同一个 `resolve::normalize`
    #[test]
    fn absolute_path_forms_share_normalize_with_bash() {
        let c = win();
        for (raw, want) in [
            (r"C:\Users\cd\.bashrc", "/c/users/cd/.bashrc"),
            ("C:/Users/cd/.bashrc", "/c/users/cd/.bashrc"),
            (r"\\?\C:\Users\cd\.bashrc", "/c/users/cd/.bashrc"),
            (r"\\localhost\c$\share\x", "/localhost/c$/share/x"),
            (r"C:\x", "/c/x"),
        ] {
            yields(&c, raw, want);
        }
        // POSIX 语境：/x 是绝对路径，不加盘符
        let c = posix("linux");
        for (raw, want) in [("/etc/hosts", "/etc/hosts"), ("/home/alice/x", "/home/alice/x"),
            (r"C:\Users\cd\.bashrc", "/c/Users/cd/.bashrc")] {
            yields(&c, raw, want);
        }
    }

    /// `~` 规则（M-2 / M-8 实测，Write / Edit / NotebookEdit 同一条）：`~` 本身与 `~/` 开头 → 主目录；
    /// `~\x`、`~zz/x`、路径中间的 `~`、环境变量写法都是字面量
    #[test]
    fn tilde_prefix_expands_to_home_and_other_tilde_forms_are_literal() {
        let c = win();
        for (raw, want) in [
            ("~/.bashrc", "/c/users/cd/.bashrc"),
            ("~//sg-2slash.txt", "/c/users/cd/sg-2slash.txt"),
            ("~/../sg-dotdot.txt", "/c/users/sg-dotdot.txt"),
            ("~/Documents/../../.bashrc", "/c/users/.bashrc"),
            (r"~/sg-bs\deep\x.txt", "/c/users/cd/sg-bs/deep/x.txt"),
            (r"~/sg-bs\..\..\sg-esc.txt", "/c/users/sg-esc.txt"),
            ("~", "/c/users/cd"),
            ("~/", "/c/users/cd"),
        ] {
            yields(&c, raw, want);
        }
        for (raw, want) in [
            (r"~\.bashrc", format!("{P}/~/.bashrc")),
            ("~zz/x", format!("{P}/~zz/x")),
            ("%TEMP%\\x", format!("{P}/%temp%/x")),
            ("$TEMP/x", format!("{P}/$temp/x")),
            ("a/~/x", format!("{P}/a/~/x")),
        ] {
            yields(&c, raw, &want);
        }
        yields(&posix("linux"), "~/.bashrc", "/home/alice/.bashrc");
        yields(&posix("linux"), r"~/a\b", r"/home/alice/a\b");
    }

    /// `home_dir` 的形态（评审意见 1.1）：尾斜杠、Windows 形态、git-bash 形态归一到同一结果，不手工拼；
    /// 缺失 / 空串 / 非字符串 / 相对路径 → 目标未知（不会被拼到 live_cwd 底下）；展开不依赖 live_cwd
    #[test]
    fn home_dir_forms_are_normalized_not_concatenated() {
        for home in ["/c/Users/cd", "/c/Users/cd/", "/c/Users/cd//", r"C:\Users\cd", "C:/Users/cd/", r"\\?\C:\Users\cd"] {
            yields(&with(json!({ "platform": "windows", "home_dir": home })), "~/.bashrc", "/c/users/cd/.bashrc");
        }
        // 没有 live_cwd 也照常展开（展开后是绝对路径，不拼工作目录）
        yields(&ctx(json!({ "case_insensitive_paths": true, "home_dir": "/c/Users/cd" })), "~/.bashrc", "/c/users/cd/.bashrc");
        for ctx_raw in [json!({}), json!({ "home_dir": "" }), json!({ "home_dir": 5 }), json!({ "home_dir": "users/cd" }),
                        json!({ "live_cwd": PROJ, "home_dir": "users/cd" })] {
            let c = ctx(ctx_raw.clone());
            yields(&c, "~/.bashrc", "unknown");
            yields(&c, "~", "unknown");
        }
    }

    /// Windows 语义（M-10 实测）：`\` 是分隔符；不带盘符的根路径挂在当前盘的盘符根下。
    /// 不处理的话 `..\..\x`、`\Users\…\x` 都会被算成项目内
    #[test]
    fn windows_treats_backslash_as_separator_and_bare_root_as_current_drive() {
        let c = win();
        for (raw, want) in [
            ("sub\\bs.txt", format!("{P}/sub/bs.txt")),
            ("..\\esc.txt", "/c/users/cd/documents/projects/esc.txt".to_string()),
            ("sub\\mix/f.txt", format!("{P}/sub/mix/f.txt")),
            ("sub\\..\\up.txt", format!("{P}/up.txt")),
            (".\\dot-bs.txt", format!("{P}/dot-bs.txt")),
            ("fwd\\..\\..\\fwd-up.txt", "/c/users/cd/documents/projects/fwd-up.txt".to_string()),
            (r"\Users\Public\x", "/c/users/public/x".to_string()),
            ("/etc/x", "/c/etc/x".to_string()),
            ("/Users/cd/Documents/projects/SwitchLM/x", format!("{P}/x")),
            ("/c/Users/cd/proj/x", "/c/c/users/cd/proj/x".to_string()),
            ("~/sg-in\\proj\\x", "/c/users/cd/sg-in/proj/x".to_string()),
        ] {
            yields(&c, raw, &want);
        }
        // 当前盘取 live_cwd 的盘符（Windows 形态的 live_cwd 也认）；求不出盘符 → 目标未知
        yields(&with(json!({ "platform": "windows", "live_cwd": r"C:\work" })), "/x", "/c/x");
        yields(&with(json!({ "platform": "windows", "live_cwd": "/d" })), "/x", "/d/x");
        yields(&with(json!({ "platform": "windows", "live_cwd": "" })), "/x", "unknown");
        yields(&with(json!({ "platform": "windows", "live_cwd": "/home/alice/proj" })), "/x", "unknown");
        // 相对路径没有 live_cwd 可拼 → 目标未知
        yields(&with(json!({ "platform": "windows", "live_cwd": "" })), "src/a.rs", "unknown");
    }

    /// 非 Windows（platform 是 linux / darwin，或上下文没有这个键）：`\` 是普通字符、/x 是绝对路径
    #[test]
    fn non_windows_keeps_posix_semantics() {
        let no_platform = ctx(json!({ "live_cwd": "/home/alice/proj", "home_dir": "/home/alice" }));
        for c in [posix("linux"), posix("darwin"), no_platform] {
            yields(&c, "src\\a.rs", "/home/alice/proj/src\\a.rs");
            yields(&c, "..\\x", "/home/alice/proj/..\\x");
            yields(&c, r"\Users\Public\x", "/home/alice/proj/\\Users\\Public\\x");
            yields(&c, "/etc/x", "/etc/x");
        }
        // 即使 cwd 长得像盘符路径，也不给 /x 加盘符
        yields(&ctx(json!({ "platform": "linux", "live_cwd": "/c/Users/cd/proj" })), "/x", "/x");
        yields(&ctx(json!({ "live_cwd": "/c/Users/cd/proj" })), "/x", "/x");
    }

    /// 相对路径拼 live_cwd；`..` 折叠；live_cwd 缺失 → 目标未知
    #[test]
    fn relative_paths_join_live_cwd() {
        let c = win();
        for (raw, want) in [
            ("src/a.rs", format!("{P}/src/a.rs")),
            ("./src/a.rs", format!("{P}/src/a.rs")),
            ("src/../docs/x.md", format!("{P}/docs/x.md")),
            ("../../other/x", "/c/users/cd/documents/other/x".to_string()),
        ] {
            yields(&c, raw, &want);
        }
        yields(&with(json!({ "platform": "windows", "live_cwd": "" })), "src/a.rs", "unknown");
        yields(&posix("linux"), "src/a.rs", "/home/alice/proj/src/a.rs");
    }

    /// 大小写：case_insensitive_paths 为真才折叠（与名单的归一同一个开关）
    #[test]
    fn case_folding_follows_the_context_flag() {
        yields(&with(json!({ "platform": "windows", "case_insensitive_paths": false })), "~/Documents/X.md",
            "/c/Users/cd/Documents/X.md");
        yields(&win(), "C:/Users/cd/Documents/projects/SwitchLM/SRC/A.rs", &format!("{P}/src/a.rs"));
    }

    /// 路径字段缺失 / 空串 / 非字符串 → 没有动作（三个工具各一组），也不记 error
    #[test]
    fn missing_or_non_string_path_yields_no_action() {
        let c = win();
        for tool in ["Write", "Edit", "NotebookEdit"] {
            for input in [json!({}), json!({"file_path": ""}), json!({"file_path": 5}), json!({"file_path": ["x"]}),
                          json!({"notebook_path": null}), json!({"content": "x"})] {
                let a = parse_actions(tool, &input, &c);
                assert_eq!((a.actions.len(), a.error), (0, None), "{tool} {input}");
            }
        }
    }
}
