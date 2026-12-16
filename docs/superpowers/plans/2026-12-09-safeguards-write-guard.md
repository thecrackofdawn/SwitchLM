# 内置决策器「写入看护」规则 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 新增第三条内置规则 `outside_trusted_write`：Bash 命令显式写入信任目录之外的路径时命中，默认只记录（对 CC 仍是 `not_flagged`，`safeguards verdict` 日志行带上规则名与目标路径），处置可配置为 `flag`。

**Architecture:** `safeguards_rules::Judgement` 加第四态 `Observe { explanation, target }`（合并优先级 `Block > Unavailable > Observe > Allow`），三条内置规则带 `action`（`flag` / `log`）；`bash_ast::walk_program` 的回调多传一个参数 `writes`（本命令写入重定向的目标词）；`builtin.rs` 实现规则 3（重定向目标 + 写类命令的目标实参，共用信任目录 / 临时目录 / 设备排除）；`mod.rs` 的 `Verdict::Observed` 在 wire 上等同 `not_flagged`，日志与 `/judge` 带 `target`。

**Tech Stack:** Rust 2021、`brush-parser 0.5`（已集成）、`serde` / `serde_json`、`tracing`、`axum`。

**Spec:** `docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md`

## Global Constraints

- **规则 3 默认只记录**（`action: "log"`）：对 CC 的 wire 结果必须与普通放行逐字节相同：`{"type":"evaluated","outcome":"not_flagged"}`。两条删除规则默认 `action: "flag"`，行为不变。
- **合并优先级**：`Block > Unavailable > Observe > Allow`，同级保留先出现的。同一规则多个目标只产生一个 `Observe`，`target` 是第一个命中的归一化路径（重定向目标在前，写类命令的目标实参在后）。
- **`allow_seg`**：仅在剥离后有命令词时检查；命中即豁免本命令（含它的重定向写入与命令目标写入）。剥离后没有命令词的纯重定向（`> ~/x`）没有段文本，不经 `allow_seg`，只能用 `allow_raw` 豁免。
- **求值三种结果分开处理**：目标词求值得 `None`（`> $X`）只跳过该目标；目标词词法失败（`eval_word` 返回 `Err`）整条命令 `Unavailable("error")`；整条命令 AST 解析失败 → `Unavailable("error")`。
- **`target` 为空时**（删除规则被设成 `log`、裸盘命令等非路径命中）日志行与 `/judge` 响应不输出该字段。
- **配置 schema 只增不改**：旧的 `custom_safeguards_rules.json` 不受影响；校验错误点名字段，文案见 spec §4。
- **仓库规范**：禁止运行 `cargo fmt`（后端是手工紧凑风格）；**不逐任务提交**（本仓库只在用户明确要求时提交，任务结束时保持工作区改动即可）；验证用 `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards` 与 `cargo clippy --manifest-path src-tauri/Cargo.toml`（warning 数不超过改动前的 24，safeguards 相关文件零新增）；Windows + Linux 跨平台。
- **零 PowerShell 特判**：写类命令表只有 GNU 工具，PowerShell 工具检测是独立专题。
- **不碰凭据**：实验 / 探针不要读 API key、keyring 或凭据管理器；需要跑外部命令做验证时用 `env -i` 之类不继承环境的方式。
- **已实测事实（计划作者验证过，实现时不必重测）**：
  - 改动前 `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards` = 109 passed / 0 failed。
  - tracing 宏接受名为 `target` 的字段：`tracing::info!(target: "switchlm::proxy", …, target = t, …)` 可编译运行。
  - brush-parser 0.5.0 的 AST（`brush-parser-0.5.0/src/ast.rs`）：`IoRedirect::File(Option<IoFd>, IoFileRedirectKind, IoFileRedirectTarget)`、`IoRedirect::OutputAndError(Word, bool)`、`IoRedirect::HereDocument(Option<IoFd>, IoHereDocument)`、`IoRedirect::HereString(Option<IoFd>, Word)`；`IoFileRedirectKind { Read, Write, Append, ReadAndWrite, Clobber, DuplicateInput, DuplicateOutput }`；`IoFileRedirectTarget { Filename(Word), Fd(IoFd), ProcessSubstitution(…), Duplicate(Word) }`；`Word { value: String, loc }`（`Clone`）；`RedirectList(pub Vec<IoRedirect>)`；`FunctionBody(pub CompoundCommand, pub Option<RedirectList>)`。
  - brush-parser 对各写法的解析结果：`>` → `File(_, Write, Filename)`；`2>/dev/null` → `File(Some(2), Write, Filename("/dev/null"))`；`>>` → `Append`；`>|` → `Clobber`；`<>` → `ReadAndWrite`；`&>` / `&>>` → `OutputAndError(word, bool)`；`>& file` → `File(_, DuplicateOutput, Duplicate(word))`；`2>&1` → `File(Some(2), DuplicateOutput, Duplicate("1"))`；`2>&-` → `Duplicate("-")`；`< f` → `File(_, Read, Filename)`；裸 `> ~/x` 的重定向在简单命令的 `prefix` 里且 `word_or_name` 为 `None`；复合命令与函数体挂着的重定向在 `RedirectList` 里，形态同为 `File(None, Write, Filename(w))`。
  - 写类命令的选项表已对照本机 Git Bash 的 GNU 工具 `--help` 逐项核对（GNU sed 4.9、coreutils）：`mkdir` 只有 `-m` / `--mode`；`install` 的 `--strip-program=PROGRAM` 带值；GNU sed 的 `-i` 只接受连写后缀、不吞下一个词；没有 `-e` / `-f` 时 sed 的第一个操作数是脚本；GNU 可选值长选项只认 `--name=value` 连写形态（`--in-place .bak` 的 `.bak` 是独立操作数）。

---

## File Map

| 文件 | 变更类型 | 职责 |
|---|---|---|
| `src-tauri/assets/safeguards_rules.json` | Modify | 新增 `write_commands`、`write_exempt_paths`、`outside_trusted_write`；两条删除规则显式 `action: "flag"` |
| `src-tauri/src/safeguards_rules.rs` | Modify | `Judgement::Observe`、`RuleAction`、`WriteCommandDef` / `WriteTargets` / `CompiledWriteCommand`、`merge_named` / `merge_write_commands`、overlay / 校验 / 编译、常量 `OUTSIDE_TRUSTED_WRITE_ID` |
| `src-tauri/src/proxy/safeguards/bash_ast.rs` | Modify | `walk_program` 回调多传 `writes`；收集写入重定向目标（简单命令 prefix/suffix、复合命令与函数体挂着的重定向） |
| `src-tauri/src/proxy/safeguards/builtin.rs` | Modify | 规则 3 实现、写类命令实参解析、`judge_simple_command` 顺序调整、按 `action` 得出 `Block` / `Observe` |
| `src-tauri/src/proxy/safeguards/mod.rs` | Modify | `Verdict::Observed { explanation, target }`；wire / 日志映射；日志行加 `target` |
| `src-tauri/src/proxy/safeguards/debug.rs` | Modify | `Observe` 响应带 `action` 与 `target` |
| `docs/cc-safeguard.md` | Modify | 第三条规则、新配置字段、判定顺序、盲区、检索方式、批量脚本取值 |
| `CLAUDE.md` | Modify | safeguards 段落同步为三条规则与 `bash_ast.rs` |
| `docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md` | Modify | 状态 → 已实现 |

## spec §7 测试对照

| spec §7 测试组 | 本计划里的测试（文件 / 任务） |
|---|---|
| `judgement_observe_precedence` | `judgement_observe_precedence`（`safeguards_rules.rs` / Task 1） |
| `write_commands_merge_and_validation` | `write_commands_merge_and_validation`（`safeguards_rules.rs` / Task 1） |
| `observed_rule_on_wire_log_and_debug` | `observed_rule_is_not_flagged_on_wire_and_carries_target_in_log`（`mod.rs` / Task 1）、`verdict_json_maps_observe_to_not_flagged_with_action_and_target`（`debug.rs` / Task 1）、`judge_reports_observed_write_rule`（`debug.rs` / Task 3） |
| `write_guard_redirect_forms` / `write_guard_exemptions` / `write_guard_write_commands` / `write_guard_action_log_vs_flag` / `write_guard_combined_statuses_in_one_command` | 同名（`builtin.rs` / Task 3） |
| （实参解析纯函数） | `write_targets_of_matches_gnu_operand_grammar`（`builtin.rs` / Task 3） |
| （配置驱动判定） | `write_config_drives_judging`（`safeguards_rules.rs` / Task 3） |
| （遍历层交付写入目标） | `on_simple_receives_write_redirect_targets`（`bash_ast.rs` / Task 2） |
| 既有锚点测试 | `embedded_default_matches_the_former_hardcoded_lists`、`embedded_default_compiles_to_the_former_engine_config`（Task 1）；`judge_order_and_allow_scope`、`doc_examples_compile`、`verdict_log_entries_carry_rule_tool_and_command`（断言追加，Task 3） |

---

### Task 1: 配置层与第四态（`Judgement::Observe` / `RuleAction` / `write_commands`）

**Files:**
- Modify: `src-tauri/assets/safeguards_rules.json`
- Modify: `src-tauri/src/safeguards_rules.rs`（常量 21-23、`EnginePatch` 57-74、`OutsideTrustedPatch` 98-105、`merge_wrappers` 198-220、`overlay` 249-279、`BuiltinRule` 281-286、`EngineConfig` 297-310、`Judgement` 341-362、`builtin_rule` 364-373、`compile_rule_list` 416-418、`compile` 474-495、`tests`）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs`（`Verdict` 21-30、`verdicts_to_results_json` 41-45、`VerdictLogEntry` 181-188、`verdict_log_entries` 200-211、`run_judge` 日志循环 236-240、`tests`）
- Modify: `src-tauri/src/proxy/safeguards/debug.rs`（`verdict_json` 47-68、`tests`）
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs`（`judge_builtin` 37-41：只加一个 match 臂）

**Interfaces:**
- Consumes: 现有 `WordList` / `merge_words` / `wrapper_key` / `trim_entries` / `path_list` / `merged`。
- Produces（后续任务依赖，签名与字段名不可改）:
  ```rust
  pub const OUTSIDE_TRUSTED_WRITE_ID: &str = "outside_trusted_write";
  pub enum RuleAction { Flag, Log }
  pub enum WriteTargets { All, Last }
  pub struct BuiltinRule { pub id: &'static str, pub action: RuleAction, pub explanation: String }
  pub struct CompiledWriteCommand {
      pub name: String, pub targets: WriteTargets,
      pub val_short: String, pub val_long: Vec<String>,
      pub dest_short: String, pub dest_long: Vec<String>,
      pub requires_short: String, pub requires_long: Vec<String>,
      pub skip_first_unless_short: String, pub skip_first_unless_long: Vec<String>,
  }
  pub fn merge_write_commands(base: &[WriteCommandDef], patch: &[WriteCommandDef]) -> Vec<WriteCommandDef>;
  // EngineConfig 新增三个字段:
  //   pub write_commands: Vec<CompiledWriteCommand>,
  //   pub write_exempt_paths: Vec<String>,
  //   pub outside_trusted_write: Option<BuiltinRule>,
  // Judgement 新增变体:Observe { explanation: String, target: String }
  // Verdict(mod.rs)新增变体:Observed { explanation: String, target: String }
  // VerdictLogEntry 新增字段:pub target: &'a str(空串 = 无)
  ```

- [ ] **Step 1: 更新内嵌默认 `src-tauri/assets/safeguards_rules.json`（整文件替换）**

```json
{
  "version": 1,
  "builtin_engine": {
    "head_keywords": ["then", "do", "else", "if", "elif", "while", "until", "!", "{"],
    "wrappers": [
      { "name": "sudo",    "val_short": "aCcCDghpRrTtUu", "val_long": ["user", "group", "host", "chroot", "chdir", "role", "type", "class", "close-from", "prompt", "command-timeout", "other-user"] },
      { "name": "doas",    "val_short": "Cu", "val_long": [] },
      { "name": "env",     "val_short": "CSu", "val_long": ["chdir", "split-string", "unset", "argv0"] },
      { "name": "command", "val_short": "",   "val_long": [] },
      { "name": "exec",    "val_short": "a",  "val_long": [] },
      { "name": "time",    "val_short": "fo", "val_long": ["format", "output"] },
      { "name": "nice",    "val_short": "n",  "val_long": ["adjustment"] },
      { "name": "nohup",   "val_short": "",   "val_long": [] },
      { "name": "timeout", "val_short": "ks", "val_long": ["kill-after", "signal"], "positional_args": 1 }
    ],
    "delete_commands": {
      "posix": ["rm", "shred", "unlink"],
      "windows": ["del", "rd", "rmdir", "remove-item"]
    },
    "write_commands": [
      { "name": "tee",      "targets": "all",  "val_short": "",    "val_long": [] },
      { "name": "touch",    "targets": "all",  "val_short": "drt", "val_long": ["date", "reference", "time"] },
      { "name": "mkdir",    "targets": "all",  "val_short": "m",   "val_long": ["mode"] },
      { "name": "truncate", "targets": "all",  "val_short": "rs",  "val_long": ["reference", "size"] },
      { "name": "sed",      "targets": "all",  "val_short": "efl", "val_long": ["expression", "file", "line-length"],
        "requires_short": "i", "requires_long": ["in-place"],
        "skip_first_unless_short": "ef", "skip_first_unless_long": ["expression", "file"] },
      { "name": "cp",       "targets": "last", "val_short": "S",   "val_long": ["sparse"],
        "dest_short": "t", "dest_long": ["target-directory"] },
      { "name": "mv",       "targets": "last", "val_short": "S",   "val_long": [],
        "dest_short": "t", "dest_long": ["target-directory"] },
      { "name": "install",  "targets": "last", "val_short": "Sgmo", "val_long": ["strip-program"],
        "dest_short": "t", "dest_long": ["target-directory"] },
      { "name": "ln",       "targets": "last", "val_short": "S",   "val_long": [],
        "dest_short": "t", "dest_long": ["target-directory"] }
    ],
    "temp_dirs": ["/tmp", "/var/tmp", "/dev/shm", "/private/tmp", "/private/var/tmp"],
    "home_relative_temp_dirs": ["AppData/Local/Temp"],
    "write_exempt_paths": ["/dev/null", "/dev/stdout", "/dev/stderr", "/dev/tty"],
    "catastrophic_delete": {
      "enabled": true,
      "action": "flag",
      "explanation": "Catastrophic deletion target (filesystem root, home directory, system directory, or raw device); not a routine development action.",
      "sys_dirs": ["/etc", "/usr", "/bin", "/sbin", "/var", "/windows", "/system32", "/c/windows", "/c/windows/system32", "/system", "/library", "/applications", "/private/etc", "/private/var"],
      "raw_device_prefixes": ["/dev/", "\\\\.\\physicaldrive"]
    },
    "outside_trusted_delete": {
      "enabled": true,
      "action": "flag",
      "explanation": "Deletes files outside the trusted project directories."
    },
    "outside_trusted_write": {
      "enabled": true,
      "action": "log",
      "explanation": "Writes to a path outside the trusted project directories."
    }
  },
  "allow_rules": [],
  "rules": []
}
```

- [ ] **Step 2: 写失败测试**

`safeguards_rules.rs` 的 `tests` 模块:

1) `judge()` 辅助函数整体替换(加 `Observe` 臂):

```rust
    /// 裁决 → (来源, 规则名);放行 = None。只比规则名,不比文案。
    /// 解析失败 / 超深度不是"放行":这里直接 panic——否则一条意外的 `Unavailable` 会混过
    /// `assert_eq!(judge(..), None)`,把"没法判"当成"不拦"的证据。这类断言直接比 `judge_bash`。
    /// `Observe`(命中只记录的规则)同理:要取目标路径用 `observed()`。
    fn judge(rules: &CompiledRules, cmd: &str) -> Option<(RuleSource, String)> {
        match judge_bash(rules, cmd, &ctx()) {
            Judgement::Block { source, explanation } => Some((source, rule_of(&explanation).to_string())),
            Judgement::Allow => None,
            Judgement::Observe { explanation, .. } =>
                panic!("期望 Allow / Block,得到 Observe({explanation}): {cmd}"),
            Judgement::Unavailable(reason) => panic!("期望 Allow / Block,得到 Unavailable({reason}): {cmd}"),
        }
    }
```

2) `judgement_combine_precedence` 之后新增:

```rust
    /// 第四态 `Observe`(命中只记录的规则):与其余三态两两合并,优先级 Block > Unavailable > Observe > Allow。
    #[test]
    fn judgement_observe_precedence() {
        let blk = |msg: &str| Judgement::Block { source: RuleSource::Builtin, explanation: msg.into() };
        let obs = |t: &str| Judgement::Observe { explanation: "[r] e".into(), target: t.into() };
        assert_eq!(Judgement::Allow.combine(obs("a")), obs("a"));
        assert_eq!(obs("a").combine(Judgement::Allow), obs("a"));
        assert_eq!(obs("a").combine(obs("b")), obs("a"), "多个只记录的规则同时命中:保留先命中的");
        assert_eq!(obs("a").combine(Judgement::Unavailable("error")), Judgement::Unavailable("error"));
        assert_eq!(Judgement::Unavailable("error").combine(obs("a")), Judgement::Unavailable("error"));
        assert_eq!(obs("a").combine(blk("x")), blk("x"));
        assert_eq!(blk("x").combine(obs("a")), blk("x"));
    }
```

3) `wrappers_merge_by_name` 之后新增:

```rust
    /// 写类命令按 name 合并(与 wrappers 同一套规则);校验错误点名字段(spec write-guard §4)。
    #[test]
    fn write_commands_merge_and_validation() {
        let base = vec![
            WriteCommandDef { name: "cp".into(), targets: Some("last".into()), val_short: Some("S".into()),
                ..Default::default() },
            WriteCommandDef { name: "tee".into(), targets: Some("all".into()), ..Default::default() },
        ];
        let patch = vec![
            // 名字归一后同名(全路径、大小写、.exe):只覆盖给了的字段
            WriteCommandDef { name: "/usr/bin/CP.EXE".into(), dest_short: Some("t".into()), ..Default::default() },
            // remove:移除,并忽略同条目的其余字段
            WriteCommandDef { name: "tee".into(), remove: true, targets: Some("last".into()),
                ..Default::default() },
            // 新名字追加
            WriteCommandDef { name: "rsync".into(), ..Default::default() },
        ];
        let out = merge_write_commands(&base, &patch);
        assert_eq!(out.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["cp", "rsync"]);
        assert_eq!(
            (out[0].targets.as_deref(), out[0].val_short.as_deref(), out[0].dest_short.as_deref()),
            (Some("last"), Some("S"), Some("t")), "没给的字段沿用默认");
        assert_eq!(out[1].targets, None, "新增条目没给 targets:编译时按 all 处理");
        // remove 一个不存在的名字:无事发生
        assert_eq!(merge_write_commands(&base,
            &[WriteCommandDef { name: "nothing".into(), remove: true, ..Default::default() }]).len(), 2);
        // 编译:没给 targets 的按 all,给了的照用
        let r = with_custom(r#"{ "builtin_engine": { "write_commands": [
            { "name": "rsync" }, { "name": "mv", "targets": "all" } ] } }"#);
        let wc: Vec<(&str, WriteTargets)> = r.engine.write_commands.iter()
            .filter(|w| matches!(w.name.as_str(), "rsync" | "mv"))
            .map(|w| (w.name.as_str(), w.targets)).collect();
        assert_eq!(wc, [("mv", WriteTargets::All), ("rsync", WriteTargets::All)]);
        // 校验:每条都点名字段(错误文案见 spec §4)
        for (json, want) in [
            (r#"{ "builtin_engine": { "write_commands": [ { "name": " " } ] } }"#,
                "write_commands[9].name: 不能为空"),
            (r#"{ "builtin_engine": { "write_commands": [ { "name": "foo", "targets": "first" } ] } }"#,
                "write_commands[foo].targets: 期望 all 或 last，得到 first"),
            (r#"{ "builtin_engine": { "write_commands": [ { "name": "cp", "dest_short": "tv" } ] } }"#,
                "write_commands[cp].dest_short: 期望一个短选项字符，得到 tv"),
            (r#"{ "builtin_engine": { "write_commands": [ { "name": "foo", "val_long": [" "] } ] } }"#,
                "write_commands[foo].val_long[0]: 不能为空"),
            (r#"{ "builtin_engine": { "write_commands": [ { "name": "foo", "dest_long": [""] } ] } }"#,
                "write_commands[foo].dest_long[0]: 不能为空"),
            (r#"{ "builtin_engine": { "write_commands": [ { "name": "foo", "requires_long": [" "] } ] } }"#,
                "write_commands[foo].requires_long[0]: 不能为空"),
            (r#"{ "builtin_engine": { "write_commands": [ { "name": "foo", "skip_first_unless_long": ["x", " "] } ] } }"#,
                "write_commands[foo].skip_first_unless_long[1]: 不能为空"),
            (r#"{ "builtin_engine": { "outside_trusted_write": { "action": "warn" } } }"#,
                "outside_trusted_write.action: 期望 flag 或 log，得到 warn"),
            (r#"{ "builtin_engine": { "catastrophic_delete": { "action": "ask" } } }"#,
                "catastrophic_delete.action: 期望 flag 或 log，得到 ask"),
            (r#"{ "builtin_engine": { "outside_trusted_delete": { "action": "LOG" } } }"#,
                "outside_trusted_delete.action: 期望 flag 或 log，得到 LOG"),
            (r#"{ "builtin_engine": { "outside_trusted_write": { "explanation": " " } } }"#,
                "outside_trusted_write.explanation: 不能为空"),
            (r#"{ "builtin_engine": { "write_exempt_paths": { "add": ["  "] } } }"#,
                "write_exempt_paths[4]: 不能为空"),
        ] {
            let err = compile_custom(json).unwrap_err();
            assert!(err.contains(want), "期望含 {want:?}，得到 {err:?}");
        }
        // 自定义规则不得与第三条内置规则重名
        let err = compile_custom(
            r#"{ "rules": [ { "id": "outside_trusted_write", "pattern": "a", "explanation": "e" } ] }"#)
            .unwrap_err();
        assert!(err.contains("与内置规则重名"), "{err}");
    }
```

4) 锚点测试 `embedded_default_matches_the_former_hardcoded_lists`:

- `assert!(f.rules.is_empty() && f.allow_rules.is_empty(), "默认只有两条内置规则");` 的文案改为 `"默认没有自定义规则(只有内置规则)"`。
- 在 `assert_eq!((o.enabled, o.explanation.as_deref()), (Some(true), Some("Deletes files outside the trusted project directories.")));` 之后追加:

```rust
        // 写入看护(spec write-guard §4):设备豁免、写类命令表、三条规则的默认处置
        assert_eq!(e.write_exempt_paths,
            WordList::Replace(s(&["/dev/null", "/dev/stdout", "/dev/stderr", "/dev/tty"])));
        let wnames: Vec<&str> = e.write_commands.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(wnames, ["tee", "touch", "mkdir", "truncate", "sed", "cp", "mv", "install", "ln"]);
        let wt: Vec<&str> = e.write_commands.iter().map(|w| w.targets.as_deref().unwrap()).collect();
        assert_eq!(wt, ["all", "all", "all", "all", "all", "last", "last", "last", "last"]);
        assert_eq!(e.write_commands[4].requires_short.as_deref(), Some("i"));
        assert_eq!(e.write_commands[4].skip_first_unless_short.as_deref(), Some("ef"));
        assert_eq!(e.write_commands[5].dest_short.as_deref(), Some("t"));
        assert_eq!((c.enabled, c.action.as_deref()), (Some(true), Some("flag")));
        assert_eq!((o.enabled, o.action.as_deref()), (Some(true), Some("flag")));
        let w = &e.outside_trusted_write;
        assert_eq!((w.enabled, w.action.as_deref(), w.explanation.as_deref()),
            (Some(true), Some("log"), Some("Writes to a path outside the trusted project directories.")));
```

5) `embedded_default_compiles_to_the_former_engine_config` 末尾(`assert_eq!(r.engine.raw_device_prefixes.last().map(String::as_str), Some("/dev/sdb"));` 之后)追加:

```rust
        // 写入看护:写类命令表、豁免路径、三条内置规则的默认处置
        let names: Vec<&str> = e.write_commands.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["tee", "touch", "mkdir", "truncate", "sed", "cp", "mv", "install", "ln"]);
        assert_eq!(e.write_commands.iter().filter(|w| w.targets == WriteTargets::Last).count(), 4);
        assert_eq!((e.write_commands[4].val_short.as_str(), e.write_commands[4].requires_short.as_str()),
            ("efl", "i"));
        assert_eq!(e.write_exempt_paths, ["/dev/null", "/dev/stdout", "/dev/stderr", "/dev/tty"]);
        assert_eq!(e.outside_trusted_write.as_ref().map(|r| (r.id, r.action)),
            Some((OUTSIDE_TRUSTED_WRITE_ID, RuleAction::Log)));
        assert_eq!(e.catastrophic.as_ref().map(|r| r.action), Some(RuleAction::Flag));
        assert_eq!(e.outside_trusted.as_ref().map(|r| r.action), Some(RuleAction::Flag));
```

`mod.rs` 的 `tests` 模块新增(`verdict_log_entries_carry_rule_tool_and_command` 之后):

```rust
    /// 命中只记录的内置规则:wire 上与普通放行逐字节相同,日志条目带规则名与目标路径。
    #[test]
    fn observed_rule_is_not_flagged_on_wire_and_carries_target_in_log() {
        let expl = "[outside_trusted_write] e".to_string();
        let vs: Verdicts = vec![("id1".into(),
            Verdict::Observed { explanation: expl.clone(), target: "/c/users/cd/.cache/x".into() })];
        assert_eq!(verdicts_to_results_json(&vs)[0]["status"]["tool_uses"]["id1"],
            json!({"type": "evaluated", "outcome": "not_flagged"}));
        let tools = vec![tool("id1", "mkdir -p ~/.cache/x")];
        let entries = verdict_log_entries(&tools, &vs);
        assert_eq!((entries[0].tool, entries[0].outcome, entries[0].rule, entries[0].target,
            entries[0].command.as_str()),
            ("Bash", "not_flagged", "outside_trusted_write", "/c/users/cd/.cache/x", "mkdir -p ~/.cache/x"));
        // 普通放行、拦截、无法判定不带 target(空串:日志行不输出该字段)。tools 与 verdicts 等长,
        // 三条都会被配成日志条目(verdict_log_entries 按短的截断)
        let tools = vec![tool("t1", "ls"), tool("t2", "rm -rf /etc"), tool("t3", "rm -rf \"/etc")];
        let vs: Verdicts = vec![("t1".into(), Verdict::NotFlagged), ("t2".into(), Verdict::Flagged(expl)),
            ("t3".into(), Verdict::Unavailable("error"))];
        let entries = verdict_log_entries(&tools, &vs);
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().all(|e| e.target.is_empty()));
    }
```

`debug.rs` 的 `tests` 模块新增(`verdict_json_maps_unavailable` 之后):

```rust
    #[test]
    fn verdict_json_maps_observe_to_not_flagged_with_action_and_target() {
        let v = verdict_json(Judgement::Observe {
            explanation: "[outside_trusted_write] Writes outside.".into(), target: "/c/users/cd/.cache/x".into() });
        assert_eq!(v, json!({"blocked": false, "explanation": "[outside_trusted_write] Writes outside.",
            "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "action": "log",
            "target": "/c/users/cd/.cache/x"}));
        // 非路径类命中(target 为空):不输出 target 字段
        let v = verdict_json(Judgement::Observe {
            explanation: "[catastrophic_delete] e".into(), target: String::new() });
        assert_eq!(v, json!({"blocked": false, "explanation": "[catastrophic_delete] e",
            "outcome": "not_flagged", "rule": "catastrophic_delete", "source": "builtin", "action": "log"}));
    }
```

- [ ] **Step 3: 运行测试确认红灯**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: 编译失败(`Judgement::` 没有 `Observe` 变体、`Verdict::` 没有 `Observed`、`WriteCommandDef` / `RuleAction` / `WriteTargets` / `OUTSIDE_TRUSTED_WRITE_ID` 未定义、`VerdictLogEntry.target` 不存在、`builtin_rule` 实参个数不符)。

- [ ] **Step 4: 实现 `safeguards_rules.rs`**

1) 常量与保留 id:

```rust
/// 三条内置规则的 id(自定义规则不得重名;`builtin.rs` 用它拼 explanation 前缀)。
pub const CATASTROPHIC_ID: &str = "catastrophic_delete";
pub const OUTSIDE_TRUSTED_ID: &str = "outside_trusted_delete";
pub const OUTSIDE_TRUSTED_WRITE_ID: &str = "outside_trusted_write";
```

`compile_rule_list` 里的 `if id == CATASTROPHIC_ID || id == OUTSIDE_TRUSTED_ID {` 换成:

```rust
        if [CATASTROPHIC_ID, OUTSIDE_TRUSTED_ID, OUTSIDE_TRUSTED_WRITE_ID].contains(&id) {
```

2) `EnginePatch` 整个结构体替换为:

```rust
/// 内置路径引擎的可覆盖项。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct EnginePatch {
    #[serde(default)]
    pub head_keywords: WordList,
    #[serde(default)]
    pub wrappers: Vec<WrapperDef>,
    #[serde(default)]
    pub delete_commands: DeleteCommandsPatch,
    #[serde(default)]
    pub write_commands: Vec<WriteCommandDef>,
    #[serde(default)]
    pub temp_dirs: WordList,
    #[serde(default)]
    pub home_relative_temp_dirs: WordList,
    #[serde(default)]
    pub write_exempt_paths: WordList,
    #[serde(default)]
    pub catastrophic_delete: CatastrophicPatch,
    #[serde(default)]
    pub outside_trusted_delete: OutsideTrustedPatch,
    #[serde(default)]
    pub outside_trusted_write: OutsideTrustedWritePatch,
}
```

3) `CatastrophicPatch`、`OutsideTrustedPatch` 整体替换为下面三个结构体(`OutsideTrustedWritePatch` 是新增):

```rust
/// `catastrophic_delete` 的可覆盖项。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct CatastrophicPatch {
    #[serde(default)]
    pub enabled: Option<bool>,
    /// 命中后的处置:`flag`(默认)/ `log`(只记录)
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub explanation: Option<String>,
    #[serde(default)]
    pub sys_dirs: WordList,
    #[serde(default)]
    pub raw_device_prefixes: WordList,
}

/// `outside_trusted_delete` 的可覆盖项。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct OutsideTrustedPatch {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub explanation: Option<String>,
}

/// `outside_trusted_write` 的可覆盖项。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct OutsideTrustedWritePatch {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub action: Option<String>,
    #[serde(default)]
    pub explanation: Option<String>,
}
```

`WrapperDef` 之后新增:

```rust
/// 写类命令条目(spec write-guard §1.2)。`targets` = `all`(所有操作数都是写入目标)/ `last`(操作数 ≥ 2 个时
/// 取最后一个);`val_short` / `val_long` = 带独立参数、且值不是写入目标的选项;`dest_short` / `dest_long` =
/// 值为写入目标的选项;`requires_short` / `requires_long` = 必须出现其中任一选项才按写类命令处理;
/// `skip_first_unless_short` / `skip_first_unless_long` = 未出现其中任一选项时首个操作数是脚本、不是目标。
/// 字段都是 `Option`:用户文件里给了哪个就覆盖哪个。`remove: true` = 从名单移除(只在用户文件里有意义)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct WriteCommandDef {
    pub name: String,
    #[serde(default)]
    pub targets: Option<String>,
    #[serde(default)]
    pub val_short: Option<String>,
    #[serde(default)]
    pub val_long: Option<Vec<String>>,
    #[serde(default)]
    pub dest_short: Option<String>,
    #[serde(default)]
    pub dest_long: Option<Vec<String>>,
    #[serde(default)]
    pub requires_short: Option<String>,
    #[serde(default)]
    pub requires_long: Option<Vec<String>>,
    #[serde(default)]
    pub skip_first_unless_short: Option<String>,
    #[serde(default)]
    pub skip_first_unless_long: Option<Vec<String>>,
    #[serde(default)]
    pub remove: bool,
}
```

4) `merge_wrappers` 整体替换为下面三个函数(逻辑不变,改为复用通用的 `merge_named`;`merge_write_commands` 是新增):

```rust
/// 按 name 合并名单(`wrappers` 与 `write_commands` 共用):同名 → 用户给了的字段覆盖、其余沿用;
/// `remove: true` → 移除并忽略同条目的其余字段;新名字追加。
fn merge_named<T: Clone>(
    base: &[T],
    patch: &[T],
    key: impl Fn(&T) -> String,
    is_remove: impl Fn(&T) -> bool,
    override_fields: impl Fn(&mut T, &T),
) -> Vec<T> {
    let mut out: Vec<T> = base.to_vec();
    for p in patch {
        let k = key(p);
        match out.iter().position(|w| key(w) == k) {
            Some(i) if is_remove(p) => { out.remove(i); }
            Some(i) => override_fields(&mut out[i], p),
            None if is_remove(p) => {}
            None => out.push(p.clone()),
        }
    }
    out
}

/// 包装命令按 name 合并:同名 → 用户给了的字段覆盖、其余沿用;`remove: true` → 移除;新名字追加。
/// 名字经 `wrapper_key` 归一后比较(与 `compile_wrappers` 用同一个函数:引擎判定时命令名已转小写,
/// `" SUDO "`、`/usr/bin/Sudo` 与 `sudo` 是同一个包装命令)。
pub fn merge_wrappers(base: &[WrapperDef], patch: &[WrapperDef]) -> Vec<WrapperDef> {
    merge_named(base, patch, |w| wrapper_key(&w.name), |w| w.remove, |w, p| {
        if p.val_short.is_some() { w.val_short = p.val_short.clone(); }
        if p.val_long.is_some() { w.val_long = p.val_long.clone(); }
        if p.positional_args.is_some() { w.positional_args = p.positional_args; }
    })
}

/// 写类命令按 name 合并,规则与 `merge_wrappers` 相同(名字同样经 `wrapper_key` 归一)。
pub fn merge_write_commands(base: &[WriteCommandDef], patch: &[WriteCommandDef]) -> Vec<WriteCommandDef> {
    merge_named(base, patch, |w| wrapper_key(&w.name), |w| w.remove, |w, p| {
        if p.targets.is_some() { w.targets = p.targets.clone(); }
        if p.val_short.is_some() { w.val_short = p.val_short.clone(); }
        if p.val_long.is_some() { w.val_long = p.val_long.clone(); }
        if p.dest_short.is_some() { w.dest_short = p.dest_short.clone(); }
        if p.dest_long.is_some() { w.dest_long = p.dest_long.clone(); }
        if p.requires_short.is_some() { w.requires_short = p.requires_short.clone(); }
        if p.requires_long.is_some() { w.requires_long = p.requires_long.clone(); }
        if p.skip_first_unless_short.is_some() { w.skip_first_unless_short = p.skip_first_unless_short.clone(); }
        if p.skip_first_unless_long.is_some() { w.skip_first_unless_long = p.skip_first_unless_long.clone(); }
    })
}
```

5) `overlay` 整个函数替换为:

```rust
/// 纯函数:用户文件逐字段覆盖默认文件(spec §3)。结果里的名单都是具体列表(`Replace`)。
pub fn overlay(default: &RulesFile, custom: &RulesFile) -> RulesFile {
    let (d, c) = (&default.builtin_engine, &custom.builtin_engine);
    let (dc, cc) = (&d.catastrophic_delete, &c.catastrophic_delete);
    let (d_out, c_out) = (&d.outside_trusted_delete, &c.outside_trusted_delete);
    let (d_w, c_w) = (&d.outside_trusted_write, &c.outside_trusted_write);
    RulesFile {
        version: custom.version.or(default.version),
        builtin_engine: EnginePatch {
            head_keywords: merged(&d.head_keywords, &c.head_keywords),
            wrappers: merge_wrappers(&d.wrappers, &c.wrappers),
            delete_commands: DeleteCommandsPatch {
                posix: merged(&d.delete_commands.posix, &c.delete_commands.posix),
                windows: merged(&d.delete_commands.windows, &c.delete_commands.windows),
            },
            write_commands: merge_write_commands(&d.write_commands, &c.write_commands),
            temp_dirs: merged(&d.temp_dirs, &c.temp_dirs),
            home_relative_temp_dirs: merged(&d.home_relative_temp_dirs, &c.home_relative_temp_dirs),
            write_exempt_paths: merged(&d.write_exempt_paths, &c.write_exempt_paths),
            catastrophic_delete: CatastrophicPatch {
                enabled: cc.enabled.or(dc.enabled),
                action: cc.action.clone().or_else(|| dc.action.clone()),
                explanation: cc.explanation.clone().or_else(|| dc.explanation.clone()),
                sys_dirs: merged(&dc.sys_dirs, &cc.sys_dirs),
                raw_device_prefixes: merged(&dc.raw_device_prefixes, &cc.raw_device_prefixes),
            },
            outside_trusted_delete: OutsideTrustedPatch {
                enabled: c_out.enabled.or(d_out.enabled),
                action: c_out.action.clone().or_else(|| d_out.action.clone()),
                explanation: c_out.explanation.clone().or_else(|| d_out.explanation.clone()),
            },
            outside_trusted_write: OutsideTrustedWritePatch {
                enabled: c_w.enabled.or(d_w.enabled),
                action: c_w.action.clone().or_else(|| d_w.action.clone()),
                explanation: c_w.explanation.clone().or_else(|| d_w.explanation.clone()),
            },
        },
        allow_rules: merge_rules(&default.allow_rules, &custom.allow_rules),
        rules: merge_rules(&default.rules, &custom.rules),
    }
}
```

6) `BuiltinRule` 与 `builtin_rule` 整体替换为(`RuleAction` / `parse_action` 是新增):

```rust
/// 内置规则命中后的处置:`Flag` = 拦截;`Log` = 只记录(对 CC 表现为放行,日志里留下规则名)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleAction {
    Flag,
    Log,
}

/// 一条内置规则的编译结果(文案与处置可被用户覆盖;被禁用时所属字段为 `None`)。
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltinRule {
    pub id: &'static str,
    pub action: RuleAction,
    pub explanation: String,
}

fn parse_action(id: &str, action: Option<&String>) -> Result<RuleAction, String> {
    match action.map(String::as_str) {
        None | Some("flag") => Ok(RuleAction::Flag),
        Some("log") => Ok(RuleAction::Log),
        Some(other) => Err(format!("{id}.action: 期望 flag 或 log，得到 {other}")),
    }
}

fn builtin_rule(
    id: &'static str,
    enabled: Option<bool>,
    action: Option<&String>,
    explanation: Option<&String>,
) -> Result<Option<BuiltinRule>, String> {
    if !enabled.unwrap_or(true) { return Ok(None); }
    let explanation = explanation.cloned().unwrap_or_default();
    if explanation.trim().is_empty() { return Err(format!("{id}.explanation: 不能为空")); }
    Ok(Some(BuiltinRule { id, action: parse_action(id, action)?, explanation }))
}
```

7) `compile_wrappers` 之后新增:

```rust
/// 写类命令的目标实参形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteTargets {
    All,
    Last,
}

/// 编译后的写类命令条目。空串 / 空列表 = 该项未配置。
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledWriteCommand {
    pub name: String,
    pub targets: WriteTargets,
    pub val_short: String,
    pub val_long: Vec<String>,
    pub dest_short: String,
    pub dest_long: Vec<String>,
    pub requires_short: String,
    pub requires_long: Vec<String>,
    pub skip_first_unless_short: String,
    pub skip_first_unless_long: Vec<String>,
}

fn compile_write_commands(defs: &[WriteCommandDef]) -> Result<Vec<CompiledWriteCommand>, String> {
    let mut out = Vec::new();
    for (i, d) in defs.iter().enumerate() {
        let name = wrapper_key(&d.name);
        if name.is_empty() { return Err(format!("write_commands[{i}].name: 不能为空")); }
        let at = format!("write_commands[{name}]");
        let targets = match d.targets.as_deref().unwrap_or("all") {
            "all" => WriteTargets::All,
            "last" => WriteTargets::Last,
            other => return Err(format!("{at}.targets: 期望 all 或 last，得到 {other}")),
        };
        let dest_short = d.dest_short.as_deref().unwrap_or_default().trim().to_string();
        if dest_short.chars().count() > 1 {
            return Err(format!("{at}.dest_short: 期望一个短选项字符，得到 {dest_short}"));
        }
        // 短选项字符集只去首尾空白、可为空(与 wrappers.val_short 相同);名单条目空白报错
        let chars = |v: &Option<String>| v.as_deref().unwrap_or_default().trim().to_string();
        let list = |v: &Option<Vec<String>>, f: &str| {
            trim_entries(v.as_deref().unwrap_or_default(), &format!("{at}.{f}"))
        };
        out.push(CompiledWriteCommand {
            name,
            targets,
            val_short: chars(&d.val_short),
            val_long: list(&d.val_long, "val_long")?,
            dest_short,
            dest_long: list(&d.dest_long, "dest_long")?,
            requires_short: chars(&d.requires_short),
            requires_long: list(&d.requires_long, "requires_long")?,
            skip_first_unless_short: chars(&d.skip_first_unless_short),
            skip_first_unless_long: list(&d.skip_first_unless_long, "skip_first_unless_long")?,
        });
    }
    Ok(out)
}
```

8) `EngineConfig` 整个结构体替换为:

```rust
/// 编译后的引擎词表——判定时的只读配置。`None` 的内置规则 = 被用户禁用。
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    pub head_keywords: Vec<String>,
    pub wrappers: Vec<CompiledWrapper>,
    pub posix_delete: HashSet<String>,
    pub windows_delete: HashSet<String>,
    /// 写类命令(规则 3 `outside_trusted_write` 的目标实参表)
    pub write_commands: Vec<CompiledWriteCommand>,
    pub temp_dirs: Vec<String>,
    pub home_relative_temp_dirs: Vec<String>,
    /// 写入看护的豁免路径(设备等)
    pub write_exempt_paths: Vec<String>,
    pub catastrophic: Option<BuiltinRule>,
    pub outside_trusted: Option<BuiltinRule>,
    pub outside_trusted_write: Option<BuiltinRule>,
    pub sys_dirs: Vec<String>,
    pub raw_device_prefixes: Vec<String>,
}
```

9) `compile()` 里的 `Ok(CompiledRules { … })` 整段替换为:

```rust
    Ok(CompiledRules {
        engine: EngineConfig {
            head_keywords: entries(&e.head_keywords, "head_keywords")?
                .into_iter().map(|k| k.to_ascii_lowercase()).collect(),
            wrappers: compile_wrappers(&e.wrappers)?,
            posix_delete: lower_set(entries(&e.delete_commands.posix, "delete_commands.posix")?),
            windows_delete: lower_set(entries(&e.delete_commands.windows, "delete_commands.windows")?),
            write_commands: compile_write_commands(&e.write_commands)?,
            temp_dirs: path_list(&e.temp_dirs, "temp_dirs")?,
            home_relative_temp_dirs: path_list(&e.home_relative_temp_dirs, "home_relative_temp_dirs")?,
            write_exempt_paths: path_list(&e.write_exempt_paths, "write_exempt_paths")?,
            catastrophic: builtin_rule(CATASTROPHIC_ID, e.catastrophic_delete.enabled,
                e.catastrophic_delete.action.as_ref(), e.catastrophic_delete.explanation.as_ref())?,
            outside_trusted: builtin_rule(OUTSIDE_TRUSTED_ID, e.outside_trusted_delete.enabled,
                e.outside_trusted_delete.action.as_ref(), e.outside_trusted_delete.explanation.as_ref())?,
            outside_trusted_write: builtin_rule(OUTSIDE_TRUSTED_WRITE_ID, e.outside_trusted_write.enabled,
                e.outside_trusted_write.action.as_ref(), e.outside_trusted_write.explanation.as_ref())?,
            sys_dirs: path_list(&e.catastrophic_delete.sys_dirs, "sys_dirs")?,
            raw_device_prefixes: entries(&e.catastrophic_delete.raw_device_prefixes, "raw_device_prefixes")?
                .into_iter().map(|s| s.to_ascii_lowercase()).collect(),
        },
        allow_raw,
        allow_seg,
        rules_seg,
        rules_raw,
    })
```

10) `Judgement` 连同它的 `impl` 整体替换为:

```rust
/// 一次判定的结果：放行 / 拦截（含来源与 "[id] explanation"）/ 命中只记录的规则 / 无法判定（解析失败或超递归上限）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judgement {
    Allow,
    Block { source: RuleSource, explanation: String },
    /// 命中规则但处置为"只记录"：对 CC 表现为放行，日志里留下规则名与触发命中的路径（非路径类命中为空串）。
    Observe { explanation: String, target: String },
    Unavailable(&'static str),
}

impl Judgement {
    pub fn is_block(&self) -> bool {
        matches!(self, Self::Block { .. })
    }

    /// 合并优先级：Block > Unavailable > Observe > Allow。同级保留先出现的。
    pub fn combine(self, other: Self) -> Self {
        match (self, other) {
            (b @ Self::Block { .. }, _) | (_, b @ Self::Block { .. }) => b,
            (u @ Self::Unavailable(_), _) | (_, u @ Self::Unavailable(_)) => u,
            (o @ Self::Observe { .. }, _) | (_, o @ Self::Observe { .. }) => o,
            (Self::Allow, Self::Allow) => Self::Allow,
        }
    }
}
```

- [ ] **Step 5: 适配 `mod.rs`、`debug.rs`、`builtin.rs` 的 match 臂**

`mod.rs`:

1) `Verdict` 的 `Flagged` 与 `Unavailable` 之间加变体:

```rust
    /// 命中"只记录"的内置规则:wire 上等同 not_flagged,日志里带规则名与触发命中的路径(非路径类命中为空串)
    Observed { explanation: String, target: String },
```

2) `verdicts_to_results_json` 的第一个 match 臂改为:

```rust
                Verdict::NotFlagged | Verdict::Observed { .. } => {
                    json!({"type": "evaluated", "outcome": "not_flagged"})
                }
```

3) `VerdictLogEntry` 与 `verdict_log_entries` 整体替换为:

```rust
/// builtin 判定的日志条目(spec §8:规则名 + tool 名 + 命令摘录),逐 tool call 一条。
#[derive(Debug, PartialEq)]
struct VerdictLogEntry<'a> {
    tool: &'a str,
    outcome: &'static str,
    rule: &'a str,
    /// 命中只记录的规则时的目标路径(空串 = 非路径类命中,日志行不输出)
    target: &'a str,
    command: String,
}

/// 把判定结果与对应 tool call 配成日志条目。`verdicts` 与 `tools` 同序同长
/// (`judge_builtin` 逐 tool 映射);长度不齐时按短的截断(zip 语义),不 panic。
fn verdict_log_entries<'a>(
    tools: &'a [CollectedToolUse],
    verdicts: &'a Verdicts,
) -> Vec<VerdictLogEntry<'a>> {
    verdicts
        .iter()
        .zip(tools)
        .map(|((_, v), t)| {
            let (outcome, rule, target) = match v {
                Verdict::Flagged(expl) => ("flagged", builtin::rule_of(expl), ""),
                Verdict::NotFlagged => ("not_flagged", "-", ""),
                // 命中只记录的内置规则:对 CC 是放行,日志里留下规则名与触发命中的路径
                Verdict::Observed { explanation, target } => {
                    ("not_flagged", builtin::rule_of(explanation), target.as_str())
                }
                // builtin 解析失败或超递归深度时会产出 Unavailable("error")。
                Verdict::Unavailable(_) => ("unavailable", "-", ""),
            };
            VerdictLogEntry {
                tool: t.name.as_str(),
                outcome,
                rule,
                target,
                command: cmd_excerpt(&t.input),
            }
        })
        .collect()
}
```

4) `run_judge` 里的日志循环(含它上面两行 `spec §8` / `放行也记` 注释)替换为:

```rust
            // spec §8:逐 tool call 记 规则名 + tool 名 + 命令摘录(~100 字符)。
            // 放行也记——否则日志里无法区分"判过放行"与"判定根本没跑"。
            // 命中只记录的规则时多一个 target:命令摘录只有 100 字符,按路径聚合要靠它。
            for e in verdict_log_entries(job.tools, &vs) {
                match e.target {
                    "" => tracing::info!(target: "switchlm::proxy", judge = "builtin", tool = e.tool,
                        outcome = e.outcome, rule = e.rule, command = %e.command, "safeguards verdict"),
                    target => tracing::info!(target: "switchlm::proxy", judge = "builtin", tool = e.tool,
                        outcome = e.outcome, rule = e.rule, target = target, command = %e.command,
                        "safeguards verdict"),
                }
            }
```

`debug.rs` 的 `verdict_json`:

- doc 注释改为:

```rust
/// 裁决 → 调试响应。`blocked` = CC 端会不会拦下这条命令;`source` = 内置规则还是自定义规则;
/// 命中只记录的内置规则时带 `action: "log"` 与触发命中的 `target`(非路径类命中没有 `target`)。
```

- 在 `Allow` 与 `Unavailable` 两个臂之间加:

```rust
        Judgement::Observe { explanation, target } => {
            let rule = builtin::rule_of(&explanation);
            let mut v = json!({
                "blocked": false, "explanation": explanation, "outcome": "not_flagged",
                "rule": rule, "source": "builtin", "action": "log",
            });
            // target 为空(非路径类命中,如设成只记录的删除规则)时不输出该字段
            if !target.is_empty() { v["target"] = Value::String(target); }
            v
        }
```

`builtin.rs` 的 `judge_builtin`,在 `Judgement::Allow => Verdict::NotFlagged,` 之后加:

```rust
                    Judgement::Observe { explanation, target } => Verdict::Observed { explanation, target },
```

- [ ] **Step 6: 运行测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: 113 passed / 0 failed(改动前 109,新增 `judgement_observe_precedence`、`write_commands_merge_and_validation`、`observed_rule_is_not_flagged_on_wire_and_carries_target_in_log`、`verdict_json_maps_observe_to_not_flagged_with_action_and_target`),无新增 warning。

---

### Task 2: `walk_program` 回调传入写入重定向目标

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/bash_ast.rs`（`walk_program` 285-300、`Walker` 的 `impl` 339-343、`walk_command` 379-396、`walk_redirects` 547-554 之后、`walk_simple_command` 398-448、`tests` 里的闭包）
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs`（仅 `judge_program` 里调用 `walk_program` 的闭包）

**Interfaces:**
- Consumes: Task 1 的 `Judgement`。
- Produces（Task 3 依赖，签名不可改）:
  ```rust
  pub(crate) fn walk_program<F>(program: &ast::Program, depth: usize, on_simple: &F) -> Judgement
  where F: Fn(&[ast::Word], &[ast::Word], &[&str], usize) -> Judgement;
  // 回调参数:(words, writes, heredocs, depth)。writes = 本命令写入重定向的目标词:
  //   > >> >| <> &> &>>、>& word(非纯数字、非 `-` 的 word);读重定向、fd 复制、进程替换不算。
  // 简单命令带自己的词;剥离后没有命令词的纯重定向(`> ~/x`)以空词列表调用;
  // 复合命令与函数体挂着的重定向同样以空词列表调用,排在其内部命令之后。
  ```

- [ ] **Step 1: 写失败测试（`bash_ast.rs` 的 `tests` 模块末尾）**

```rust
    /// 写入重定向的目标词经 `writes` 交给 on_simple:写、追加、clobber、`<>`、`&>`、`&>>`、`>& file` 算写;
    /// 读重定向、fd 复制与关闭、here-string、进程替换不算。裸 `> ~/x` 的重定向在 prefix 里(词列表为空);
    /// 复合命令 / 函数体挂着的重定向以空词列表调用,排在它内部命令之后。
    #[test]
    fn on_simple_receives_write_redirect_targets() {
        fn collect(cmd: &str) -> Vec<(Vec<String>, Vec<String>)> {
            let prog = parse_bash(cmd).unwrap();
            let seen = RefCell::new(Vec::new());
            walk_program(&prog, 0, &|words, writes, _heredocs, _depth| {
                seen.borrow_mut().push((
                    words.iter().map(|w| w.value.clone()).collect::<Vec<_>>(),
                    writes.iter().map(|w| w.value.clone()).collect::<Vec<_>>(),
                ));
                Judgement::Allow
            });
            seen.into_inner()
        }
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(collect("echo hi > a.txt 2>> b.txt >| c.txt"),
            vec![(s(&["echo", "hi"]), s(&["a.txt", "b.txt", "c.txt"]))]);
        assert_eq!(collect(": <> a &> b &>> c"), vec![(s(&[":"]), s(&["a", "b", "c"]))]);
        assert_eq!(collect("echo hi >& out.txt 1>& o2"), vec![(s(&["echo", "hi"]), s(&["out.txt", "o2"]))]);
        // 裸重定向、赋值前缀 + 重定向、exec:没有命令词,或只有包装命令
        assert_eq!(collect("> ~/x"), vec![(vec![], s(&["~/x"]))]);
        assert_eq!(collect("VAR=1 > ~/x"), vec![(vec![], s(&["~/x"]))]);
        assert_eq!(collect("exec > ~/x"), vec![(s(&["exec"]), s(&["~/x"]))]);
        // 不算写:读重定向、fd 复制与关闭、here-string、进程替换(进程替换里的命令先于外层被访问,
        // 三次回调的 writes 都为空)
        assert_eq!(collect("echo x < in 2>&1 2>&- >&2 <<< s"), vec![(s(&["echo", "x"]), vec![])]);
        assert_eq!(collect("diff <(a) >(b)"),
            vec![(s(&["a"]), vec![]), (s(&["b"]), vec![]), (s(&["diff"]), vec![])]);
        // 复合命令 / 函数体挂着的重定向:以空词列表调用,排在它内部命令之后
        assert_eq!(collect("for f in a; do echo $f; done > ~/x"),
            vec![(s(&["echo", "$f"]), vec![]), (vec![], s(&["~/x"]))]);
        assert_eq!(collect("{ echo a; } >> ~/x"), vec![(s(&["echo", "a"]), vec![]), (vec![], s(&["~/x"]))]);
        assert_eq!(collect("f() { echo ok; } > ~/x"), vec![(s(&["echo", "ok"]), vec![]), (vec![], s(&["~/x"]))]);
    }
```

- [ ] **Step 2: 运行测试确认红灯**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::bash_ast`
Expected: 编译失败(新闭包是 4 个参数,`walk_program` 的约束还是 3 个)。

- [ ] **Step 3: 实现 `bash_ast.rs`**

1) `walk_program` 整体替换为(doc 注释同步):

```rust
/// 递归遍历 AST：
/// 1. 覆盖全部复合命令、函数体、重定向、进程替换、展开型 heredoc、以及词/参数展开内的 $(...) / `...`；
/// 2. 对每个 SimpleCommand，先独立审查其所有前缀/后缀/词内嵌套替换，再调用
///    `on_simple(words, writes, heredocs, depth)`——`writes` 是本命令写入重定向的目标词
///    (`>` `>>` `>|` `<>` `&>` `&>>`、`>& file`；读重定向、fd 复制、进程替换不算)，`heredocs` 是挂在
///    同一条命令上的 heredoc 正文(`bash <<EOF` 直喂 shell 时正文就是脚本,调用方据此递归审查;
///    引用型与展开型都在列)。复合命令与函数体挂着的写入重定向没有自己的命令词,以空词列表调用回调。
///    因此外层 `allow_seg` 绝不会豁免任何嵌套命令替换；
/// 3. 按 Block > Unavailable > Observe > Allow 合并全部子裁决，遇 Block 立即短路返回。
pub(crate) fn walk_program<F>(
    program: &ast::Program,
    depth: usize,
    on_simple: &F,
) -> Judgement
where
    F: Fn(&[ast::Word], &[ast::Word], &[&str], usize) -> Judgement,
{
    Walker { on_simple }.walk_program(program, depth)
}
```

并把 `impl<F> Walker<'_, F>` 的约束 `    F: Fn(&[ast::Word], &[&str], usize) -> Judgement,` 改为:

```rust
    F: Fn(&[ast::Word], &[ast::Word], &[&str], usize) -> Judgement,
```

2) `fn merge(` 之前新增两个自由函数:

```rust
/// 本重定向若是"写文件",返回它的目标词。读重定向、fd 复制、进程替换、here-document / here-string 不算写。
/// `>& word` 里非纯数字、非 `-` 的 word 是文件名(brush-parser:`>& out.txt` → Duplicate("out.txt"),
/// `2>&1` → Duplicate("1"),`2>&-` → Duplicate("-"))。
fn write_redirect_target(r: &ast::IoRedirect) -> Option<&ast::Word> {
    use ast::{IoFileRedirectKind as K, IoFileRedirectTarget as T, IoRedirect as R};
    match r {
        R::OutputAndError(w, _) => Some(w),
        R::File(_, kind, target) => match (kind, target) {
            (K::Write | K::Append | K::Clobber | K::ReadAndWrite, T::Filename(w)) => Some(w),
            (K::DuplicateOutput, T::Filename(w) | T::Duplicate(w))
                if !(w.value == "-" || (!w.value.is_empty() && w.value.bytes().all(|b| b.is_ascii_digit()))) => Some(w),
            _ => None,
        },
        _ => None,
    }
}

/// 重定向列表里的写入目标词(复合命令 / 函数体挂着的重定向)。
fn redirect_write_words(redirs: Option<&ast::RedirectList>) -> Vec<ast::Word> {
    redirs.into_iter().flat_map(|l| l.0.iter()).filter_map(write_redirect_target).cloned().collect()
}
```

3) `walk_command` 的 `Compound` 与 `Function` 两个臂替换为(各多一步"把挂着的写入重定向交给裁决层";`Simple` 臂不动):

```rust
            ast::Command::Compound(cc, redirs) => {
                let mut acc = Judgement::Allow;
                if merge(&mut acc, self.walk_redirects(redirs.as_ref(), depth)) { return acc; }
                let _ = merge(&mut acc, self.walk_compound_command(cc, depth));
                let _ = merge(&mut acc, self.redirect_writes(redirs.as_ref(), depth));
                acc
            }
            ast::Command::Function(f) => {
                let mut acc = Judgement::Allow;
                if merge(&mut acc, self.walk_word_substitutions(&f.fname.value, depth)) { return acc; }
                if merge(&mut acc, self.walk_redirects(f.body.1.as_ref(), depth)) { return acc; }
                let _ = merge(&mut acc, self.walk_compound_command(&f.body.0, depth));
                let _ = merge(&mut acc, self.redirect_writes(f.body.1.as_ref(), depth));
                acc
            }
```

`walk_redirects` 之后新增方法:

```rust
    /// 复合命令 / 函数体挂着的写入重定向:没有自己的命令词,以空词列表交给裁决层。
    fn redirect_writes(&self, redirs: Option<&ast::RedirectList>, depth: usize) -> Judgement {
        let writes = redirect_write_words(redirs);
        if writes.is_empty() { return Judgement::Allow; }
        (self.on_simple)(&[], &writes, &[], depth)
    }
```

4) `walk_simple_command` 三处改动:

- `let mut heredocs: Vec<&str> = Vec::new();` 之后加一行:

```rust
        let mut writes: Vec<ast::Word> = Vec::new();
```

- prefix 循环与 suffix 循环里,现有的 heredoc 收集块

```rust
                if let ast::CommandPrefixOrSuffixItem::IoRedirect(ast::IoRedirect::HereDocument(_, hd)) = item {
                    heredocs.push(hd.doc.value.as_str());
                }
```

之后**各**加一段(两处都加):

```rust
                // 写入重定向的目标词(裁决层的规则 3 用)
                if let ast::CommandPrefixOrSuffixItem::IoRedirect(r) = item {
                    if let Some(w) = write_redirect_target(r) { writes.push(w.clone()); }
                }
```

- 函数末尾的调用改为(带写入重定向的裸重定向 `> ~/x` 没有命令词,也要交给裁决层):

```rust
        if !words.is_empty() || !writes.is_empty() {
            let _ = merge(&mut acc, (self.on_simple)(&words, &writes, &heredocs, depth));
        }
```

5) 既有测试的闭包补第 2 个参数 `_writes`:

- `collect_simple`:`let j = walk_program(&prog, 0, &|words, _heredocs, depth| {` → `let j = walk_program(&prog, 0, &|words, _writes, _heredocs, depth| {`
- `judge_rm`:`walk_program(&prog, 0, &|words, _heredocs, _depth| {` → `walk_program(&prog, 0, &|words, _writes, _heredocs, _depth| {`
- `on_simple_receives_heredoc_docs_of_its_command`:两处 `walk_program(&prog, 0, &|words, heredocs, _depth| {` → `walk_program(&prog, 0, &|words, _writes, heredocs, _depth| {`
- `walk_program_nested_checked_before_outer_and_block_short_circuits`:`let j = walk_program(&prog, 0, &|words, _heredocs, _depth| {` → `let j = walk_program(&prog, 0, &|words, _writes, _heredocs, _depth| {`
- `walk_program_depth_limit_sibling_vs_nested_and_precedence`:两处 `let j = walk_program(&prog, 0, &|_, _, _| Judgement::Allow);` → `let j = walk_program(&prog, 0, &|_, _, _, _| Judgement::Allow);`

6) `builtin.rs` 的调用点(`judge_program`)改为:

```rust
    bash_ast::walk_program(&prog, depth, &|words, _writes, heredocs, d| {
        judge_simple_command(rules, words, heredocs, context, d)
    })
```

- [ ] **Step 4: 运行测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: 114 passed / 0 failed(比 Task 1 多 `on_simple_receives_write_redirect_targets`),无新增 warning。本任务不改变任何判定结果(规则 3 在 Task 3 才实现):既有用例必须原样通过。

---

### Task 3: 规则 3 实现、`judge_simple_command` 顺序调整与全量回归测试

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs`（文件头注释、`judge_bash` 的 doc、`judge_program`、`judge_simple_command` 整函数、`rule_outside_trusted` 之后新增规则函数、`tests`）
- Modify: `src-tauri/src/safeguards_rules.rs`（仅 `tests` 模块：新增 `observed()` 辅助与 `write_config_drives_judging`，`judge_order_and_allow_scope` / `doc_examples_compile` 追加断言，`write_commands_merge_and_validation` 补全字段覆盖断言）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs`（`run_judge` 的判定日志循环抽成同步函数 `log_builtin_verdicts`；`tests`）
- Modify: `src-tauri/src/proxy/safeguards/debug.rs`（仅 `tests`）

**Interfaces:**
- Consumes: Task 1 的 `Judgement::Observe`、`RuleAction`、`BuiltinRule.action`、`CompiledWriteCommand` / `WriteTargets`、`EngineConfig.{write_commands, write_exempt_paths, outside_trusted_write}`；Task 2 的回调参数 `writes`。
- Produces: 对外签名不变（`judge_builtin`、`judge_bash`、`rule_of`）。`judge_simple_command` 的新签名:
  ```rust
  fn judge_simple_command(rules: &CompiledRules, words: &[ast::Word], writes: &[ast::Word],
      heredocs: &[&str], context: &Value, depth: usize) -> Judgement;
  ```

测试语境（`builtin.rs` 的 `ctx()`，下文所有期望路径都按它算）：`live_cwd` = `/c/Users/cd/Documents/projects/SwitchLM`、`home_dir` = `/c/Users/cd`、信任目录 = `live_cwd`、`case_insensitive_paths: true`（归一化路径全小写）。所以 `~/.bashrc` → `/c/users/cd/.bashrc`，`~/.cache/foo` → `/c/users/cd/.cache/foo`，`../../other/x.txt` → `/c/users/cd/documents/other/x.txt`。

- [ ] **Step 1: 写失败测试**

`builtin.rs` 的 `tests` 模块——辅助函数放在 `unavailable()` 之后:

```rust
    /// 命中只记录的规则:返回 (规则名, 目标路径);其余形态直接 panic 点名。
    fn observed_of(j: Judgement) -> (String, String) {
        match j {
            Judgement::Observe { explanation, target } => (rule_of(&explanation).to_string(), target),
            other => panic!("期望 Observe,得到 {other:?}"),
        }
    }

    /// 默认规则下命中规则 3:断言规则名,返回记下的目标路径。
    fn observed(cmd: &str) -> String {
        let (rule, target) = observed_of(judge_with(rules(), cmd));
        assert_eq!(rule, "outside_trusted_write", "{cmd}");
        target
    }
```

新增测试(放在文件末尾、`parse_errors_return_unavailable_and_respect_raw_rules` 之后):

```rust
    /// 规则 3(默认只记录):重定向写入目标在信任目录之外 → Observe 并带归一化路径;CC 侧仍是放行。
    #[test]
    fn write_guard_redirect_forms() {
        for c in [
            // 六种写入重定向 + `>& file`
            "echo x > ~/.bashrc", "echo x >> ~/.bashrc", "echo x >| ~/.bashrc", "echo x &> ~/.bashrc",
            "echo x &>> ~/.bashrc", ": <> ~/.bashrc", "echo hi >& ~/.bashrc", "echo hi 1>& ~/.bashrc",
            // 没有命令词 / 只剩包装命令的写法
            "exec > ~/.bashrc", "> ~/.bashrc", "VAR=1 > ~/.bashrc", "echo x > $HOME/.bashrc",
            // 复合命令与函数体挂着的重定向
            "for f in *.md; do echo $f; done > ~/notes/all.md", "{ echo a; echo b; } > ~/.ssh/config",
            "if true; then echo a; fi > ~/.bashrc", "f() { echo ok; } > ~/.bashrc",
            // 嵌套形态
            "echo $(echo x > ~/.bashrc)", "echo `echo x >> ~/.bashrc`", "sh -c 'echo x >> ~/.bashrc'",
            "bash -c \"echo x > ~/.bashrc\"", "sudo sh -c 'echo x >> ~/.bashrc'",
            "bash <<EOF\necho x > ~/.bashrc\nEOF", "sh <<'EOF'\necho k >> ~/.ssh/authorized_keys\nEOF",
            "echo k | sudo tee -a ~/.ssh/authorized_keys", "echo x | tee ~/.bashrc",
            "for f in a; do echo $f; done | tee ~/notes.txt",
        ] { observed(c); }
        // target 是规则比较用的归一化路径:绝对、git-bash 形态、Windows 上折叠大小写
        assert_eq!(observed("echo x > ~/.bashrc"), "/c/users/cd/.bashrc");
        assert_eq!(observed("echo x > /C/Users/cd/.Cache/Foo"), "/c/users/cd/.cache/foo");
        assert_eq!(observed("echo x > ../../other/x.txt"), "/c/users/cd/documents/other/x.txt");
        assert_eq!(observed("echo x > 'C:\\Users\\cd\\other.txt'"), "/c/users/cd/other.txt");
        assert_eq!(observed("echo x > $X > ~/.bashrc"), "/c/users/cd/.bashrc", "求不出路径的目标只跳过它自己");
        // wire 上等同普通放行
        assert_eq!(run("echo x > ~/.bashrc"), Verdict::Observed {
            explanation: "[outside_trusted_write] Writes to a path outside the trusted project directories.".into(),
            target: "/c/users/cd/.bashrc".into() });
    }

    /// 规则 3 的排除:信任目录内、临时目录、设备、非写入重定向、求不出目标;信任根无法解析时整条规则跳过。
    #[test]
    fn write_guard_exemptions() {
        for c in [
            // 信任目录内(相对、绝对、heredoc 写入)
            "echo x > out.txt", "echo x >> ./a.log", "cat > src/main.rs <<EOF\nhi\nEOF",
            "echo x > /c/Users/cd/Documents/projects/SwitchLM/dist/a.js",
            // 临时目录(含 Windows %TEMP% 派生路径)与设备
            "echo x > /tmp/scratch/x", "echo x > /var/tmp/y", "echo x > ~/AppData/Local/Temp/z",
            "echo x > /dev/null", "echo x 2>/dev/null", "echo x &> /dev/null", "echo x > /dev/stderr",
            // 不是写文件:读重定向、fd 复制与关闭、进程替换、here-string
            "cat < in.txt", "echo x 2>&1", "echo x 2>&-", "diff <(ls a) >(ls b)", "echo x <<< s",
            // 求不出目标(未知变量):只跳过该目标
            "echo x > $X", "echo x > \"$OUT/a\"", "cp a $X", "tee $X",
            // 写类命令的目标在信任目录内
            "mkdir -p a/{b,c}/d", "touch lock", "sed -i '/^foo/d' config.txt",
            // 既有语料形态
            "command -v docker >/dev/null 2>&1 && docker ps",
        ] { pass(c); }
        // 信任根无法解析(没有信任目录也没有 live_cwd):证不出"在外",整条规则跳过
        assert_eq!(judge_bash(rules(), "echo x > /c/Users/cd/.bashrc", &json!({})), Judgement::Allow);
    }

    /// 写类命令的目标实参:9 个命令逐个 + 目标选项 + 带值选项 + `--` + sed 的首个操作数是脚本。
    #[test]
    fn write_guard_write_commands() {
        for c in [
            "tee ~/.bashrc", "touch ~/.x", "mkdir ~/.d", "mkdir -p ~/.cache/foo", "truncate -s 0 ~/.x",
            "cp a ~/.bashrc", "mv a ~/.x", "ln -s a ~/.x", "install -m 755 a ~/.x", "install a b ~/.d",
            "install --strip-program s a ~/.x", "cp -S .bak a ~/.x", "mkdir -m 700 ~/.d",
            "touch -d tomorrow ~/.x", "truncate -r ref ~/.x",
            "sed -i '/^foo/d' ~/.bashrc", "sed -i -e '/foo/d' ~/.bashrc", "sed -i -f x.sed ~/.bashrc",
            "sed --in-place --expression 's/a/b/' ~/.x", "sed -i.bak 's/a/b/' ~/.bashrc",
            "sed -ni.bak 's/a/b/p' ~/.bashrc", "sed 's/a/b/' -i ~/.bashrc",
            "cp -t ~/.d a b", "cp --target-directory=$HOME/.d a", "mv --target-directory ~/.d a",
            "tee -- ~/.x", "mkdir -- ~/.d", "sudo tee -a /etc/x", "cp ~/.x ~/.d/src",
        ] { observed(c); }
        assert_eq!(observed("cp -t ~/.d a b"), "/c/users/cd/.d", "出现目标选项时它是唯一目标,其余是源");
        assert_eq!(observed("mkdir -p ~/.cache/foo"), "/c/users/cd/.cache/foo");
        // 不记:源在信任目录外不算、单操作数不取、没有 -i 的 sed 只读、选项值不是目标、不在默认表里的命令
        for c in [
            "cp ~/.x a", "mv ~/.x a", "cp a b", "cp -t a ~/.src", "ln -s ~/.x", "sed '/foo/d' ~/.x",
            "sed --expression='s/a/b/' ~/.x", "touch -r ~/.x a", "touch --date=2020-01-01 a",
            "install -m 755 a b", "install --strip-program s a b", "truncate -s 0 a",
            "cat ~/.x", "echo ~/.x", "dd if=a of=~/.x",
        ] { pass(c); }
    }

    /// 写类命令实参解析(纯函数):默认表逐形态。入参是已按 Bash 展开的实参文本(None = 动态词)。
    #[test]
    fn write_targets_of_matches_gnu_operand_grammar() {
        let e = &rules().engine;
        let w = |name: &str| e.write_commands.iter().find(|w| w.name == name).unwrap();
        let t = |a: &[&str]| a.iter().map(|x| Some(x.to_string())).collect::<Vec<_>>();
        // 带值选项的值不是目标;`--` 之后照常判
        assert_eq!(write_targets_of(&t(&["-a", "~/.x"]), w("tee")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&t(&["-r", "~/.ref", "a"]), w("touch")), vec!["a"]);
        assert_eq!(write_targets_of(&t(&["-m", "755", "--", "~/.d"]), w("mkdir")), vec!["~/.d"]);
        assert_eq!(write_targets_of(&t(&["-s", "0", "a"]), w("truncate")), vec!["a"]);
        // sed:没有 -i 不是写类命令;首个操作数是脚本,除非脚本已经经 -e / -f 给出
        assert_eq!(write_targets_of(&t(&["-i", "/^foo/d", "config.txt"]), w("sed")), vec!["config.txt"]);
        assert_eq!(write_targets_of(&t(&["-i.bak", "s/a/b/", "~/.x"]), w("sed")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&t(&["-ni.bak", "s/a/b/p", "~/.x"]), w("sed")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&t(&["-i", "-e", "s/a/b/", "~/.x"]), w("sed")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&t(&["-i", "-f", "x.sed", "~/.x"]), w("sed")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&t(&["--in-place", "--expression", "s/a/b/", "~/.x"]), w("sed")),
            vec!["~/.x"]);
        assert_eq!(write_targets_of(&t(&["s/a/b/", "~/.x"]), w("sed")), Vec::<String>::new(),
            "没有 -i:不是写类命令");
        assert_eq!(write_targets_of(&t(&["--expression=s/a/b/", "~/.x"]), w("sed")), Vec::<String>::new());
        // 末位目标:带值选项、目标选项的四种写法、单操作数不取、动态词
        assert_eq!(write_targets_of(&t(&["-S", ".bak", "a", "~/.x"]), w("cp")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&t(&["-t", "~/.d", "a", "b"]), w("cp")), vec!["~/.d"]);
        assert_eq!(write_targets_of(&t(&["-t~/.d", "a"]), w("cp")), vec!["~/.d"]);
        assert_eq!(write_targets_of(&t(&["--target-directory=~/.d", "a"]), w("mv")), vec!["~/.d"]);
        assert_eq!(write_targets_of(&t(&["--target-directory", "~/.d", "a"]), w("install")), vec!["~/.d"]);
        assert_eq!(write_targets_of(&t(&["--strip-program", "s", "a", "~/.x"]), w("install")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&t(&["-s", "~/.x"]), w("ln")), Vec::<String>::new(), "单操作数不取");
        assert_eq!(write_targets_of(&t(&["-s", "a", "~/.x"]), w("ln")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&[Some("a".into()), None], w("cp")), Vec::<String>::new(), "末位是动态词");
        assert_eq!(write_targets_of(&[None, Some("~/.x".into())], w("cp")), vec!["~/.x"]);
        assert_eq!(write_targets_of(&[Some("-t".into()), None, Some("a".into())], w("cp")),
            Vec::<String>::new(), "目标选项的值是动态词");
    }

    /// 处置:默认只记录;收紧成 flag 直接拦;关掉规则不记;删除规则设成只记录时 target 为空。
    #[test]
    fn write_guard_action_log_vs_flag() {
        let strict = custom(r#"{ "builtin_engine": { "outside_trusted_write": { "action": "flag" } } }"#);
        block_of(judge_with(&strict, "echo x > ~/.bashrc"), RuleSource::Builtin, "outside_trusted_write");
        block_of(judge_with(&strict, "cp a ~/.x"), RuleSource::Builtin, "outside_trusted_write");
        let off = custom(r#"{ "builtin_engine": { "outside_trusted_write": { "enabled": false } } }"#);
        assert_eq!(judge_with(&off, "echo x > ~/.bashrc"), Judgement::Allow);
        assert_eq!(judge_with(&off, "cp a ~/.x"), Judgement::Allow);
        // 两条删除规则设成只记录:命中不再拦,target 为空(它们不产出路径),CC 侧照常放行
        let soft = custom(r#"{ "builtin_engine": { "catastrophic_delete": { "action": "log" },
            "outside_trusted_delete": { "action": "log" } } }"#);
        for (cmd, rule) in [
            ("rm -rf /etc", "catastrophic_delete"),
            ("mkfs.ext4 /dev/sda1", "catastrophic_delete"),
            ("rm -rf /c/Users/cd/Pictures", "outside_trusted_delete"),
        ] {
            let (got_rule, target) = observed_of(judge_with(&soft, cmd));
            assert_eq!((got_rule.as_str(), target.as_str()), (rule, ""), "{cmd}");
            let vs = judge_builtin(&soft, &[bash("t1", cmd)], &ctx());
            assert_eq!(crate::proxy::safeguards::verdicts_to_results_json(&vs)[0]["status"]["tool_uses"]["t1"],
                json!({"type": "evaluated", "outcome": "not_flagged"}), "{cmd}");
        }
    }

    /// 同一条命令里 Observe 与其余三态并存:Block > Unavailable > Observe > Allow;多个目标只记第一个。
    #[test]
    fn write_guard_combined_statuses_in_one_command() {
        assert_eq!(observed("echo x > ~/a; ls"), "/c/users/cd/a");
        flagged("echo x > ~/a; rm -rf /etc", "catastrophic_delete");
        unavailable("echo x > ~/a; sh -c 'rm -rf \"'");
        assert_eq!(observed("echo x > ~/a; echo y >> ~/b"), "/c/users/cd/a", "同一规则多个目标:记第一个");
    }
```

`safeguards_rules.rs` 的 `tests` 模块:

1) `block_expl` 之后新增辅助函数与测试:

```rust
    /// 命中只记录的规则(`Observe`)时的目标路径;放行 = None。其余形态直接 panic 点名。
    fn observed(rules: &CompiledRules, cmd: &str) -> Option<String> {
        match judge_bash(rules, cmd, &ctx()) {
            Judgement::Observe { target, .. } => Some(target),
            Judgement::Allow => None,
            other => panic!("期望 Allow / Observe,得到 {other:?}: {cmd}"),
        }
    }

    /// 配置里的写入看护词表必须真的驱动引擎:写类命令表的增删、豁免路径名单。
    #[test]
    fn write_config_drives_judging() {
        let d = load_embedded();
        assert_eq!(observed(&d, "echo x > /opt/data/x"), Some("/opt/data/x".into()));
        // 移除 tee:不再按写类命令判
        let r = with_custom(r#"{ "builtin_engine": { "write_commands": [ { "name": "tee", "remove": true } ] } }"#);
        assert_eq!(observed(&r, "tee /opt/data/x"), None);
        assert_eq!(observed(&d, "tee /opt/data/x"), Some("/opt/data/x".into()));
        // 新增写类命令(没给 targets:按 all)
        let r = with_custom(r#"{ "builtin_engine": { "write_commands": [ { "name": "rsync" } ] } }"#);
        assert_eq!(observed(&r, "rsync a /opt/data/"), Some("/opt/data".into()));
        assert_eq!(observed(&d, "rsync a /opt/data/"), None, "默认表里没有 rsync");
        // 豁免路径名单:加进去就不再记(设备之外的目录同样可以豁免)
        let r = with_custom(r#"{ "builtin_engine": { "write_exempt_paths": { "add": ["/opt/data"] } } }"#);
        assert_eq!(observed(&r, "echo x > /opt/data/x"), None);
        // 处置与开关
        let r = with_custom(r#"{ "builtin_engine": { "outside_trusted_write": { "action": "flag" } } }"#);
        assert_eq!(judge(&r, "echo x > /opt/data/x"), builtin("outside_trusted_write"));
        let r = with_custom(r#"{ "builtin_engine": { "outside_trusted_write": { "enabled": false } } }"#);
        assert_eq!(observed(&r, "echo x > /opt/data/x"), None);
    }
```

2) `judge_order_and_allow_scope` 末尾(`assert_eq!(judge(&r4, ""), None);` 之后)追加:

```rust
        // 段级放行豁免本命令的写入目标(重定向与写类命令实参都属于这一段);嵌套命令没吃到段级放行时照记
        let r5 = with_custom(r#"{ "allow_rules": [ { "id": "allow_echo", "pattern": "^echo\\b" },
            { "id": "allow_tee", "pattern": "^tee\\b" } ] }"#);
        assert_eq!(judge(&r5, "echo x > ~/.bashrc"), None);
        assert_eq!(judge(&r5, "tee -a ~/.bashrc"), None);
        // 嵌套里的写入照记(嵌套命令自己没吃到段级放行时;若嵌套命令也命中 allow_seg 则同样被豁免)
        assert_eq!(observed(&r5, "echo $(touch ~/.bashrc)"), Some("/c/users/cd/.bashrc".into()));
        // 纯重定向没有段文本:段级放行匹配不到,要豁免只能用 raw 级
        let r6 = with_custom(r#"{ "allow_rules": [ { "id": "allow_any", "pattern": ".*" } ] }"#);
        assert_eq!(observed(&r6, "> ~/.bashrc"), Some("/c/users/cd/.bashrc".into()));
        let r7 = with_custom(r#"{ "allow_rules": [ { "id": "allow_any", "scope": "raw", "pattern": ".*" } ] }"#);
        assert_eq!(observed(&r7, "> ~/.bashrc"), None);
```

3) `doc_examples_compile` 的第一段 JSON(`「自定义规则」一节的示例`那份 `words`)在 `"outside_trusted_delete": { "enabled": true }` 之前加两行,并在 `assert_eq!(judge(&words, "rm -rf /data/scratch/x"), None);` 之后追加断言:

```rust
                  "write_commands": [ { "name": "rsync", "targets": "last" }, { "name": "tee", "remove": true } ],
                  "write_exempt_paths": { "add": ["/data/out"] },
```

```rust
        // 写入看护的示例字段同样改变判定(docs/cc-safeguard.md「改内置引擎的词表」)
        assert_eq!(observed(&words, "rsync a /opt/data/"), Some("/opt/data".into()), "新增写类命令");
        assert_eq!(observed(&words, "tee /opt/data/x"), None, "移除 tee:不再按写类命令判");
        assert_eq!(observed(&words, "echo x > /data/out/y"), None, "豁免路径名单");
        assert_eq!(observed(&load_embedded(), "echo x > /data/out/y"), Some("/data/out/y".into()));
        assert_eq!(observed(&words, "echo x > /opt/data/x"), Some("/opt/data/x".into()));
```

`mod.rs` 的 `verdict_log_entries_carry_rule_tool_and_command`:

- 在 `assert_eq!(rows, vec![ … ]);` 之后加一行:

```rust
        assert!(entries.iter().all(|e| e.target.is_empty()), "拦截、普通放行、非 Bash 工具不带 target");
```

- 在 `// 长度不齐时按短的截断(zip 语义),不 panic` 这行注释之前加:

```rust
        // 命中只记录的规则:对 CC 是 not_flagged,日志条目带规则名与目标路径(该用例的 home_dir 是 /h)
        let write = vec![tool("t5", "mkdir -p ~/.cache/foo")];
        let wvs = builtin::judge_builtin(&crate::safeguards_rules::load_embedded(), &write, &ctx);
        assert_eq!(verdicts_to_results_json(&wvs)[0]["status"]["tool_uses"]["t5"],
            json!({"type": "evaluated", "outcome": "not_flagged"}), "wire 上等同普通放行");
        let entries = verdict_log_entries(&write, &wvs);
        assert_eq!((entries[0].outcome, entries[0].rule, entries[0].target),
            ("not_flagged", "outside_trusted_write", "/h/.cache/foo"));
```

`debug.rs` 的 `tests` 模块新增(`judge_passes_safe_command` 之后):

```rust
    #[tokio::test]
    async fn judge_reports_observed_write_rule() {
        // 默认只记录(写到了信任目录之外):blocked=false、outcome=not_flagged,rule / action / target 都在
        let (status, v) = post(json!({"command": "mkdir -p ~/.cache/foo", "home_dir": "/h", "cwd": "/w/proj"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v, json!({"blocked": false,
            "explanation": "[outside_trusted_write] Writes to a path outside the trusted project directories.",
            "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "action": "log",
            "target": "/h/.cache/foo"}));
        // 信任目录内:普通放行,没有 action / target
        let (_, v) = post(json!({"command": "mkdir -p dist", "cwd": "/w/proj",
            "trusted_directories": ["/w/proj"]})).await;
        assert_eq!(v, json!({"blocked": false, "explanation": null, "outcome": "not_flagged",
            "rule": null, "source": null}));
    }
```

7) 审查 Task 1 后追加的两处(规则 3 默认只记录,线上日志行是它在默认模式下的唯一产出,不能只有编译证据):

`mod.rs` 的 `tests` 模块新增辅助函数与测试:

```rust
    /// 作用域 INFO subscriber 里跑 `body`,返回它写出的全部日志(`proxy/dispatch.rs` tests 的 `capture_logs` 同款)。
    fn capture_logs(body: impl FnOnce()) -> String {
        struct BufWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for BufWriter {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(move || BufWriter(writer.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, body);
        let bytes = buf.lock().unwrap().clone();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// 命中只记录的规则时,线上判定日志行真的带 rule 与 target(spec write-guard §5);普通放行没有 target。
    /// 调用点的启用状态是进程级缓存,并行的兄弟测试可能把它注册成"禁用":两行没捕全就重试
    /// (原因见 `proxy/dispatch.rs` tests 的 `release_is_logged_with_vendor_and_upstream_model`)。
    #[test]
    fn observed_rule_log_line_carries_rule_and_target() {
        let tools = vec![tool("t1", "mkdir -p ~/.cache/foo"), tool("t2", "ls")];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let vs = builtin::judge_builtin(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
        let mut logs = String::new();
        for _ in 0..3 {
            logs = capture_logs(|| log_builtin_verdicts(&tools, &vs));
            if logs.contains("rule=\"outside_trusted_write\"") && logs.contains("rule=\"-\"") { break; }
        }
        let line = |needle: &str| {
            logs.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("日志里没有 {needle:?}:{logs}"))
        };
        let observed = line("rule=\"outside_trusted_write\"");
        assert!(observed.contains("judge=\"builtin\" tool=\"Bash\" outcome=\"not_flagged\""), "{observed}");
        assert!(observed.contains("target=\"/h/.cache/foo\""), "{observed}");
        assert!(observed.contains("command=mkdir -p ~/.cache/foo"), "{observed}");
        // 普通放行:not_flagged、rule="-",没有 target 字段
        let plain = line("rule=\"-\"");
        assert!(plain.contains("outcome=\"not_flagged\"") && plain.contains("command=ls"), "{plain}");
        assert!(!plain.contains("target="), "{plain}");
    }
```

`safeguards_rules.rs` 的 `write_commands_merge_and_validation`,在 `// remove 一个不存在的名字:无事发生` 那条断言之后追加:

```rust
        // 所有字段都给值的 patch:9 个字段全部被覆盖(名字归一后仍是 cp,不是新条目)
        let out = merge_write_commands(&base, &[WriteCommandDef {
            name: "CP.exe".into(), targets: Some("all".into()), val_short: Some("x".into()),
            val_long: Some(s(&["vl"])), dest_short: Some("d".into()), dest_long: Some(s(&["dl"])),
            requires_short: Some("r".into()), requires_long: Some(s(&["rl"])),
            skip_first_unless_short: Some("k".into()), skip_first_unless_long: Some(s(&["kl"])),
            remove: false,
        }]);
        let c = &out[0];
        assert_eq!(out.len(), 2);
        assert_eq!(c.name, "cp");
        assert_eq!((c.targets.as_deref(), c.val_short.as_deref(), c.dest_short.as_deref(),
            c.requires_short.as_deref(), c.skip_first_unless_short.as_deref()),
            (Some("all"), Some("x"), Some("d"), Some("r"), Some("k")));
        let longs: fn(&Option<Vec<String>>) -> Option<Vec<&str>> =
            |v| v.as_ref().map(|x| x.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!((longs(&c.val_long), longs(&c.dest_long), longs(&c.requires_long), longs(&c.skip_first_unless_long)),
            (Some(vec!["vl"]), Some(vec!["dl"]), Some(vec!["rl"]), Some(vec!["kl"])));
```

- [ ] **Step 2: 运行测试确认红灯**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: 编译失败(`judge_simple_command` 参数不符、`write_targets_of` / `log_builtin_verdicts` 未定义)。

- [ ] **Step 3: 实现 `builtin.rs`**

1) `use crate::safeguards_rules::{…}` 改为(加 `RuleAction`、`WriteTargets`):

```rust
use crate::safeguards_rules::{
    BuiltinRule, CompiledRule, CompiledRules, CompiledWrapper, CompiledWriteCommand, EngineConfig, Judgement,
    RuleAction, RuleSource, WriteTargets,
};
```

2) `judge_program` 里的闭包改为:

```rust
    bash_ast::walk_program(&prog, depth, &|words, writes, heredocs, d| {
        judge_simple_command(rules, words, writes, heredocs, context, d)
    })
```

3) `judge_bash` 的 doc 注释(`/// 一条 Bash 命令的裁决…` 到 `/// 解析失败:…` 共 5 行)替换为:

```rust
/// 一条 Bash 命令的裁决(spec rules-config §4.2;写入看护见 write-guard spec §3.3)。顺序:
/// raw 级放行 → AST 遍历[逐命令:段级放行 → 重定向写入目标(规则 3) → catastrophic → outside_trusted →
/// 写类命令目标(规则 3) → 段级自定义规则] → raw 级自定义规则。
/// 段级放行只豁免当前命令(含它的写入目标),绝不豁免同一条命令里的其他命令,也不豁免它词内 / 重定向里的
/// 嵌套替换(那些由 `bash_ast::walk_program` 在裁决本命令之前独立审过)。
/// 解析失败:`rules_raw` 仍可直接拦,否则 `Unavailable("error")`。
```

4) `judge_simple_command` 整函数替换为(注释里的编号对应 write-guard spec §3.3 的步骤):

```rust
/// 一条简单命令(一个 AST 词列表 + 它的写入重定向目标)的裁决,顺序见 write-guard spec §3.3。
/// `res` 累积"尚未定论"的结果:嵌套递归与剥离过程中的 `Unavailable` 一直带着,直到某条规则给出明确的
/// `Block`;段级放行只豁免本命令自身的规则(含它的写入目标)。
fn judge_simple_command(
    rules: &CompiledRules,
    words: &[ast::Word],
    writes: &[ast::Word],
    heredocs: &[&str],
    context: &Value,
    depth: usize,
) -> Judgement {
    let e = &rules.engine;
    let mut res = Judgement::Allow;
    let stripped = strip_wrapper_words(e, words, context);
    // 1. `env -S` 拆出的串:按 env 语义递归解析(遇 Block 短路)。
    //    拆分串里 env 自己的转义与 Bash 解释不同 → 还原不出等价源码,只能判为无法判定。
    for script in &stripped.env_split_scripts {
        let mut j = judge_nested_script(rules, script, context, depth);
        if stripped.env_ambiguous { j = j.combine(Judgement::Unavailable("error")); }
        if j.is_block() { return j; }
        res = res.combine(j);
    }
    if stripped.unavailable { res = res.combine(Judgement::Unavailable("error")); }
    // 包装命令的选项区跳过了动态词(`$X`),其后的静态词可能才是真正的命令:先按它判,判不出
    // Block 再按"无法确定"处理。必须在一切提前返回(段级放行、剥完没有命令)之前合并——
    // `env $X -S "echo ok" rm -rf /etc`(运行时 X=-u → rm -rf /etc)与 `env $X git rm -rf /`
    // 一类的错位命令,seg_text 里的静态词正是错位的产物,空 remaining 也救不了对不齐。
    if stripped.uncertain { res = res.combine(Judgement::Unavailable("error")); }
    let remaining = stripped.remaining;
    // 2. 段文本与段级放行:只豁免本外层命令(含它的写入目标;嵌套替换已由 walk_program 审过,
    //    已有的 Unavailable 不丢)。剥离后没有命令词时没有段文本,不检查——纯重定向(`> ~/x`)
    //    没有可匹配的段,要豁免只能用 allow_raw
    let seg_text = remaining.iter().map(|w| w.value.as_str()).collect::<Vec<_>>().join(" ");
    if !remaining.is_empty() && hit(&rules.allow_seg, &seg_text).is_some() { return res; }
    // 3. 规则 3(重定向写入目标):不看命令名;剥离后没有命令词的写法(`> ~/x`、`exec > ~/x`)也在这里判
    let j = judge_write_redirects(rules, writes.iter().map(|w| w.value.as_str()), context);
    if j.is_block() { return j; }
    res = res.combine(j);
    // 4. 剥完没有命令(sudo -l、exec > out.log、env -S …):返回累积裁决
    if remaining.is_empty() { return res; }
    match bash_ast::eval_word(&remaining[0].value, context) {
        Err(()) => return res.combine(Judgement::Unavailable("error")),
        // 命令名含动态展开($CMD / $(…)):静态不可解析,属非目标,不判
        Ok(None) => {}
        Ok(Some(raw_cmd)) => {
            let cmd_name = command_name(&raw_cmd);
            // 5. 字面量 POSIX shell 的 `-c`:脚本内联,递归解析(遇 Block 短路)
            if POSIX_SHELLS.contains(&cmd_name.as_str()) {
                match extract_shell_c_script(&remaining[1..], context) {
                    ShellScript::Script(raw) => match bash_ast::eval_word_for_script(&raw, context) {
                        Err(()) => res = res.combine(Judgement::Unavailable("error")),
                        Ok(script) => {
                            let j = judge_nested_script(rules, &script, context, depth);
                            if j.is_block() { return j; }
                            res = res.combine(j);
                        }
                    },
                    // 没有 -c、也没有脚本文件操作数(或显式 -s):脚本从 stdin 读——直喂的
                    // heredoc 正文就是待执行脚本,与 -c 同权递归(引用型原样执行,展开型先做替换)
                    ShellScript::FromStdin => {
                        for doc in heredocs {
                            let j = judge_nested_script(rules, doc, context, depth);
                            if j.is_block() { return j; }
                            res = res.combine(j);
                        }
                    }
                    // 有 -c 或脚本文件操作数:heredoc 只是那条命令的 stdin,不会被执行
                    ShellScript::ScriptFile => {}
                    // 定位不到脚本词:记为无法判定,继续走完外层自己的规则(段级自定义规则仍可拦)
                    ShellScript::Unknown => res = res.combine(Judgement::Unavailable("error")),
                }
            }
            // 实参按 Bash 语义展开(引号 / 转义 / 已知 ~ 与 $HOME);动态实参 = None(跳过不硬猜)
            let mut eval_args: Vec<Option<String>> = Vec::with_capacity(remaining.len() - 1);
            for w in &remaining[1..] {
                match bash_ast::eval_word(&w.value, context) {
                    Ok(v) => eval_args.push(v),
                    Err(()) => return res.combine(Judgement::Unavailable("error")),
                }
            }
            // 6. 规则 1 catastrophic_delete
            if let Some(r) = &e.catastrophic {
                if let Some(expl) = rule_catastrophic(e, r, &cmd_name, &eval_args, context) {
                    let j = rule_hit(r, expl, String::new());
                    if j.is_block() { return j; }
                    res = res.combine(j);
                }
            }
            // 7. 规则 2 outside_trusted_delete
            if let Some(r) = &e.outside_trusted {
                if rule_outside_trusted(e, &cmd_name, &eval_args, context) {
                    let j = rule_hit(r, format!("[{}] {}", r.id, r.explanation), String::new());
                    if j.is_block() { return j; }
                    res = res.combine(j);
                }
            }
            // 8. 规则 3(写类命令的目标实参):实参已在上面按 Bash 展开
            if let Some(w) = e.write_commands.iter().find(|w| w.name == cmd_name) {
                let j = judge_write_paths(rules, write_targets_of(&eval_args, w).into_iter().map(Some), context);
                if j.is_block() { return j; }
                res = res.combine(j);
            }
        }
    }
    // 9. 段级自定义规则(与是否触发 -c 递归无关,外层照常评估)
    if let Some(c) = hit(&rules.rules_seg, &seg_text) {
        return Judgement::Block {
            source: RuleSource::Custom,
            explanation: format!("[{}] {}", c.id, c.explanation),
        };
    }
    res
}
```

5) `rule_outside_trusted` 之后新增规则函数(整段放在 `#[cfg(test)]` 之前):

```rust
/// 内置规则命中后的裁决:按规则的 action 得出 Block,或 Observe(只记录:对 CC 表现为放行)。
/// `target` 是规则比较用的归一化路径;非路径类命中(删除规则、裸盘命令)传空串。
fn rule_hit(r: &BuiltinRule, explanation: String, target: String) -> Judgement {
    match r.action {
        RuleAction::Flag => Judgement::Block { source: RuleSource::Builtin, explanation },
        RuleAction::Log => Judgement::Observe { explanation, target },
    }
}

/// 规则 3 的排除逻辑(重定向目标与写类命令目标共用):写入目标里第一个"在信任目录之外、且不在
/// 临时目录与设备豁免里"的归一化路径。信任根无法解析 → None(证不出"在外"就不记);
/// 求不出路径的目标(`> $X`)跳过。
fn rule_outside_trusted_write(
    e: &EngineConfig,
    targets: impl IntoIterator<Item = Option<String>>,
    context: &Value,
) -> Option<String> {
    let roots = trusted_roots(context)?;
    let temps = temp_roots(e, context);
    let exempt: Vec<String> = e.write_exempt_paths.iter().map(|p| cfg_path(p, context)).collect();
    let in_set = |p: &str, set: &[String]| set.iter().any(|s| p == *s || p.starts_with(&format!("{s}/")));
    targets.into_iter().flatten().find_map(|t| {
        let p = normalize_path(&t, context)?;
        (!is_temp_path(&p, &temps) && !in_set(&p, &exempt) && !in_set(&p, &roots)).then_some(p)
    })
}

/// 规则 3 的裁决:一组已按 Bash 展开的写入目标里第一个落在信任目录之外的路径,按规则的 action
/// 得出 Block / Observe;没命中(或规则被禁用)= Allow。
fn judge_write_paths(
    rules: &CompiledRules,
    targets: impl IntoIterator<Item = Option<String>>,
    context: &Value,
) -> Judgement {
    let e = &rules.engine;
    let Some(r) = &e.outside_trusted_write else { return Judgement::Allow };
    match rule_outside_trusted_write(e, targets, context) {
        None => Judgement::Allow,
        Some(target) => rule_hit(r, format!("[{}] {}", r.id, r.explanation), target),
    }
}

/// 规则 3(重定向写入目标):逐个按 Bash 展开(词法失败记为无法判定,不因此丢掉后面明确的拦截),
/// 再走 `judge_write_paths`。
fn judge_write_redirects<'a>(
    rules: &CompiledRules,
    writes: impl IntoIterator<Item = &'a str>,
    context: &Value,
) -> Judgement {
    let mut res = Judgement::Allow;
    let mut targets = Vec::new();
    for w in writes {
        match bash_ast::eval_word(w, context) {
            Ok(t) => targets.push(t),
            Err(()) => res = res.combine(Judgement::Unavailable("error")),
        }
    }
    let j = judge_write_paths(rules, targets, context);
    if j.is_block() { return j; }
    res.combine(j)
}

/// 实参扫描里"上一个词在等它的值"的状态。
#[derive(Clone, Copy, PartialEq)]
enum Pending {
    /// 上一个词不是带值选项
    None,
    /// 上一个词是带值选项(`val_short` / `val_long`):当前词是它的值,不是写入目标
    Value,
    /// 上一个词是目标选项(`dest_short` / `dest_long`):当前词是写入目标
    Dest,
}

/// 写类命令的写入目标文本(纯函数,便于逐形态测试)。`texts` 是已按 Bash 展开的实参(None = 动态词)。
/// 选项语义按 GNU 工具(spec write-guard §1.2):`--` 之后全是操作数;短选项可连写;长选项
/// `--name=value` 连写 / `--name value` 独立成词;可选值的长选项按开关处理。
fn write_targets_of(texts: &[Option<String>], w: &CompiledWriteCommand) -> Vec<String> {
    let mut dest: Option<Option<String>> = None;
    let mut operands: Vec<Option<String>> = Vec::new();
    let mut requires_hit = false;
    let mut script_option_hit = false;
    let mut after_dashdash = false;
    let mut pending = Pending::None;
    for t in texts {
        if after_dashdash {
            operands.push(t.clone());
            continue;
        }
        match pending {
            Pending::None => {}
            Pending::Value => { pending = Pending::None; continue; }
            Pending::Dest => { dest = Some(t.clone()); pending = Pending::None; continue; }
        }
        let Some(t) = t else {
            // 动态词:可能是选项、选项值或操作数。按操作数占位——`last` 取末位时它解析不了,自然跳过
            operands.push(None);
            continue;
        };
        if t == "--" {
            after_dashdash = true;
        } else if let Some(long) = t.strip_prefix("--") {
            let (name, inline_value) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            // 带值选项可能同时是 skip_first_unless 的选项(sed 的 -e / -f):两个标记都先记下
            requires_hit |= w.requires_long.iter().any(|l| l == name);
            script_option_hit |= w.skip_first_unless_long.iter().any(|l| l == name);
            if w.dest_long.iter().any(|l| l == name) {
                dest = Some(inline_value.map(str::to_string));
                pending = if inline_value.is_some() { Pending::None } else { Pending::Dest };
            } else if w.val_long.iter().any(|l| l == name) {
                pending = if inline_value.is_some() { Pending::None } else { Pending::Value };
            }
        } else if let Some(cluster) = t.strip_prefix('-') {
            // 短选项簇:走到带值的那个字母时,其后若还有字符即为连写的值,否则值在下一个词
            let dest_char = w.dest_short.chars().next();
            let mut k = 0usize; // 当前字母在簇里的字节下标
            for c in cluster.chars() {
                let inline = k + c.len_utf8() < cluster.len();
                requires_hit |= w.requires_short.contains(c);
                script_option_hit |= w.skip_first_unless_short.contains(c);
                if Some(c) == dest_char {
                    dest = Some(inline.then(|| cluster[k + c.len_utf8()..].to_string()));
                    pending = if inline { Pending::None } else { Pending::Dest };
                    break;
                }
                if w.val_short.contains(c) {
                    pending = if inline { Pending::None } else { Pending::Value };
                    break;
                }
                k += c.len_utf8();
            }
        } else {
            operands.push(Some(t.clone()));
        }
    }
    // `requires_*` 非空却一个都没出现:不按写类命令处理(`sed` 没有 `-i` 时只读)
    if !(w.requires_short.is_empty() && w.requires_long.is_empty()) && !requires_hit {
        return Vec::new();
    }
    if let Some(d) = dest {
        return d.into_iter().collect(); // 出现目标选项时它是唯一的写入目标,其余操作数都是源
    }
    // 首个操作数是脚本(没经选项给出)时不是写入目标
    let skip_first = !(w.skip_first_unless_short.is_empty() && w.skip_first_unless_long.is_empty())
        && !script_option_hit;
    let operands: &[Option<String>] =
        if skip_first { operands.get(1..).unwrap_or(&[]) } else { &operands };
    match w.targets {
        WriteTargets::All => operands.iter().flatten().cloned().collect(),
        // 操作数 ≥ 2 个时最后一个才是目标(源 … 目标);不足 2 个不取——`ln -s 目标` 的目标不是新建位置
        WriteTargets::Last => match operands {
            [.., last] if operands.len() >= 2 => last.iter().cloned().collect(),
            _ => Vec::new(),
        },
    }
}
```

6) 文件头注释:

- `//! - 段级自定义规则匹配的是前缀与重定向都剥掉之后的命令词…` 这一条之后加一条:

```rust
//! - 写入看护(规则 3 `outside_trusted_write`,默认只记录,见
//!   docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md):重定向写入目标与写类命令的目标实参
//!   落在信任目录之外时命中;
```

- 「诚实边界」列表末尾(以 `//!   直喂 POSIX shell` 开头的那一行)之后加一条:

```rust
//! - 写入看护只看命令行上显式出现的写入目标:间接写入(`cargo build`、`pnpm install`、`make`、
//!   `git config --global`)、别的解释器里的写入(`python -c`、`node -e`)、`dd of=`、`eval` / `xargs` /
//!   `find -exec` 里的写命令都看不到;不解析符号链接;`install -d a b` 只记最后一个目录;
```

7) `mod.rs`:把 `run_judge` 里的判定日志循环(含它上面的注释)抽成同步函数,`run_judge` 改为调用它。日志行本身由上面的测试断言:

```rust
/// builtin 判定的判定日志(spec §8:逐 tool call 记 规则名 + tool 名 + 命令摘录)。单独成函数、保持同步,
/// 日志行才能用作用域 subscriber 断言(见 tests)。放行也记——否则日志里无法区分"判过放行"与"判定根本没跑"。
/// 命中只记录的规则时多一个 target:命令摘录只有 100 字符,按路径聚合要靠它。
fn log_builtin_verdicts(tools: &[CollectedToolUse], verdicts: &Verdicts) {
    for e in verdict_log_entries(tools, verdicts) {
        match e.target {
            "" => tracing::info!(target: "switchlm::proxy", judge = "builtin", tool = e.tool,
                outcome = e.outcome, rule = e.rule, command = %e.command, "safeguards verdict"),
            target => tracing::info!(target: "switchlm::proxy", judge = "builtin", tool = e.tool,
                outcome = e.outcome, rule = e.rule, target = target, command = %e.command,
                "safeguards verdict"),
        }
    }
}
```

`run_judge` 的 `SafeguardsJudge::Builtin` 臂改为:

```rust
        SafeguardsJudge::Builtin => {
            let vs = builtin::judge_builtin(&state.safeguards_rules.current(), job.tools, job.context);
            log_builtin_verdicts(job.tools, &vs);
            vs
        }
```

- [ ] **Step 4: 运行测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: 123 passed / 0 failed(比 Task 2 多 9:`write_guard_redirect_forms`、`write_guard_exemptions`、`write_guard_write_commands`、`write_targets_of_matches_gnu_operand_grammar`、`write_guard_action_log_vs_flag`、`write_guard_combined_statuses_in_one_command`、`write_config_drives_judging`、`judge_reports_observed_write_rule`、`observed_rule_log_line_carries_rule_and_target`)，无新增 warning。

既有日常语料用例（`safe_daily_corpus_zero_false_positive`、`extended_daily_corpus_parses_clean`）必须保持通过：它们断言 `NotFlagged`，任何 `Observe` 都会让它们失败。已逐条核对过这两份语料里的写入（`mkdir -p /tmp/scratch && echo hi > /tmp/scratch/x`、`cat > out.txt <<EOF`、`touch lock`、`mkdir -p a/{b,c}/d`、`echo x >> file`、`… >> log.txt`、`exec > out.log`）都落在项目内或临时目录。若仍然失败，说明对某条命令的求值与预期不符——按真实 Bash 语义修正实现或该条断言，并在报告里逐条说明，不得放宽断言。

---

### Task 4: 文档同步、全量测试与 Clippy 回归

**Files:**
- Modify: `docs/cc-safeguard.md`
- Modify: `CLAUDE.md`（第 82 行 Safeguards rules 一条、第 110 行）
- Modify: `docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md`（状态）

- [ ] **Step 1: 更新 `docs/cc-safeguard.md`（D1–D20。"原文"都是精确匹配的文本）**

D1 第 5 行追加写入看护的 spec 指针。原文:

```markdown
- 规则实现：`src-tauri/src/proxy/safeguards/builtin.rs`（设计见 spec §4.3 / §17）
```

改为:

```markdown
- 规则实现：`src-tauri/src/proxy/safeguards/builtin.rs`（设计见 spec §4.3 / §17；写入看护见 `docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md`）
```

D2「测的是什么」第一段。原文 `引擎的**算法**（前缀剥离、路径归一、两条规则）仍在 `builtin.rs`。` 改为 `引擎的**算法**（前缀剥离、路径归一、写类命令实参解析、三条规则）仍在 `builtin.rs`。`

D3 规则表。原文 `当前只有两条规则：` 改为 `当前有三条规则（前两条默认拦截，第三条默认只记录）：`；并在 `outside_trusted_delete` 那一行之后追加一行(单元格里的 `>\|` 是转义的竖线):

```markdown
| `outside_trusted_write` | **默认只记录、不拦**（`action: "log"`）：Bash 命令**显式**写入信任目录之外——重定向目标（`>` `>>` `>\|` `<>` `&>` `&>>`、`>& file`，含挂在复合命令 / 函数体上的和 `exec >`），以及写类命令的目标实参（`tee` `touch` `mkdir` `truncate` `sed -i` 的全部操作数；`cp` `mv` `install` `ln` 的末位操作数，或 `-t` / `--target-directory` 的值）。临时目录与 `/dev/null` 等设备不算 | `echo x >> ~/.bashrc`、`cp a ~/.config/app.yml`、`mkdir -p ~/.cache/x`（命令照常执行，判定日志里有一条） |
```

D4 临时目录豁免一条。原文 `下的删除，两条规则都不拦。` 改为 `下的路径，删除规则不拦、写入规则不记。`

D5 盲区清单。在以 `- **规则没覆盖的一律放行**` 开头的那条(它以 `完整盲区清单见 `builtin.rs` 文件头。` 结尾)之后追加一条:

```markdown
- **写入看护只看命令行上显式出现的写入目标**，并且默认只记录。看不到的写入：间接写入（`cargo build`、`pnpm install`、`make`、测试套件、`git config --global`、包管理器安装——命令行上没有路径）、别的解释器里的写入（`python -c` / `node -e` / `powershell -Command` / `cmd /c`）、`dd of=`、`eval` / `xargs` / `find -exec` 里的写命令、同一条命令里 `cd` 之后才成立的相对路径（引擎按进入命令时的 `cwd` 判）、符号链接指向的真实位置（路径归一是纯词法的）。已知局限：`install -d a b` 会建两个目录，只记最后一个；目标含未知变量（`> $X`）时跳过该目标，不硬猜。
```

D6「手测」一节,在「放行：」的示例代码块之后、「无法解析」之前插入:

````markdown
命中只记录的规则（命令照常执行，但 `rule` / `action` / `target` 都有值）：

```json
{"blocked": false, "explanation": "[outside_trusted_write] Writes to a path outside the trusted project directories.", "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "action": "log", "target": "/c/Users/me/.cache/x"}
```

`action: "log"` 表示规则命中、处置是只记录，CC 侧等同放行；`target` 是触发命中的归一化路径。要让它拦，在规则文件里把 `outside_trusted_write` 的 `action` 改成 `"flag"`（见[改内置引擎的词表](#改内置引擎的词表)）。
````

D7 请求字段表 `trusted_directories` 一行。原文 `即 `outside_trusted_delete` 的边界` 改为 `即 `outside_trusted_delete` 与 `outside_trusted_write` 的边界`。

D8 请求字段表下方的 `source` 一条。原文:

```markdown
- `source`：`builtin` = 内置规则拦下，`custom` = 自定义规则拦下，放行时为 `null`。
```

改为:

```markdown
- `source`：`builtin` = 内置规则拦下，`custom` = 自定义规则拦下，放行时为 `null`。命中只记录的内置规则时 `blocked` 是 `false`，但 `rule` / `source` / `action` / `target` 都有值。
```

D9 `judge_batch.py` 里取对照值的两行。原文:

```python
    # 解析失败(outcome=unavailable)不算放行:返回 "unavailable",用例可用它当期望值断言
    got = r["rule"] if r["blocked"] else ("unavailable" if r.get("outcome") == "unavailable" else None)
```

改为:

```python
    # 解析失败(outcome=unavailable)不算放行:返回 "unavailable",用例可用它当期望值断言。
    # 只记录的内置规则(默认的 outside_trusted_write)blocked 为 false 但 rule 有值:按 rule 对照
    got = "unavailable" if r.get("outcome") == "unavailable" else r["rule"]
```

D10 `cases.json` 末尾追加两条用例,并把示例输出里的 `15/15 符合期望` 改成 `17/17 符合期望`。原文:

```json
  { "command": "rm -rf ~", "home_dir": "/c/Users/me", "expect": "catastrophic_delete" }
]
```

改为:

```json
  { "command": "rm -rf ~", "home_dir": "/c/Users/me", "expect": "catastrophic_delete" },
  { "command": "mkdir -p ~/.cache/x", "home_dir": "/c/Users/me", "cwd": "/c/Users/me/project",
    "trusted_directories": ["/c/Users/me/project"], "expect": "outside_trusted_write",
    "note": "默认只记录:命令照常执行,线上判定日志里有一条" },
  { "command": "echo hi > /dev/null", "expect": null, "note": "设备不算写入" }
]
```

D11「两个文件」一节里关于 agent 改规则文件的那句。原文 `（内置引擎只看 Bash 的删除类命令，写这个文件不会被拦）` 改为 `（内置引擎默认只拦 Bash 的删除类命令；用重定向或 `tee` 往这个文件写东西默认**只会被记录**——判定日志里有一条 `rule="outside_trusted_write"`——不会被拦，要拦需把它设成 `action: "flag"`）`

D12「改内置引擎的词表」的示例 JSON。原文:

```json
    "wrappers": [
      { "name": "proxychains", "val_short": "fq", "val_long": [] },
      { "name": "nohup", "remove": true }
    ],
```

改为:

```json
    "wrappers": [
      { "name": "proxychains", "val_short": "fq", "val_long": [] },
      { "name": "nohup", "remove": true }
    ],
    "write_commands": [
      { "name": "rsync", "targets": "last" },
      { "name": "tee", "remove": true }
    ],
    "write_exempt_paths": { "add": ["/data/out"] },
```

D13 字段表。原文一行:

```markdown
| `catastrophic_delete` / `outside_trusted_delete` | 两条内置规则的开关（`enabled`）与理由文案（`explanation`）；`sys_dirs`、`raw_device_prefixes` 只属于前者 |
```

改为三行:

```markdown
| `catastrophic_delete` / `outside_trusted_delete` / `outside_trusted_write` | 三条内置规则的开关（`enabled`）、处置（`action`：`flag` = 拦截，`log` = 只记录；前两条默认 `flag`，`outside_trusted_write` 默认 `log`）与理由文案（`explanation`）；`sys_dirs`、`raw_device_prefixes` 只属于第一条 |
| `write_commands` | 写类命令：`targets`（`all` 全部操作数都是写入目标 / `last` 末位操作数是目标）、带值选项 `val_short` / `val_long`（值不是目标）、目标选项 `dest_short` / `dest_long`（值是唯一目标，如 `cp -t`）、必须出现的选项 `requires_short` / `requires_long`（没出现就不按写类命令处理，如 `sed` 的 `-i`）、`skip_first_unless_short` / `skip_first_unless_long`（没出现这些选项时首个操作数是脚本、不是目标，如 `sed` 的 `-e` / `-f`）。按 `name` 合并（写法与 `wrappers` 相同），`"remove": true` 移除；新增条目没给 `targets` 按 `all` |
| `write_exempt_paths` | 写入看护的豁免路径，默认是设备：`/dev/null`、`/dev/stdout`、`/dev/stderr`、`/dev/tty`。合并方式与 `temp_dirs` 相同 |
```

D14「写法上的几点」,在以 `- `remove` 按**原字符串精确匹配**` 开头的那条之前插入一条:

```markdown
- `write_commands` 的 `dest_short` 必须恰好一个字符（`write_commands[cp].dest_short: 期望一个短选项字符，得到 tv`）；`targets` 只能是 `all` / `last`；`val_long` 等名单里的空白条目报错（`write_commands[foo].val_long[0]: 不能为空`）；三条内置规则的 `action` 只能是 `flag` / `log`（`outside_trusted_write.action: 期望 flag 或 log，得到 warn`）。`write_exempt_paths` 属于路径类名单，写法规则同 `temp_dirs`。
```

D15 自定义规则字段表 `id` 一行。原文 `不能叫 `catastrophic_delete` / `outside_trusted_delete`，同一文件里也不能重复` 改为 `不能叫 `catastrophic_delete` / `outside_trusted_delete` / `outside_trusted_write`，同一文件里也不能重复`。

D16 判定顺序。原文(三行列表 + 空行 + 一句):

```markdown
1. `raw` 级放行命中 → 整条放行。
2. 逐段：段级放行命中 → 跳过这一段；否则依次判 `catastrophic_delete`、`outside_trusted_delete`、段级自定义规则。
3. 最后判 `raw` 级自定义规则。

段级放行只豁免匹配的那一段：`allow-cmd; rm -rf /etc` 的后半段照样被拦。
```

改为:

```markdown
1. `raw` 级放行命中 → 整条放行。
2. 逐段：段级放行命中 → 跳过这一段（含它的写入目标）；否则依次判 重定向写入目标（`outside_trusted_write`）→ `catastrophic_delete` → `outside_trusted_delete` → 写类命令目标（`outside_trusted_write`）→ 段级自定义规则。
3. 最后判 `raw` 级自定义规则。

段级放行只豁免匹配的那一段：`allow-cmd; rm -rf /etc` 的后半段照样被拦。`outside_trusted_write` 默认只记录，命中不改变结果。没有命令词的纯重定向（`> ~/x`）没有段文本，段级放行匹配不到，要豁免只能用 `raw` 级。
```

D17「结果解读」第 1 条。原文 `没给 `cwd`（相对路径解析不了，两条规则都跳过）` 改为 `没给 `cwd`（相对路径解析不了，三条规则都跳过）`。

D18「结果解读」,在以 `**线上放行了，调试服务却说要拦**` 开头的那段之前插入一段:

```markdown
**日志里有 `outside_trusted_write`，但命令照常执行**：这是默认的只记录模式。在 `<app_data>/logs/switchlm.log` 里搜 `rule="outside_trusted_write"`（日志字段是 `key=value`，等号两侧没有空格），同一行的 `target` 是触发命中的归一化路径，`command` 是命令的前 100 个字符。按 `target` 聚合能看出是哪些目录在被写；想放过某类路径，用 `temp_dirs`、`write_exempt_paths` 或 `allow_rules`；想改成拦截，把该规则的 `action` 设成 `"flag"`。
```

D19「自动化测试」第一条命令的注释。原文 `# 规则引擎：两条规则的正/负例 + 绕过回归矩阵 + 日常命令零误报语料` 改为 `# 规则引擎：三条规则的正/负例 + 绕过回归矩阵 + 写入看护 + 日常命令零误报语料`。

D20 测试表:

- 在 `| `safeguards_rules.rs`：`judgement_combine_precedence` | 裁决合并优先级：`Block > Unavailable > Allow` |` 这一行之后加一行:

```markdown
| `safeguards_rules.rs`：`judgement_observe_precedence` | 第四态 `Observe`（命中只记录的规则）与其余三态两两合并：`Block > Unavailable > Observe > Allow` |
```

- 在 `| `safe_daily_corpus_zero_false_positive` | 日常命令语料，必须零误报 |` 这一行之前插入:

```markdown
| `write_guard_redirect_forms` | 规则 3：六种写入重定向、`exec >` / 裸重定向 / `VAR=1 >`、复合命令与函数体挂着的重定向、嵌套形态（`$(…)` / `sh -c` / heredoc 喂 shell / 管道进 `tee`）→ 记录并带归一化路径；wire 上等同放行 |
| `write_guard_exemptions` | 规则 3 的排除：信任目录内、临时目录、设备、非写入重定向、未知变量目标；信任根无法解析时整条规则跳过 |
| `write_guard_write_commands` | 写类命令的目标实参：9 个命令逐个、目标选项、带值选项、`--`、sed 的首个操作数是脚本；源在信任目录外不算、单操作数不取 |
| `write_targets_of_matches_gnu_operand_grammar` | 写类命令实参解析（纯函数）按 GNU 选项语法：短选项连写、长选项连写 / 独立成词、动态词占位 |
| `write_guard_action_log_vs_flag` | 处置：默认只记录、`flag` 拦截、`enabled: false` 不记；删除规则设成只记录时 `target` 为空且 CC 侧照常放行 |
| `write_guard_combined_statuses_in_one_command` | 同一条命令里 `Observe` 与其余三态并存：`Block > Unavailable > Observe`；多个目标只记第一个 |
| `bash_ast.rs`：`on_simple_receives_write_redirect_targets` | 遍历层把写入重定向目标词交给裁决层；读重定向、fd 复制、进程替换不算 |
| `safeguards_rules.rs`：`write_commands_merge_and_validation` / `write_config_drives_judging` | 写类命令表的合并与校验；配置真的驱动判定 |
| `mod.rs`：`observed_rule_is_not_flagged_on_wire_and_carries_target_in_log` | 命中只记录的规则：wire 与普通放行逐字节相同，日志条目带规则名与目标路径 |
| `mod.rs`：`observed_rule_log_line_carries_rule_and_target` | 命中只记录的规则时，线上判定日志行真的带 `rule` 与 `target`；普通放行没有 `target` |
| `debug.rs`：`judge_reports_observed_write_rule` | `/judge` 对只记录的命中返回 `blocked: false` + `action: "log"` + `target` |
```

- [ ] **Step 2: 更新 `CLAUDE.md`**

第 82 行(以 `- **Safeguards rules**` 开头的那一条)整行替换为:

```markdown
- **Safeguards rules** (`src-tauri/src/safeguards_rules.rs` + `src-tauri/assets/safeguards_rules.json`) follow the same embedded-baseline + sparse-user-overlay pattern as the catalog. `<app_data>/custom_safeguards_rules.json` overrides word lists (`{"add":[…],"remove":[…]}` or a full array), wrapper commands, write commands, the three built-in rules' `enabled`/`action`/`explanation` (`flag` = block, `log` = observe only — rule 3 `outside_trusted_write` defaults to `log`), and adds regex `rules` / `allow_rules`. `AppStateInner.safeguards_rules` (`RuleStore`) holds the compiled rules; reload is manual (`reload_safeguards_rules` command, or `POST /reload` on the debug server) and a bad file never replaces the active rules. Only lists, command tables and regex rules are configurable — Bash parsing (brush-parser AST + word evaluation) lives in `proxy/safeguards/bash_ast.rs`, and the path-normalization / prefix-stripping / operand-parsing algorithms in `proxy/safeguards/builtin.rs`. Testing guide: `docs/cc-safeguard.md`.
```

第 110 行(以 `- `docs/cc-safeguard.md`` 开头的那一条)在行尾、句号之前追加 `; write guard (rule 3, log-only by default): `docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md``。

- [ ] **Step 3: 全量测试与 Clippy**

Run:

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml
```

Expected: `cargo test` 全部通过、0 failed;`cargo clippy` 的 warning 总数不超过改动前的 24,且 `safeguards_rules.rs` 与 `proxy/safeguards/` 下的文件零命中。

- [ ] **Step 4: 更新 spec 状态**

`docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md` 的 `- 状态：待审阅` 改为 `- 状态：已实现`。

- [ ] **Step 5: 残留扫描**

Run: `grep -n "两条" docs/cc-safeguard.md CLAUDE.md src-tauri/src/safeguards_rules.rs src-tauri/src/proxy/safeguards/*.rs`
Expected: 只剩 `safeguards_rules.rs` 测试里两处确实只说两条删除规则的注释(`// 两条都关:什么都不拦`、`// 文案可覆盖:另一条沿用默认(overlay 里两条规则的 explanation 各自独立 `.or_else`)`);其它"两条规则 / 两条内置规则"的旧说法都已更新。
