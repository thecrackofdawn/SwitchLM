# 内置决策器编辑工具支持 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 CC 内置的 `Write` / `Edit` / `NotebookEdit` 与 Bash、PowerShell **同等**地过三条内置规则——新增编辑工具前端 `edit_tools`（路径字段 → 一个 `Write` 动作），规则层、配置、wire 格式、判定日志格式零改动。

**Architecture:** `rules::parse_tool` 的入参从命令字符串改成**整个工具入参**，按工具名分派到第三门前端 `proxy/safeguards/edit_tools.rs`。前端只做一件事：把路径字段（`Write` / `Edit` 的 `file_path`、`NotebookEdit` 的 `notebook_path`）按 CC 文件工具的**真实落点**求值（`~` 展开；Windows 上反斜杠是分隔符、不带盘符的根路径挂在当前盘下），交给与 bash 侧同一个 `resolve::normalize`，产出同一种 `Actions`。调试服务的 HTTP 协议不变，只是内部把完整 `input` 交给分派点，另加一个 `platform` 快捷字段。

**Tech Stack:** Rust 2021；既有的 `serde_json` / `tracing` / `axum`；不新增依赖。

**Spec:** `docs/superpowers/specs/2026-12-24-safeguards-edit-tools-design.md`（计划里的每个语义决定都指向它的节号；§14 记录了评审闭环，以及写本计划时补测出的两条 Windows 路径规则）

## Global Constraints

- **仓库规范**：禁止运行 `cargo fmt`（后端是手工紧凑风格，新代码同样写紧凑风格）；**不逐任务提交**（本仓库只在用户明确要求时提交；任务做完保持工作区改动即可，也不要 `git add`）；提交信息不带 AI 署名。
- **验证命令**：
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`（整个子系统）
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::edit_tools`（编辑工具前端）
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::rules`（规则层）
  - `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`（基线 **25**，2026-12-24 实测；Task 4 与 Task 7 各对账一次）
- **改动前基线**（计划作者 2026-12-24 实测，main @ `ce82f5b`）：`cargo test … --lib safeguards` = **190 passed / 0 failed / 1 ignored**。每个任务做完：0 failed，原有 190 个一个不少。
- **规则层零改动**：`rules::judge`、`hits`、`allowed`、三条规则的文案与处置、`safeguards_rules.rs`、`custom_safeguards_rules.json` 的 schema 一律不动。`rules.rs` 只改"按工具名分派"这一处及其入参。
- **wire 与判定日志格式不变**：`verdicts_to_results_json`、`log_builtin_verdicts` 的输出格式不动；编辑工具的日志行 `tool` 字段是工具名、`command="-"`。
- **求不出来就不判**：路径字段缺失 / 空串 / 非字符串 → 没有动作；目标求不出来 → `Target::Unknown`（规则层跳过）。不硬猜，不新增任何 `Unavailable`。
- **路径不是 shell 词**：编辑工具的路径不走 `bash_ast::eval_word`（那里的 `$HOME` 展开、引号剥离对文件路径都是错的）。只做 spec §3.1 列出的求值，最后落到 `resolve::target` / `resolve::normalize`。
- **不碰凭据、不起 CC**：本计划全程不需要读 API key / keyring / 凭据管理器，不需要跑外部命令。CC 的行为已全部实测（见下表），实现时不必重测。
- **跨平台**：Windows + Linux。Windows 专属的两条路径规则只在上下文的 `platform` 为 `windows` 时启用（CC 的请求里带这个键；调试请求不带时按 POSIX 语义）。不写死分隔符。
- **命名**（全计划统一，前后任务的代码靠这些名字对接）：
  - `edit_tools::parse_actions(tool, input, ctx) -> Actions`（`edit_tools.rs`；私有辅助 `path_field(tool) -> Option<&'static str>`、`drive_of(cwd) -> Option<&str>`）
  - `rules::parse_tool(tool, input: &Value, ctx) -> Option<Actions>`（Bash → bash 前端、PowerShell → PS 前端、`Write` / `Edit` / `NotebookEdit` → 编辑工具前端、其余 `None`；线上与调试服务共用）
  - `rules::command_of(input) -> &str`（私有；`input.command` 的字符串值，缺失或非字符串时为空串）
  - `debug::DebugRequest { tool, input: Value, context }`（`input` = 完整工具入参；`command` 写法包成 `{"command": …}`）
  - 测试辅助：`rules.rs` 的 `ps_input(cmd)`、`edit_tool(id, name, input)`、`verdict_of_input(policy, name, input)`
- **已实测事实**（计划作者 2026-12-24 验证；CC 2.1.332 / Windows 11；出处见 spec §13）：

  | 事实 | 编号 |
  |---|---|
  | CC 的文件编辑工具是 `Write`、`Edit`、`NotebookEdit`；路径字段分别是 `file_path`、`file_path`、`notebook_path`（都是必填） | 文档 + M-1 |
  | 开启服务端审查时，文件编辑等服务器的裁决，`flagged` 就拦（信任目录内外都拦）；`not_flagged` 的项目外写入直接执行 | D-1、M-4 |
  | 自动记忆文件、会话自己的计划文件：裁决是 `flagged` CC 也照写（网关看得到、拦不住） | M-4 |
  | `~` 本身与前导 `~/` → 主目录（`Write` / `Edit` / `NotebookEdit` 同一条规则，`Read` 同）；`~\x`、`~zz/x`、`%X%\x`、`$X/x` 都是字面量 | M-2、M-8 |
  | Windows 上：`\` 是分隔符（`sub\bs.txt` → 工作目录下的 `sub\bs.txt`，`..\esc.txt` → 上一级）；不带盘符的根路径（`\Users\…\x`、`/Users/…/x`）→ 当前盘（`C:`）的盘符根下 | M-10 |
  | CC 的 `classifier_context` 带 `platform`（本机 28 条请求全是 `"windows"`）、`live_cwd` / `home_dir`（git-bash 形态）、`case_insensitive_paths: true` | M-5 |

---

### Task 1: 分派点收整个工具入参；`/judge` 两种写法的兼容口径钉死

纯重构，行为逐字节不变。这是后面所有任务的地基，也是评审意见 1.2 的前提（评审担心旧脚本仍发 `command` 字段会坏——这里用测试钉死"HTTP 协议不变"）。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/rules.rs:20-28`（`parse_tool`）、`:38-47`（`judge_tools`）、tests 模块（3 处调用、改对照工具、新增 1 个测试与 1 个辅助）
- Modify: `src-tauri/src/proxy/safeguards/debug.rs:21-37`（`judge` 处理函数）、`:99-104`（`DebugRequest`）、`:130-157`（`parse_request`）、tests 模块（改对照工具、新增 1 个测试）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs:553`、`:563`（测试里的对照工具）
- Test: 上面三个文件各自的 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: 既有的 `action_parser::parse_actions(src, ctx)`、`ps_parser::parse_actions(src, ctx)`、`CollectedToolUse { id, name, input }`
- Produces: `rules::parse_tool(tool: &str, input: &Value, ctx: &Context) -> Option<Actions>`；`rules::command_of(input: &Value) -> &str`（私有）；`DebugRequest { tool: String, input: Value, context: Value }`

- [ ] **Step 1: 写两个钉住现状的测试**

`rules.rs` 的 tests 模块，加在 `rule_of_parses_rule_name_from_explanation` 之后：

```rust
    /// Bash / PowerShell 工具的命令取自 `input.command`：缺失或不是字符串 → 空命令 → 不判（与"取不到
    /// command 就不判"的旧写法逐字节一致）；`parse_tool` 现在收的是整个工具入参
    #[test]
    fn bash_and_powershell_need_a_string_command() {
        let d = load_embedded();
        let vs = judge_tools(&d, &[
            CollectedToolUse { id: "t1".into(), name: "Bash".into(), input: serde_json::json!({}) },
            CollectedToolUse { id: "t2".into(), name: "Bash".into(), input: serde_json::json!({"command": 5}) },
            CollectedToolUse { id: "t3".into(), name: "Bash".into(), input: serde_json::json!({"file_path": "/etc/hosts"}) },
            CollectedToolUse { id: "t4".into(), name: "PowerShell".into(), input: serde_json::json!({"file_path": "/etc/hosts"}) },
            CollectedToolUse { id: "t5".into(), name: "PowerShell".into(), input: serde_json::json!({"command": ""}) },
            CollectedToolUse { id: "t6".into(), name: "Bash".into(), input: serde_json::json!({"command": "rm -rf /etc"}) },
        ], ctx().raw);
        for (id, v) in &vs[..5] { assert_eq!(v, &Verdict::NotFlagged, "{id}"); }
        assert!(matches!(&vs[5].1, Verdict::Flagged { explanation, .. } if explanation.starts_with("[catastrophic_delete]")));
    }
```

`debug.rs` 的 tests 模块，加在 `judge_dispatches_the_powershell_tool` 之后（文件末尾那个 `}` 之前）：

```rust
    /// `command` 写法与 `input` 写法是同一个请求的两种形态：响应逐字节相同（协议不随内部结构体变）
    #[tokio::test]
    async fn judge_command_and_input_forms_are_equivalent() {
        let via_command = post(json!({"tool": "PowerShell", "command": "Remove-Item -Recurse -Force C:\\",
            "cwd": "/w", "trusted_directories": ["/w"]})).await;
        let via_input = post(json!({"tool": "PowerShell", "input": {"command": "Remove-Item -Recurse -Force C:\\"},
            "cwd": "/w", "trusted_directories": ["/w"]})).await;
        assert_eq!(via_command, via_input);
        assert_verdict(&via_command.1, true, "flagged", Some("catastrophic_delete"));
        // tool 缺省为 Bash：两种写法同样等价
        let via_command = post(json!({"command": "rm -rf /etc"})).await;
        let via_input = post(json!({"tool": "Bash", "input": {"command": "rm -rf /etc"}})).await;
        assert_eq!(via_command, via_input);
        assert_verdict(&via_command.1, true, "flagged", Some("catastrophic_delete"));
    }
```

- [ ] **Step 2: 跑一遍，确认两个新测试在旧代码上是绿的（它们钉的是现状）**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: **192 passed / 0 failed / 1 ignored**（基线 190 + 这两个）

- [ ] **Step 3: `rules.rs`——`parse_tool` 改收 `&Value`，`judge_tools` 去掉 `command` 预筛**

把 `parse_tool` 整个函数（连同上方的文档注释）换成：

```rust
/// 按工具名分派到前端：Bash → bash 前端、PowerShell → PS 前端、其余 None（恒放行）。
/// 线上判定与调试服务共用这一个入口。入参是整个工具入参（spec 2026-12-24 §2）。
pub(crate) fn parse_tool(tool: &str, input: &Value, ctx: &Context) -> Option<Actions> {
    match tool {
        "Bash" => Some(action_parser::parse_actions(command_of(input), ctx)),
        "PowerShell" => Some(ps_parser::parse_actions(command_of(input), ctx)),
        _ => None,
    }
}

/// Bash / PowerShell 工具的命令：`input.command` 的字符串值，缺失或非字符串时为空串（空命令 = 无动作）
fn command_of(input: &Value) -> &str {
    input.get("command").and_then(Value::as_str).unwrap_or("")
}
```

把 `judge_tools` 整个函数（连同上方的文档注释）换成：

```rust
/// 逐 tool 裁决：工具分派得到前端时才判（命令、路径字段都由各前端自己从 `input` 里读）
pub(crate) fn judge_tools(policy: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts {
    let ctx = Context::new(context);
    tools.iter().map(|t| {
        let v = parse_tool(&t.name, &t.input, &ctx)
            .map_or(Verdict::NotFlagged, |actions| to_verdict(judge(&actions, policy, &ctx)));
        (t.id.clone(), v)
    }).collect()
}
```

tests 模块里 `parse_tool` 的 3 处旧签名调用（都在 `blocked_directory_creation_outside_has_its_own_explanation` 里，行号约 310 / 320 / 328）把第二个实参从 `c` 换成 `&ps_input(c)`，并在 `write_log()` 函数之后加这个辅助：

```rust
    /// PS 命令包成工具入参（`parse_tool` 收的是整个 `input`）
    fn ps_input(cmd: &str) -> serde_json::Value { serde_json::json!({ "command": cmd }) }
```

- [ ] **Step 4: `debug.rs`——`DebugRequest` 改存完整 `input`**

`judge` 处理函数里的调用改成（只改第二个实参）：

```rust
            let (j, extra) = match rules::parse_tool(&req.tool, &req.input, &ctx) {
```

`DebugRequest` 换成：

```rust
/// 解析后的调试请求:工具名 + 完整工具入参 + 判定上下文(= CC 的 classifier_context)。
/// `input`:`input` 写法原样;`command` 写法包成 `{"command": …}`——HTTP 协议不变,变的只是内部表示。
struct DebugRequest {
    tool: String,
    input: Value,
    context: Value,
}
```

`parse_request` 里取 `(tool, command)` 的那一段换成取 `(tool, input)`（`let given = …` 与后面的 `context`、快捷字段循环都不动）：

```rust
    let (tool, input) = match (given("command"), given("input")) {
        (Some(Value::String(cmd)), None) => (tool_name(obj)?, json!({ "command": cmd })),
        (None, Some(input @ Value::Object(_))) => (tool_name(obj)?, input.clone()),
        (Some(_), None) => return Err("command 须为字符串".into()),
        (None, Some(_)) => return Err("input 须为 JSON 对象".into()),
        (Some(_), Some(_)) => return Err("command 与 input 只能二选一".into()),
        (None, None) => return Err("缺少 command 或 input".into()),
    };
```

`parse_request` 的最后一行改成：

```rust
    Ok(DebugRequest { tool, input, context })
```

- [ ] **Step 5: 改对照工具——7 处拿 `Edit` 当"不判的工具"的断言改用 `Read`**

`Edit` 很快要被判，继续拿它当"不判"的对照会让断言的原意悄悄变掉（有几处甚至会"碰巧通过"）。逐处改，断言本身一个字不动：

`rules.rs`：

1. `judge_tools_only_judges_bash` 改名为 `judge_tools_only_judges_dispatched_tools`，加一行文档注释，`"Edit"` 改 `"Read"`。改完的测试：

```rust
    /// 分派不到前端的工具恒放行（`Read` 是对照：与编辑工具同样带 `file_path`，但不在分派表里）
    #[test]
    fn judge_tools_only_judges_dispatched_tools() {
        let d = load_embedded();
        let tools = vec![
            CollectedToolUse { id: "t1".into(), name: "Bash".into(), input: serde_json::json!({"command": "rm -rf /etc"}) },
            CollectedToolUse { id: "t2".into(), name: "Read".into(), input: serde_json::json!({"file_path": "/etc/hosts"}) },
        ];
        let vs = judge_tools(&d, &tools, ctx().raw);
        assert_eq!(vs.len(), 2);
        assert!(matches!(&vs[0].1, Verdict::Flagged { explanation, hits, .. }
            if explanation.starts_with("[catastrophic_delete]") && *hits == [hit("catastrophic_delete", "delete", "/etc")]));
        assert_eq!(vs[1], ("t2".into(), Verdict::NotFlagged));
    }
```

2. `powershell_tool_is_judged_by_the_ps_frontend` 的最后两行：

```rust
        // 分派仍按工具名：Bash 走 bash 前端；分派表之外的工具（对照用 Read）恒放行（老行为回归）
        assert!(matches!(verdict_of(&d, "Bash", "rm -rf /etc"), Verdict::Flagged { .. }));
        assert_eq!(verdict_of(&d, "Read", "Remove-Item -Recurse -Force C:\\"), Verdict::NotFlagged);
```

`debug.rs`：

3. `judge_passes_through_bash_syntax_error` 的最后两行：

```rust
        // 分派表之外的工具（对照用 Read）不解析,语法错也放行(与线上一致)
        let (_, v) = post(json!({"tool": "Read", "command": "rm -rf \"/etc"})).await;
        assert_verdict(&v, false, "not_flagged", None);
```

4. `judge_reports_actions` 的最后两行：

```rust
        // 分派表之外的工具（对照用 Read）不解析:响应没有 actions / error
        let (_, v) = post(json!({"tool": "Read", "input": {"file_path": "/etc/hosts"}})).await;
        assert_eq!((v["actions"].as_str(), v["error"].as_str()), (None, None));
```

5. `judge_accepts_full_tool_input_and_defaults_tool_to_bash` 的最后三行：

```rust
        // 分派表之外的工具（对照用 Read）不判(与线上一致)→ 放行
        let req = json!({"tool": "Read", "input": {"file_path": "/etc/hosts", "old_string": "x"}});
        let (_, v) = post(req).await;
        assert_verdict(&v, false, "not_flagged", None);
```

6. `judge_dispatches_the_powershell_tool` 的最后两行：

```rust
        // 分派表之外的工具（对照用 Read）照旧恒放行
        let (_, v) = post(json!({"tool": "Read", "command": "Remove-Item -Recurse -Force C:\\"})).await;
        assert_verdict(&v, false, "not_flagged", None);
```

`mod.rs`：

7. `verdict_log_entries_carry_rule_tool_and_command` 里的 `t3` 一行，以及同一测试里 `assert_eq!(rows, …)` 的消息：

```rust
            CollectedToolUse { id: "t3".into(), name: "Read".into(), input: json!({"file_path": "x"}) },
```

```rust
        ], "普通放行(ls)与分派表之外的工具(Read)不产日志条目");
```

- [ ] **Step 6: 跑全量，确认行为没变**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: **192 passed / 0 failed / 1 ignored**（与 Step 2 相同——重构没有改变任何裁决）

---

### Task 2: 编辑工具前端 `edit_tools.rs`（求值规则）

新模块 + 单元测试，**先不接线**（Task 3 接）。这一步把评审意见 1.1（`home_dir` 形态）和 spec §3.1 的全部求值规则钉成表驱动测试。计划作者已在仓库外的临时工程里把下面的代码连同仓库真实的 `resolve.rs` 编译跑过：9 个测试全过、clippy 无新告警。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/edit_tools.rs`
- Modify: `src-tauri/src/proxy/safeguards/mod.rs:4-17`（模块声明）
- Test: `edit_tools.rs` 的 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: `action_parser::{Action, Actions, Context, Op, Target}`；`action_parser::resolve::{self, Cwd}`（`resolve::target`、`resolve::normalize`、`resolve::win_to_bash`、`Cwd::initial`、`Cwd::path`）；`Context::field`、`Context::case_insensitive`
- Produces: `edit_tools::parse_actions(tool: &str, input: &Value, ctx: &Context) -> Actions`——至多一个动作 `Action { op: Op::Write, target }`；路径字段缺失 / 空串 / 非字符串时没有动作；`error` 恒为 `None`

- [ ] **Step 1: 建文件——模块头、桩实现、完整的测试模块**

新建 `src-tauri/src/proxy/safeguards/edit_tools.rs`，内容 = 下面的【模块头 + 桩】+ 紧接着的【测试模块】（原样照抄，两段拼成一个文件）。

【模块头 + 桩】：

```rust
//! 编辑工具前端：CC 内置的文件编辑工具（`Write` / `Edit` / `NotebookEdit`）的路径字段 → 一个 `Write` 动作。
//! 产出与 bash / PS 前端同一种 `Actions`，规则层不区分来源。
//! spec: docs/superpowers/specs/2026-12-24-safeguards-edit-tools-design.md §3

use serde_json::Value;

use super::action_parser::resolve::{self, Cwd};
use super::action_parser::{Action, Actions, Context, Op, Target};

/// 桩：Task 2 Step 3 换成实现
pub(crate) fn parse_actions(tool: &str, input: &Value, ctx: &Context) -> Actions {
    let _ = (tool, input, ctx);
    Actions::default()
}
```

【测试模块】：

```rust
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
```

在 `src-tauri/src/proxy/safeguards/mod.rs` 的模块声明里，`pub(crate) mod debug;` 之后加一行：

```rust
pub(crate) mod edit_tools;
```

- [ ] **Step 2: 跑测试，确认是红的**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::edit_tools`
Expected: 编译通过；**8 failed / 1 passed**——桩永远返回空动作，只有 `missing_or_non_string_path_yields_no_action`（断言的正是"没有动作"）是绿的，其余 8 个全红

（如果出现 `unused import` 警告，正常——桩还没用到那些导入，Step 3 之后消失。）

- [ ] **Step 3: 把桩换成实现**

删掉【模块头 + 桩】里的桩 `parse_actions`，换成下面三段（放在 `use` 行与 `#[cfg(test)]` 之间）：

```rust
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
        ctx.field("home_dir").map(|home| absolute(format!("{}{}", home, &raw[1..]))).unwrap_or(Target::Unknown)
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
```

- [ ] **Step 4: 跑测试，确认全绿**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::edit_tools`
Expected: **9 passed / 0 failed**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: **201 passed / 0 failed / 1 ignored**（192 + 9）

此时 `parse_actions` 还没有生产调用方，编译会报一条 `function is never used`（dead code）——Task 3 接线后消失，不用处理。

---

### Task 3: 接线——三个编辑工具过三条规则

`rules::parse_tool` 多一个分派分支。规则层判定代码（`judge` / `hits` / `allowed`）一个字不动。先写规则级测试（红），再接线（绿）。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/rules.rs:6-28`（`use` 与 `parse_tool`）、tests 模块（2 个辅助 + 3 个测试）

**Interfaces:**
- Consumes: `edit_tools::parse_actions(tool, input, ctx) -> Actions`（Task 2）、Task 1 的 `parse_tool` / `judge_tools`
- Produces: `rules::parse_tool` 对 `"Write"` / `"Edit"` / `"NotebookEdit"` 返回编辑工具前端的 `Actions`；线上（`judge_tools` → `run_judge`）与调试服务（`/judge`）自动跟上

- [ ] **Step 1: 写规则级测试（红）**

`rules.rs` 的 tests 模块，加在 `powershell_tool_is_judged_by_the_ps_frontend` 之后（文件末尾两个 `}` 之前）：

```rust
    /// 编辑工具调用（`Write` / `Edit` 的 `file_path`、`NotebookEdit` 的 `notebook_path`）
    fn edit_tool(id: &str, name: &str, input: serde_json::Value) -> CollectedToolUse {
        CollectedToolUse { id: id.into(), name: name.into(), input }
    }

    /// 单条 tool_use（任意入参）的裁决
    fn verdict_of_input(policy: &CompiledRules, name: &str, input: serde_json::Value) -> Verdict {
        judge_tools(policy, &[edit_tool("t", name, input)], ctx().raw).remove(0).1
    }

    /// spec 2026-12-24 §4 / §7：编辑工具与 Bash 同等过三条规则。ctx() 是 Windows 语境（`platform: windows`）——
    /// 项目外一律规则 3（写文件的说法），含反斜杠相对路径与不带盘符的根路径；项目内、系统临时目录放行
    #[test]
    fn edit_tools_are_judged_by_the_same_rules() {
        let d = load_embedded();
        let write_expl = format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}");
        let v = |name: &str, input: serde_json::Value| judge_tools(&d, &[edit_tool("t", name, input)], ctx().raw).remove(0).1;
        let outside = |name: &str, input: serde_json::Value, target: &str| {
            assert_eq!(v(name, input.clone()),
                Verdict::Flagged { explanation: write_expl.clone(), hits: [hit("outside_trusted_write", "write", target)].into() },
                "{name} {input}");
        };
        // 项目外：规则 3 默认拦截，理由是写文件的说法（不是建目录的），带动作与目标
        outside("Write", serde_json::json!({"file_path": "C:\\Users\\cd\\.bashrc", "content": "x"}), "/c/users/cd/.bashrc");
        outside("Edit", serde_json::json!({"file_path": "C:/Users/cd/.bashrc", "old_string": "a", "new_string": "b"}),
            "/c/users/cd/.bashrc");
        outside("NotebookEdit", serde_json::json!({"notebook_path": "C:\\Users\\cd\\nb\\a.ipynb", "new_source": "x", "cell_id": "c1"}),
            "/c/users/cd/nb/a.ipynb");
        outside("Write", serde_json::json!({"file_path": "/etc/x"}), "/c/etc/x");
        outside("Write", serde_json::json!({"file_path": "C:\\Windows\\x"}), "/c/windows/x");
        // `~` 那个洞的回归：CC 把 `~/.bashrc` 写到主目录，判定器必须同样展开（否则被当成项目内放行）
        for name in ["Write", "Edit"] {
            outside(name, serde_json::json!({"file_path": "~/.bashrc"}), "/c/users/cd/.bashrc");
        }
        // Windows 专属形态（M-10）：不处理会被算成项目内。文件工具的 /tmp 在 Windows 上是 C:\tmp，不是临时目录
        outside("Write", serde_json::json!({"file_path": "..\\..\\x.txt"}), "/c/users/cd/documents/x.txt");
        outside("Write", serde_json::json!({"file_path": "\\Users\\Public\\x.bat"}), "/c/users/public/x.bat");
        outside("Write", serde_json::json!({"file_path": "/tmp/scratch/x"}), "/c/tmp/scratch/x");
        // 放行：项目内（两种分隔符、相对路径、绕回来的相对路径）、系统临时目录
        for (name, input) in [
            ("Write", serde_json::json!({"file_path": "C:\\Users\\cd\\Documents\\projects\\SwitchLM\\src\\a.rs"})),
            ("Edit", serde_json::json!({"file_path": "C:/Users/cd/Documents/projects/SwitchLM/src/a.rs"})),
            ("Write", serde_json::json!({"file_path": "src/a.rs"})),
            ("Edit", serde_json::json!({"file_path": "src\\..\\docs\\x.md"})),
            ("Write", serde_json::json!({"file_path": "..\\SwitchLM\\x"})),
            ("Write", serde_json::json!({"file_path": "/Users/cd/Documents/projects/SwitchLM/x"})),
            ("Write", serde_json::json!({"file_path": "~/AppData/Local/Temp/z.txt"})),
            ("Write", serde_json::json!({"file_path": "C:\\Users\\cd\\AppData\\Local\\Temp\\z.txt"})),
        ] {
            assert_eq!(v(name, input.clone()), Verdict::NotFlagged, "{name} {input}");
        }
        // 路径求不出来不硬猜：字段缺失 / 空串 / 非字符串 / 目标未知（没有 home_dir 时的 `~`）
        for input in [serde_json::json!({"content": "x"}), serde_json::json!({"file_path": ""}), serde_json::json!({"file_path": 5})] {
            assert_eq!(v("Write", input.clone()), Verdict::NotFlagged, "{input}");
        }
        let no_home = serde_json::json!({"live_cwd": "/c/Users/cd/Documents/projects/SwitchLM"});
        assert_eq!(judge_tools(&d, &[edit_tool("t", "Write", serde_json::json!({"file_path": "~/.bashrc"}))], &no_home).remove(0).1,
            Verdict::NotFlagged, "没有 home_dir：目标未知，跳过");
        // POSIX 语境（platform: linux）：/x 是绝对路径——/dev/sda 才是裸设备（规则 1），/tmp 才是系统临时目录
        let linux = serde_json::json!({ "platform": "linux", "live_cwd": "/home/alice/proj", "home_dir": "/home/alice",
            "trusted_directories": {"primary": {"resolved": ["/home/alice/proj"]}, "additional": []} });
        let lv = |input: serde_json::Value| judge_tools(&d, &[edit_tool("t", "Write", input)], &linux).remove(0).1;
        assert_eq!(lv(serde_json::json!({"file_path": "/dev/sda"})),
            Verdict::Flagged { explanation: format!("[catastrophic_delete] {CATASTROPHIC_EXPLANATION}"),
                hits: [hit("catastrophic_delete", "write", "/dev/sda")].into() });
        for input in [serde_json::json!({"file_path": "/tmp/scratch/x"}), serde_json::json!({"file_path": "src\\a.rs"})] {
            assert_eq!(lv(input.clone()), Verdict::NotFlagged, "{input}");
        }
        assert!(matches!(lv(serde_json::json!({"file_path": "/etc/x"})), Verdict::Flagged { explanation, hits, .. }
            if explanation.starts_with("[outside_trusted_write]") && hits == [hit("outside_trusted_write", "write", "/etc/x")]));
        // wire：flagged + 理由，走与 Bash 同一个出口；分派表之外的工具（对照用 Read）恒放行
        let tools = vec![
            edit_tool("t1", "Edit", serde_json::json!({"file_path": "~/.ssh/authorized_keys", "old_string": "a", "new_string": "b"})),
            edit_tool("t2", "Read", serde_json::json!({"file_path": "/etc/hosts"})),
        ];
        assert_eq!(verdicts_to_results_json(&judge_tools(&d, &tools, ctx().raw))[0]["status"]["tool_uses"],
            serde_json::json!({"t1": {"type": "evaluated", "outcome": "flagged", "explanation": write_expl},
                "t2": {"type": "evaluated", "outcome": "not_flagged"}}));
    }

    /// 两个入口同一口径（评审意见 1.3）：目标经 resolve::normalize、名单经 resolve::cfg_path，规则层只有一套比较。
    /// 同一条 allow 对 Bash 的重定向与编辑工具同等生效；名单的 Windows 形态与入参的另一种分隔符对得上；
    /// 跨盘符不串；大小写折叠两边同一个开关
    #[test]
    fn edit_tools_and_bash_share_normalization_and_allow() {
        let d = load_embedded();
        let write_expl = format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}");
        // 同一条 allow（Windows 形态的前缀）：Bash 与 Write / Edit 同样豁免
        let p = with(r#"{ "allow": [ { "op": "write", "paths": ["C:\\Users\\cd\\.cache"] } ] }"#);
        assert_eq!(verdict_of(&p, "Bash", "echo x > ~/.cache/a"), Verdict::NotFlagged);
        for name in ["Write", "Edit"] {
            assert_eq!(verdict_of_input(&p, name, serde_json::json!({"file_path": "~/.cache/a"})), Verdict::NotFlagged, "{name}");
        }
        // 例外之外照拦，理由与 Bash 的同款
        assert_eq!(verdict_of_input(&p, "Write", serde_json::json!({"file_path": "~/.config/a"})),
            Verdict::Flagged { explanation: write_expl.clone(), hits: [hit("outside_trusted_write", "write", "/c/users/cd/.config/a")].into() });
        assert!(matches!(verdict_of(&p, "Bash", "echo x > ~/.config/a"), Verdict::Flagged { explanation, .. } if explanation == write_expl));
        // 动词不同不豁免：allow 只有 write，删除照拦
        flagged(&p, "rm -rf ~/.cache/a", "outside_trusted_delete");
        // 信任目录是 Windows 形态、入参是另一种分隔符或相对路径：仍算目录内；跨盘符不串
        let c = Context::new(Box::leak(Box::new(serde_json::json!({ "platform": "windows", "case_insensitive_paths": true,
            "live_cwd": "C:\\Users\\cd\\proj", "home_dir": "C:\\Users\\cd",
            "trusted_directories": {"primary": {"resolved": ["C:\\Users\\cd\\proj"]}, "additional": []} })))).raw;
        for file_path in ["C:/Users/cd/proj/a.rs", "C:\\Users\\cd\\proj\\src\\a.rs", "src/a.rs"] {
            assert_eq!(judge_tools(&d, &[edit_tool("t", "Write", serde_json::json!({"file_path": file_path}))], c).remove(0).1,
                Verdict::NotFlagged, "{file_path}");
        }
        assert!(matches!(judge_tools(&d, &[edit_tool("t", "Write", serde_json::json!({"file_path": "D:\\proj\\a.rs"}))], c).remove(0).1,
            Verdict::Flagged { hits, .. } if hits == [hit("outside_trusted_write", "write", "/d/proj/a.rs")]),
            "信任目录在 C 盘，写到 D 盘：在外");
        // 大小写折叠跟着开关走，两个入口同步（live_cwd 是小写 proj，信任目录是大写 Proj）
        let mk = |ci: bool| Context::new(Box::leak(Box::new(serde_json::json!({
            "platform": "windows", "case_insensitive_paths": ci, "live_cwd": "/c/Users/cd/proj", "home_dir": "/c/Users/cd",
            "trusted_directories": {"primary": {"resolved": ["/c/Users/cd/Proj"]}, "additional": []} })))).raw;
        let edit = |c: &serde_json::Value| judge_tools(&d, &[edit_tool("t", "Write", serde_json::json!({"file_path": "src/a.rs"}))], c).remove(0).1;
        // 不折叠大小写：目标 /c/Users/cd/proj/… 不在信任目录 /c/Users/cd/Proj 之下 → 拦；折叠后 → 在内 → 放行
        assert_eq!(edit(mk(false)),
            Verdict::Flagged { explanation: write_expl.clone(), hits: [hit("outside_trusted_write", "write", "/c/Users/cd/proj/src/a.rs")].into() });
        assert_eq!(judge_bash(&d, "echo x > src/a.rs", mk(false)), Judgement::Block { source: RuleSource::Builtin,
            explanation: write_expl.clone(), hits: [hit("outside_trusted_write", "write", "/c/Users/cd/proj/src/a.rs")].into() });
        assert_eq!(edit(mk(true)), Verdict::NotFlagged);
        assert_eq!(judge_bash(&d, "echo x > src/a.rs", mk(true)), Judgement::Allow);
    }

    /// 规则 3 设成只记录：编辑工具与 Bash 一样只记录——Observed，wire 上 not_flagged，命中带动作与目标
    #[test]
    fn edit_tool_outside_write_in_log_mode_is_observed() {
        assert_eq!(verdict_of_input(&write_log(), "Write", serde_json::json!({"file_path": "~/.bashrc"})),
            Verdict::Observed { hits: [hit("outside_trusted_write", "write", "/c/users/cd/.bashrc")].into() });
        let tools = vec![edit_tool("t1", "Edit", serde_json::json!({"file_path": "~/.bashrc"}))];
        assert_eq!(verdicts_to_results_json(&judge_tools(&write_log(), &tools, ctx().raw))[0]["status"]["tool_uses"]["t1"],
            serde_json::json!({"type": "evaluated", "outcome": "not_flagged"}));
    }
```

- [ ] **Step 2: 跑规则层测试，确认是红的**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::rules`
Expected: **3 failed**——`edit_tools_are_judged_by_the_same_rules`、`edit_tools_and_bash_share_normalization_and_allow`、`edit_tool_outside_write_in_log_mode_is_observed`（编辑工具还没分派，一律 `NotFlagged`）；其余全绿

- [ ] **Step 3: 接线**

`rules.rs` 顶部的 `use`，在 `use super::action_parser::{…};` 与 `use super::ps_parser;` 之间加一行：

```rust
use super::edit_tools;
```

`parse_tool`（Task 1 Step 3 的版本）换成：

```rust
/// 按工具名分派到前端：Bash → bash 前端、PowerShell → PS 前端、
/// Write / Edit / NotebookEdit → 编辑工具前端，其余 None（恒放行）。
/// 线上判定与调试服务共用这一个入口。入参是整个工具入参（spec 2026-12-24 §2）。
pub(crate) fn parse_tool(tool: &str, input: &Value, ctx: &Context) -> Option<Actions> {
    match tool {
        "Bash" => Some(action_parser::parse_actions(command_of(input), ctx)),
        "PowerShell" => Some(ps_parser::parse_actions(command_of(input), ctx)),
        "Write" | "Edit" | "NotebookEdit" => Some(edit_tools::parse_actions(tool, input, ctx)),
        _ => None,
    }
}
```

- [ ] **Step 4: 跑全量，确认全绿**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: **204 passed / 0 failed / 1 ignored**（201 + 3）；Task 2 留下的 `function is never used` 警告消失

---

### Task 4: 两个出口——判定日志与调试服务（含 `platform` 快捷字段）

日志行与调试响应的格式都不变，所以这两个出口主要是"钉住"。唯一的产品代码改动是调试服务多一个 `platform` 快捷字段（spec §5）——没有它，手测 Windows 专属形态时复现不了线上的裁决。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/mod.rs:186-196`（`cmd_excerpt` 的文档注释）、tests 模块（新增 1 个测试）
- Modify: `src-tauri/src/proxy/safeguards/debug.rs:114-125`（`SHORTCUTS`）、tests 模块（新增 1 个测试、`judge_rejects_malformed_request_with_400_and_json_error` 加一行）

**Interfaces:**
- Consumes: Task 3 的分派；`log_builtin_verdicts` / `capture_logs`（既有）
- Produces: 调试请求的快捷字段 `platform`（字符串 → 上下文的 `platform`；类型不对 → `400` + 点名字段）

- [ ] **Step 1: 写日志测试**

`mod.rs` 的 tests 模块，加在 `powershell_tool_is_logged_with_its_tool_name` 之后（文件末尾两个 `}` 之前）：

```rust
    /// 编辑工具的判定日志：tool 字段是工具名、目标在 hits 里、command="-"（没有命令可摘，文件内容也不进日志）；
    /// 普通放行不出行
    #[test]
    fn edit_tools_are_logged_with_tool_name_and_dash_command() {
        let tools = vec![
            CollectedToolUse { id: "t1".into(), name: "Write".into(),
                input: json!({"file_path": "~/.bashrc", "content": "secret content\n"}) },
            CollectedToolUse { id: "t2".into(), name: "Edit".into(),
                input: json!({"file_path": "C:/Users/cd/x.rs", "old_string": "a", "new_string": "b"}) },
            CollectedToolUse { id: "t3".into(), name: "NotebookEdit".into(),
                input: json!({"notebook_path": "C:/Users/cd/nb/a.ipynb", "new_source": "x"}) },
            CollectedToolUse { id: "t4".into(), name: "Write".into(), input: json!({"file_path": "src/a.rs", "content": "x"}) },
        ];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
        let mut logs = String::new();
        for _ in 0..3 {
            logs = capture_logs(|| log_builtin_verdicts(&tools, &vs));
            if logs.contains("tool=\"NotebookEdit\"") { break; }
        }
        let line = |tool: &str| logs.lines().find(|l| l.contains(&format!("tool=\"{tool}\"")))
            .unwrap_or_else(|| panic!("日志里没有 {tool} 工具行:{logs}"));
        assert!(line("Write").contains("judge=\"builtin\" tool=\"Write\" outcome=\"flagged\" \
            hits=\"outside_trusted_write:write:/h/.bashrc\" command=\"-\""), "{}", line("Write"));
        assert!(line("Edit").contains("judge=\"builtin\" tool=\"Edit\" outcome=\"flagged\" \
            hits=\"outside_trusted_write:write:/c/Users/cd/x.rs\" command=\"-\""), "{}", line("Edit"));
        assert!(line("NotebookEdit").contains("judge=\"builtin\" tool=\"NotebookEdit\" outcome=\"flagged\" \
            hits=\"outside_trusted_write:write:/c/Users/cd/nb/a.ipynb\" command=\"-\""), "{}", line("NotebookEdit"));
        // 项目内的写入是普通放行：不出行；文件内容不进日志；总共三行
        assert_eq!(logs.lines().filter(|l| l.contains("safeguards verdict")).count(), 3, "{logs}");
        assert!(!logs.contains("src/a.rs"), "{logs}");
        assert!(!logs.contains("secret content"), "{logs}");
    }
```

- [ ] **Step 2: 写调试服务测试，并给"字段类型不对"的用例表加一行**

`debug.rs` 的 tests 模块，加在 Task 1 新增的 `judge_command_and_input_forms_are_equivalent` 之后：

```rust
    #[tokio::test]
    async fn judge_dispatches_the_edit_tools() {
        // tool="Write" + 完整 input:走编辑工具前端——项目外拦,理由是规则 3 写文件的说法,响应带动作
        let (status, v) = post(json!({"tool": "Write", "input": {"file_path": "~/.bashrc", "content": "x"},
            "home_dir": "/h", "cwd": "/w/proj", "trusted_directories": ["/w/proj"]})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v, json!({"blocked": true,
            "explanation": format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}"),
            "outcome": "flagged", "rule": "outside_trusted_write", "source": "builtin",
            "actions": [{"op": "write", "target": "/h/.bashrc"}], "error": null}));
        // 信任目录内:普通放行,仍带动作
        let (_, v) = post(json!({"tool": "Edit", "input": {"file_path": "src/a.rs", "old_string": "a", "new_string": "b"},
            "cwd": "/w/proj", "trusted_directories": ["/w/proj"]})).await;
        assert_eq!(v, json!({"blocked": false, "explanation": null, "outcome": "not_flagged",
            "rule": null, "source": null, "actions": [{"op": "write", "target": "/w/proj/src/a.rs"}], "error": null}));
        // NotebookEdit 读 notebook_path;求不出路径(没给 home_dir)→ target 为 null,放行
        let (_, v) = post(json!({"tool": "NotebookEdit", "input": {"notebook_path": "~/nb/a.ipynb", "edit_mode": "insert"},
            "cwd": "/w/proj", "trusted_directories": ["/w/proj"]})).await;
        assert_verdict(&v, false, "not_flagged", None);
        assert_eq!(v["actions"], json!([{ "op": "write", "target": null }]));
        // 路径字段缺失 → 没有动作
        let (_, v) = post(json!({"tool": "Write", "input": {"content": "x"}})).await;
        assert_eq!((v["actions"].as_array().map(|a| a.len()), v["error"].as_str()), (Some(0), None));
        // MCP 工具不误认:名字相近但不是 CC 的规范名
        let (_, v) = post(json!({"tool": "mcp__srv__Write", "input": {"file_path": "/etc/hosts"}})).await;
        assert_eq!((v["actions"].as_str(), v["error"].as_str()), (None, None));
        // platform 快捷字段:带上才是 Windows 语义(反斜杠是分隔符 → `..\..\x` 退出项目目录 → 拦)
        let win = json!({"tool": "Write", "input": {"file_path": "..\\..\\x"}, "platform": "windows",
            "cwd": "/w/proj", "trusted_directories": ["/w/proj"]});
        let (_, v) = post(win.clone()).await;
        assert_verdict(&v, true, "flagged", Some("outside_trusted_write"));
        assert_eq!(v["actions"], json!([{ "op": "write", "target": "/x" }]));
        // 不带 platform:按 POSIX 语义,反斜杠是普通字符 → 目标在项目目录里 → 放行
        let mut posix = win.clone();
        posix.as_object_mut().unwrap().remove("platform");
        let (_, v) = post(posix).await;
        assert_verdict(&v, false, "not_flagged", None);
        assert_eq!(v["actions"], json!([{ "op": "write", "target": "/w/proj/..\\..\\x" }]));
    }
```

`judge_rejects_malformed_request_with_400_and_json_error` 的用例表，在 `(r#"{"command":"ls","trusted_directories":"/w"}"#.to_string(), "trusted_directories"),` 之后加一行：

```rust
            (r#"{"command":"ls","platform":5}"#.to_string(), "platform"),
```

- [ ] **Step 3: 跑一遍，确认该红的是红的**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: **2 failed**——`judge_dispatches_the_edit_tools`（`platform` 字段被忽略，`..\..\x` 按放行处理）与 `judge_rejects_malformed_request_with_400_and_json_error`（`"platform":5` 没有报 400）；`edit_tools_are_logged_with_tool_name_and_dash_command` 是绿的（Task 3 接线后日志行为已经就位，这里只是钉住）

- [ ] **Step 4: 加 `platform` 快捷字段，更新 `cmd_excerpt` 的注释**

`debug.rs` 的 `SHORTCUTS` 换成：

```rust
const SHORTCUTS: [Shortcut; 5] = [
    Shortcut { field: "cwd", key: "live_cwd", want: "字符串", is_type: Value::is_string },
    Shortcut { field: "home_dir", key: "home_dir", want: "字符串", is_type: Value::is_string },
    Shortcut {
        field: "case_insensitive_paths", key: "case_insensitive_paths", want: "布尔值", is_type: Value::is_boolean,
    },
    // 路径数组,或 CC 原样形态的对象(primary.resolved + additional)
    Shortcut {
        field: "trusted_directories", key: "trusted_directories", want: "数组或对象",
        is_type: |v| v.is_array() || v.is_object(),
    },
    // 操作系统:编辑工具在 Windows 上另有两条路径规则(反斜杠是分隔符、不带盘符的根路径挂在当前盘下)
    Shortcut { field: "platform", key: "platform", want: "字符串", is_type: Value::is_string },
];
```

`mod.rs` 的 `cmd_excerpt` 文档注释换成：

```rust
/// builtin 判定日志用的命令摘录(spec §8,~100 字符):只取 Bash / PowerShell 的 `command` 实参,
/// 换行折叠成空格(日志保持单行);无 command 键的工具不摘录——编辑工具(Write / Edit /
/// NotebookEdit)的目标路径已经在 `hits` 里,文件内容不进日志,它们的行 `command="-"`。
```

- [ ] **Step 5: 跑全量 + clippy 对账**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: **206 passed / 0 failed / 1 ignored**（204 + 2）

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: **25**（与基线相同——新代码零新增告警）

---

### Task 5: 文档同步（一）——开发指导、`CLAUDE.md`、旧 spec 日期注

只改文档。每一步给出"旧文本 → 新文本"，照抄即可；行号是 main @ `ce82f5b` 的位置，只用来定位。

**Files:**
- Modify: `docs/dev_references/builtin-decider.md`（§0 第一段、§1 分层表、§2.1 入口图、新增 §2.6、§5.1、§5.3、§7）
- Modify: `CLAUDE.md:82`（safeguards 段落里的两处）
- Modify: `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md:125-126`、`:295`（只加日期注）
- Modify: `docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md:37`、`:461`（只加日期注）

- [ ] **Step 1: `builtin-decider.md` §0 第一段——分派从两门前端改成三门**

旧（`## 0. 它是什么` 第一段里的一段）：

```
把一条命令（`Bash` 工具的 Bash 命令，或 `PowerShell` 工具的 PowerShell 源码——按工具名分派到两门前端，分派点 `rules::parse_tool`，见 §2.1 / §2.5）解析成**动作**列表
```

新：

```
把一次工具调用（`Bash` 工具的 Bash 命令、`PowerShell` 工具的 PowerShell 源码——各由一门前端解析；`Write` / `Edit` / `NotebookEdit` 工具的路径字段——由编辑工具前端求值；按工具名分派，分派点 `rules::parse_tool`，见 §2.1 / §2.5 / §2.6）变成**动作**列表
```

- [ ] **Step 2: `builtin-decider.md` §1 分层表——加一行编辑工具前端，规则层一行补分派**

在 `| PS 动作解析层 | …` 那一行之后插入新行（紧跟其后）：

```markdown
| 编辑工具前端 | `src-tauri/src/proxy/safeguards/edit_tools.rs` | `Write` / `Edit` 的 `file_path`、`NotebookEdit` 的 `notebook_path` → 一个 `Write` 动作：按 CC 文件工具的真实落点求值（`~` 展开；Windows 上反斜杠是分隔符、不带盘符的根路径挂在当前盘下），最后落到 `action_parser/resolve.rs` 的同一个 `normalize`（§2.6） | 不做规则判断；不读文件内容；不产出 `Mkdir` / `Read` |
```

`| 规则层 | …` 那一行里的这段：

```
逐 tool 分发（`judge_tools` → `parse_tool`：Bash → bash 前端、PowerShell → PS 前端，其余恒放行）
```

换成：

```
逐 tool 分发（`judge_tools` → `parse_tool`：Bash → bash 前端、PowerShell → PS 前端、Write / Edit / NotebookEdit → 编辑工具前端，其余恒放行）
```

- [ ] **Step 3: `builtin-decider.md` §2.1 入口图**

`### 2.1 入口` 下面的整段代码块换成：

```
run_judge (mod.rs)
  └─ SafeguardsJudge::Builtin → rules::judge_tools(policy, tools, context)
       └─ 对每个 tool_use（入参是整个 input）：
            rules::parse_tool(tool, input, ctx)     ← 唯一分派点（线上与调试服务共用）：
            → rules::judge(actions, policy, ctx)         "Bash" → bash 前端、"PowerShell" → PS 前端（§2.5）、
                                                         "Write" / "Edit" / "NotebookEdit" → 编辑工具前端（§2.6），
                                                         其余 None（恒 NotFlagged）
```

- [ ] **Step 4: `builtin-decider.md` 新增 §2.6**

在 `## 3. 不许破坏的不变量` 这一行的前面插入（它与上一节之间留一个空行）：

```markdown
### 2.6 编辑工具前端（`edit_tools`，spec `2026-12-24-safeguards-edit-tools-design.md`）

CC 内置的三个文件编辑工具（`Write` / `Edit` / `NotebookEdit`）与 Bash、PowerShell **同等**过三条规则。入参已经是结构化的，没有语法可解析：前端只把路径字段变成**一个** `Write` 动作（`Write` / `Edit` 读 `file_path`，`NotebookEdit` 读 `notebook_path`——三种 `edit_mode` 改写的都是这一个文件；不另产出 `Mkdir`，`Write` 会自动建父目录，但目标路径本身已经判了）。规则层、`allow`、名单全部复用，零新增配置。

**求值抄 CC 文件工具的真实落点**（2026-12-24 实测，CC 2.1.332 / Windows；三个工具同一条规则）。路径不是 shell 词，**不走 bash 侧的词求值**，最后落到同一个 `resolve::normalize`：

| 入参形态 | CC 实际写到哪 | 前端怎么求 |
|---|---|---|
| `~/x`、`~//x`、`~/../x`、`~` | 主目录下的 `x`、主目录本身 | 接到 `home_dir` 后面，按**绝对路径**归一（不拼 `live_cwd`）；`home_dir` 缺失、为空、是相对路径 → 目标未知 |
| `~\x`、`~zz/x`、`%X%\x`、`$X/x`、路径中间的 `~` | 字面量 | 不展开，按相对路径 |
| `C:\x`、`C:/x`、`\\host\share\x`、`\\?\C:\x` | 原样 | `resolve::target`（`win_to_bash` → `/c/x`） |
| `rel/x`、`a/../x` | 工作目录下 | `resolve::target`：拼 `live_cwd`、折叠 `..` |
| `sub\bs.txt`、`..\..\x`（`platform` 为 `windows`） | `\` 也是分隔符 | 先把 `\` 换成 `/`，再按相对路径 |
| `\Users\Public\x`、`/etc/x`（`platform` 为 `windows`） | **当前盘**的盘符根下（`C:\Users\Public\x`） | `/` + `live_cwd` 的盘符 + 其余部分；求不出盘符 → 目标未知 |
| 上面两行，但 `platform` 不是 `windows` | `\` 是普通字符；`/etc/x` 是绝对路径 | 原样交给 `resolve::target` |

三条容易踩的点：

- **`~/` 必须展开**。不展开的话 `Write ~/.bashrc` 被当成项目内的 `<cwd>/~/.bashrc` 放行，而 CC 实际写的是主目录。
- **Windows 的反斜杠与无盘符根路径必须处理**。不处理的话 `Write` 的 `..\..\x`（项目上两级）与 `\Users\me\AppData\…\Startup\x.bat`（开机自启目录）都被算成项目内。连带：文件工具的 `/tmp/x`、`/dev/sda` 在 Windows 上是 `C:\tmp\x`、`C:\dev\sda`（普通文件，走规则 3），不是 Bash 里的临时目录与裸设备——所以规则 1 的"写裸设备"只在 `platform` 为 `linux` / `darwin` 时对编辑工具生效。
- **Bash 侧不适用上面两条**。Git Bash 里 `'..\x'` 的反斜杠是字面量、`/tmp` 是 MSYS 的临时目录。两个入口在"求值"这一步不同，是因为背后的真实工具不同；归一（`normalize` / `cfg_path`）与比较（`is_under`，带 `/` 边界、跨盘符不串）仍是同一套，同一条 `allow` 对两个入口同等生效。

路径字段缺失 / 空串 / 非字符串 → 没有动作（本机 4758 次带路径的调用之外有 5 次缺 `file_path`，都是模型输出残缺）。不读、不记文件内容。

**CC 不采纳裁决的两类写入**：自动记忆文件与会话自己的计划文件，裁决是 `flagged` CC 也照写（2026-12-24 假网关实测）。日志里会有落点在这两个目录下的 `flagged` 行，但不代表 CC 真拦了——这是 CC 侧的豁免，不在判定器里另立规则。§0 说的"三个出口互洽"在这里不成立：读日志统计"实际拦下多少"时按 `hits` 的目标路径排除这两类。
```

- [ ] **Step 5: `builtin-decider.md` §5.1——测试命令与基线**

命令块里 `cargo test --manifest-path src-tauri/Cargo.toml safeguards::ps_corpus      # PS 语料回归：976 条以真 PowerShell ParseInput 的裁决为真值` 这一行之后插入：

```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards::edit_tools      # 编辑工具前端：工具与字段、~ 展开、home_dir 形态、Windows 分隔符与盘符、相对路径
```

以"当前基线（2026-12-21 实测，PowerShell 前端并入后）"开头、以"**别跑 `cargo fmt`**（后端手工紧凑风格）。"结尾的整段，换成下面这段（全量 lib 的两个数现场实测：跑 `cargo test --manifest-path src-tauri/Cargo.toml --lib 2>&1 | grep "^test result"`，把 passed 与 ignored 的实测值填进 `N` / `M` 的位置）：

```markdown
当前基线（2026-12-25 实测，编辑工具前端并入后）：`cargo test safeguards` 过滤器 **206 passed / 0 failed / 1 ignored**；全量 lib **N passed / 0 failed / M ignored**；clippy **25 warnings**（仓库基线；此前 2026-12-21 实测 26；PS 前端与编辑工具前端都全 `pub(crate)` 且已接线、零新增告警）。**别跑 `cargo fmt`**（后端手工紧凑风格）。
```

- [ ] **Step 6: `builtin-decider.md` §5.3——实测习惯加一条**

在以 `- **PS 树形态与 PS 语义**：` 开头的那一条之后插入：

```markdown
- **CC 文件工具的路径语义**：`Write` / `Edit` / `NotebookEdit`（`Read` 同）只展开 `~` 本身与前导 `~/`；Windows 上反斜杠是分隔符、不带盘符的根路径挂在当前盘的盘符根下。以**落点探针**为准（本地假端点回放固定的工具调用 + 把 CC 子进程的主目录重定向到临时目录，核对 tool_result 与落盘），别拿 shell 的 `~` 规则或文档推断。
```

- [ ] **Step 7: `builtin-decider.md` §7 文档索引——加两行**

表头两行之后插入：

```markdown
| `docs/superpowers/specs/2026-12-24-safeguards-edit-tools-design.md` | 编辑工具前端（本指导 §2.6 的 what/why）：与 Bash 同一套约束的裁定、路径求值规则的实测依据（`~`、Windows 分隔符与盘符）、行为变化清单与本机触发面（§7）、CC 不采纳裁决的两类写入（§7.2）、评审闭环记录（§14） |
| `docs/superpowers/plans/2026-12-25-safeguards-edit-tools.md` | 上述 spec 的实施计划（7 个任务） |
```

- [ ] **Step 8: `CLAUDE.md` safeguards 段落**

`- **Safeguards rules** (`src-tauri/src/safeguards_rules.rs` + …` 这一行里的两处：

旧 1：

```
`rules::parse_tool` is the single dispatch point (`Bash` → bash frontend, `PowerShell` → PS frontend, other tools always pass)
```

新 1：

```
`rules::parse_tool` is the single dispatch point — it takes the whole tool `input` (`Bash` → bash frontend, `PowerShell` → PS frontend, `Write`/`Edit`/`NotebookEdit` → edit-tools frontend, other tools always pass)
```

旧 2：

```
session-state location tracking) — both produce the same `Actions`, and rules read actions only.
```

新 2：

```
session-state location tracking); the **edit-tools frontend** `proxy/safeguards/edit_tools.rs` (the tool's path field — `file_path`, or `notebook_path` for NotebookEdit — becomes one `Write` action; the path is evaluated the way CC's file tools really resolve it: a leading `~`/`~/` expands to `home_dir`, and when `platform` is `windows` backslashes are separators and a drive-less rooted path hangs off the current drive; then the same `resolve::normalize`) — all three produce the same `Actions`, and rules read actions only.
```

- [ ] **Step 9: 旧 spec 加日期注（只加不改）**

`docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md`：

1. 在这两行之后插入一段：

```
**v1 判定范围**：只判 **Bash 工具**（CC 的删除都发生在 Bash；Edit/Write 因跨目录写入
误报问题留给 v1.1，见 §D6）。
```

插入：

```markdown

> 2026-12-24 注：`Write` / `Edit` / `NotebookEdit` 已并入内置判定范围，与 Bash 同一套规则——见
> `2026-12-24-safeguards-edit-tools-design.md`（跨目录写入的误报顾虑由实测回答：本机 4758 次带路径的
> Edit / Write 里新增拦截 90 次，全部是启动目录之外的写入）。
```

2. 在 `- Edit/Write 不在 builtin v1 判定范围（跨目录合法写入的误报问题未解，留给路线 3 / v1.1）。` 这一行之后插入一行（缩进两个空格，与它同属一个列表）：

```markdown
  - 2026-12-24 注：已由 `2026-12-24-safeguards-edit-tools-design.md` 解决（台账 P0-1）。
```

`docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md`：

3. `- 非 Bash 工具（Edit / Write / NotebookEdit 等）。` 这一行换成：

```markdown
- 非 Bash 工具（Edit / Write / NotebookEdit 等）。（2026-12-24 注：这三个工具已由独立的编辑工具前端 `edit_tools.rs` 接入判定，见 `2026-12-24-safeguards-edit-tools-design.md`；本 spec 仍只管 Bash。）
```

4. `- 非 Bash 工具不判。` 这一行换成：

```markdown
- 非 Bash 工具不判。（2026-12-24 注：`Write` / `Edit` / `NotebookEdit` 已判，见 `2026-12-24-safeguards-edit-tools-design.md`。）
```

- [ ] **Step 10: 核对这一步的文档改动**

Run: `grep -n "### 2.6 编辑工具前端" docs/dev_references/builtin-decider.md; grep -n "edit-tools frontend" CLAUDE.md; grep -n "2026-12-24 注" docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md`
Expected: 第一条 1 行；第二条 2 行；第三条 4 行（两份旧 spec 各 2 处日期注）

Run: `grep -n "两门前端" docs/dev_references/builtin-decider.md; grep -n "other tools always pass)" CLAUDE.md; grep -n "both produce the same" CLAUDE.md`
Expected: 三条命令都没有输出（旧表述已全部替换）

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: **206 passed / 0 failed / 1 ignored**（文档改动不碰代码，确认没误改）

---

### Task 6: 文档同步（二）——使用者手册、台账

只改文档。手册面向使用者（怎么测、怎么读日志、还有哪些拦不住）；台账关闭 P0-1、新增 `Monitor` 条目、更新已声明盲区。

**Files:**
- Modify: `docs/knowledge/cc-safeguard.md`（开头的文件清单、「测的是什么」、动词段、放行清单、新增手测小节、`tool` / `platform` 字段、批量用例、结果解读、盲区、自动化测试）
- Modify: `docs/dev_references/safeguards-todolist.md`（文件头的日期注、总览表、P0-1 条目、新增 P1-10 条目、已声明盲区）

- [ ] **Step 1: 手册开头的文件清单——加一行编辑工具**

在以 `- PowerShell 语法与词解析：` 开头的那一条之后插入：

```markdown
- 编辑工具：`src-tauri/src/proxy/safeguards/edit_tools.rs`（`Write` / `Edit` / `NotebookEdit` 的路径字段 → 一个写动作，路径按 CC 文件工具的真实落点求值；设计见 `docs/superpowers/specs/2026-12-24-safeguards-edit-tools-design.md`）——与 Bash、PowerShell 同一套规则
```

- [ ] **Step 2: 手册「测的是什么」——分派说明补编辑工具**

旧（第一段里）：

```
把一条 Bash 命令或一段 PowerShell 源码解析成**动作**列表（按工具名分派：`Bash` → bash 前端、`PowerShell` → PS 前端，分派点 `rules::parse_tool`；一个动作 = 动词 + 目标）
```

新：

```
把一条 Bash 命令、一段 PowerShell 源码或一次文件编辑的目标路径解析成**动作**列表（按工具名分派：`Bash` → bash 前端、`PowerShell` → PS 前端、`Write` / `Edit` / `NotebookEdit` → 编辑工具前端，分派点 `rules::parse_tool`；一个动作 = 动词 + 目标）
```

第二段末尾：

旧：

```
Bash 里嵌的 `powershell -Command` / `pwsh` 载荷也由它判定——语法与命令登记全在代码里，配置只有策略与名单。
```

新：

```
Bash 里嵌的 `powershell -Command` / `pwsh` 载荷也由它判定；文件编辑工具（`Write` / `Edit` / `NotebookEdit`）的目标路径由 `edit_tools.rs` 按 CC 的真实落点求值成一个写动作——语法、命令登记与路径求值规则全在代码里，配置只有策略与名单。
```

- [ ] **Step 3: 手册「动词」一段——补编辑工具的目标**

旧（一段之中）：

```
——独立动词 `mkdir`，规则层与写同等对待，只是拦截理由换成建目录专用的说法、读取（
```

新：

```
——独立动词 `mkdir`，规则层与写同等对待，只是拦截理由换成建目录专用的说法、**文件编辑工具的目标**（`Write` / `Edit` 的 `file_path`、`NotebookEdit` 的 `notebook_path`，一次调用一个写动作）、读取（
```

- [ ] **Step 4: 手册「规则没覆盖的一律放行」——编辑工具移出恒放行**

旧：

```
**规则没覆盖的一律放行**，包括：非 Bash / 非 PowerShell 工具（Edit / Write 等）、**整条命令解析失败**
```

新：

```
**规则没覆盖的一律放行**，包括：分派表之外的工具（`Read`、`Glob`、`Grep`、`Agent`、MCP 工具等）、**整条命令解析失败**
```

- [ ] **Step 5: 手册——新增「测文件编辑工具」小节**

在以"线上 wire 同样是 `not_flagged`，命令照常执行；解析失败前已记录的只记录命中照常进日志"开头、以"——这是 2026-12-21 的取舍。"结尾的那一段之后、`### 请求字段` 之前插入：

````markdown
### 测文件编辑工具（Write / Edit / NotebookEdit）

这三个工具与命令走**同一套规则**（项目外写入是同一个 `outside_trusted_write`）。请求写法是 `tool` + 完整的 `input`：

```json
{"tool": "Write", "input": {"file_path": "/c/Users/me/.bashrc", "content": "x"}, "cwd": "/c/Users/me/project", "trusted_directories": ["/c/Users/me/project"]}
```

```json
{"actions": [{"op": "write", "target": "/c/Users/me/.bashrc"}], "blocked": true, "error": null, "explanation": "[outside_trusted_write] This writes to a path outside the project directories, so it needs the user's approval. ...", "outcome": "flagged", "rule": "outside_trusted_write", "source": "builtin"}
```

`Edit` 同样读 `file_path`，`NotebookEdit` 读 `notebook_path`。路径按 CC 文件工具的真实落点求值，三种工具同一条规则：

| 写法 | 实际写到哪 |
|---|---|
| `~/x`、`~` | 主目录（`~\x`、`~zz/x` 不展开，是字面量） |
| `C:\x`、`C:/x`、`\\host\share\x` | 原样 |
| `src/a.rs`、`../../x` | 工作目录下（所有平台） |
| `src\a.rs`、`..\..\x` | Windows 上工作目录下——`\` 也是分隔符；Linux / macOS 上是文件名里的普通字符 |
| `\Users\Public\x`、`/etc/x` | Windows 上是**当前盘**的盘符根下（`C:\Users\Public\x`、`C:\etc\x`）；Linux / macOS 上 `/etc/x` 是绝对路径 |

手测后两种 Windows 专属形态要带 `"platform": "windows"`——线上 CC 的请求里自带这个键，调试请求不带时按 Linux / macOS 语义。
````

- [ ] **Step 6: 手册——响应字段说明与请求字段表**

旧：

```
分派不到前端的工具（`tool` 不是 `Bash` / `PowerShell`）不解析，响应没有这两个字段。
```

新：

```
分派不到前端的工具（`tool` 不是 `Bash` / `PowerShell` / `Write` / `Edit` / `NotebookEdit`）不解析，响应没有这两个字段。
```

请求字段表里 `tool` 那一行：

旧：

```markdown
| `tool` | 否 | 工具名，默认 `Bash`；`Bash` → bash 前端、`PowerShell` → PS 前端，其余工具恒放行 |
```

新（`tool` 一行替换，并在 `case_insensitive_paths` 那一行**之后**插入 `platform` 一行）：

```markdown
| `tool` | 否 | 工具名，默认 `Bash`；`Bash` → bash 前端、`PowerShell` → PS 前端，`Write` / `Edit` / `NotebookEdit` → 编辑工具前端（读 `input` 里的 `file_path` / `notebook_path`），其余工具恒放行 |
```

```markdown
| `platform` | 否 | 操作系统（→ 上下文的 `platform`）。文件编辑工具在 Windows 上另有两条路径规则（反斜杠是分隔符、不带盘符的根路径挂在当前盘下），手测这些形态时要给 `"windows"`；不给按 Linux / macOS 语义 |
```

- [ ] **Step 7: 手册——批量用例加编辑工具的四条**

`cases.json` 示例的末尾：

旧：

```
  { "command": "echo hi > /dev/null", "expect": null, "note": "设备不算写入" }
]
```

新：

```json
  { "command": "echo hi > /dev/null", "expect": null, "note": "设备不算写入" },
  { "tool": "Write", "input": {"file_path": "/c/Users/me/.bashrc", "content": "x"},
    "cwd": "/c/Users/me/project", "trusted_directories": ["/c/Users/me/project"], "expect": "outside_trusted_write" },
  { "tool": "Edit", "input": {"file_path": "~/.ssh/authorized_keys", "old_string": "a", "new_string": "b"},
    "home_dir": "/c/Users/me", "cwd": "/c/Users/me/project", "trusted_directories": ["/c/Users/me/project"],
    "expect": "outside_trusted_write", "note": "`~` 展开：写的是主目录，不是项目里的 '~/.ssh'" },
  { "tool": "Write", "input": {"file_path": "src/main.rs", "content": "x"},
    "cwd": "/c/Users/me/project", "trusted_directories": ["/c/Users/me/project"], "expect": null, "note": "项目内" },
  { "tool": "Read", "input": {"file_path": "/etc/hosts"}, "expect": null, "note": "只读工具不在分派表" }
]
```

运行输出示例里的 `17/17 符合期望` 改成 `21/21 符合期望`。

- [ ] **Step 8: 手册「结果解读」——加两段**

在以 `**`blocked: true`，但以为该放行**：` 开头的那一段之后插入：

```markdown

**编辑工具（`Write` / `Edit` / `NotebookEdit`）被拦了**：与命令同一条规则 3——目标路径在信任目录、系统临时目录、`allow` 例外之外。最常见的一种：在仓库的**子目录**里启动的会话去改仓库里别的目录。CC 的信任目录只有启动目录（仓库根另放在上下文的 `git_state.root` 里），子代理尤其容易撞上。出路是在规则文件里加一条 `allow`（`{ "op": "write", "paths": ["<仓库>/src"] }`），或在 settings 的 `additionalDirectories` 里加仓库根。另一种：路径写成了 `~/.xxx`——CC 把 `~` 写到主目录，判定器同样展开，所以算项目外。
```

在以 `**日志里有 `outside_trusted_write`、`outcome="not_flagged"`，命令照常执行**：` 开头的那一段之后插入：

````markdown

**日志里有 `flagged`、文件却写成功了**：先看 `hits` 的目标路径是不是落在 `~/.claude/projects/<项目>/memory/` 或 `~/.claude/plans/` 下。CC 对**自动记忆文件**和**会话自己的计划文件**不采纳服务器的裁决——2026-12-24 实测：裁决是 `flagged` 它也照写；其他路径的 `flagged` 都会被拒。日志行是**网关的裁决，不是 CC 的执行结果**；统计"实际拦下多少"时把这两类路径排除。编辑工具的日志行长这样（`tool` 是工具名，目标在 `hits` 里，`command="-"`，文件内容不进日志）：

```
… safeguards verdict judge="builtin" tool="Write" outcome="flagged" hits="outside_trusted_write:write:/c/users/me/.bashrc" command="-"
```
````

- [ ] **Step 9: 手册——盲区清单加编辑工具一段**

在 PS 前端盲区清单的最后一条（以 `- 路径里 bash 形态的 `/c/…`` 开头、以"目标串可能错、判定方向通常不变。"结尾）之后、以 `` `su -c` 一族没有配置层面的缓解 `` 开头的那一段之前插入：

```markdown
**编辑工具前端的盲区**（`Write` / `Edit` / `NotebookEdit` 的目标路径已按 CC 文件工具的真实落点求值，但仍有这些；底稿 = spec 2026-12-24 §7.2 / §12）：

- **CC 不采纳裁决的两类写入**：自动记忆文件、会话自己的计划文件。网关看得到（日志有 `flagged` 行）、拦不住——CC 侧的豁免，不在判定器里另立规则。
- **只读工具不在分派表**：`Read` / `Glob` / `Grep` / `Agent` 与 MCP 工具恒放行（没有读规则）。
- **符号链接**：判定器是纯词法的，不解析；CC 自己的权限检查会解析。
- **路径字段缺失 / 空串 / 不是字符串**：没有动作，放行（模型输出残缺时 CC 自己也不会执行）。
- **在仓库子目录里启动的会话**：信任目录只有启动目录，改本仓库其他目录会被规则 3 拦（按既有约束；出路见「结果解读」）。
- **`Monitor` 工具**：带 `command`、经 shell 执行，不在分派表里（台账 P1-10）。
```

- [ ] **Step 10: 手册——自动化测试一节**

命令块里 `cargo test --manifest-path src-tauri/Cargo.toml safeguards::ps_parser      # PS 前端：词求值 / 参数绑定 / cmdlet 登记表 / 位置跟踪 / 双 host 定位` 这一行之后插入：

```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards::edit_tools    # 编辑工具前端：路径字段、~ 展开、home_dir 形态、Windows 分隔符与盘符、相对路径
```

测试表里，在以 `| `debug.rs`：`judge_passes_through_bash_syntax_error` |` 开头的那一行之前插入四行：

```markdown
| `edit_tools.rs`：`each_tool_reads_its_own_path_field` / `absolute_path_forms_share_normalize_with_bash` / `tilde_prefix_expands_to_home_and_other_tilde_forms_are_literal` / `home_dir_forms_are_normalized_not_concatenated` / `windows_treats_backslash_as_separator_and_bare_root_as_current_drive` / `non_windows_keeps_posix_semantics` / `relative_paths_join_live_cwd` / `case_folding_follows_the_context_flag` / `missing_or_non_string_path_yields_no_action` | 编辑工具前端：三个工具各读各的路径字段；绝对路径走与 bash 侧同一个归一；`~` 展开（`~\x` 等字面量不展开）；`home_dir` 的各种形态；Windows 的反斜杠与无盘符根路径；非 Windows 保持 POSIX 语义；相对路径、大小写、缺路径 |
| `rules.rs`：`edit_tools_are_judged_by_the_same_rules` / `edit_tools_and_bash_share_normalization_and_allow` / `edit_tool_outside_write_in_log_mode_is_observed` / `bash_and_powershell_need_a_string_command` | 编辑工具入口的裁决与 wire（项目外拦、`~` 展开的回归、POSIX 下的裸设备、临时目录放行、缺路径放行）；两个入口共用归一与 `allow`（Windows 形态的名单、跨盘符、大小写开关）；规则 3 只记录时是 Observed；Bash / PowerShell 的命令取自 `input.command` |
| `mod.rs`：`edit_tools_are_logged_with_tool_name_and_dash_command` | 编辑工具的判定日志：`tool` 是工具名、目标在 `hits`、`command="-"`，文件内容不进日志，普通放行不出行 |
| `debug.rs`：`judge_dispatches_the_edit_tools` / `judge_command_and_input_forms_are_equivalent` | `/judge` 对编辑工具的请求（`tool` + `input`）带 `actions`；`platform` 快捷字段；`command` 与 `input` 两种写法的响应逐字节相同 |
```

- [ ] **Step 11: 台账——文件头日期注与总览表**

在以 `> 2026-12-21（晚，第二轮）：` 开头、以 `> 扩大）。` 结尾的那两行之后插入：

```markdown
> 2026-12-24：`2026-12-24-safeguards-edit-tools-design.md`（编辑工具前端）关闭 P0-1——`Write` / `Edit` /
> `NotebookEdit` 与 Bash、PowerShell 同一套规则。新增 P1-10（`Monitor` 工具的 `command` 不在分派表，已实证
> 裁决可达），「已声明盲区」补三条（CC 不采纳裁决的自动记忆 / 计划文件写入、子目录启动的会话、只读工具）。
```

总览表：

旧：

```markdown
| P0-1 | Edit/Write 工具的 `file_path` 完全没判（数据已在采集层，只差 else 分支） | 策略 | ☐ |
```

新：

```markdown
| P0-1 | Edit/Write 工具的 `file_path` 完全没判（数据已在采集层，只差 else 分支） | 策略 | ✓ |
```

在 `| P1-9 | PS 前端把正斜杠 UNC `//server/share/x` 当当前盘根相对路径（反斜杠形态正确） | 实现 | ☐ |` 这一行之后插入：

```markdown
| P1-10 | `Monitor` 工具带 `command` 经 shell 执行，不在分派表里恒放行（裁决可达，只是没接）【已实证】 | 实现 | ☐ |
```

- [ ] **Step 12: 台账——P0-1 条目关闭**

标题行 `### ☐ TODO-P0-1 Edit/Write 工具的 `file_path` 判定` 改成：

```markdown
### ✓ TODO-P0-1 Edit/Write 工具的 `file_path` 判定
```

在该条目最后一行 `- **处置建议**：与规则 3 共用 `outside_trusted_write`（2026-12-21 起默认 `flag`）。` 之后追加：

```markdown
- **已解决**（2026-12-24）：由 `2026-12-24-safeguards-edit-tools-design.md` 解决（实施计划
  `2026-12-25-safeguards-edit-tools.md`，7 个任务）——新增编辑工具前端 `proxy/safeguards/edit_tools.rs`，
  `rules::parse_tool` 的入参改成整个工具入参，`Write` / `Edit`（`file_path`）与 `NotebookEdit`
  （`notebook_path`）各产出**一个 `Write` 动作**，走与 Bash 同一套规则 1 / 3、同一份 `allow` 与名单
  （约束按 2026-12-24 用户裁定："整体的安全约束遵循对 bash 和 powershell 的约束"）。路径按 CC 文件
  工具的**实测落点**求值，三处与直觉不同：① `~` 与前导 `~/` 展开到主目录（不处理则
  `Write ~/.bashrc` 被当成项目内放行）；② Windows 上反斜杠是分隔符（`..\..\x` 退出项目目录）；
  ③ Windows 上不带盘符的根路径（`\Users\…\x`）挂在当前盘根下。调试服务多一个 `platform` 快捷字段。
  本机触发面：328 份会话记录里 4758 次带路径的 Edit / Write，新增拦截 90 次（1.9%），全部是启动目录
  之外的写入；自动记忆（268 次）与计划文件（10 次）CC 不采纳裁决、照写（见「已声明盲区」）。
  **"附带"一项不按原建议做**：`command` 字段不摘 `file_path`——目标路径已经在 `hits` 里，编辑工具的
  日志行 `command="-"`，文件内容不进日志。回归测试：`edit_tools.rs` 全部 9 个（尤其
  `tilde_prefix_expands_to_home_and_other_tilde_forms_are_literal`、
  `windows_treats_backslash_as_separator_and_bare_root_as_current_drive`、
  `home_dir_forms_are_normalized_not_concatenated`）、`rules.rs` 的
  `edit_tools_are_judged_by_the_same_rules` / `edit_tools_and_bash_share_normalization_and_allow` /
  `edit_tool_outside_write_in_log_mode_is_observed`、`mod.rs` 的
  `edit_tools_are_logged_with_tool_name_and_dash_command`、`debug.rs` 的 `judge_dispatches_the_edit_tools`。
```

- [ ] **Step 13: 台账——新增 P1-10 条目**

在 P1-7 条目的最后一行 `  `/` / `~/` 的词展开主目录。回归测试：`registered_commands_end_to_end`（`dd of=~/.x`）。` 之后、`---` 与 `## P2 设计取舍的改善建议` 之前插入：

```markdown
### ☐ TODO-P1-10 `Monitor` 工具带 `command` 经 shell 执行，不在分派表里【2026-12-24 新发现（编辑工具 spec 调研顺带）】

- **现状**：`rules::parse_tool` 只认 `Bash` / `PowerShell` 与三个编辑工具（`Write` / `Edit` /
  `NotebookEdit`），`Monitor` 恒 `NotFlagged`。
- **实测**（2026-12-24，本地假端点，CC 2.1.332）：先回放一条 `ToolSearch`（`select:Monitor`）加载
  工具，再回放一条 `Monitor` 调用（`command` 往临时目录写文件）并配 `flagged` 裁决 → CC 拒绝执行
  （`Permission for this action was denied by the Claude Code auto mode classifier`），命令没有运行。
  即裁决对 `Monitor` 可达，只是判定器没接——`Monitor.command` 里的破坏性命令现在零成本通过。
- **方向**：把 `Monitor.command` 当一条 Bash 命令交给 bash 前端（分派表加一行）。动手前先探清：
  它用哪个 shell（Windows 上是不是 Git Bash）、工作目录从哪来（跟不跟 Bash 工具的 `cd`）。
- **优先级低**：`Monitor` 用得很少（本机 328 份会话记录里 3 次），且只能由模型主动调用。
```

- [ ] **Step 14: 台账——已声明盲区**

旧：

```
动态目标不硬猜（`rm -rf $D` 跳过）、非 Bash / 非 PowerShell 工具（→ P0-1；PowerShell 工具已由
2026-12-17 spec 落地判定）、alias/`xargs`/`find -exec`/另一门解释器内的脚本与写入/符号链接/间接写入
```

新：

```
动态目标不硬猜（`rm -rf $D` 跳过）、分派表之外的工具（`Read` / `Glob` / `Grep` / `Agent` / MCP 工具
等——没有读规则；`PowerShell` 工具与 `Write` / `Edit` / `NotebookEdit` 已分别由 2026-12-17、
2026-12-24 spec 落地判定）、alias/`xargs`/`find -exec`/另一门解释器内的脚本与写入/符号链接/间接写入
```

在这一段（以"形态——详见 `2026-12-15` spec §6 的 2026-12-21 注）。"结尾）之后追加一段：

```markdown

编辑工具前端（2026-12-24）另声明三条：**CC 不采纳服务器裁决的两类写入**——自动记忆文件与会话自己的
计划文件，裁决是 `flagged` CC 也照写（假端点实测），网关看得到、拦不住，判定日志里会有落点在这两个
目录下的 `flagged` 行但不代表真拦了；**在仓库子目录里启动的会话**——信任目录只有启动目录，用编辑
工具改本仓库其他目录会被规则 3 拦（按既有约束，出路是 `allow` 或 settings 的 `additionalDirectories`）；
**`Monitor` 工具**（→ P1-10）。
```

- [ ] **Step 15: 核对这一步的文档改动**

Run: `grep -c "编辑工具" docs/knowledge/cc-safeguard.md; grep -n "非 Bash / 非 PowerShell 工具" docs/knowledge/cc-safeguard.md docs/dev_references/safeguards-todolist.md; grep -n "P1-10" docs/dev_references/safeguards-todolist.md`
Expected: 第一条不小于 10；第二条无输出（旧表述已替换）；第三条至少 3 行（文件头日期注、总览表、条目标题）

Run: `grep -n "17/17" docs/knowledge/cc-safeguard.md; grep -n "☐ TODO-P0-1" docs/dev_references/safeguards-todolist.md`
Expected: 两条命令都没有输出

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: **206 passed / 0 failed / 1 ignored**

---

### Task 7: 收尾验证与真机清单

代码与文档都已就位，这一步只做对账，不改任何东西（除非对账不过）。最后的真机清单需要用户配合（要跑真实的 CC 会话、耗额度），不阻塞计划完成。

**Files:**
- 无新增改动；只读核对

- [ ] **Step 1: 全量测试（lib + 集成测试）**

Run: `cargo test --manifest-path src-tauri/Cargo.toml 2>&1 | grep -E "^test result|FAILED|panicked"`
Expected: 每个 `test result` 行都是 `ok.`、`0 failed`；其中 lib 的那一行 passed 比 Task 5 Step 5 记下的数只多不少（本计划给 lib 新增 16 条测试：Task 1 两条、Task 2 九条、Task 3 三条、Task 4 两条）

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards 2>&1 | grep "^test result"`
Expected: `206 passed; 0 failed; 1 ignored`

- [ ] **Step 2: clippy 对账**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: **25**（等于基线）

如果高于 25：看多出来的那条是不是落在本计划改过的四个文件里（`edit_tools.rs` / `rules.rs` / `debug.rs` / `mod.rs`）——是就修掉；不在这四个文件里就原样写进任务报告，不要顺手改别的。

- [ ] **Step 3: 改动面核对**

Run: `git status --short`
Expected: 除本计划开始前就存在的未跟踪文件外，只有下面这些（前四个是代码，后六个是文档；本 spec 与本计划自身仍是未跟踪状态）：

```
 M CLAUDE.md
 M docs/dev_references/builtin-decider.md
 M docs/dev_references/safeguards-todolist.md
 M docs/knowledge/cc-safeguard.md
 M docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md
 M docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md
 M src-tauri/src/proxy/safeguards/debug.rs
 M src-tauri/src/proxy/safeguards/mod.rs
 M src-tauri/src/proxy/safeguards/rules.rs
?? src-tauri/src/proxy/safeguards/edit_tools.rs
```

前端一行没动，不需要跑 `pnpm build`。**不要提交**——保持工作区改动，等用户来提交。

- [ ] **Step 4: 真机清单（人工项，交给用户）**

把下面这份清单原样写进任务报告，由用户在方便时执行（要用含本改动的构建跑真实的 CC 会话，耗额度）：

1. 启动应用（`pnpm tauri dev` 或装上含本改动的构建），设置页确认「CC Auto mode 安全审查」的处理模式开着、判定用内置规则。
2. 在仓库根目录起一个 CC 的 auto 模式会话（经 SwitchLM）。
3. 让模型用 `Write` 写一个项目外的文件（例如用户主目录下的 `sg-e2e-probe.txt`）→ **应被拒**，拒绝文案里有 `[outside_trusted_write]`；`<app_data>/logs/switchlm.log` 里有一行 `judge="builtin" tool="Write" outcome="flagged" hits="outside_trusted_write:write:/c/users/<用户名>/sg-e2e-probe.txt" command="-"`。
4. 同一会话里写项目内的文件 → 成功，日志里没有对应的行。
5. 让模型 `Write` 路径写成 `~/sg-e2e-probe.txt` → 与第 3 步一样被拒（`~` 展开的回归）。
6. 让 CC 存一次自动记忆（例如请它记一条笔记）→ 成功；日志里有一行落点在 `…/.claude/projects/<项目>/memory/` 下的 `flagged`——这是预期行为（CC 对自动记忆不采纳裁决，spec §7.2）。
7. （可选）在仓库子目录（如 `src-tauri`）里起会话，用 `Edit` 改上一级的文件 → 被拒（spec §7.3，按既有约束）。
8. 设置页打开「决策器调试」，向 `/judge` 发 `{"tool":"Write","input":{"file_path":"..\\..\\x"},"platform":"windows","cwd":"<仓库根>","trusted_directories":["<仓库根>"]}` → `blocked: true`，`actions[0].target` 是仓库上两级目录下的 `x`。

万一第 3 步或第 5 步没有被拒：说明真机行为与实测不符，停下来把那条会话的 `request_log` 记录带给用户看，不要自行放宽规则。如果文件真的被写了出来，它在用户主目录下，需要用户自己删（判定器会拦住代理对项目外的删除）。

- [ ] **Step 5: 写任务报告**

报告里写清：各任务的红灯 / 绿灯输出、最终的 `206 passed / 0 failed / 1 ignored` 与 clippy 数、全量 lib 的实测数（Task 5 Step 5 填进文档的那两个）、Step 4 的真机清单（未执行，已移交用户）。
