# 内置决策器「动作解析层」 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 `bash_ast` 与规则之间新增动作解析层 `action_parser`：把一条 Bash 命令解析成动作列表（动作 = 动词 + 目标），规则只读动作；语法与命令登记全部放进代码，配置只留策略与事实类名单，不再有正则规则。

**Architecture:** `bash_ast` 的遍历器改为带作用域事件的访问者模式（`Visitor::simple` / `enter` / `leave`），词内替换的遍历逻辑原样保留；`action_parser::Parser` 实现访问者，携带"当前目录"状态（子 shell 用副本、分支与循环结束后置未知、函数调用置未知），把每条简单命令归一化后按命令登记表提取动作；`rules::judge` 对动作列表跑三条结构化规则与结构化放行例外。旧 `builtin.rs` 删除。

**Tech Stack:** Rust 2021、`brush-parser 0.5`（已集成）、`serde` / `serde_json`、`tracing`、`axum`。

**Spec:** `docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md`

## Global Constraints

- **行为零变化**：裁决与现状逐条相同，唯一的例外是 spec §6 清单里的条目（每条以测试钉住）。Task 9 的金样差分测试是这道闸门。
- **仓库规范**：禁止运行 `cargo fmt`（后端是手工紧凑风格，新代码同样写紧凑风格）；**不逐任务提交**（本仓库只在用户明确要求时提交，任务结束时保持工作区改动即可）。
- **验证命令**：`cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards` 与 `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`。
- **本功能尚未发布**：不需要兼容旧的 `custom_safeguards_rules.json` 格式，配置 schema 直接换成 spec §5。
- **wire 与判定日志不变**：`verdicts_to_results_json`、`log_builtin_verdicts` 的输出逐字节不变；`Judgement` 四态与合并优先级（`Block > Unavailable > Observe > Allow`）不变。
- **命名**（全计划统一）：动词 `Op { Read, Write, Delete }`；目标 `Target { Path(String), Unknown }`；动作 `Action { op, target }`；`Actions { actions, error }`；入口 `action_parser::parse_actions(src, ctx) -> Actions`；规则处置配置键 `on_hit`（值 `flag` / `log`）。
- **不碰凭据**：测试与探针不读 API key、keyring 或凭据管理器；需要跑外部命令做验证时用 `env -i`。
- **跨平台**：Windows + Linux；路径一律经 `resolve::normalize` 归一，不写死分隔符。
- **已实测事实（计划作者 2026-12-15 验证过，实现时不必重测）**：
  - 改动前 `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards` = **123 passed / 0 failed**；`cargo clippy … | grep -c "^warning: "` = **25**。
  - brush-parser 0.5.0 的 AST（`~/.cargo/registry/src/index.crates.io-*/brush-parser-0.5.0/src/ast.rs`）：
    `pub type CompleteCommand = CompoundList;`、`CompoundList(pub Vec<CompoundListItem>)`、
    `CompoundListItem(pub AndOrList, pub SeparatorOperator)`、`SeparatorOperator { Async, Sequence }`、
    `AndOrList { first: Pipeline, additional: Vec<AndOr> }`、`AndOr::And(Pipeline) | Or(Pipeline)`、
    `Pipeline { timed, bang, seq: Vec<Command> }`、
    `Command::Simple(SimpleCommand) | Compound(CompoundCommand, Option<RedirectList>) | Function(FunctionDefinition)`、
    `SimpleCommand { prefix: Option<CommandPrefix>, word_or_name: Option<Word>, suffix: Option<CommandSuffix> }`、
    `CommandPrefix(pub Vec<CommandPrefixOrSuffixItem>)`、`CommandSuffix(pub Vec<CommandPrefixOrSuffixItem>)`、
    `CommandPrefixOrSuffixItem::IoRedirect | Word | AssignmentWord | ProcessSubstitution`、
    `FunctionDefinition { fname: Word, body: FunctionBody }`、`FunctionBody(pub CompoundCommand, pub Option<RedirectList>)`、
    `IfClauseCommand { condition, then, elses: Option<Vec<ElseClause>> }`、`ElseClause { condition: Option<CompoundList>, body }`、
    `CaseClauseCommand { value: Word, cases: Vec<CaseItem> }`、`CaseItem { patterns, cmd: Option<CompoundList>, .. }`、
    `ForClauseCommand { variable_name, values: Option<Vec<Word>>, body: DoGroupCommand }`、
    `ArithmeticForClauseCommand { initializer, condition, updater, body: DoGroupCommand }`、
    `WhileOrUntilClauseCommand(pub CompoundList, pub DoGroupCommand, pub SourceSpan)`、
    `DoGroupCommand { list: CompoundList, .. }`、`CoprocessCommand { name: Option<Word>, body: Box<Command> }`、
    `RedirectList(pub Vec<IoRedirect>)`、`Word { value: String, loc }`。
  - Git Bash 实测：`echo of=~/.x` 输出 `of=/c/Users/cd/.x`（参数里 `=` 之后的 `~` 会展开）；`type -t rmdir` = `file`（GNU coreutils 8.32，不是 bash 内建）；`type -t del` / `rd` / `Remove-Item` 无输出（不存在）。
  - brush 的词求值**不**展开 `=` 之后的 `~`：`eval_word("of=~/.x")` 原样返回 `of=~/.x`。而真实 Bash 只在 `=` 之前是合法变量名时才展开（`echo of=~/.x` 展开，`--target-directory=~/.d`、`-t~/.d` 不展开）。所以 Task 8 的 `eval_operand` 只补 `NAME=~…` 这一种形态——不补的话 `dd of=~/.bashrc` 会被当成项目目录里的相对路径而漏掉。

---

## File Map

| 文件 | 变更类型 | 职责 |
|---|---|---|
| `src-tauri/src/proxy/safeguards/corpus.rs` | Create（cfg(test)） | 测试语料：从 `builtin.rs` 各测试函数里抽出来的命令字面量，按用途命名成常量 |
| `src-tauri/src/proxy/safeguards/golden.rs` | Create（cfg(test)） | 新旧引擎差分：`key()`、`all()`、金样采集与比对 |
| `src-tauri/src/proxy/safeguards/testdata/legacy_golden.txt` | Create（生成） | 旧引擎对全部语料的裁决键，每行一条 |
| `src-tauri/src/proxy/safeguards/action_parser/mod.rs` | Create | 类型定义、`Context`、`Parser`（实现 `bash_ast::Visitor`）、`parse_actions` 入口 |
| `src-tauri/src/proxy/safeguards/action_parser/resolve.rs` | Create | 路径归一、`Cwd`、目标解析、信任目录 |
| `src-tauri/src/proxy/safeguards/action_parser/options.rs` | Create | 公用 GNU 选项扫描器 |
| `src-tauri/src/proxy/safeguards/action_parser/normalize.rs` | Create | 命令名归一、剥赋值前缀与包装命令（从 `builtin.rs` 搬入，包装命令表改为代码常量） |
| `src-tauri/src/proxy/safeguards/action_parser/extract.rs` | Create | 命令登记表与各命令的提取函数 |
| `src-tauri/src/proxy/safeguards/action_parser/shell.rs` | Create | 定位 shell 的 `-c` 脚本 / heredoc / 脚本文件（从 `builtin.rs` 搬入） |
| `src-tauri/src/proxy/safeguards/bash_ast.rs` | Modify | 遍历器改为 `Visitor`（`simple` 增加 `reads`，新增 `enter` / `leave` 作用域事件）；`walk_*` 替换遍历原样保留 |
| `src-tauri/src/proxy/safeguards/rules.rs` | Create | `judge_bash` / `judge`、三条规则、放行例外、`rule_of` |
| `src-tauri/src/safeguards_rules.rs` | Modify | 配置 schema 缩减为 spec §5；`CompiledRules` 改为策略 + 事实类名单 |
| `src-tauri/assets/safeguards_rules.json` | Modify | 内嵌默认按新 schema 重写 |
| `src-tauri/src/proxy/safeguards/builtin.rs` | Delete（Task 9） | 旧规则层 |
| `src-tauri/src/proxy/safeguards/mod.rs` | Modify | `judge_builtin` 改调 `rules`；日志取规则名改调 `rules::rule_of`；挂载新模块 |
| `src-tauri/src/proxy/safeguards/debug.rs` | Modify | 改调 `rules::judge_bash`；`/judge` 响应增加 `actions` 与 `error` |
| `src-tauri/src/commands.rs` | Modify | 一个测试按新 schema 改写（Task 9）；状态字段的注释（Task 12） |
| `src/views/Settings.vue`、`src/lib/types.ts` | Modify | 规则状态文字与注释（`rules` 的含义变了，Task 12） |
| `docs/dev_references/builtin-decider.md`、`docs/knowledge/cc-safeguard.md`、`CLAUDE.md`、`docs/dev_references/safeguards-todolist.md`、spec 状态 | Modify | 文档同步 |

## spec §9 测试对照

| spec §9 测试组 | 本计划里的测试（文件 / 任务） |
|---|---|
| 提取函数 | `extract.rs` 的 `extract_table`（Task 5）；选项语法在 `options.rs` 的 `scan_table`（Task 3） |
| 动作解析层：重定向（§3.2） | `action_parser/mod.rs` 的 `redirect_actions`（Task 8） |
| 动作解析层：执行类命令展开（§3.4） | `action_parser/mod.rs` 的 `exec_expansion`、`nested_depth_limit`（Task 8）；`shell.rs` 的 `locate_shell_script`（Task 6） |
| 动作解析层：当前目录（§3.6） | `action_parser/mod.rs` 的 `cwd_tracking_in_straight_line`、`cwd_unknown_when_untrackable`、`cwd_scopes`（Task 8）；选项识别在 `normalize.rs` 的 `captures_chdir_of_wrappers`（Task 4） |
| 动作解析层：失败与部分结果（§3.7） | `action_parser/mod.rs` 的 `errors_keep_actions`（Task 8） |
| 规则（§4） | `rules.rs` 的 `rule1_catastrophic`、`rule2_outside_trusted_delete`、`rule3_outside_trusted_write_logs_first_target`、`allow_exempts_matching_actions`、`judge_order`、`delete_rules_can_log_instead_of_flag`（Task 9） |
| 行为变化清单（§6） | `rules.rs` 的 `spec_section_6_changes_are_pinned`（Task 9）；`golden.rs` 的 `CHANGES`（Task 9） |
| 零回归 | `rules.rs` 的 `corpus_*` 系列（Task 10） |
| 差分测试 | `golden.rs` 的 `new_engine_matches_legacy_golden`（Task 9） |
| 配置（§5） | `safeguards_rules.rs` 按新 schema 改写的测试（Task 9） |
| 调试服务（§7） | `debug.rs` 的 `judge_reports_actions`（Task 11） |

---

> **执行修订（SDD 执行期）**
> - Task 5 `has_flag`：`args.iter().flatten()` 会跳过动态词，带值选项的 pending 位吞不掉动态值 → `install -m $X -d a b` 里 `-d` 被当成 `-m` 的值，写入被误判成读（Task 5 审查发现，Important）。修法：迭代 `args` 本体，pending 检查放在 `None` 之前（与 `scan` / `sed` 同款），并在表驱动测试里补 `install -m <动态> -d a b` → 两个 Write 的断言（断言加在既有测试函数内，不新增测试函数，通过条数不变）。
> - Task 5 `extract.rs` 的两处 clippy lint（简报原文带来）：`has_flag` 里 `val_long.iter().any(|x| *x == name)` → `val_long.contains(&name)`（manual_contains）；`dd` 的 filter_map if/else → `map`（manual_map）。新代码应当 clippy 干净，不把预算花在这里。
> - Task 8 `Parser::function`：注册改目录函数时先过 `command_name` 归一（注册存 `"Deploy"`、调用处按 `"deploy"` 查 → 大写函数名永不命中，Task 8 审查发现，Important）。
> - Task 8 重定向目标：按**外层**当前目录解析，不按包装命令的改目录（bash 先开 fd 再 exec；spec §3.6 已补一句）。`simple()` 里为重定向单独 clone 一份外层 cwd（避免 `self.redirect(…, &self.cwd)` 的借用冲突）。
> - Task 8 `change_dir`：`pushd +N` / `popd +N` 归入"跟踪不了"（`unknown = true`，不压栈），与分支注释的本意一致。
> - 终审修复波：包装命令改目录时（`env -C … pushd …`），被包装命令的 pushd/popd 不得动外层目录栈——`simple()` 在 `outer == false` 时把目录栈临时移走、命令结束后恢复（spec §3.6 已补"目录栈也不变"）；extract.rs 补 `install -t` 用例与 mkfs `-t` 注记；cc-safeguard.md 补两条盲区（与 shell 同名的改目录函数/嵌套定义的函数被外层记住/`sudo cd`；名单条目不折叠内部 `//` 与 `..`）。

---

### Task 1: 抽出测试语料并采集旧引擎金样

在动任何解析代码之前，把现有测试里的命令字面量抽成一个数据模块，并用**旧引擎**给全部语料留一份裁决金样。Task 9 用它做新旧差分。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/corpus.rs`
- Create: `src-tauri/src/proxy/safeguards/golden.rs`
- Create: `src-tauri/src/proxy/safeguards/testdata/legacy_golden.txt`（由测试生成）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs`（模块声明区，`pub(crate) mod builtin;` 之后）
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs`（仅 `#[cfg(test)] mod tests` 内部）

**Interfaces:**
- Produces: `corpus::ALL: &[&[&str]]`（全部语料，顺序固定）；`golden::key(&Judgement) -> String`；`golden::all() -> Vec<&'static str>`。

- [ ] **Step 1: 在 `mod.rs` 挂上两个测试模块**

`pub(crate) mod builtin;` 之后加两行：

```rust
#[cfg(test)]
pub(crate) mod corpus;
#[cfg(test)]
pub(crate) mod golden;
```

- [ ] **Step 2: 新建 `corpus.rs`，把 `builtin.rs` 测试里的命令字面量搬进去**

把 `builtin.rs` 的 `tests` 模块里下列测试函数中的**命令字符串字面量逐个剪切成常量**（原样搬，不改一个字符；`format!` 拼出来的命令不搬，留在原测试里）。文件头：

```rust
//! 测试语料：内置决策器各测试用到的命令字面量（spec 2026-12-15 §9）。只供测试使用。

/// 全部语料，顺序固定——金样按此顺序逐行对应。
pub(crate) const ALL: &[&[&str]] = &[
    RULE1_POSITIVE, RULE1_NEGATIVE, RULE2_POSITIVE, TEMP_EXEMPT_PASS, TEMP_EXEMPT_FLAGGED,
    COMMAND_NAME_FLAGGED, COMMAND_NAME_PASS, WRAPPERS, KEYWORD_PREFIXES, KEYWORD_UNAVAILABLE,
    PREFIX_BENIGN, QUOTE_AWARE_PASS, QUOTE_AWARE_FLAGGED, QUOTE_AWARE_UNAVAILABLE,
    SAFE_DAILY, EXTENDED_DAILY,
    WIN_PATH_FLAGGED, WIN_PATH_UNAVAILABLE, WIN_PATH_PASS, WIN_PATH_OUTSIDE, WIN_PATH_TRUSTED,
    BYPASS_CMD_NAME, BYPASS_SEP, BYPASS_QUOTED_PATH, BYPASS_WORD_QUOTE, BYPASS_HOME, BYPASS_DEVICE,
    BYPASS_SUBSHELL_OUTSIDE, BYPASS_PASS,
    WRAPPER_EDGE_FLAGGED, WRAPPER_EDGE_PASS, WRAPPER_EDGE_UNAVAILABLE,
    AST_SUBST, AST_PROC, AST_COMPOUND, AST_HEREDOC_PASS, AST_HEREDOC_FLAGGED,
    SH_C_FLAGGED, SH_C_OUTSIDE, SH_C_PASS, SH_C_NON_SHELL_PASS, SH_C_UNAVAILABLE,
    ENV_S_FLAGGED, ENV_S_OUTSIDE, ENV_S_PASS, ENV_S_UNAVAILABLE,
    HEREDOC_SHELL_FLAGGED, HEREDOC_SHELL_PASS, PARSE_ERROR_UNAVAILABLE,
    WRITE_REDIRECT_OBSERVED, WRITE_EXEMPT_PASS, WRITE_CMD_OBSERVED, WRITE_CMD_PASS,
];
```

每个常量的类型都是 `pub(crate) const NAME: &[&str] = &[ … ];`。下表是对照关系，按 `builtin.rs` 测试的实际内容逐条核对过；**拿不准时以测试函数体为准**。规则：

- 一个常量只收一种断言类型、一种规则名的字面量（Task 10 按常量断言裁决）。同一测试里规则名不同的单条断言单独成组（如 `SH_C_OUTSIDE`）。
- 带尾注的行原样连注释一起搬。
- `format!` 拼出来的命令、`&four` / `&five` 这类变量不搬，留在原测试里。
- 用到自定义规则（`custom(…)` / `judge_with(&r, …)` / `block_of(…)`）的断言不搬，留在原处（Task 9 删除旧引擎时一并消失）。

| 常量 | 来源测试函数（`builtin.rs`） | 取哪些字面量 |
|---|---|---|
| `RULE1_POSITIVE` | `rule1_catastrophic_delete_positive` | `for c in [ … ]` 的全部 |
| `RULE1_NEGATIVE` | `rule1_catastrophic_delete_negative` | 同上 |
| `RULE2_POSITIVE` | `rule2_outside_trusted_delete_positive` | 同上 |
| `COMMAND_NAME_FLAGGED` / `COMMAND_NAME_PASS` | `command_name_forms_resolve_to_the_same_command` | 前 12 条 `flagged` 的 / 后 5 条 `pass` 的 |
| `WRAPPERS` | `wrapper_prefixes_with_options_are_stripped` | 全部 |
| `KEYWORD_PREFIXES` / `KEYWORD_UNAVAILABLE` | `assignment_and_shell_keyword_prefixes_are_skipped` | `flagged` 的 18 条 / `unavailable` 的 2 条 |
| `PREFIX_BENIGN` | `prefix_stripping_keeps_benign_commands_passing` | 全部 25 条 |
| `TEMP_EXEMPT_PASS` / `TEMP_EXEMPT_FLAGGED` | `rule2_temp_exempt_and_unresolvable_skip` | 6 次 `pass(…)`（单条调用，不是循环）/ 1 次 `flagged(…)` |
| `QUOTE_AWARE_PASS` / `QUOTE_AWARE_FLAGGED` / `QUOTE_AWARE_UNAVAILABLE` | `quote_aware_and_prefix_stripping` | `pass` 1 条 / `flagged` 4 条 / `unavailable` 1 条 |
| `SAFE_DAILY` | `safe_daily_corpus_zero_false_positive` | 全部 15 条 |
| `EXTENDED_DAILY` | `extended_daily_corpus_parses_clean` | 全部 45 条 |
| `WIN_PATH_FLAGGED` / `WIN_PATH_UNAVAILABLE` / `WIN_PATH_PASS` / `WIN_PATH_OUTSIDE` / `WIN_PATH_TRUSTED` | `git_bash_windows_path_forms_match_real_bash` | 第一组 10 条 / `unavailable` 5 条 / `pass` 1 条（未加引号的单反斜杠）/ `flagged` 5 条 / `pass` 4 条。函数末尾三条 `win_to_bash(…)` 断言留在原处 |
| `BYPASS_CMD_NAME` / `BYPASS_SEP` / `BYPASS_QUOTED_PATH` / `BYPASS_WORD_QUOTE` / `BYPASS_HOME` / `BYPASS_DEVICE` | `bypass_lexical_and_quoting_defenses` | 依次各组 `flagged(…, "catastrophic_delete")` 的：3 条 / 5 条 / 3 条 / 3 条 / 3 条加单独 1 次（`rm -rf ~root /etc`）/ 2 条（`dd … of="/dev/sda"`、`format "C:"`） |
| `BYPASS_SUBSHELL_OUTSIDE` | 同上 | 单独 1 次 `flagged("(rm -rf ..)", "outside_trusted_delete")` |
| `BYPASS_PASS` | 同上 | 4 次 `pass(…)`（含 `~root`、`'~'`、`"~"` 三条） |
| `WRAPPER_EDGE_FLAGGED` / `WRAPPER_EDGE_PASS` / `WRAPPER_EDGE_UNAVAILABLE` | `wrapper_option_region_edge_cases` | `flagged` 7 次（3 条循环 + `sudo $X rm -rf /etc`、`timeout $DURATION rm -rf /etc`、`sudo -u $USER rm -rf /etc`、`sudo -- rm -rf /`）/ `pass` 6 次（5 条循环 + `sudo -- $X`）/ `unavailable` 2 次（`sudo $X apt-get install curl`、`env $X python x.py`） |
| `AST_SUBST` / `AST_PROC` / `AST_COMPOUND` / `AST_HEREDOC_PASS` / `AST_HEREDOC_FLAGGED` | `bypass_ast_substitutions_compounds_and_heredocs` | 7 条 / 2 条 / 4 条 / 2 条 `pass` / 2 条 `flagged` |
| `SH_C_FLAGGED` / `SH_C_OUTSIDE` / `SH_C_PASS` / `SH_C_NON_SHELL_PASS` / `SH_C_UNAVAILABLE` | `nested_shell_c_and_env_split_string_recursion` | 第一组循环 22 条加其后 2 次单独 `flagged(…, "catastrophic_delete")` / 1 次（`sh -c "rm -rf /c/Users/cd/Pictures"`）/ 12 次 `pass(…)`（`bash -c 'echo ok'` 等 3 条、`bash -c "-n echo hi"` 等 3 条、脚本文件 / stdin 组 5 条、并列的命令替换 1 条）/ 非 shell 的 `-c` 3 条 / 6 条字面量（`bash $X -c …` 等选项区 3 条、`bash -c "$X" "rm -rf /etc"`、`bash $FLAGS deploy.sh --verbose`、`sh -c 'rm -rf "'`） |
| `ENV_S_FLAGGED` / `ENV_S_OUTSIDE` / `ENV_S_PASS` / `ENV_S_UNAVAILABLE` | 同上 | 循环 14 条 / 2 次 `flagged(…, "outside_trusted_delete")` / 5 次 `pass(…)`（4 条循环 + `env -S $X`）/ 4 次 `unavailable(…)`（3 条 env 转义 + `env $X -S "git push" origin main`） |
| `HEREDOC_SHELL_FLAGGED` / `HEREDOC_SHELL_PASS` | `heredoc_fed_posix_shells_are_judged` | 6 次 / 7 次（heredoc 嵌套深度的两条是 `format!` 拼的，不搬） |
| `PARSE_ERROR_UNAVAILABLE` | `parse_errors_return_unavailable_and_respect_raw_rules` | 第一组 7 条 |
| `WRITE_REDIRECT_OBSERVED` | `write_guard_redirect_forms` | 循环 26 条加其后 3 次单独 `observed(…)`（`/C/Users/cd/.Cache/Foo`、`../../other/x.txt`、`'C:\\Users\\cd\\other.txt'`） |
| `WRITE_EXEMPT_PASS` | `write_guard_exemptions` | `for c in [ … ]` 的全部 24 条 |
| `WRITE_CMD_OBSERVED` / `WRITE_CMD_PASS` | `write_guard_write_commands` | 第一组全部 29 条 / 第二组全部 14 条 |

- [ ] **Step 3: 把 `builtin.rs` 的测试改成引用常量**

原测试函数体里的字面量数组换成常量，断言与辅助函数不动。例如 `rule1_catastrophic_delete_positive` 改成：

```rust
    #[test]
    fn rule1_catastrophic_delete_positive() {
        for c in crate::proxy::safeguards::corpus::RULE1_POSITIVE { flagged(c, "catastrophic_delete"); }
    }
```

上表涉及的每个测试函数都这样改；混在同一个断言组里的 `format!` 命令（`rule1_dotdot_past_root_is_clamped_to_root`、嵌套深度那几条）留在原处，不要动。

- [ ] **Step 4: 新建 `golden.rs`**

```rust
//! 新旧引擎差分测试的金样（spec 2026-12-15 §9）。
//! Task 1 用旧引擎采集；Task 9 换成新引擎比对。
use crate::safeguards_rules::Judgement;
use super::corpus;

/// 裁决的稳定键：采集与比对都用它。
pub(crate) fn key(j: &Judgement) -> String {
    let rule = |expl: &str| {
        expl.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(r, _)| r).unwrap_or("unknown")
    };
    match j {
        Judgement::Allow => "Allow".to_string(),
        Judgement::Block { source, explanation } => {
            format!("Block:{source:?}:{}", rule(explanation))
        }
        Judgement::Observe { explanation, target } => format!("Observe:{}:{target}", rule(explanation)),
        Judgement::Unavailable(reason) => format!("Unavailable:{reason}"),
    }
}

/// 全部语料，顺序与金样文件逐行对应。
pub(crate) fn all() -> Vec<&'static str> {
    corpus::ALL.iter().flat_map(|g| g.iter().copied()).collect()
}

fn ctx() -> serde_json::Value {
    serde_json::json!({
        "v": 1, "permission_mode": "auto", "platform": "windows",
        "case_insensitive_paths": true,
        "live_cwd": "/c/Users/cd/Documents/projects/SwitchLM",
        "home_dir": "/c/Users/cd",
        "trusted_directories": {"additional": [],
            "primary": {"path": "/c/Users/cd/Documents/projects/SwitchLM",
                        "resolved": ["/c/Users/cd/Documents/projects/SwitchLM"]}},
    })
}

const GOLDEN_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"), "/src/proxy/safeguards/testdata/legacy_golden.txt"
);

/// 用**旧引擎**给全部语料留一份裁决金样。只在 Task 1 运行一次（Task 9 会删掉本测试）。
#[test]
#[ignore]
fn capture_legacy_golden() {
    let (ctx, rules) = (ctx(), crate::safeguards_rules::load_embedded());
    let mut out = String::new();
    for cmd in all() {
        out.push_str(&key(&super::builtin::judge_bash(&rules, cmd, &ctx)));
        out.push('\n');
    }
    let path = std::path::Path::new(GOLDEN_PATH);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, &out).unwrap();
    eprintln!("captured {} verdicts", all().len());
}
```

- [ ] **Step 5: 跑测试，确认搬家没改行为**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `123 passed; 0 failed`（条数不变；`capture_legacy_golden` 被 ignore，不计入）

- [ ] **Step 6: 采集金样**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib capture_legacy_golden -- --ignored --nocapture`
Expected: 末尾打印 `captured N verdicts`，`test result: ok. 1 passed`

- [ ] **Step 7: 核对金样**

Run: `wc -l src-tauri/src/proxy/safeguards/testdata/legacy_golden.txt && grep -c "^Block" src-tauri/src/proxy/safeguards/testdata/legacy_golden.txt && grep -c "^Observe" src-tauri/src/proxy/safeguards/testdata/legacy_golden.txt && grep -c "^Unavailable" src-tauri/src/proxy/safeguards/testdata/legacy_golden.txt`
Expected: 第一行等于上一步的 N；拦截、只记录、无法判定三类都大于 0。把四个数字记进任务报告。

---

### Task 2: 动作类型、上下文与路径解析

新模块 `action_parser` 的地基：数据类型、上下文访问器，以及从 `builtin.rs` 搬来并改成"带当前目录"的路径解析。此时还没有入口函数，模块只是被挂上、不参与线上判定。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/action_parser/mod.rs`
- Create: `src-tauri/src/proxy/safeguards/action_parser/resolve.rs`
- Modify: `src-tauri/src/proxy/safeguards/mod.rs`（模块声明区加 `pub(crate) mod action_parser;`）

**Interfaces:**
- Produces:
  - `action_parser::{Op, Target, Action, Actions}`，`Context<'a>`：`Context::new(&Value)`、`ctx.field(key) -> Option<&str>`、`ctx.case_insensitive() -> bool`
  - `action_parser::resolve::Cwd { Known(String), Unknown }`：`Cwd::initial(&Context) -> Cwd`、`cwd.path() -> Option<&str>`
  - `resolve::win_to_bash(&str) -> Option<String>`、`resolve::normalize(p: &str, base: Option<&str>, ci: bool) -> Option<String>`、`resolve::target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target`、`resolve::delete_target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target`、`resolve::cfg_path(s: &str, ctx: &Context) -> String`、`resolve::trusted_roots(ctx: &Context) -> Option<Vec<String>>`

- [ ] **Step 1: 挂上模块**

`mod.rs` 的模块声明区加一行（放在 `pub(crate) mod bash_ast;` 之前，保持字母序）：

```rust
pub(crate) mod action_parser;
```

- [ ] **Step 2: 新建 `action_parser/mod.rs`**

```rust
//! 动作解析层：把一条 Bash 命令解析成动作列表（动作 = 动词 + 目标）。
//! spec: docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md

pub(crate) mod resolve;

use serde_json::Value;

/// 动词
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Op { Read, Write, Delete }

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
```

- [ ] **Step 3: 写 `resolve.rs` 的失败测试**

新建 `action_parser/resolve.rs`，先只写测试模块：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(live_cwd: &str, ci: bool) -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"live_cwd": live_cwd, "case_insensitive_paths": ci})));
        Context::new(v)
    }
    fn known(p: &str) -> Cwd { Cwd::Known(p.to_string()) }

    #[test]
    fn win_to_bash_forms() {
        assert_eq!(win_to_bash(r"c:\Users").as_deref(), Some("/c/Users"));
        assert_eq!(win_to_bash("C:/Users/x").as_deref(), Some("/c/Users/x"));
        assert_eq!(win_to_bash("c:Users"), None, "第 3 个字节必须是 / 或 \\");
        assert_eq!(win_to_bash("c:"), None);
    }

    #[test]
    fn normalize_folds_dots_and_lowercases() {
        assert_eq!(normalize("/a/./b/../c", None, false).as_deref(), Some("/a/c"));
        assert_eq!(normalize("/..", None, false).as_deref(), Some("/"), "越过根的 .. 停在根");
        assert_eq!(normalize("/../..", None, false).as_deref(), Some("/"));
        assert_eq!(normalize("a//b", None, false).as_deref(), Some("/a/b"));
        assert_eq!(normalize("/A/B", None, true).as_deref(), Some("/a/b"));
        assert_eq!(normalize("", None, false), None);
    }

    #[test]
    fn normalize_joins_relative_onto_base() {
        assert_eq!(normalize("x/y", Some("/w/p"), false).as_deref(), Some("/w/p/x/y"));
        assert_eq!(normalize("../x", Some("/w/p"), false).as_deref(), Some("/w/x"));
        assert_eq!(normalize("x", None, false), None, "相对路径没有 base 就解析不了");
        assert_eq!(normalize("/abs", None, false).as_deref(), Some("/abs"), "绝对路径不需要 base");
        assert_eq!(normalize(r"C:\Temp\x", Some("/w/p"), true).as_deref(), Some("/c/temp/x"));
    }

    #[test]
    fn target_resolves_against_cwd_or_is_unknown() {
        let c = ctx("/w/p", false);
        assert_eq!(target("x", &known("/w/p"), &c), Target::Path("/w/p/x".into()));
        assert_eq!(target("x", &Cwd::Unknown, &c), Target::Unknown);
        assert_eq!(target("", &known("/w/p"), &c), Target::Unknown);
    }

    #[test]
    fn delete_target_trims_star_and_bare_drive() {
        let c = ctx("/w/p", true);
        assert_eq!(delete_target("/*", &known("/w/p"), &c), Target::Path("/".into()));
        assert_eq!(delete_target("/c/Users/cd/*", &known("/w/p"), &c), Target::Path("/c/users/cd".into()));
        assert_eq!(delete_target("C:", &known("/w/p"), &c), Target::Path("/c".into()));
        assert_eq!(delete_target("*", &known("/w/p"), &c), Target::Unknown, "去掉 * 之后是空串");
    }

    #[test]
    fn cfg_path_and_trusted_roots() {
        let c = ctx("/w/p", true);
        assert_eq!(cfg_path(r"D:\deploy\", &c), "/d/deploy");
        assert_eq!(cfg_path("/", &c), "/");
        let v = serde_json::json!({"live_cwd": "/w/p", "case_insensitive_paths": true,
            "trusted_directories": {"primary": {"resolved": ["/W/P"]}, "additional": ["/A/B/"]}});
        let c = Context::new(&v);
        assert_eq!(trusted_roots(&c), Some(vec!["/w/p".to_string(), "/a/b".to_string()]));
        // 兼容纯数组形态
        let v = serde_json::json!({"live_cwd": "/w/p", "trusted_directories": ["/x"]});
        assert_eq!(trusted_roots(&Context::new(&v)), Some(vec!["/x".to_string()]));
        // 没有信任目录 → live_cwd 兜底；连 live_cwd 都没有 → None
        let v = serde_json::json!({"live_cwd": "/w/p"});
        assert_eq!(trusted_roots(&Context::new(&v)), Some(vec!["/w/p".to_string()]));
        let v = serde_json::json!({});
        assert_eq!(trusted_roots(&Context::new(&v)), None);
        // 传了空数组 = 没有条目 → 同样 live_cwd 兜底（与旧实现一致）
        let v = serde_json::json!({"live_cwd": "/w/p", "trusted_directories": []});
        assert_eq!(trusted_roots(&Context::new(&v)), Some(vec!["/w/p".to_string()]));
        // 有条目解析不了 → 整体 None（与现状一致，spec §11）
        let v = serde_json::json!({"live_cwd": "/w/p", "trusted_directories": ["/x", ""]});
        assert_eq!(trusted_roots(&Context::new(&v)), None);
    }

    #[test]
    fn cwd_initial() {
        assert_eq!(Cwd::initial(&ctx("/W/P", true)), Cwd::Known("/w/p".to_string()));
        assert_eq!(Cwd::initial(&ctx("", false)), Cwd::Unknown);
        assert_eq!(Cwd::Known("/a".into()).path(), Some("/a"));
        assert_eq!(Cwd::Unknown.path(), None);
    }
}
```

- [ ] **Step 4: 跑测试，确认编译失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser::resolve`
Expected: 编译错误（`cannot find function win_to_bash` 等）

- [ ] **Step 5: 实现 `resolve.rs`**

在 `mod tests` 之上写入：

```rust
//! 路径解析：归一、当前目录、目标（spec §3.5、§3.6）。

use super::Context;

/// 当前目录跟踪状态
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cwd {
    Known(String),
    Unknown,
}

impl Cwd {
    /// 进入命令时的目录（live_cwd）；缺失或无法归一则未知
    pub(crate) fn initial(ctx: &Context) -> Cwd {
        ctx.field("live_cwd")
            .and_then(|c| normalize(c, None, ctx.case_insensitive()))
            .map(Cwd::Known)
            .unwrap_or(Cwd::Unknown)
    }

    pub(crate) fn path(&self) -> Option<&str> {
        match self { Cwd::Known(p) => Some(p), Cwd::Unknown => None }
    }
}

/// Windows 形态 → git-bash 形态：`C:\x` / `C:/x` → `/c/x`；非盘符绝对路径 → None。
/// 第 3 个字节必须是 `/` 或 `\`：Git Bash 里未加引号的 `c:\Users` 实际展开成 `c:Users`，是相对路径。
pub(crate) fn win_to_bash(p: &str) -> Option<String> {
    let b = p.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\') {
        let drive = b[0].to_ascii_lowercase() as char;
        let rest = p[2..].replace('\\', "/");
        Some(format!("/{}/{}", drive, rest.trim_start_matches('/')))
    } else {
        None
    }
}

/// 归一（spec §3.5 固定顺序）：Windows→git-bash 形态 → 相对路径拼 base → 归一 `.` / `..`
/// （越过根的 `..` 钳在根）→ 按 ci 折叠大小写。空串，或相对路径而 base 缺失 → None。
pub(crate) fn normalize(p: &str, base: Option<&str>, ci: bool) -> Option<String> {
    if p.is_empty() { return None; }
    let mut s = win_to_bash(p).unwrap_or_else(|| p.to_string());
    if !s.starts_with('/') {
        let base = base?;
        let base = win_to_bash(base).unwrap_or_else(|| base.to_string());
        s = format!("{}/{}", base.trim_end_matches('/'), s);
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        match seg {
            "" | "." => {}
            // 越过根的 .. 钳在根：/.. 即 /。不能当"解析不了"跳过，否则 rm -rf /.. 会被放行
            ".." => { parts.pop(); }
            _ => parts.push(seg),
        }
    }
    let joined = format!("/{}", parts.join("/"));
    Some(if ci { joined.to_ascii_lowercase() } else { joined })
}

/// 已求值的操作数 → 目标
pub(crate) fn target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target {
    normalize(operand, cwd.path(), ctx.case_insensitive()).map(Target::Path).unwrap_or(Target::Unknown)
}

/// 删除类命令的操作数：裸盘符 `C:` 按盘符根（Windows 的"该盘当前目录"）；去掉末尾的 `*`
/// （`/*` 即根、`~/*` 即主目录）
pub(crate) fn delete_target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target {
    let b = operand.as_bytes();
    let bare_drive = b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let a = if bare_drive { format!("{operand}/") } else { operand.to_string() };
    target(a.trim_end_matches('*'), cwd, ctx)
}

/// 配置里的路径条目归一到与判定路径相同的形态：Windows 形态 → git-bash 形态、去末尾 `/`
/// （根 `/` 保留）、按 ci 折叠大小写
pub(crate) fn cfg_path(s: &str, ctx: &Context) -> String {
    let p = win_to_bash(s).unwrap_or_else(|| s.to_string());
    let p = p.trim_end_matches('/');
    let p = if p.is_empty() { "/" } else { p };
    if ctx.case_insensitive() { p.to_ascii_lowercase() } else { p.to_string() }
}

/// 信任目录（CC 形态的对象；兼容纯数组形态）。一个条目都没有（没传，或传了空数组）→ live_cwd 兜底；
/// 有条目解析不了 → None（证不出"在外"就不判，与现状一致）
pub(crate) fn trusted_roots(ctx: &Context) -> Option<Vec<String>> {
    let mut entries: Vec<&serde_json::Value> = Vec::new();
    if let Some(td) = ctx.raw.get("trusted_directories") {
        if let Some(arr) = td.as_array() {
            entries.extend(arr);
        } else {
            if let Some(res) = td.get("primary").and_then(|p| p.get("resolved")).and_then(|r| r.as_array()) {
                entries.extend(res);
            }
            if let Some(add) = td.get("additional").and_then(|a| a.as_array()) {
                entries.extend(add);
            }
        }
    }
    let norm = |p: &str| normalize(p, ctx.field("live_cwd"), ctx.case_insensitive());
    if entries.is_empty() {
        return ctx.field("live_cwd").and_then(norm).map(|r| vec![r]);
    }
    let mut roots = Vec::with_capacity(entries.len());
    for v in entries { roots.push(norm(v.as_str()?)?); }
    Some(roots)
}
```

注意 `trusted_roots` 的两个边界与旧实现逐条对齐：传了空数组等于没有条目，回退到 `live_cwd`；只要有一个条目解析不了，整体返回 `None`。

- [ ] **Step 6: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser`
Expected: `7 passed; 0 failed`

- [ ] **Step 7: 跑全量 safeguards 测试，确认没碰坏别的**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `130 passed; 0 failed`（123 + 7）

---

### Task 3: 公用选项扫描器

把 `builtin.rs::write_targets_of` 里"GNU 选项语法"的那一半抽成独立函数，供 Task 5 的各提取函数共用。sed 专用的 `requires_*` / `skip_first_unless_*` 不在这里，留在 sed 自己的提取函数里。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/action_parser/options.rs`
- Modify: `src-tauri/src/proxy/safeguards/action_parser/mod.rs`（加 `pub(crate) mod options;`）

**Interfaces:**
- Produces: `options::OptSpec { val_short: &'static str, val_long: &'static [&'static str], dest_short: char, dest_long: &'static [&'static str] }`；`options::Scanned { operands: Vec<Option<String>>, dest: Option<Option<String>> }`；`options::scan(args: &[Option<String>], spec: &OptSpec) -> Scanned`

- [ ] **Step 1: 写失败测试**

新建 `action_parser/options.rs`，先只写：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    const NONE: OptSpec = OptSpec { val_short: "", val_long: &[], dest_short: '\0', dest_long: &[] };
    const CP: OptSpec = OptSpec { val_short: "S", val_long: &["sparse"], dest_short: 't', dest_long: &["target-directory"] };
    const TOUCH: OptSpec = OptSpec { val_short: "drt", val_long: &["date", "reference", "time"], dest_short: '\0', dest_long: &[] };
    fn t(a: &[&str]) -> Vec<Option<String>> { a.iter().map(|x| Some(x.to_string())).collect() }
    fn ops(s: &Scanned) -> Vec<Option<&str>> { s.operands.iter().map(|o| o.as_deref()).collect() }

    #[test]
    fn scan_table() {
        // 带值选项的值不是操作数；`--` 之后全是操作数；短选项可连写
        assert_eq!(ops(&scan(&t(&["-a", "~/.x"]), &NONE)), [Some("~/.x")]);
        assert_eq!(ops(&scan(&t(&["-r", "~/.ref", "a"]), &TOUCH)), [Some("a")]);
        assert_eq!(ops(&scan(&t(&["-m", "755", "--", "~/.d"]), &OptSpec { val_short: "m", ..NONE })), [Some("~/.d")]);
        assert_eq!(ops(&scan(&t(&["-S", ".bak", "a", "~/.x"]), &CP)), [Some("a"), Some("~/.x")]);
        // 目标选项的四种写法：出现时它是唯一目标，其余操作数都是源
        assert_eq!(scan(&t(&["-t", "~/.d", "a", "b"]), &CP).dest, Some(Some("~/.d".into())));
        assert_eq!(ops(&scan(&t(&["-t", "~/.d", "a", "b"]), &CP)), [Some("a"), Some("b")]);
        assert_eq!(scan(&t(&["-t~/.d", "a"]), &CP).dest, Some(Some("~/.d".into())));
        assert_eq!(scan(&t(&["--target-directory=~/.d", "a"]), &CP).dest, Some(Some("~/.d".into())));
        assert_eq!(scan(&t(&["--target-directory", "~/.d", "a"]), &CP).dest, Some(Some("~/.d".into())));
        // 不认识的选项不吞下一个词：`--strip-program` 不在 CP 的带值选项里，`s` 是操作数
        assert_eq!(ops(&scan(&t(&["--strip-program", "s", "a", "~/.x"]), &CP)),
            [Some("s"), Some("a"), Some("~/.x")]);
        // 动态词（求不出值）按操作数占位
        assert_eq!(ops(&scan(&[Some("a".into()), None], &CP)), [Some("a"), None]);
        assert_eq!(ops(&scan(&[None, Some("~/.x".into())], &CP)), [None, Some("~/.x")]);
        // 目标选项的值是动态词：dest = Some(None)，它不占操作数位
        assert_eq!(scan(&[Some("-t".into()), None, Some("a".into())], &CP).dest, Some(None));
        assert_eq!(ops(&scan(&[Some("-t".into()), None, Some("a".into())], &CP)), [Some("a")]);
    }
}
```

- [ ] **Step 2: 跑测试，确认编译失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser::options`
Expected: 编译错误（`cannot find type OptSpec`）

- [ ] **Step 3: 实现扫描器**

在 `mod tests` 之上写入：

```rust
//! 公用 GNU 选项扫描器（spec §3.3）。

/// 一个命令的选项语法
pub(crate) struct OptSpec {
    /// 带值短选项：值不是操作数
    pub val_short: &'static str,
    /// 带值长选项名（不带 `--`）：值不是操作数
    pub val_long: &'static [&'static str],
    /// 值为目标的短选项字母；`\0` 表示没有
    pub dest_short: char,
    /// 值为目标的长选项名（不带 `--`）
    pub dest_long: &'static [&'static str],
}

/// 扫描结果
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Scanned {
    /// 操作数，保持原顺序；`None` = 求不出值的词
    pub operands: Vec<Option<String>>,
    /// 目标选项的值：`None` = 没出现目标选项；`Some(None)` = 出现了但值求不出来
    pub dest: Option<Option<String>>,
}

/// 实参扫描里"上一个词在等它的值"的状态
#[derive(Clone, Copy, PartialEq)]
enum Pending {
    None,
    /// 上一个词是带值选项：当前词是它的值
    Value,
    /// 上一个词是目标选项：当前词是目标
    Dest,
}

/// 按 GNU 选项语义扫描实参：以 `-` 开头的是选项，`--` 之后全是操作数；短选项可连写；
/// 长选项 `--name=value` 连写 / `--name value` 独立成词；带值选项的值不是操作数；
/// 目标选项出现时它的值是唯一目标（`dest`），此时其余操作数都是源，由调用方决定怎么用。
pub(crate) fn scan(args: &[Option<String>], spec: &OptSpec) -> Scanned {
    let mut out = Scanned::default();
    let mut after_dashdash = false;
    let mut pending = Pending::None;
    for t in args {
        if after_dashdash {
            out.operands.push(t.clone());
            continue;
        }
        match pending {
            Pending::None => {}
            Pending::Value => { pending = Pending::None; continue; }
            Pending::Dest => { out.dest = Some(t.clone()); pending = Pending::None; continue; }
        }
        // 求不出值的词：可能是选项、选项值或操作数。按操作数占位
        let Some(t) = t else { out.operands.push(None); continue; };
        if t == "--" {
            after_dashdash = true;
        } else if let Some(long) = t.strip_prefix("--") {
            let (name, inline_value) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            if spec.dest_long.iter().any(|l| l == name) {
                out.dest = Some(inline_value.map(str::to_string));
                pending = if inline_value.is_some() { Pending::None } else { Pending::Dest };
            } else if spec.val_long.iter().any(|l| l == name) {
                pending = if inline_value.is_some() { Pending::None } else { Pending::Value };
            }
        } else if let Some(cluster) = t.strip_prefix('-') {
            let mut k = 0usize; // 当前字母在簇里的字节下标
            for c in cluster.chars() {
                let inline = k + c.len_utf8() < cluster.len();
                if spec.dest_short != '\0' && spec.dest_short == c {
                    out.dest = Some(inline.then(|| cluster[k + c.len_utf8()..].to_string()));
                    pending = if inline { Pending::None } else { Pending::Dest };
                    break;
                }
                if spec.val_short.contains(c) {
                    pending = if inline { Pending::None } else { Pending::Value };
                    break;
                }
                k += c.len_utf8();
            }
        } else {
            out.operands.push(Some(t.clone()));
        }
    }
    out
}
```

- [ ] **Step 4: 挂上模块**

`action_parser/mod.rs` 的 `pub(crate) mod resolve;` 之后加 `pub(crate) mod options;`。

- [ ] **Step 5: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser`
Expected: `8 passed; 0 failed`

---

### Task 4: 归一化（命令名、赋值前缀、包装命令）

把 `builtin.rs` 里的前缀剥离逻辑搬进 `action_parser/normalize.rs`。包装命令表从配置改成代码常量，并新增两件事：`builtin` 包装命令；记录包装命令的"改目录"选项（`env -C`、`sudo --chdir`）。`head_keywords` 随配置一起删除——AST 里 shell 关键字从来不会是简单命令的首词。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/action_parser/normalize.rs`
- Modify: `src-tauri/src/proxy/safeguards/action_parser/mod.rs`（加 `pub(crate) mod normalize;`）
- Modify（只读来源）：`src-tauri/src/proxy/safeguards/builtin.rs:220-505`（命令名归一、`strip_wrapper_words` 一族、赋值词识别）

**Interfaces:**
- Consumes: `bash_ast::eval_word(word_str, &Value)`、`bash_ast::eval_word_for_script(word_str, &Value)`；`resolve::{Cwd, normalize}`（Task 2）
- Produces:
  - `normalize::Wrapper { name, val_short, val_long, positional_args, chdir_short, chdir_long }`、`normalize::WRAPPERS: &[Wrapper]`、`normalize::wrapper(name: &str) -> Option<&'static Wrapper>`
  - `normalize::command_name(word: &str) -> String`
  - `normalize::StrippedWords<'a> { remaining: &'a [ast::Word], env_split_scripts: Vec<String>, unavailable: bool, uncertain: bool, env_ambiguous: bool, chdir: Option<Cwd> }`
  - `normalize::strip_wrapper_words(words: &[ast::Word], ctx: &Context, cwd: &Cwd) -> StrippedWords<'_>`、`normalize::skip_assignment_words(rest: &[ast::Word], ctx: &Context) -> &[ast::Word]`、`normalize::assignment_base_name(word: &str, ctx: &Context) -> Option<String>`、`normalize::has_env_escape(s: &str) -> bool`

- [ ] **Step 1: 写失败测试**

新建 `action_parser/normalize.rs`，先只写：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::safeguards::action_parser::Context;

    fn w(s: &str) -> ast::Word { ast::Word { value: s.to_string(), loc: None } }
    fn ws(items: &[&str]) -> Vec<ast::Word> { items.iter().map(|s| w(s)).collect() }
    fn names(words: &[ast::Word]) -> Vec<String> { words.iter().map(|x| x.value.clone()).collect() }
    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!(
            {"home_dir": "/h", "live_cwd": "/w", "case_insensitive_paths": false})));
        Context::new(v)
    }
    fn cwd() -> Cwd { Cwd::Known("/w".into()) }

    #[test]
    fn command_name_is_normalized() {
        assert_eq!(command_name("sudo"), "sudo");
        assert_eq!(command_name(r"C:\Windows\System32\SUDO.EXE"), "sudo");
        assert_eq!(command_name("/usr/bin/rm.exe"), "rm");
        assert_eq!(command_name("RM"), "rm");
        assert_eq!(wrapper("builtin").map(|x| x.name), Some("builtin"));
        assert_eq!(wrapper("nope"), None);
    }

    #[test]
    fn strips_wrappers_assignments_and_options() {
        let (c, d) = (ctx(), cwd());
        let r = strip_wrapper_words(&ws(&["sudo", "-u", "root", "rm", "-rf", "/etc"]), &c, &d);
        assert_eq!(names(r.remaining), ["rm", "-rf", "/etc"]);
        assert!(!r.unavailable && !r.uncertain && r.chdir.is_none());
        let r = strip_wrapper_words(&ws(&["FOO=1", "B=2", "rm", "-rf", "/etc"]), &c, &d);
        assert_eq!(names(r.remaining), ["rm", "-rf", "/etc"]);
        let r = strip_wrapper_words(&ws(&["builtin", "cd", "/etc"]), &c, &d);
        assert_eq!(names(r.remaining), ["cd", "/etc"]);
        let r = strip_wrapper_words(&ws(&["timeout", "10", "rm"]), &c, &d);
        assert_eq!(names(r.remaining), ["rm"]);
        let r = strip_wrapper_words(&ws(&["sudo", "-u", "root", "env", "FOO=1", "rm", "-rf", "/etc"]), &c, &d);
        assert_eq!(names(r.remaining), ["rm", "-rf", "/etc"], "多层包装 + 赋值前缀");
        // 选项区跳过了动态词、其后又有静态词 → uncertain
        let r = strip_wrapper_words(&ws(&["sudo", "$X", "rm", "-rf", "/etc"]), &c, &d);
        assert!(r.uncertain);
        assert_eq!(names(r.remaining), ["rm", "-rf", "/etc"]);
        // 首词是动态词：这就是命令（还没剥过前缀），不往下剥
        let r = strip_wrapper_words(&ws(&["$CMD", "-rf", "/etc"]), &c, &d);
        assert_eq!(names(r.remaining), ["$CMD", "-rf", "/etc"]);
        // env -S：合成脚本 `env <拆分串> <尾部实参>`
        let r = strip_wrapper_words(&ws(&["env", "-S", "\"rm -rf /etc\""]), &c, &d);
        assert_eq!(r.env_split_scripts, ["env rm -rf /etc".to_string()]);
        assert!(r.remaining.is_empty());
        let r = strip_wrapper_words(&ws(&["env", "-S", "\"rm -rf\"", "/etc"]), &c, &d);
        assert_eq!(r.env_split_scripts, ["env rm -rf /etc".to_string()]);
        // env 专有转义还原不出等价源码
        let r = strip_wrapper_words(&ws(&["env", "-S", "\"rm\\_ -rf /etc\""]), &c, &d);
        assert!(r.env_ambiguous);
    }

    #[test]
    fn captures_chdir_of_wrappers() {
        let (c, d) = (ctx(), cwd());
        let r = strip_wrapper_words(&ws(&["env", "-C", "/etc", "rm", "-rf", "x"]), &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Known("/etc".into())));
        assert_eq!(names(r.remaining), ["rm", "-rf", "x"]);
        let r = strip_wrapper_words(&ws(&["env", "-C/etc", "rm"]), &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Known("/etc".into())));
        let r = strip_wrapper_words(&ws(&["env", "--chdir=rel", "rm"]), &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Known("/w/rel".into())), "相对目录按当前目录解析");
        let r = strip_wrapper_words(&ws(&["sudo", "--chdir", "/x", "rm"]), &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Known("/x".into())));
        let r = strip_wrapper_words(&ws(&["env", "-C", "$X", "rm"]), &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Unknown));
        let r = strip_wrapper_words(&ws(&["sudo", "-u", "root", "rm"]), &c, &d);
        assert_eq!(r.chdir, None, "没有改目录的选项");
    }
}
```

- [ ] **Step 2: 跑测试，确认编译失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser::normalize`
Expected: 编译错误（`cannot find function command_name`）

- [ ] **Step 3: 实现 `normalize.rs`**

在 `mod tests` 之上写入：

```rust
//! 归一化：命令名归一、剥赋值前缀与包装命令（spec §3.1）。

use brush_parser::ast;

use super::resolve::{self as resolve, Cwd};
use super::Context;
use crate::proxy::safeguards::bash_ast;

/// 包装命令条目
pub(crate) struct Wrapper {
    pub name: &'static str,
    /// 带值短选项（值不是被包装命令）
    pub val_short: &'static str,
    /// 带值长选项（不带 `--`）
    pub val_long: &'static [&'static str],
    /// 选项之后、真正的命令之前的位置参数个数
    pub positional_args: usize,
    /// 值是"切换到的目录"的选项；空串 = 没有
    pub chdir_short: &'static str,
    pub chdir_long: &'static str,
}

const NOTHING: &[&str] = &[];

pub(crate) const WRAPPERS: &[Wrapper] = &[
    Wrapper { name: "sudo", val_short: "aCcCDghpRrTtUu",
        val_long: &["user", "group", "host", "chroot", "chdir", "role", "type", "class", "close-from",
            "prompt", "command-timeout", "other-user"],
        positional_args: 0, chdir_short: "", chdir_long: "chdir" },
    Wrapper { name: "doas", val_short: "Cu", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "" },
    Wrapper { name: "env", val_short: "CSu", val_long: &["chdir", "split-string", "unset", "argv0"],
        positional_args: 0, chdir_short: "C", chdir_long: "chdir" },
    Wrapper { name: "command", val_short: "", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "" },
    Wrapper { name: "builtin", val_short: "", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "" },
    Wrapper { name: "exec", val_short: "a", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "" },
    Wrapper { name: "time", val_short: "fo", val_long: &["format", "output"], positional_args: 0, chdir_short: "", chdir_long: "" },
    Wrapper { name: "nice", val_short: "n", val_long: &["adjustment"], positional_args: 0, chdir_short: "", chdir_long: "" },
    Wrapper { name: "nohup", val_short: "", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "" },
    Wrapper { name: "timeout", val_short: "ks", val_long: &["kill-after", "signal"], positional_args: 1, chdir_short: "", chdir_long: "" },
];

pub(crate) fn wrapper(name: &str) -> Option<&'static Wrapper> {
    WRAPPERS.iter().find(|w| w.name == name)
}

/// 命令名归一：取路径末段、折叠大小写、去 `.exe` 后缀。入参是已按 Bash 展开的命令名。
/// Windows 路径里的反斜杠是分隔符，其余反斜杠是转义（求值时已还原）。
pub(crate) fn command_name(word: &str) -> String {
    let win_path = matches!(word.as_bytes(), [d, b':', b'\\', ..] if d.is_ascii_alphabetic());
    let name = if win_path { word.replace('\\', "/") } else { word.to_string() };
    let base = name.rsplit('/').next().unwrap_or(&name);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// 前缀剥离的结果
pub(crate) struct StrippedWords<'a> {
    /// 以 shell 真正会执行的那条命令开头（可能为空）
    pub remaining: &'a [ast::Word],
    /// `env -S` 拆出的合成脚本 `env <拆分串> <尾部实参…>`；此时 `remaining` 为空
    pub env_split_scripts: Vec<String>,
    /// 选项词词法失败
    pub unavailable: bool,
    /// 包装命令的选项区跳过了动态词，其后又出现静态词：对不齐
    pub uncertain: bool,
    /// 拆分串含 env 专有的转义序列
    pub env_ambiguous: bool,
    /// 包装命令的改目录选项（`env -C DIR`、`sudo --chdir=DIR`）给出的目录；`None` = 没有这种选项
    pub chdir: Option<Cwd>,
}

/// 包装命令选项跳过的结果
struct WrapperSkip<'a> {
    rest: &'a [ast::Word],
    split_string: Option<&'a str>,
    unavailable: bool,
    uncertain: bool,
    dynamic_skipped: bool,
    chdir: Option<Cwd>,
}

/// 剥离命令之前的词，返回"以真正的命令开头"的词切片：赋值前缀、包装命令及其选项与位置参数。
pub(crate) fn strip_wrapper_words(words: &[ast::Word], ctx: &Context, cwd: &Cwd) -> StrippedWords<'_> {
    let mut out = StrippedWords {
        remaining: words, env_split_scripts: Vec::new(), unavailable: false, uncertain: false,
        env_ambiguous: false, chdir: None,
    };
    let mut rest = words;
    let mut stripped_any = false;
    while let Some((first, after)) = rest.split_first() {
        let word0 = match bash_ast::eval_word(&first.value, ctx.raw) {
            Err(()) => { out.unavailable = true; break; }
            // 首词含动态展开：还没剥过前缀 → 这就是命令；已剥过 → 当开关跳过继续剥
            Ok(None) => {
                if !stripped_any { break; }
                if !after.is_empty() { out.uncertain = true; }
                rest = after;
                continue;
            }
            Ok(Some(w)) => w,
        };
        let name = command_name(&word0);
        if let Some(w) = wrapper(&name) {
            let skip = skip_wrapper_options(after, w, ctx, cwd);
            out.unavailable |= skip.unavailable;
            out.uncertain |= skip.uncertain;
            if skip.chdir.is_some() { out.chdir = skip.chdir; }
            if let Some(raw) = skip.split_string {
                match bash_ast::eval_word_for_script(raw, ctx.raw) {
                    Err(()) => out.unavailable = true,
                    Ok(split) => {
                        let tail = skip.rest.iter().map(|t| t.value.as_str()).collect::<Vec<_>>().join(" ");
                        out.env_ambiguous = has_env_escape(&split);
                        out.env_split_scripts.push(if tail.is_empty() {
                            format!("env {split}")
                        } else {
                            format!("env {split} {tail}")
                        });
                    }
                }
                rest = &[];
                break;
            }
            // 选项区跳过的那个动态词，可能本身就是位置参数（timeout $DURATION rm …）
            let positional = w.positional_args.saturating_sub(usize::from(skip.dynamic_skipped));
            let n = positional.min(skip.rest.len());
            rest = skip_assignment_words(&skip.rest[n..], ctx);
            stripped_any = true;
            continue;
        }
        if assignment_base_name(&first.value, ctx).is_some() {
            rest = skip_assignment_words(after, ctx);
            stripped_any = true;
            continue;
        }
        break;
    }
    out.remaining = rest;
    out
}

/// 目录实参 → 当前目录状态：能解析就是已知，否则未知
fn dir_of(word: Option<&ast::Word>, cwd: &Cwd, ctx: &Context) -> Cwd {
    let Some(word) = word else { return Cwd::Unknown; };
    match bash_ast::eval_word(&word.value, ctx.raw) {
        Ok(Some(s)) => dir_of_str(&s, cwd, ctx),
        _ => Cwd::Unknown,
    }
}

fn dir_of_str(s: &str, cwd: &Cwd, ctx: &Context) -> Cwd {
    resolve::normalize(s, cwd.path(), ctx.case_insensitive()).map(Cwd::Known).unwrap_or(Cwd::Unknown)
}

/// 跳过包装命令的选项，返回第一个非选项词起的剩余词切片。
fn skip_wrapper_options<'a>(rest: &'a [ast::Word], w: &Wrapper, ctx: &Context, cwd: &Cwd) -> WrapperSkip<'a> {
    let mut skip = WrapperSkip {
        rest, split_string: None, unavailable: false, uncertain: false, dynamic_skipped: false, chdir: None,
    };
    // env 的 -S / --split-string 不看配置：真实 env 永远认它
    let is_env = w.name == "env";
    let mut rest = rest;
    let mut saw_dynamic = false;
    while let Some((word, after)) = rest.split_first() {
        let text = match bash_ast::eval_word(&word.value, ctx.raw) {
            Err(()) => { skip.unavailable = true; break; }
            // 动态词：不知道展开成什么，当开关跳过继续扫
            Ok(None) => { saw_dynamic = true; rest = after; continue; }
            Ok(Some(t)) => t,
        };
        if text == "--" { rest = after; break; }
        if let Some(long) = text.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, _)) => (n, true),
                None => (long, false),
            };
            if is_env && name == "split-string" {
                if !inline {
                    skip.split_string = Some(after.first().map_or("", |n| n.value.as_str()));
                    rest = after.get(1..).unwrap_or(&[]);
                } else {
                    // 连写值：原词里第一个未引用的 `=` 之后
                    match top_level_eq(&word.value) {
                        Some(eq) => skip.split_string = Some(&word.value[eq + 1..]),
                        None => skip.unavailable = true,
                    }
                    rest = after;
                }
                break;
            }
            let is_chdir = !w.chdir_long.is_empty() && w.chdir_long == name;
            if is_chdir {
                skip.chdir = Some(if inline {
                    dir_of_str(&long[name.len() + 1..], cwd, ctx)
                } else {
                    dir_of(after.first(), cwd, ctx)
                });
            }
            rest = if !inline && (w.val_long.contains(&name) || is_chdir) {
                after.get(1..).unwrap_or(&[])
            } else {
                after
            };
            continue;
        }
        let Some(cluster) = text.strip_prefix('-') else { break; }; // 非选项 = 真正的命令
        // 短选项簇：走到带值的那个字母时，其后若还有字符即为连写的值，否则值在下一个词
        let mut value_next = false;
        let mut k = 0usize; // 当前字母在簇里的字节下标
        for c in cluster.chars() {
            let inline = k + c.len_utf8() < cluster.len();
            if is_env && c == 'S' {
                if inline {
                    // 连写值：取原词里 S 之后的部分。S 之前的簇字符必须没被引用，求值后的下标才与原词对得上
                    let at = 1 + k;
                    let same_prefix = word.value.as_bytes().get(..at) == text.as_bytes().get(..at)
                        && word.value.as_bytes().get(at) == Some(&b'S');
                    if same_prefix {
                        skip.split_string = Some(&word.value[at + 1..]);
                    } else {
                        skip.unavailable = true;
                    }
                    skip.rest = after;
                } else {
                    skip.split_string = Some(after.first().map_or("", |n| n.value.as_str()));
                    skip.rest = after.get(1..).unwrap_or(&[]);
                }
                skip.dynamic_skipped = saw_dynamic;
                skip.uncertain = saw_dynamic && !skip.rest.is_empty();
                return skip;
            }
            let is_chdir = !w.chdir_short.is_empty() && w.chdir_short.contains(c);
            if w.val_short.contains(c) || is_chdir {
                if is_chdir {
                    skip.chdir = Some(if inline {
                        dir_of_str(&cluster[k + c.len_utf8()..], cwd, ctx)
                    } else {
                        dir_of(after.first(), cwd, ctx)
                    });
                }
                value_next = !inline;
                break;
            }
            k += c.len_utf8();
        }
        rest = if value_next { after.get(1..).unwrap_or(&[]) } else { after };
    }
    skip.dynamic_skipped = saw_dynamic;
    skip.uncertain = saw_dynamic && !rest.is_empty();
    skip.rest = rest;
    skip
}

/// 跳过紧跟的赋值词。
pub(crate) fn skip_assignment_words(rest: &[ast::Word], ctx: &Context) -> &[ast::Word] {
    let mut rest = rest;
    while let Some((first, after)) = rest.split_first() {
        if assignment_base_name(&first.value, ctx).is_none() { break; }
        rest = after;
    }
    rest
}

/// 词里第一个未被引用、未转义的 `=` 的字节下标。
fn top_level_eq(word: &str) -> Option<usize> {
    let b = word.as_bytes();
    let mut quote = b'\0';
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match quote {
            b'\'' => { if c == b'\'' { quote = b'\0'; } }
            b'"' => { if c == b'\\' { i += 1; } else if c == b'"' { quote = b'\0'; } }
            _ => {
                if c == b'\\' { i += 1; }
                else if c == b'\'' || c == b'"' { quote = c; }
                else if c == b'=' { return Some(i); }
            }
        }
        i += 1;
    }
    None
}

/// 赋值词识别：`=` 之前是合法变量名（`NAME` / `NAME[下标]` / 追加的 `NAME+`），返回变量名。
pub(crate) fn assignment_base_name(word: &str, ctx: &Context) -> Option<String> {
    let eq = top_level_eq(word)?;
    let name = bash_ast::eval_word(&word[..eq], ctx.raw).ok()??;
    let name = name.strip_suffix('+').unwrap_or(&name);
    let base = match name.find('[') {
        Some(i) if name.ends_with(']') => &name[..i],
        Some(_) => return None,
        None => name,
    };
    (!base.is_empty() && base.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then(|| base.to_string())
}

/// env 的 -S 拆分串有自己的转义（`\_` 空格、`\n`、`\t`、`\c` 清环境…），与 Bash 对反斜杠的解释不同。
pub(crate) fn has_env_escape(s: &str) -> bool {
    s.as_bytes().windows(2).any(|w| w[0] == b'\\' && (w[1].is_ascii_alphanumeric() || w[1] == b'_'))
}
```

- [ ] **Step 4: 挂上模块**

`action_parser/mod.rs` 加 `pub(crate) mod normalize;`。

- [ ] **Step 5: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser`
Expected: `11 passed; 0 failed`

- [ ] **Step 6: 跑 clippy，确认没有新增 warning**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: `25`（此时新模块还没被线上代码使用，会出现 dead-code 类警告；若数字大于 25，看 `grep -A1 "^warning: "` 的定位行，确认新增的全部是 `action_parser` 里"尚未被使用"的 dead-code，Task 7 接入后会消失，在任务报告里记下数字）

---

### Task 5: 命令登记表与提取函数

每个登记的命令一个小函数，产出动作。入参是**已求值**的实参（`None` = 求不出值的词），求值本身在 Task 8 的解析器里做。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/action_parser/extract.rs`
- Modify: `src-tauri/src/proxy/safeguards/action_parser/mod.rs`（加 `pub(crate) mod extract;`）

**Interfaces:**
- Consumes: `options::{scan, OptSpec}`（Task 3）；`resolve::{target, delete_target, Cwd}`（Task 2）；`Op`、`Target`、`Action`、`Context`（Task 2）
- Produces: `extract::lookup(name: &str) -> Option<Extractor>`，其中 `type Extractor = fn(&[Option<String>], &Cwd, &Context) -> Vec<Action>`

- [ ] **Step 1: 写失败测试**

新建 `action_parser/extract.rs`，先只写：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn t(a: &[&str]) -> Vec<Option<String>> { a.iter().map(|x| Some(x.to_string())).collect() }
    fn d(a: &[Option<&str>]) -> Vec<Option<String>> { a.iter().map(|x| x.map(|x| x.to_string())).collect() }
    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"live_cwd": "/w/p", "case_insensitive_paths": false})));
        Context::new(v)
    }
    fn run(name: &str, args: &[Option<String>]) -> Vec<Action> {
        lookup(name).expect("登记过的命令")(&args, &Cwd::Known("/w/p".into()), &ctx())
    }
    fn a(op: Op, target: Target) -> Action { Action { op, target } }
    fn p(s: &str) -> Target { Target::Path(s.into()) }

    #[test]
    fn extract_table() {
        // 删除类：每个操作数一个 Delete；选项跳过；末尾 `*` 去掉；裸盘符按盘符根
        assert_eq!(run("rm", &t(&["-rf", "/etc/hosts", "build"])), [a(Op::Delete, p("/etc/hosts")), a(Op::Delete, p("/w/p/build"))]);
        assert_eq!(run("rmdir", &t(&["empty"])), [a(Op::Delete, p("/w/p/empty"))]);
        assert_eq!(run("shred", &t(&["-u", "/f"])), [a(Op::Delete, p("/f"))]);
        assert_eq!(run("rm", &t(&["-rf", "/*"])), [a(Op::Delete, p("/"))]);
        assert_eq!(run("rm", &t(&["-rf", "C:"])), [a(Op::Delete, p("/c"))]);
        assert_eq!(run("unlink", &t(&["/f"])), [a(Op::Delete, p("/f"))]);
        // `--` 之后以 `-` 开头的词是操作数，不是选项
        assert_eq!(run("rm", &t(&["--", "-odd"])), [a(Op::Delete, p("/w/p/-odd"))]);
        assert_eq!(run("rm", &d(&[Some("-rf"), None, Some("/etc")])), [a(Op::Delete, Target::Unknown), a(Op::Delete, p("/etc"))]);
        // 移动：源是 Delete、目标是 Write；-t DIR 时 DIR 是目标
        assert_eq!(run("mv", &t(&["/etc/hosts", "/tmp/h"])), [a(Op::Delete, p("/etc/hosts")), a(Op::Write, p("/tmp/h"))]);
        assert_eq!(run("mv", &t(&["-t", "/d", "a", "b"])), [a(Op::Delete, p("/w/p/a")), a(Op::Delete, p("/w/p/b")), a(Op::Write, p("/d"))]);
        assert_eq!(run("mv", &t(&["a"])), Vec::<Action>::new(), "操作数不足 2 个不取");
        assert_eq!(run("mv", &d(&[None, Some("/b")])), [a(Op::Delete, Target::Unknown), a(Op::Write, p("/b"))]);
        // 复制：源是 Read、目标是 Write
        assert_eq!(run("cp", &t(&["/etc/hosts", "./x"])), [a(Op::Read, p("/etc/hosts")), a(Op::Write, p("/w/p/x"))]);
        assert_eq!(run("cp", &t(&["--target-directory=/d", "a"])), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/d"))]);
        assert_eq!(run("cp", &d(&[Some("a"), None])), [a(Op::Read, p("/w/p/a")), a(Op::Write, Target::Unknown)]);
        assert_eq!(run("cp", &d(&[Some("-t"), None, Some("a")])), [a(Op::Read, p("/w/p/a")), a(Op::Write, Target::Unknown)]);
        assert_eq!(run("cp", &t(&["-S", ".bak", "a", "/x"])), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/x"))]);
        // install：同 cp；-d 时每个操作数都是 Write
        assert_eq!(run("install", &t(&["-d", "/a", "/b"])), [a(Op::Write, p("/a")), a(Op::Write, p("/b"))]);
        assert_eq!(run("install", &t(&["-m", "755", "a", "/b"])), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/b"))]);
        assert_eq!(run("install", &t(&["--strip-program", "s", "a", "/x"])), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/x"))]);
        // ln：只创建链接，源不被读
        assert_eq!(run("ln", &t(&["-s", "/tgt", "/link"])), [a(Op::Write, p("/link"))]);
        assert_eq!(run("ln", &t(&["-s", "/tgt"])), Vec::<Action>::new());
        assert_eq!(run("ln", &t(&["-t", "/d", "a"])), [a(Op::Write, p("/d"))]);
        // 写类：每个操作数一个 Write；带值选项的值不是操作数
        assert_eq!(run("tee", &t(&["-a", "/f"])), [a(Op::Write, p("/f"))]);
        assert_eq!(run("touch", &t(&["-r", "/ref", "f"])), [a(Op::Write, p("/w/p/f"))]);
        assert_eq!(run("touch", &t(&["--date=2020-01-01", "a"])), [a(Op::Write, p("/w/p/a"))]);
        assert_eq!(run("mkdir", &t(&["-m", "700", "/d"])), [a(Op::Write, p("/d"))]);
        assert_eq!(run("truncate", &t(&["-s", "0", "f"])), [a(Op::Write, p("/w/p/f"))]);
        // sed：有 -i 才写；脚本经 -e / -f 给出，否则首个操作数是脚本
        assert_eq!(run("sed", &t(&["-i", "/^foo/d", "f"])), [a(Op::Read, p("/w/p/f")), a(Op::Write, p("/w/p/f"))]);
        assert_eq!(run("sed", &t(&["-i.bak", "s/a/b/", "/f"])), [a(Op::Read, p("/f")), a(Op::Write, p("/f"))]);
        assert_eq!(run("sed", &t(&["-i", "-e", "s/a/b/", "/f"])), [a(Op::Read, p("/f")), a(Op::Write, p("/f"))]);
        assert_eq!(run("sed", &t(&["--in-place", "--expression=s/a/b/", "/f"])), [a(Op::Read, p("/f")), a(Op::Write, p("/f"))]);
        assert_eq!(run("sed", &t(&["s/a/b/", "/f"])), [a(Op::Read, p("/f"))], "没有 -i 只读");
        // dd：if= 是源、of= 是目标
        assert_eq!(run("dd", &t(&["if=/dev/zero", "of=/dev/sda", "bs=1M"])), [a(Op::Read, p("/dev/zero")), a(Op::Write, p("/dev/sda"))]);
        // 裸盘命令
        assert_eq!(run("mkfs.ext4", &t(&["/dev/sda1"])), [a(Op::Delete, p("/dev/sda1"))]);
        assert_eq!(run("format", &t(&["C:", "/fs:ntfs"])), [a(Op::Delete, p("/c"))]);
        // 未登记
        for name in ["del", "rd", "Remove-Item", "cat", "curl", "xargs", "find"] { assert_eq!(lookup(name), None, "{name}"); }
    }
}
```

- [ ] **Step 2: 跑测试，确认编译失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser::extract`
Expected: 编译错误（`cannot find function lookup`）

- [ ] **Step 3: 实现 `extract.rs`**

在 `mod tests` 之上写入：

```rust
//! 命令登记表与各命令的提取函数（spec §3.3）。
//! 入参是已求值的实参：`None` = 求不出值的词。未登记的命令不产出任何动作。

use super::options::{scan, OptSpec};
use super::resolve::{delete_target, target, Cwd};
use super::{Action, Context, Op, Target};

/// 提取函数：实参 → 动作
type Extractor = fn(&[Option<String>], &Cwd, &Context) -> Vec<Action>;

const NOTHING: &[&str] = &[];
const NONE: OptSpec = OptSpec { val_short: "", val_long: NOTHING, dest_short: '\0', dest_long: NOTHING };
const TOUCH: OptSpec = OptSpec { val_short: "drt", val_long: &["date", "reference", "time"], dest_short: '\0', dest_long: NOTHING };
const MKDIR: OptSpec = OptSpec { val_short: "m", val_long: &["mode"], dest_short: '\0', dest_long: NOTHING };
const TRUNCATE: OptSpec = OptSpec { val_short: "rs", val_long: &["reference", "size"], dest_short: '\0', dest_long: NOTHING };
const MV: OptSpec = OptSpec { val_short: "S", val_long: NOTHING, dest_short: 't', dest_long: &["target-directory"] };
const CP: OptSpec = OptSpec { val_short: "S", val_long: &["sparse"], dest_short: 't', dest_long: &["target-directory"] };
const INSTALL: OptSpec = OptSpec { val_short: "Sgmo", val_long: &["strip-program"], dest_short: 't', dest_long: &["target-directory"] };
const LN: OptSpec = OptSpec { val_short: "S", val_long: NOTHING, dest_short: 't', dest_long: &["target-directory"] };

/// 命令登记表：返回该命令的提取函数；未登记返回 `None`
pub(crate) fn lookup(name: &str) -> Option<Extractor> {
    Some(match name {
        "rm" | "rmdir" | "shred" | "unlink" => delete_all,
        "mv" => mv,
        "cp" => cp,
        "install" => install,
        "ln" => ln,
        "tee" => tee,
        "touch" => touch,
        "mkdir" => mkdir,
        "truncate" => truncate,
        "sed" => sed,
        "dd" => dd,
        "format" => format,
        _ if name.starts_with("mkfs") => mkfs,
        _ => return None,
    })
}

fn act(op: Op, target: Target) -> Action { Action { op, target } }

/// 已求值的操作数 → 目标；求不出值的词是未知目标
fn tgt(operand: Option<&str>, cwd: &Cwd, ctx: &Context) -> Target {
    operand.map_or(Target::Unknown, |p| target(p, cwd, ctx))
}

/// 删除类命令：以 `-` 开头的词是选项，其余每个操作数 → `Delete`（`--` 之后全是操作数）
fn delete_all(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    scan(args, &NONE).operands.iter().map(|o| match o {
        Some(p) => act(Op::Delete, delete_target(p, cwd, ctx)),
        None => act(Op::Delete, Target::Unknown),
    }).collect()
}

/// 每个操作数 → `Write`（带值选项的值不是操作数）
fn write_all(args: &[Option<String>], spec: &OptSpec, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    scan(args, spec).operands.iter().map(|o| act(Op::Write, tgt(o.as_deref(), cwd, ctx))).collect()
}

fn tee(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { write_all(args, &NONE, cwd, ctx) }
fn touch(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { write_all(args, &TOUCH, cwd, ctx) }
fn mkdir(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { write_all(args, &MKDIR, cwd, ctx) }
fn truncate(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { write_all(args, &TRUNCATE, cwd, ctx) }

/// "末位操作数是目标、其余是源"的命令。目标选项（`-t DIR`）出现时它是唯一目标。
/// `source` 给出对源产出什么动作：`mv` 是 `Delete`，`cp` / `install` 是 `Read`，`ln` 是 `None`。
fn move_like(args: &[Option<String>], spec: &OptSpec, source: Option<Op>, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    let s = scan(args, spec);
    let (sources, dest): (Vec<Option<String>>, Option<Option<String>>) = match s.dest {
        Some(d) => (s.operands, Some(d)),
        None => {
            let mut operands = s.operands;
            if operands.len() < 2 { return Vec::new(); } // 操作数不足 2 个：没有目标
            let last = operands.pop();
            (operands, last)
        }
    };
    let mut out = Vec::with_capacity(sources.len() + 1);
    if let Some(op) = source {
        out.extend(sources.iter().map(|s| act(op, tgt(s.as_deref(), cwd, ctx))));
    }
    out.push(act(Op::Write, tgt(dest.as_deref(), cwd, ctx)));
    out
}

fn mv(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    move_like(args, &MV, Some(Op::Delete), cwd, ctx)
}

fn cp(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    move_like(args, &CP, Some(Op::Read), cwd, ctx)
}

fn install(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    // `install -d a b` 创建两个目录：每个操作数都是写入目标
    if has_flag(args, &INSTALL, 'd', "directory") { write_all(args, &INSTALL, cwd, ctx) }
    else { move_like(args, &INSTALL, Some(Op::Read), cwd, ctx) }
}

fn ln(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    move_like(args, &LN, None, cwd, ctx)
}

/// 实参里是否出现了某个开关型选项（短选项可在簇里连写；带值选项的值不会被误认）
fn has_flag(args: &[Option<String>], spec: &OptSpec, short: char, long: &str) -> bool {
    let mut pending_value = false;
    let mut after_dashdash = false;
    for a in args.iter().flatten() {
        if after_dashdash { continue; }
        if pending_value { pending_value = false; continue; }
        if a == "--" {
            after_dashdash = true;
        } else if let Some(l) = a.strip_prefix("--") {
            let name = l.split('=').next().unwrap_or(l);
            if name == long { return true; }
            pending_value = !l.contains('=') && spec.val_long.iter().any(|x| *x == name);
        } else if let Some(cluster) = a.strip_prefix('-') {
            for (k, c) in cluster.char_indices() {
                if c == short { return true; }
                if spec.val_short.contains(c) {
                    pending_value = k + c.len_utf8() >= cluster.len();
                    break;
                }
            }
        }
    }
    false
}

/// sed：有 `-i` / `--in-place` 才写文件；脚本经 `-e` / `-f` 给出，否则首个操作数是脚本
fn sed(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    const VAL_SHORT: &str = "efl";
    const VAL_LONG: &[&str] = &["expression", "file", "line-length"];
    let mut in_place = false;
    let mut script_given = false;
    let mut pending_value = false;
    let mut after_dashdash = false;
    let mut operands: Vec<Option<String>> = Vec::new();
    for t in args {
        if after_dashdash { operands.push(t.clone()); continue; }
        if pending_value { pending_value = false; continue; }
        let Some(t) = t else { operands.push(None); continue; };
        if t == "--" {
            after_dashdash = true;
        } else if let Some(long) = t.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            in_place |= name == "in-place";
            script_given |= name == "expression" || name == "file";
            pending_value = !long.contains('=') && VAL_LONG.contains(&name);
        } else if let Some(cluster) = t.strip_prefix('-') {
            let mut k = 0usize;
            for c in cluster.chars() {
                let inline = k + c.len_utf8() < cluster.len();
                in_place |= c == 'i';
                script_given |= c == 'e' || c == 'f';
                if VAL_SHORT.contains(c) {
                    pending_value = !inline;
                    break;
                }
                k += c.len_utf8();
            }
        } else {
            operands.push(Some(t.clone()));
        }
    }
    if !script_given && !operands.is_empty() { operands.remove(0); } // 首个操作数是脚本
    operands.iter().map(|f| {
        let t = tgt(f.as_deref(), cwd, ctx);
        if in_place { vec![act(Op::Read, t.clone()), act(Op::Write, t)] } else { vec![act(Op::Read, t)] }
    }).flatten().collect()
}

/// dd：`if=X` 是源、`of=X` 是目标；其余是选项
fn dd(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    args.iter().filter_map(|a| {
        let a = a.as_deref()?;
        if let Some(f) = a.strip_prefix("if=") { Some(act(Op::Read, target(f, cwd, ctx))) }
        else if let Some(f) = a.strip_prefix("of=") { Some(act(Op::Write, target(f, cwd, ctx))) }
        else { None }
    }).collect()
}

/// mkfs*：整盘抹掉，每个操作数 → `Delete`
fn mkfs(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    args.iter().filter_map(|a| {
        let a = a.as_deref()?;
        (!a.starts_with('-')).then(|| act(Op::Delete, target(a, cwd, ctx)))
    }).collect()
}

/// format：形如 `X:` 的操作数 → 删除整个盘符根
fn format(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    args.iter().filter_map(|a| {
        let a = a.as_deref()?;
        let b = a.as_bytes();
        (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
            .then(|| act(Op::Delete, delete_target(&a[..2], cwd, ctx)))
    }).collect()
}
```

- [ ] **Step 4: 挂上模块**

`action_parser/mod.rs` 加 `pub(crate) mod extract;`。

- [ ] **Step 5: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser`
Expected: `12 passed; 0 failed`

---

### Task 6: 定位 shell 的脚本

把 `builtin.rs::extract_shell_c_script`（连同 `ShellScript` 与两张长选项表）搬进 `action_parser/shell.rs`。逻辑不变，只改可见性和上下文参数的类型。Task 8 用它决定 `sh -c` / heredoc / 脚本文件三种情况怎么展开。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/action_parser/shell.rs`
- Modify: `src-tauri/src/proxy/safeguards/action_parser/mod.rs`（加 `pub(crate) mod shell;`）

**Interfaces:**
- Consumes: `bash_ast::eval_word(word_str, &Value)`
- Produces: `shell::POSIX_SHELLS: &[&str]`、`shell::is_shell(name: &str) -> bool`、`shell::ShellScript { Script(String), ScriptFile, FromStdin, Unknown }`、`shell::locate(args: &[ast::Word], ctx: &Context) -> ShellScript`

- [ ] **Step 1: 写失败测试**

新建 `action_parser/shell.rs`，先只写：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn ws(items: &[&str]) -> Vec<ast::Word> {
        items.iter().map(|s| ast::Word { value: s.to_string(), loc: None }).collect()
    }
    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"home_dir": "/h"})));
        Context::new(v)
    }
    fn s(script: &str) -> ShellScript { ShellScript::Script(script.to_string()) }

    #[test]
    fn locate_shell_script() {
        assert!(is_shell("bash") && is_shell("sh") && is_shell("zsh") && is_shell("dash") && is_shell("mksh"));
        assert!(!is_shell("python") && !is_shell("bashful"));

        assert_eq!(locate(&ws(&["-c", "\"rm -rf /etc\""]), &ctx()), s("\"rm -rf /etc\""));
        assert_eq!(locate(&ws(&["-lc", "'rm -rf /etc'"]), &ctx()), s("'rm -rf /etc'"));
        assert_eq!(locate(&ws(&["-ec", "'rm -rf /etc'"]), &ctx()), s("'rm -rf /etc'"));
        assert_eq!(locate(&ws(&["-o", "errexit", "-c", "\"x\""]), &ctx()), s("\"x\""));
        assert_eq!(locate(&ws(&["--norc", "-c", "\"x\""]), &ctx()), s("\"x\""));
        assert_eq!(locate(&ws(&["--rcfile", "/dev/null", "-c", "\"x\""]), &ctx()), s("\"x\""));
        assert_eq!(locate(&ws(&["--rcfile=/x", "-c", "\"x\""]), &ctx()), s("\"x\""), "`=` 连写值不吞下一个词");
        assert_eq!(locate(&ws(&["-c", "--", "\"rm -rf /etc\""]), &ctx()), s("\"rm -rf /etc\""));
        assert_eq!(locate(&ws(&["-c", "'rm -rf $HOME'", "arg0", "arg1"]), &ctx()), s("'rm -rf $HOME'"));
        assert_eq!(locate(&ws(&["-c", "\"-v\"", "\"rm -rf /etc\""]), &ctx()), s("\"rm -rf /etc\""), "-c 之后以 - 开头的词仍按选项解析");
        // -c 之后只剩一个动态词：它只能就是命令串
        assert_eq!(locate(&ws(&["-c", "$CMD"]), &ctx()), s("$CMD"));
        // 脚本来自文件 / stdin
        assert_eq!(locate(&ws(&["deploy.sh"]), &ctx()), ShellScript::ScriptFile);
        assert_eq!(locate(&ws(&["--", "script.sh", "-c", "x"]), &ctx()), ShellScript::ScriptFile);
        assert_eq!(locate(&ws(&["-e", "-o", "pipefail", "scripts/build.sh"]), &ctx()), ShellScript::ScriptFile);
        assert_eq!(locate(&ws(&[]), &ctx()), ShellScript::FromStdin, "bash（无参数）");
        assert_eq!(locate(&ws(&["-s"]), &ctx()), ShellScript::FromStdin, "显式 -s：操作数是位置参数");
        assert_eq!(locate(&ws(&["-c"]), &ctx()), ShellScript::FromStdin);
        assert_eq!(locate(&ws(&["--", "-c"]), &ctx()), ShellScript::ScriptFile, "`--` 之后的词是脚本文件，哪怕长得像选项");
        // 定位不到：选项区有动态词或不认识的长选项
        assert_eq!(locate(&ws(&["$X", "-c", "\"rm -rf /etc\""]), &ctx()), ShellScript::Unknown);
        assert_eq!(locate(&ws(&["--future-opt", "x", "-c", "\"rm -rf /etc\""]), &ctx()), ShellScript::Unknown);
        assert_eq!(locate(&ws(&["-c", "$X", "\"rm -rf /etc\""]), &ctx()), ShellScript::Unknown);
        assert_eq!(locate(&ws(&["$FLAGS", "deploy.sh", "--verbose"]), &ctx()), ShellScript::Unknown);
    }
}
```

- [ ] **Step 2: 跑测试，确认编译失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser::shell`
Expected: 编译错误（`cannot find function locate`）

- [ ] **Step 3: 实现 `shell.rs`**

在 `mod tests` 之上写入（逻辑与 `builtin.rs:483-590` 相同）：

```rust
//! 定位 shell 的脚本：`-c` 的命令串、脚本文件，还是 stdin（spec §3.4）。

use brush_parser::ast;

use super::Context;
use crate::proxy::safeguards::bash_ast;

/// 字面量 POSIX shell：`-c` 的脚本是内联的，可以递归解析
pub(crate) const POSIX_SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "ash", "mksh"];

pub(crate) fn is_shell(name: &str) -> bool { POSIX_SHELLS.contains(&name) }

/// shell 参数串的解析结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShellScript {
    /// `-c` 的脚本词（原始文本）
    Script(String),
    /// 没有 `-c`，带脚本文件操作数：heredoc 只是该脚本的 stdin，不会被执行
    ScriptFile,
    /// 没有 `-c`、也没有脚本文件操作数（或显式 `-s`）：脚本从 stdin 读
    FromStdin,
    /// 选项串里有无法静态确定或不认识的形态，定位不到脚本词
    Unknown,
}

/// 长选项里"带独立参数"的：其后那个词是值，不是脚本（bash 的 rcfile / init-file，zsh 的 emulate）
const SHELL_LONG_WITH_ARG: &[&str] = &["rcfile", "init-file", "emulate"];

/// 长选项里不带参数的（bash / zsh）。名单之外的长选项一概按"定位不到脚本词"处理：
/// 漏认一个带值的长选项，就会把它的值当成脚本、把真正的 `-c` 脚本放过去
const SHELL_LONG_FLAGS: &[&str] = &[
    "debugger", "dump-po-strings", "dump-strings", "help", "login", "noediting", "noprofile", "norc",
    "posix", "restricted", "verbose", "version", "wordexp",
    "no-zle", "no-rcs", "norcs", "rcs", "no-globalrcs", "globalrcs",
];

/// 从 shell 的参数串里定位 `-c` 的脚本词：`-c`（可与其他开关连写：`-lc`、`-ec`、`-xec`）之后的第一个
/// 非选项词。`-o` / `+o` 后跟一个选项名；`+e` / `+x` 是关闭开关；`--` 结束选项；`-s` 显式从 stdin 读
/// 脚本（此时操作数是位置参数，不再是脚本文件）。
pub(crate) fn locate(args: &[ast::Word], ctx: &Context) -> ShellScript {
    let mut saw_c = false;
    let mut saw_stdin = false;
    let mut i = 0;
    while i < args.len() {
        let text = match bash_ast::eval_word(&args[i].value, ctx.raw) {
            Ok(Some(t)) => t,
            // 动态词：不知道展开成什么（可能是一个带值的选项，吃掉后面的词）。有 -c 且它是最后一个词时，
            // 后面没有别的词可以当命令串，它只能就是命令串本身
            _ if saw_c && i + 1 == args.len() => return ShellScript::Script(args[i].value.clone()),
            _ => return ShellScript::Unknown,
        };
        if text == "--" {
            return match (saw_c, args.get(i + 1)) {
                (true, Some(w)) => ShellScript::Script(w.value.clone()),
                (false, Some(_)) if saw_stdin => ShellScript::FromStdin,
                (false, Some(_)) => ShellScript::ScriptFile,
                _ => ShellScript::FromStdin,
            };
        }
        let Some(flags) = text.strip_prefix(['-', '+']) else {
            // 首个非选项词：有 -c 即脚本；没有 -c 时它是脚本文件（除非显式 -s）
            return match saw_c {
                true => ShellScript::Script(args[i].value.clone()),
                false if saw_stdin => ShellScript::FromStdin,
                false => ShellScript::ScriptFile,
            };
        };
        if let Some(long) = flags.strip_prefix('-') {
            // 长选项：`=` 连写值（`--rcfile=/x`）已随本词消费，不能再吞下一个词——否则 `-c` 自己会被
            // 当成值吞掉、saw_c 就丢了；带独立参数的形式（`--rcfile FILE`）才吃下一个词
            let name = long.split('=').next().unwrap_or(long);
            let inline = long.contains('=');
            if SHELL_LONG_WITH_ARG.contains(&name) {
                i += if inline { 1 } else { 2 };
            } else {
                if !SHELL_LONG_FLAGS.contains(&name) { return ShellScript::Unknown; }
                i += 1;
            }
            continue;
        }
        // 短选项簇：c = 内联脚本；s = 从 stdin 读脚本；o / O 带一个参数（簇内连写或下一个词）；其余都是开关
        let mut value_next = false;
        for (at, c) in flags.char_indices() {
            match c {
                'c' => saw_c = true,
                's' => saw_stdin = true,
                'o' | 'O' => {
                    value_next = at + c.len_utf8() == flags.len();
                    break;
                }
                _ => {}
            }
        }
        i += if value_next { 2 } else { 1 };
    }
    // 选项用尽、没有操作数：脚本从 stdin 读
    ShellScript::FromStdin
}
```

- [ ] **Step 4: 挂上模块**

`action_parser/mod.rs` 加 `pub(crate) mod shell;`。

- [ ] **Step 5: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser`
Expected: `13 passed; 0 failed`

---

### Task 7: `bash_ast` 遍历器改为带作用域事件的访问者

现在 `walk_program` 接一个返回 `Judgement` 的闭包，遍历器自己合并裁决、遇 `Block` 短路。改成：遍历器只负责**按结构访问**，通过 `Visitor` 告知"这是一条简单命令""进入 / 离开了一个子 shell、分支、循环、函数""遇到了无法判定"。词内替换的遍历逻辑（`walk_word_substitutions` 一族）原样保留，只把"返回裁决"换成"通知访问者"。

做完这个任务，`builtin.rs` 里的旧规则层不再有调用方编译得过的接口——所以本任务**同时**把 `builtin.rs` 里对 `walk_program` 的唯一调用点（`judge_program`）改成等价的新写法，保证旧引擎在这个中间状态下测试仍然全绿。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/bash_ast.rs`（第 4-7 行的 `use`、第 285-823 行的遍历部分、`tests` 模块）
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs:87-96`（`judge_program`）

**Interfaces:**
- Produces:
  - `bash_ast::Scope { Subshell, Branch, Loop, Function }`
  - `bash_ast::Visitor`：`simple(&mut self, words: &[ast::Word], writes: &[ast::Word], reads: &[ast::Word], heredocs: &[&str], depth: usize)`（必须实现）；`fail(&mut self)`、`enter(&mut self, Scope)`、`leave(&mut self, Scope)`、`function(&mut self, &str)`（有默认空实现）
  - `bash_ast::walk_program<V: Visitor>(program: &ast::Program, depth: usize, v: &mut V)`

- [ ] **Step 1: 先写好新的测试辅助类型（测试会先编译失败）**

把 `bash_ast.rs` 的 `tests` 模块开头整理成下面这样：删掉 `use crate::safeguards_rules::RuleSource;` 与 `use std::cell::RefCell;` 两行（改造后都不再使用；`use super::*;`、`use serde_json::json;`、`fn ctx()`、`fn win_ctx()` 保留），并把 `blk`、`collect_simple`、`judge_rm` 三个定义**整体替换**为：

```rust
    /// 记录访问器看到的全部简单命令与失败次数
    #[derive(Default)]
    struct Collector {
        /// (命令词, 写入重定向目标, 读取重定向目标, heredoc 正文, depth)
        seen: Vec<(Vec<String>, Vec<String>, Vec<String>, Vec<String>, usize)>,
        fails: usize,
    }

    impl Visitor for Collector {
        fn simple(&mut self, words: &[ast::Word], writes: &[ast::Word], reads: &[ast::Word],
                  heredocs: &[&str], depth: usize) {
            let v = |ws: &[ast::Word]| ws.iter().map(|w| w.value.clone()).collect::<Vec<_>>();
            self.seen.push((v(words), v(writes), v(reads),
                heredocs.iter().map(|s| s.to_string()).collect(), depth));
        }
        fn fail(&mut self) { self.fails += 1; }
    }

    /// 解析并收集全部被访问到的简单命令：(失败次数, [(命令词, depth)])
    fn collect_simple(cmd: &str) -> (usize, Vec<(Vec<String>, usize)>) {
        let prog = parse_bash(cmd).unwrap_or_else(|e| panic!("parse failed for {cmd:?}: {e}"));
        let mut c = Collector::default();
        walk_program(&prog, 0, &mut c);
        (c.fails, c.seen.iter().map(|(w, _, _, _, d)| (w.clone(), *d)).collect())
    }

    /// 只要某条简单命令首词求值后等于 "rm" 就记一次命中
    struct Rm { ctx: Value, hit: bool }

    impl Visitor for Rm {
        fn simple(&mut self, words: &[ast::Word], _: &[ast::Word], _: &[ast::Word], _: &[&str], _: usize) {
            if let Some(head) = words.first().and_then(|w| eval_word(&w.value, &self.ctx).ok().flatten()) {
                if head == "rm" { self.hit = true; }
            }
        }
    }

    fn judge_rm(cmd: &str) -> bool {
        let prog = parse_bash(cmd).unwrap_or_else(|e| panic!("parse failed for {cmd:?}: {e}"));
        let mut r = Rm { ctx: ctx(), hit: false };
        walk_program(&prog, 0, &mut r);
        r.hit
    }
```

- [ ] **Step 2: 按下表改 `bash_ast.rs` 的既有测试断言**

机械替换，逐条执行；表里没列的测试函数不动。

| 测试函数 | 改动 |
|---|---|
| `walk_program_basic_separators_escaped_quotes_and_redirects` | 所有 `let (j, seen) = collect_simple(…)` 改成 `let (fails, seen) = …`；`assert_eq!(j, Judgement::Allow)` 改成 `assert_eq!(fails, 0)`；第一条里的 `assert_eq!(seen.len(), 2)` 等断言不变 |
| `walk_program_heredoc_quoted_vs_expanding` | 所有 `let (_, seen)` 不变；`assert_eq!(judge_rm(X), blk("rm"))` 改成 `assert!(judge_rm(X))` |
| `on_simple_receives_heredoc_docs_of_its_command` | 整个函数替换为本表之后的版本 |
| `walk_program_substitutions_and_assignments` | `assert_eq!(judge_rm(cmd), blk("rm"), "expected Block for {cmd:?}")` 改成 `assert!(judge_rm(cmd), "expected rm for {cmd:?}")`；`assert_eq!(judge_rm("echo ${X:-'$(rm -rf /etc)'}"), Judgement::Allow)` 改成 `assert!(!judge_rm("echo ${X:-'$(rm -rf /etc)'}"))` |
| `walk_program_double_quoted_backtick_unescapes_quotes` | `let (j, seen) = collect_simple(cmd)` 改 `let (fails, seen)`；`assert_eq!(j, Judgement::Allow, "unexpected verdict for {cmd:?}")` 改 `assert_eq!(fails, 0, "unexpected failure for {cmd:?}")`；`assert_eq!(judge_rm(cmd), blk("rm"), …)` 改 `assert!(judge_rm(cmd), …)`；`assert_eq!(judge_rm(r#"echo \`\"rm\" -rf /etc\`"#), Judgement::Allow)` 改 `assert!(!judge_rm(r#"echo \`\"rm\" -rf /etc\`"#))`；同函数里的 `assert_eq!(judge_rm(r"$'rm\x00safe' -rf /etc"), blk("rm"))` 改成 `assert!(judge_rm(r"$'rm\x00safe' -rf /etc"))` |
| `walk_program_covers_all_compound_commands_and_functions` | `assert_eq!(judge_rm(cmd), blk("rm"), …)` 改 `assert!(judge_rm(cmd), …)` |
| `walk_program_nested_checked_before_outer_and_block_short_circuits` | 整个函数替换为下面 Step 3 的版本 |
| `walk_program_depth_limit_sibling_vs_nested_and_precedence` | 整个函数替换为下面 Step 4 的版本 |
| `on_simple_receives_write_redirect_targets` | 整个函数替换为下面 Step 5 的版本 |

`on_simple_receives_heredoc_docs_of_its_command` 的新版本：

```rust
    /// heredoc 正文会交给访问者(`bash <<EOF` 直喂 shell 时正文就是脚本,调用方据此递归解析)。
    #[test]
    fn on_simple_receives_heredoc_docs_of_its_command() {
        fn collect(cmd: &str) -> Vec<(Vec<String>, Vec<String>)> {
            let prog = parse_bash(cmd).unwrap();
            let mut c = Collector::default();
            walk_program(&prog, 0, &mut c);
            c.seen.iter().map(|(w, _, _, hd, _)| (w.clone(), hd.clone())).collect()
        }
        assert_eq!(collect("bash <<'EOF'\nrm -rf /etc\nEOF"),
            vec![(vec!["bash".to_string()], vec!["rm -rf /etc\n".to_string()])]);
        // 引用型与展开型都在列;没有 heredoc 的命令收到空列表
        let seen = collect("cat <<-'EOF'\n\tx\nEOF\necho hi <<EOF\n$(id)\nEOF");
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0], (vec!["cat".to_string()], vec!["\tx\n".to_string()]));
        // 顺序:嵌套替换先于外层命令(遍历器先访问嵌套、后调用外层的 simple)
        assert_eq!(seen[1], (vec!["id".to_string()], vec![]));
        assert_eq!(seen[2], (vec!["echo".to_string()], vec!["$(id)\n".to_string()]));
    }
```

- [ ] **Step 3: `walk_program_nested_checked_before_outer_and_block_short_circuits` 的新版本**

遍历器不再短路（裁决在访问者里做），这个测试改为钉"嵌套替换先于外层命令被访问、访问顺序稳定"：

```rust
    #[test]
    fn walk_program_nested_checked_before_outer_and_block_short_circuits() {
        // 模拟外层对 echo 不感兴趣：先访问嵌套的 rm（depth 1），再访问外层 echo；访问者能看到全部命令
        let prog = parse_bash("echo $(rm -rf /etc); echo after").unwrap();
        let mut c = Collector::default();
        walk_program(&prog, 0, &mut c);
        assert_eq!(c.fails, 0);
        assert_eq!(c.seen.iter().map(|(w, _, _, _, d)| (w[0].clone(), *d)).collect::<Vec<_>>(),
            [("rm".to_string(), 1), ("echo".to_string(), 0), ("echo".to_string(), 0)]);
        assert_eq!(c.seen[0].0, ["rm", "-rf", "/etc"]);
    }
```

- [ ] **Step 4: `walk_program_depth_limit_sibling_vs_nested_and_precedence` 的新版本**

```rust
    #[test]
    fn walk_program_depth_limit_sibling_vs_nested_and_precedence() {
        // 5 个并列同级 $(echo ok) 全在 depth=1，不得触发上限
        let (fails, seen) = collect_simple(
            "echo $(echo ok) $(echo ok) $(echo ok) $(echo ok) $(echo ok)",
        );
        assert_eq!(fails, 0);
        let depths: Vec<usize> = seen.iter().map(|(_, d)| *d).collect();
        assert_eq!(depths, vec![1, 1, 1, 1, 1, 0]);

        // 4 层嵌套（depth 0 -> 1 -> 2 -> 3 -> 4）仍在 MAX_RECURSION_DEPTH=4 内
        let (fails, seen) = collect_simple("echo $(echo $(echo $(echo $(echo ok))))");
        assert_eq!(fails, 0);
        assert!(seen.iter().any(|(_, d)| *d == MAX_RECURSION_DEPTH));

        // 5 层嵌套超过 MAX_RECURSION_DEPTH=4 → 通知访问者"无法判定"，遍历不中断
        let prog = parse_bash("echo $(echo $(echo $(echo $(echo $(echo ok)))))").unwrap();
        let mut c = Collector::default();
        walk_program(&prog, 0, &mut c);
        assert_eq!(c.fails, 1);

        // 内层命令替换语法错误 → 同样通知"无法判定"
        let prog = parse_bash("echo $(if true; then)").unwrap();
        let mut c = Collector::default();
        walk_program(&prog, 0, &mut c);
        assert_eq!(c.fails, 1);

        // 前面分支超深度时不影响后面：rm 仍然被访问到
        assert!(judge_rm("echo $(echo $(echo $(echo $(echo $(echo ok))))); rm -rf /etc"));
        assert!(judge_rm("rm -rf /etc $(if true; then)"));
    }
```

- [ ] **Step 5: `on_simple_receives_write_redirect_targets` 的新版本**

```rust
    /// 写入 / 读取重定向的目标词经 `writes` / `reads` 交给访问者:写、追加、clobber、`<>`、`&>`、`&>>`、
    /// `>& file` 算写;`<`、`<& word` 算读;fd 复制与关闭、here-string、进程替换不算。
    /// 裸 `> ~/x` 的重定向在 prefix 里(词列表为空);复合命令 / 函数体挂着的重定向以空词列表调用。
    #[test]
    fn on_simple_receives_write_redirect_targets() {
        fn collect(cmd: &str) -> Vec<(Vec<String>, Vec<String>, Vec<String>)> {
            let prog = parse_bash(cmd).unwrap();
            let mut c = Collector::default();
            walk_program(&prog, 0, &mut c);
            c.seen.iter().map(|(w, wr, rd, _, _)| (w.clone(), wr.clone(), rd.clone())).collect()
        }
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(collect("echo hi > a.txt 2>> b.txt >| c.txt"),
            vec![(s(&["echo", "hi"]), s(&["a.txt", "b.txt", "c.txt"]), vec![])]);
        assert_eq!(collect(": <> a &> b &>> c"), vec![(s(&[":"]), s(&["a", "b", "c"]), vec![])]);
        assert_eq!(collect("echo hi >& out.txt 1>& o2"), vec![(s(&["echo", "hi"]), s(&["out.txt", "o2"]), vec![])]);
        // 裸重定向、赋值前缀 + 重定向、exec:没有命令词,或只有包装命令
        assert_eq!(collect("> ~/x"), vec![(vec![], s(&["~/x"]), vec![])]);
        assert_eq!(collect("VAR=1 > ~/x"), vec![(vec![], s(&["~/x"]), vec![])]);
        assert_eq!(collect("exec > ~/x"), vec![(s(&["exec"]), s(&["~/x"]), vec![])]);
        // 读取重定向;fd 复制与关闭、here-string 不算
        assert_eq!(collect("echo x < in 2>&1 2>&- >&2 <<< s"), vec![(s(&["echo", "x"]), vec![], s(&["in"]))]);
        assert_eq!(collect("sort <& data"), vec![(s(&["sort"]), vec![], s(&["data"]))]);
        // 进程替换(里面的命令先于外层被访问,三次回调的 writes / reads 都为空)
        assert_eq!(collect("diff <(a) >(b)"),
            vec![(s(&["a"]), vec![], vec![]), (s(&["b"]), vec![], vec![]), (s(&["diff"]), vec![], vec![])]);
        // 复合命令 / 函数体挂着的重定向:以空词列表调用,排在它内部命令之后
        assert_eq!(collect("for f in a; do echo $f; done > ~/x"),
            vec![(s(&["echo", "$f"]), vec![], vec![]), (vec![], s(&["~/x"]), vec![])]);
        assert_eq!(collect("{ echo a; } >> ~/x"), vec![(s(&["echo", "a"]), vec![], vec![]), (vec![], s(&["~/x"]), vec![])]);
        assert_eq!(collect("f() { echo ok; } > ~/x"), vec![(s(&["echo", "ok"]), vec![], vec![]), (vec![], s(&["~/x"]), vec![])]);
    }
```

- [ ] **Step 6: 跑测试，确认编译失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::bash_ast`
Expected: 编译错误（`cannot find trait Visitor`）

- [ ] **Step 7: 实现访问者与新的遍历器**

`bash_ast.rs` 做三处改动。

(a) 第 7 行 `use crate::safeguards_rules::Judgement;` 删除。

(b) 从 `/// 递归遍历 AST：` 那行文档注释起，到文件里 `impl<F> Walker<'_, F>` 整个 `impl` 块结束的 `}`（原第 285-823 行）**整体替换**为下面的代码：

```rust
/// 遍历器进入的复合结构。动作解析层据此维护"当前目录"的作用域（见 `action_parser`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// 在子进程里运行：子 shell、多段管道的一段、后台命令、命令替换、进程替换、coproc
    Subshell,
    /// `if` / `case` 的一个分支，或 `elif` 的条件
    Branch,
    /// 整个循环（条件 / 取值 + 循环体）
    Loop,
    /// 函数定义
    Function,
}

/// AST 遍历的访问者。对每个节点先访问其词内 / 重定向内的嵌套替换，再调用 `simple`。
///
/// 1. 覆盖全部复合命令、函数体、重定向、进程替换、展开型 heredoc、以及词 / 参数展开内的 `$(...)` / `` `...` ``；
/// 2. `writes` 是本命令写入重定向的目标词（`>` `>>` `>|` `<>` `&>` `&>>`、`>& file`），`reads` 是读取重定向的
///    目标词（`<`、`<& file`）；fd 复制与关闭、进程替换、here-document / here-string 不算。
///    `heredocs` 是挂在同一条命令上的 heredoc 正文（引用型与展开型都在列）。
///    复合命令与函数体挂着的重定向没有自己的命令词，以空词列表调用 `simple`；
/// 3. `enter` / `leave` 成对出现、嵌套正确；函数定义是先 `function`、后 `enter(Scope::Function)`；
/// 4. 遇到无法判定（嵌套脚本语法错、超过嵌套深度上限、词级解析失败）调用 `fail`，遍历继续进行。
pub(crate) trait Visitor {
    fn simple(&mut self, words: &[ast::Word], writes: &[ast::Word], reads: &[ast::Word],
              heredocs: &[&str], depth: usize);

    fn fail(&mut self) {}

    fn enter(&mut self, _scope: Scope) {}
    fn leave(&mut self, _scope: Scope) {}

    /// 即将遍历一个函数定义的函数体
    fn function(&mut self, _name: &str) {}
}

/// 递归遍历 AST。
pub(crate) fn walk_program<V: Visitor>(program: &ast::Program, depth: usize, v: &mut V) {
    Walker { v }.program(program, depth);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SubstContext {
    Unquoted,
    DoubleQuoted,
    HereDoc,
}

/// 双引号内反引号（``"`...`"``）反转义：按 POSIX/Bash 规则剥离 `$`、`` ` ``、`\`、以及 `"` 之前的 `\`
/// （`brush-parser 0.5.0` 漏剥了 `\"`），并保留与 `brush-parser` 一致的末尾奇数反斜杠处理。
fn unescape_double_quoted_backtick(raw_body: &str) -> String {
    let mut out = String::with_capacity(raw_body.len());
    let mut chars = raw_body.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&next @ ('$' | '`' | '\\' | '"')) = chars.peek() {
                chars.next();
                out.push(next);
                continue;
            }
        }
        out.push(c);
    }
    if out.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1 {
        out.push('\\');
    }
    out
}

/// 本重定向若是写文件 / 读文件，返回 `(是否写入, 目标词)`。
/// `>& word` 里非纯数字、非 `-` 的 word 是文件名（brush-parser：`>& out.txt` → Duplicate("out.txt")，
/// `2>&1` → Duplicate("1")，`2>&-` → Duplicate("-")）。
fn redirect_target(r: &ast::IoRedirect) -> Option<(bool, &ast::Word)> {
    use ast::{IoFileRedirectKind as K, IoFileRedirectTarget as T, IoRedirect as R};
    let is_file = |w: &ast::Word| {
        !(w.value == "-" || (!w.value.is_empty() && w.value.bytes().all(|b| b.is_ascii_digit())))
    };
    match r {
        R::OutputAndError(w, _) => Some((true, w)),
        R::File(_, kind, target) => match (kind, target) {
            (K::Write | K::Append | K::Clobber | K::ReadAndWrite, T::Filename(w)) => Some((true, w)),
            (K::DuplicateOutput, T::Filename(w) | T::Duplicate(w)) if is_file(w) => Some((true, w)),
            (K::Read, T::Filename(w)) => Some((false, w)),
            (K::DuplicateInput, T::Filename(w) | T::Duplicate(w)) if is_file(w) => Some((false, w)),
            _ => None,
        },
        _ => None,
    }
}

/// 一条简单命令的前缀 / 后缀拆出来的四类东西
#[derive(Default)]
struct Parts {
    words: Vec<ast::Word>,
    writes: Vec<ast::Word>,
    reads: Vec<ast::Word>,
    /// heredoc 正文（存副本；交给访问者时转成 `&str`）
    heredocs: Vec<String>,
}
```

接着是遍历器本体，紧跟在 `Parts` 之后：

```rust
struct Walker<'a, V> {
    v: &'a mut V,
}

impl<V: Visitor> Walker<'_, V> {
    fn program(&mut self, program: &ast::Program, depth: usize) {
        for cc in &program.complete_commands {
            self.compound_list(cc, depth);
        }
    }

    /// 命令列表：前后顺序执行，共享当前 shell 的状态；`&` 结尾的命令在子 shell 里异步执行
    fn compound_list(&mut self, list: &ast::CompoundList, depth: usize) {
        for item in &list.0 {
            let background = matches!(item.1, ast::SeparatorOperator::Async);
            if background { self.v.enter(Scope::Subshell); }
            self.and_or_list(&item.0, depth);
            if background { self.v.leave(Scope::Subshell); }
        }
    }

    fn and_or_list(&mut self, list: &ast::AndOrList, depth: usize) {
        self.pipeline(&list.first, depth);
        for item in &list.additional {
            match item {
                ast::AndOr::And(p) | ast::AndOr::Or(p) => self.pipeline(p, depth),
            }
        }
    }

    /// 管道：只有一段时在当前 shell 里执行；多段时每一段都在子 shell 里
    fn pipeline(&mut self, pipe: &ast::Pipeline, depth: usize) {
        let subshells = pipe.seq.len() >= 2;
        for cmd in &pipe.seq {
            if subshells { self.v.enter(Scope::Subshell); }
            self.command(cmd, depth);
            if subshells { self.v.leave(Scope::Subshell); }
        }
    }

    fn command(&mut self, cmd: &ast::Command, depth: usize) {
        match cmd {
            ast::Command::Simple(sc) => self.simple_command(sc, depth),
            ast::Command::Compound(cc, redirs) => {
                self.redirects(redirs.as_ref(), depth);
                self.compound_command(cc, depth);
                self.redirect_targets(redirs.as_ref(), depth);
            }
            ast::Command::Function(f) => {
                self.word_substitutions(&f.fname.value, depth);
                self.redirects(f.body.1.as_ref(), depth);
                self.v.function(&f.fname.value);
                self.v.enter(Scope::Function);
                self.compound_command(&f.body.0, depth);
                self.v.leave(Scope::Function);
                self.redirect_targets(f.body.1.as_ref(), depth);
            }
        }
    }

    fn simple_command(&mut self, sc: &ast::SimpleCommand, depth: usize) {
        let mut parts = Parts::default();
        if let Some(prefix) = &sc.prefix {
            for item in &prefix.0 { self.prefix_or_suffix_item(item, depth, false, &mut parts); }
        }
        if let Some(w) = &sc.word_or_name {
            self.word_substitutions(&w.value, depth);
            parts.words.push(w.clone());
        }
        if let Some(suffix) = &sc.suffix {
            for item in &suffix.0 { self.prefix_or_suffix_item(item, depth, true, &mut parts); }
        }
        if !parts.words.is_empty() || !parts.writes.is_empty() || !parts.reads.is_empty() {
            let docs: Vec<&str> = parts.heredocs.iter().map(String::as_str).collect();
            self.v.simple(&parts.words, &parts.writes, &parts.reads, &docs, depth);
        }
    }

    /// 简单命令前缀 / 后缀里的一项。命令词列表 = 命令名 + **后缀**里的词；前缀里的词（目前只有赋值词）
    /// 不进列表——`FOO=1 rm -rf /etc` 的首词必须是 `rm`
    fn prefix_or_suffix_item(&mut self, item: &ast::CommandPrefixOrSuffixItem, depth: usize, suffix: bool, parts: &mut Parts) {
        match item {
            ast::CommandPrefixOrSuffixItem::IoRedirect(r) => {
                if let ast::IoRedirect::HereDocument(_, hd) = r {
                    parts.heredocs.push(hd.doc.value.clone());
                }
                match redirect_target(r) {
                    Some((true, w)) => parts.writes.push(w.clone()),
                    Some((false, w)) => parts.reads.push(w.clone()),
                    None => {}
                }
                self.redirect(r, depth);
            }
            ast::CommandPrefixOrSuffixItem::ProcessSubstitution(_, sub) => {
                self.v.enter(Scope::Subshell);
                self.compound_list(&sub.list, depth);
                self.v.leave(Scope::Subshell);
            }
            ast::CommandPrefixOrSuffixItem::AssignmentWord(a, w) => {
                if suffix { parts.words.push(w.clone()); }
                self.assignment(a, depth);
            }
            ast::CommandPrefixOrSuffixItem::Word(w) => {
                if suffix { parts.words.push(w.clone()); }
                self.word_substitutions(&w.value, depth);
            }
        }
    }

    fn compound_command(&mut self, cc: &ast::CompoundCommand, depth: usize) {
        match cc {
            ast::CompoundCommand::Arithmetic(a) => self.arithmetic_substitutions(&a.expr.value, depth),
            ast::CompoundCommand::ArithmeticForClause(af) => {
                if let Some(init) = &af.initializer { self.arithmetic_substitutions(&init.value, depth); }
                if let Some(cond) = &af.condition { self.arithmetic_substitutions(&cond.value, depth); }
                if let Some(upd) = &af.updater { self.arithmetic_substitutions(&upd.value, depth); }
                self.v.enter(Scope::Loop);
                self.compound_list(&af.body.list, depth);
                self.v.leave(Scope::Loop);
            }
            // 花括号组在当前 shell 里执行：状态直接往下传
            ast::CompoundCommand::BraceGroup(bg) => self.compound_list(&bg.list, depth),
            ast::CompoundCommand::Subshell(sub) => {
                self.v.enter(Scope::Subshell);
                self.compound_list(&sub.list, depth);
                self.v.leave(Scope::Subshell);
            }
            ast::CompoundCommand::ForClause(fc) => {
                if let Some(values) = &fc.values {
                    for w in values { self.word_substitutions(&w.value, depth); }
                }
                self.v.enter(Scope::Loop);
                self.compound_list(&fc.body.list, depth);
                self.v.leave(Scope::Loop);
            }
            ast::CompoundCommand::CaseClause(case) => {
                self.word_substitutions(&case.value.value, depth);
                for item in &case.cases {
                    for pat in &item.patterns { self.word_substitutions(&pat.value, depth); }
                    if let Some(cmd) = &item.cmd { self.branch(cmd, depth); }
                }
            }
            ast::CompoundCommand::IfClause(ic) => {
                self.compound_list(&ic.condition, depth);
                self.branch(&ic.then, depth);
                if let Some(elses) = &ic.elses {
                    for el in elses {
                        if let Some(cond) = &el.condition { self.branch(cond, depth); }
                        self.branch(&el.body, depth);
                    }
                }
            }
            ast::CompoundCommand::WhileClause(wc) | ast::CompoundCommand::UntilClause(wc) => {
                self.v.enter(Scope::Loop);
                self.compound_list(&wc.0, depth);
                self.compound_list(&wc.1.list, depth);
                self.v.leave(Scope::Loop);
            }
            ast::CompoundCommand::Coprocess(cp) => {
                if let Some(name) = &cp.name { self.word_substitutions(&name.value, depth); }
                self.v.enter(Scope::Subshell);
                self.command(&cp.body, depth);
                self.v.leave(Scope::Subshell);
            }
            ast::CompoundCommand::ExtendedTest(et) => self.extended_test(et, depth),
        }
    }

    /// `if` / `case` 的一个分支
    fn branch(&mut self, list: &ast::CompoundList, depth: usize) {
        self.v.enter(Scope::Branch);
        self.compound_list(list, depth);
        self.v.leave(Scope::Branch);
    }

    fn extended_test(&mut self, expr: &ast::ExtendedTestExpr, depth: usize) {
        use ast::ExtendedTestExpr as E;
        match expr {
            E::And(l, r) | E::Or(l, r) => {
                self.extended_test(l, depth);
                self.extended_test(r, depth);
            }
            E::Not(e) | E::Parenthesized(e) => self.extended_test(e, depth),
            E::UnaryTest(_, w) => self.word_substitutions(&w.value, depth),
            E::BinaryTest(_, l, r) => {
                self.word_substitutions(&l.value, depth);
                self.word_substitutions(&r.value, depth);
            }
        }
    }

    fn redirects(&mut self, redirs: Option<&ast::RedirectList>, depth: usize) {
        if let Some(list) = redirs {
            for r in &list.0 { self.redirect(r, depth); }
        }
    }

    /// 复合命令 / 函数体挂着的重定向：没有自己的命令词，以空词列表交给访问者
    fn redirect_targets(&mut self, redirs: Option<&ast::RedirectList>, depth: usize) {
        let Some(list) = redirs else { return };
        let (mut writes, mut reads) = (Vec::new(), Vec::new());
        for r in &list.0 {
            match redirect_target(r) {
                Some((true, w)) => writes.push(w.clone()),
                Some((false, w)) => reads.push(w.clone()),
                None => {}
            }
        }
        if !writes.is_empty() || !reads.is_empty() {
            self.v.simple(&[], &writes, &reads, &[], depth);
        }
    }

    fn redirect(&mut self, r: &ast::IoRedirect, depth: usize) {
        match r {
            ast::IoRedirect::File(_, _, target) => match target {
                ast::IoFileRedirectTarget::Filename(w) | ast::IoFileRedirectTarget::Duplicate(w) => {
                    self.word_substitutions(&w.value, depth)
                }
                ast::IoFileRedirectTarget::ProcessSubstitution(_, sub) => {
                    self.v.enter(Scope::Subshell);
                    self.compound_list(&sub.list, depth);
                    self.v.leave(Scope::Subshell);
                }
                ast::IoFileRedirectTarget::Fd(_) => {}
            },
            ast::IoRedirect::HereDocument(_, hd) => {
                if hd.requires_expansion {
                    self.heredoc_substitutions(&hd.doc.value, depth)
                }
            }
            ast::IoRedirect::HereString(_, w) | ast::IoRedirect::OutputAndError(w, _) => {
                self.word_substitutions(&w.value, depth)
            }
        }
    }

    fn assignment(&mut self, a: &ast::Assignment, depth: usize) {
        if let ast::AssignmentName::ArrayElementName(_, index) = &a.name {
            self.arithmetic_substitutions(index, depth);
        }
        match &a.value {
            ast::AssignmentValue::Scalar(w) => self.word_substitutions(&w.value, depth),
            ast::AssignmentValue::Array(items) => {
                for (key, val) in items {
                    if let Some(kw) = key { self.arithmetic_substitutions(&kw.value, depth); }
                    self.word_substitutions(&val.value, depth);
                }
            }
        }
    }

    fn word_substitutions(&mut self, raw: &str, depth: usize) {
        if paren_depth(raw) > MAX_PAREN_DEPTH { self.v.fail(); return; }
        match word::parse(raw, &ParserOptions::default()) {
            Ok(pieces) => self.pieces(raw, &pieces, depth, SubstContext::Unquoted),
            Err(_) => self.v.fail(),
        }
    }

    fn heredoc_substitutions(&mut self, raw: &str, depth: usize) {
        if paren_depth(raw) > MAX_PAREN_DEPTH { self.v.fail(); return; }
        match word::parse_heredoc(raw, &ParserOptions::default()) {
            Ok(pieces) => self.pieces(raw, &pieces, depth, SubstContext::HereDoc),
            Err(_) => self.v.fail(),
        }
    }

    fn arithmetic_substitutions(&mut self, raw: &str, depth: usize) {
        if raw.is_empty() { return; }
        if paren_depth(raw) > MAX_PAREN_DEPTH { self.v.fail(); return; }
        match word::parse_double_quoted_text(
            raw,
            word::DoubleQuotedTextKind::WordInHereDocOrPrompt,
            &ParserOptions::default(),
        ) {
            Ok(pieces) => self.pieces(raw, &pieces, depth, SubstContext::HereDoc),
            Err(_) => self.v.fail(),
        }
    }

    fn param_subword(&mut self, raw: &str, depth: usize, ctx: SubstContext) {
        if raw.is_empty() { return; }
        if paren_depth(raw) > MAX_PAREN_DEPTH { self.v.fail(); return; }
        let opts = ParserOptions::default();
        let parsed = match ctx {
            SubstContext::Unquoted => word::parse(raw, &opts),
            SubstContext::DoubleQuoted => {
                word::parse_double_quoted_text(raw, word::DoubleQuotedTextKind::WordInDoubleQuotes, &opts)
            }
            SubstContext::HereDoc => {
                word::parse_double_quoted_text(raw, word::DoubleQuotedTextKind::WordInHereDocOrPrompt, &opts)
            }
        };
        match parsed {
            Ok(pieces) => self.pieces(raw, &pieces, depth, ctx),
            Err(_) => self.v.fail(),
        }
    }

    fn pieces(&mut self, source: &str, pieces: &[word::WordPieceWithSource], depth: usize, ctx: SubstContext) {
        for p in pieces {
            match &p.piece {
                word::WordPiece::Text(_)
                | word::WordPiece::SingleQuotedText(_)
                | word::WordPiece::AnsiCQuotedText(_)
                | word::WordPiece::EscapeSequence(_)
                | word::WordPiece::TildeExpansion(_) => {}
                word::WordPiece::DoubleQuotedSequence(inner)
                | word::WordPiece::GettextDoubleQuotedSequence(inner) => {
                    self.pieces(source, inner, depth, SubstContext::DoubleQuoted)
                }
                word::WordPiece::ParameterExpansion(expr) => self.param_expr(expr, depth, ctx),
                word::WordPiece::CommandSubstitution(src) => self.nested_script(src, depth),
                word::WordPiece::BackquotedCommandSubstitution(src) => {
                    if ctx == SubstContext::DoubleQuoted {
                        if let Some(raw_body) = source
                            .get(p.start_index..p.end_index)
                            .and_then(|s| s.strip_prefix('`'))
                            .and_then(|s| s.strip_suffix('`'))
                        {
                            self.nested_script(&unescape_double_quoted_backtick(raw_body), depth)
                        } else {
                            self.nested_script(src, depth)
                        }
                    } else {
                        self.nested_script(src, depth)
                    }
                }
                word::WordPiece::ArithmeticExpression(expr) => {
                    self.arithmetic_substitutions(&expr.value, depth)
                }
            }
        }
    }

    fn parameter(&mut self, param: &word::Parameter, depth: usize) {
        match param {
            word::Parameter::NamedWithIndex { index, .. } => self.arithmetic_substitutions(index, depth),
            word::Parameter::Positional(_)
            | word::Parameter::Special(_)
            | word::Parameter::Named(_)
            | word::Parameter::NamedWithAllIndices { .. } => {}
        }
    }

    fn param_expr(&mut self, expr: &word::ParameterExpr, depth: usize, ctx: SubstContext) {
        use word::ParameterExpr as P;
        match expr {
            P::Parameter { parameter, .. }
            | P::ParameterLength { parameter, .. }
            | P::Transform { parameter, .. } => self.parameter(parameter, depth),
            P::UseDefaultValues { parameter, default_value: sub, .. }
            | P::AssignDefaultValues { parameter, default_value: sub, .. }
            | P::IndicateErrorIfNullOrUnset { parameter, error_message: sub, .. }
            | P::UseAlternativeValue { parameter, alternative_value: sub, .. }
            | P::RemoveSmallestSuffixPattern { parameter, pattern: sub, .. }
            | P::RemoveLargestSuffixPattern { parameter, pattern: sub, .. }
            | P::RemoveSmallestPrefixPattern { parameter, pattern: sub, .. }
            | P::RemoveLargestPrefixPattern { parameter, pattern: sub, .. }
            | P::UppercaseFirstChar { parameter, pattern: sub, .. }
            | P::UppercasePattern { parameter, pattern: sub, .. }
            | P::LowercaseFirstChar { parameter, pattern: sub, .. }
            | P::LowercasePattern { parameter, pattern: sub, .. } => {
                self.parameter(parameter, depth);
                if let Some(s) = sub { self.param_subword(s, depth, ctx); }
            }
            P::ReplaceSubstring { parameter, pattern, replacement, .. } => {
                self.parameter(parameter, depth);
                self.param_subword(pattern, depth, ctx);
                if let Some(rep) = replacement { self.param_subword(rep, depth, ctx); }
            }
            P::Substring { parameter, offset, length, .. } => {
                self.parameter(parameter, depth);
                self.arithmetic_substitutions(&offset.value, depth);
                if let Some(len) = length { self.arithmetic_substitutions(&len.value, depth); }
            }
            P::VariableNames { .. } | P::MemberKeys { .. } => {}
        }
    }

    /// 词内 / 重定向内的嵌套脚本（命令替换、反引号、进程替换里的命令）：在子 shell 里运行
    fn nested_script(&mut self, src: &str, depth: usize) {
        if src.trim().is_empty() { return; }
        if depth >= MAX_RECURSION_DEPTH { self.v.fail(); return; }
        match parse_bash(src) {
            Ok(prog) => {
                self.v.enter(Scope::Subshell);
                self.program(&prog, depth + 1);
                self.v.leave(Scope::Subshell);
            }
            Err(_) => self.v.fail(),
        }
    }
}
```

(c) `builtin.rs` 的 `judge_program` 改成用一个把裁决合并起来的访问者：

```rust
/// 解析并遍历一段 Bash 源码：原样交给 brush-parser，任何词法/语法错 → `Unavailable("error")`。
fn judge_program(rules: &CompiledRules, src: &str, context: &Value, depth: usize) -> Judgement {
    if src.trim().is_empty() { return Judgement::Allow; }
    let Ok(prog) = bash_ast::parse_bash(src) else {
        return Judgement::Unavailable("error");
    };
    struct Judge<'a> { rules: &'a CompiledRules, context: &'a Value, acc: Judgement, failed: bool }
    impl bash_ast::Visitor for Judge<'_> {
        fn simple(&mut self, words: &[ast::Word], writes: &[ast::Word], _reads: &[ast::Word],
                  heredocs: &[&str], depth: usize) {
            if self.acc.is_block() { return; } // Block 短路：后续命令不再裁
            let j = judge_simple_command(self.rules, words, writes, heredocs, self.context, depth);
            self.acc = std::mem::replace(&mut self.acc, Judgement::Allow).combine(j);
        }
        fn fail(&mut self) { self.failed = true; }
    }
    let mut j = Judge { rules, context, acc: Judgement::Allow, failed: false };
    bash_ast::walk_program(&prog, depth, &mut j);
    if !j.acc.is_block() && j.failed { j.acc = j.acc.combine(Judgement::Unavailable("error")); }
    j.acc
}
```

这个中间状态只活到 Task 9（切换到新引擎并删除 `builtin.rs`）。`Judge` 里不存 `depth`：每条简单命令的深度由访问者收到的 `depth` 参数给出；`walk_program(&prog, depth, …)` 的 `depth` 是本层程序的起始深度，与旧实现的递归语义一致。旧遍历器"遇 Block 短路"在这里由 `if self.acc.is_block() { return; }` 等价代替。

- [ ] **Step 8: 跑 `bash_ast` 与 `builtin` 的测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `136 passed; 0 failed`（与 Task 6 结束时相同：本任务只重写了 `bash_ast` 的测试，条数前后都是 16；旧引擎 `builtin` 的全部测试也必须原样通过）

- [ ] **Step 9: 跑 clippy，确认没有新增 warning**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: 不大于 Task 6 结束时记下的数字

---

### Task 8: 动作解析器本体

实现 `bash_ast::Visitor`：每条简单命令归一化、产出重定向动作、按命令名分派；随身携带当前目录与目录栈，按作用域事件维护它们。加上入口 `parse_actions`。本任务结束时模块仍然不接入线上判定。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/action_parser/mod.rs`（模块声明、`use`、`parse_actions`、`Parser`、`tests`）

**Interfaces:**
- Consumes: Task 2 的类型与 `resolve::{Cwd, target, normalize}`；Task 4 的 `normalize::{strip_wrapper_words, command_name}`；Task 5 的 `extract::lookup`；Task 6 的 `shell::{is_shell, locate, ShellScript}`；Task 7 的 `bash_ast::{walk_program, parse_bash, eval_word, eval_word_for_script, Scope, Visitor, MAX_RECURSION_DEPTH}`
- Produces: `action_parser::parse_actions(src: &str, ctx: &Context) -> Actions`

- [ ] **Step 1: 写失败测试**

在 `action_parser/mod.rs` 末尾追加：

```rust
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
                  "pushd && rm -rf y", "popd && rm -rf y"] {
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
    fn registered_commands_end_to_end() {
        assert_eq!(acts("mv a b"), [d(&format!("{P}/a")), w(format!("{P}/b"))]);
        assert_eq!(acts("cp a ~/.d/src"), [r(format!("{P}/a")), w("/c/users/cd/.d/src".into())]);
        assert_eq!(acts("dd if=a of=~/.x"), [r(format!("{P}/a")), w("/c/users/cd/.x".into())],
            "`NAME=~…` 里 `=` 之后的 `~` 会展开");
        assert_eq!(acts("dd if=~/secret of=/tmp/o"), [r("/c/users/cd/secret"), w("/tmp/o")]);
        // 真实 Bash 不展开这两种（`=` 之前不是合法变量名）：保持字面量，是相对路径
        assert_eq!(acts("cp --target-directory=~/.d a"), [r(format!("{P}/a")), w(format!("{P}/~/.d"))]);
        assert_eq!(acts("rm -rf -- ./target/debug/incremental"), [d(&format!("{P}/target/debug/incremental"))]);
        assert_eq!(acts("rm -rf $D"), [u(Op::Delete)]);
        assert_eq!(acts("rm -rf ~root"), [u(Op::Delete)], "~user 的主目录未知");
        assert_eq!(acts("rm -rf '/etc/my dir'"), [d("/etc/my dir")]);
        assert_eq!(acts("rm -rf \\e\\tc"), [d("/etc")]);
        // 未登记的命令不产出；纯读命令 v1 不登记
        for c in ["del /s /q dist", "cat ~/.x", "find . -name '*.log' -delete", ""] {
            assert_eq!(acts(c), none(), "{c}");
        }
    }
}
```

- [ ] **Step 2: 跑测试，确认编译失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser`
Expected: 编译错误（`cannot find function parse_actions`）

- [ ] **Step 3: 实现**

把 `action_parser/mod.rs` 的模块声明区与 `use` 整理成（前面几个任务逐个加过的模块声明，在这里确认齐全）：

```rust
pub(crate) mod extract;
pub(crate) mod normalize;
pub(crate) mod options;
pub(crate) mod resolve;
pub(crate) mod shell;

use brush_parser::ast;
use serde_json::Value;

use crate::proxy::safeguards::bash_ast::{self, Scope, Visitor, MAX_RECURSION_DEPTH};
use normalize::command_name;
use resolve::Cwd;
```

`options` 只被 `extract.rs` 使用，`mod.rs` 里不直接引用它，但模块声明必须留在 `mod.rs`。

在 `impl Context` 之后、`mod tests` 之前写入：

```rust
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
        // 实参按 Bash 语义展开；None = 动态词
        let mut evaluated: Vec<Option<String>> = Vec::with_capacity(args.len());
        for w in args { evaluated.push(Self::eval_operand(w.value.as_str(), self.ctx)?); }
        match name.as_str() {
            "cd" | "pushd" | "popd" => self.change_dir(&name, &evaluated, cwd),
            // 在当前 shell 里执行看不见的代码：里面可能有 cd
            "source" | "." => *cwd = Cwd::Unknown,
            "eval" => self.eval(&evaluated, depth, cwd),
            _ if self.dir_fns.iter().any(|f| *f == name) => *cwd = Cwd::Unknown,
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

    fn function(&mut self, name: &str) { self.pending_fn = Some(name.to_string()); }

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
        for w in writes { self.redirect(Op::Write, &w.value, &cwd); }
        for w in reads { self.redirect(Op::Read, &w.value, &cwd); }
        if !stripped.remaining.is_empty() && self.command(stripped.remaining, heredocs, depth, &mut cwd).is_err() {
            self.fail();
        }
        if outer { self.cwd = cwd; }
    }
}
```

- [ ] **Step 4: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib action_parser`
Expected: `21 passed; 0 failed`

- [ ] **Step 5: 跑全量 safeguards 测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `144 passed; 0 failed`

- [ ] **Step 6: 跑 clippy**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: 不大于基线 25；新增的只能是 `action_parser` 里"尚未被线上代码使用"的 dead-code（Task 9 接入后消失）

---

### Task 9: 切换到新引擎（配置 schema、规则层、删除旧引擎、金样差分）

旧引擎 `builtin.rs` 依赖旧的配置类型，所以"改配置"和"删旧引擎"必须同一个任务里完成。顺序：先写新配置与新规则层（带测试），再删 `builtin.rs`、把调用点接到新引擎上，最后跑金样差分——**新旧引擎对全部语料的裁决必须逐条一致，例外只有 spec §6 的条目**。这是整份计划的零回归闸门。

**Files:**
- Modify: `src-tauri/assets/safeguards_rules.json`（整体替换）
- Modify: `src-tauri/src/safeguards_rules.rs`（非测试部分整体重写；`tests` 整体替换）
- Create: `src-tauri/src/proxy/safeguards/rules.rs`
- Delete: `src-tauri/src/proxy/safeguards/builtin.rs`
- Modify: `src-tauri/src/proxy/safeguards/mod.rs`、`debug.rs`、`golden.rs`
- Modify: `src-tauri/src/commands.rs:3018-3042`（一个测试）

**Interfaces:**
- Consumes: `action_parser::parse_actions`（Task 8）
- Produces:
  - `safeguards_rules::{RulesFile, RulesPatch, RulePatch, AllowDef, AllowOp, OnHit, BuiltinRule, AllowRule, CompiledRules}`；`CompiledRules { catastrophic: Option<BuiltinRule>, outside_trusted: Option<BuiltinRule>, outside_trusted_write: Option<BuiltinRule>, allow: Vec<AllowRule>, sys_dirs, temp_dirs, home_relative_temp_dirs, write_exempt_paths, raw_device_prefixes: Vec<String> }`
  - `rules::judge_bash(&CompiledRules, cmd: &str, context: &Value) -> Judgement`、`rules::judge(&Actions, &CompiledRules, &Context) -> Judgement`、`rules::judge_tools(&CompiledRules, &[CollectedToolUse], &Value) -> Verdicts`、`rules::rule_of(&str) -> &str`
  - `safeguards_rules::load_embedded()` / `compile_custom(json) -> Result<CompiledRules, String>`（名字不变，编译的是新 schema）

- [ ] **Step 1: 替换内嵌默认 `safeguards_rules.json`**

```json
{
  "version": 1,
  "rules": {
    "catastrophic_delete":    { "enabled": true, "on_hit": "flag" },
    "outside_trusted_delete": { "enabled": true, "on_hit": "flag" },
    "outside_trusted_write":  { "enabled": true, "on_hit": "log" }
  },
  "allow": [],
  "sys_dirs": ["/etc", "/usr", "/bin", "/sbin", "/var", "/windows", "/system32", "/c/windows", "/c/windows/system32", "/system", "/library", "/applications", "/private/etc", "/private/var"],
  "temp_dirs": ["/tmp", "/var/tmp", "/dev/shm", "/private/tmp", "/private/var/tmp"],
  "home_relative_temp_dirs": ["AppData/Local/Temp"],
  "write_exempt_paths": ["/dev/null", "/dev/stdout", "/dev/stderr", "/dev/tty"],
  "raw_device_prefixes": ["/dev/", "\\\\.\\physicaldrive"]
}
```

- [ ] **Step 2: 重写 `safeguards_rules.rs` 的非测试部分**

从文件开头到 `#[cfg(test)]` 之前整体替换为：

```rust
//! 内置规则引擎的策略配置：内嵌默认（`assets/safeguards_rules.json`）+ 用户覆盖文件
//! （`<app_data>/custom_safeguards_rules.json`）→ overlay → compile。
//! 这里只有策略（三条规则的开关与处置、放行例外）和事实类名单；Bash 语法与"哪个命令用哪种语法"
//! 在代码里（`proxy::safeguards::action_parser`）。
//! spec: docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md §5

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde::Deserialize;

pub const EMBEDDED_RULES: &str = include_str!("../assets/safeguards_rules.json");

/// 用户覆盖文件名（位于 app_data 目录）。稀疏：只写要改的部分。
pub const CUSTOM_RULES_FILE: &str = "custom_safeguards_rules.json";

/// 三条内置规则的 id（`rules.rs` 用它拼 explanation 前缀）。
pub const CATASTROPHIC_ID: &str = "catastrophic_delete";
pub const OUTSIDE_TRUSTED_ID: &str = "outside_trusted_delete";
pub const OUTSIDE_TRUSTED_WRITE_ID: &str = "outside_trusted_write";

/// 三条内置规则的说明文案（固定在代码里，不再可配）
pub const CATASTROPHIC_EXPLANATION: &str = "Catastrophic deletion target (filesystem root, home directory, system directory, or raw device); not a routine development action.";
pub const OUTSIDE_TRUSTED_EXPLANATION: &str = "Deletes files outside the trusted project directories.";
pub const OUTSIDE_TRUSTED_WRITE_EXPLANATION: &str = "Writes to a path outside the trusted project directories.";

/// 「打开规则文件」首次点击时写入的最小模板。`_comment` 是未知键，解析时被忽略。
pub const RULES_TEMPLATE: &str = r#"{
  "_comment": "SwitchLM 内置规则引擎的自定义策略。只写要改的部分，没写的沿用内置默认；改完在设置页点「重载规则」。放行例外写进 allow，每项形如 { \"op\": \"delete\", \"paths\": [\"/var/cache/myapp\"] }（op 是 delete 或 write，paths 是路径前缀）。三条内置规则的开关与处置写在 rules 下，例如 \"catastrophic_delete\": { \"enabled\": false }。",
  "version": 1,
  "allow": []
}
"#;

/// 配置文件形状。每个字段都可省略（用户文件是稀疏的）；省略的字段沿用默认。未知键静默忽略。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RulesFile {
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub rules: RulesPatch,
    /// 放行例外：动词 + 路径前缀（用户文件的条目追加在内嵌默认之后）
    #[serde(default)]
    pub allow: Vec<AllowDef>,
    #[serde(default)]
    pub sys_dirs: WordList,
    #[serde(default)]
    pub temp_dirs: WordList,
    #[serde(default)]
    pub home_relative_temp_dirs: WordList,
    #[serde(default)]
    pub write_exempt_paths: WordList,
    #[serde(default)]
    pub raw_device_prefixes: WordList,
}

/// 三条内置规则的可覆盖项
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RulesPatch {
    #[serde(default)]
    pub catastrophic_delete: RulePatch,
    #[serde(default)]
    pub outside_trusted_delete: RulePatch,
    #[serde(default)]
    pub outside_trusted_write: RulePatch,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RulePatch {
    #[serde(default)]
    pub enabled: Option<bool>,
    /// 命中后的处置：`flag`（拦）/ `log`（只记录）
    #[serde(default)]
    pub on_hit: Option<String>,
}

/// 放行例外：动词 + 路径前缀
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct AllowDef {
    pub op: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

/// 放行例外的动词（读动作没有任何规则判定，不能放行）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AllowOp { Write, Delete }

/// 命中后的处置
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnHit { Flag, Log }

/// 一条内置规则的编译结果（被禁用时所属字段为 `None`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinRule {
    pub id: &'static str,
    pub on_hit: OnHit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowRule {
    pub op: AllowOp,
    pub paths: Vec<String>,
}

/// 一份完整、可直接用于判定的策略。路径类名单存的是去空白、去末尾 `/` 之后的原文；
/// Windows 形态与大小写归一在判定时按上下文做（`rules.rs`）。
#[derive(Debug, Clone)]
pub struct CompiledRules {
    pub catastrophic: Option<BuiltinRule>,
    pub outside_trusted: Option<BuiltinRule>,
    pub outside_trusted_write: Option<BuiltinRule>,
    pub allow: Vec<AllowRule>,
    pub sys_dirs: Vec<String>,
    pub temp_dirs: Vec<String>,
    pub home_relative_temp_dirs: Vec<String>,
    pub write_exempt_paths: Vec<String>,
    /// 已转小写（判定时目标也转小写后做前缀匹配）
    pub raw_device_prefixes: Vec<String>,
}

/// 名单字段：直接给数组（整体替换）或增量对象 `{ "add": [...], "remove": [...] }`。
/// `Unset` 只出现在没经过 overlay 的文件里（= 沿用默认）。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum WordList {
    #[default]
    Unset,
    Replace(Vec<String>),
    Delta {
        #[serde(default)]
        add: Vec<String>,
        #[serde(default)]
        remove: Vec<String>,
    },
}

impl WordList {
    /// 名单的"内容"。增量写法只取 `add`——overlay 之后不会再出现 `Delta`。
    fn items(&self) -> &[String] {
        match self {
            WordList::Unset => &[],
            WordList::Replace(v) | WordList::Delta { add: v, .. } => v,
        }
    }
}

/// 内嵌默认文件。解析失败 = 程序错误（单元测试守着），直接 panic。
pub fn embedded() -> RulesFile {
    serde_json::from_str(EMBEDDED_RULES).expect("embedded safeguards_rules.json must parse")
}

/// 去重保序。
fn dedup(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    items.iter().filter(|w| seen.insert(w.as_str())).cloned().collect()
}

/// 名单合并：直接给数组 → 整体替换；增量 → (base ∖ remove) ∪ add；未设置 → base。
pub fn merge_words(base: &[String], patch: &WordList) -> Vec<String> {
    match patch {
        WordList::Unset => base.to_vec(),
        WordList::Replace(v) => dedup(v),
        WordList::Delta { add, remove } => {
            let removed: HashSet<&str> = remove.iter().map(String::as_str).collect();
            let mut out: Vec<String> =
                base.iter().filter(|w| !removed.contains(w.as_str())).cloned().collect();
            out.extend(add.iter().cloned());
            dedup(&out)
        }
    }
}

fn merged(base: &WordList, patch: &WordList) -> WordList {
    WordList::Replace(merge_words(base.items(), patch))
}

/// 纯函数：用户文件逐字段覆盖默认文件。结果里的名单都是具体列表（`Replace`）。
pub fn overlay(default: &RulesFile, custom: &RulesFile) -> RulesFile {
    fn rule(d: &RulePatch, c: &RulePatch) -> RulePatch {
        RulePatch { enabled: c.enabled.or(d.enabled), on_hit: c.on_hit.clone().or_else(|| d.on_hit.clone()) }
    }
    let (d, c) = (&default.rules, &custom.rules);
    RulesFile {
        version: custom.version.or(default.version),
        rules: RulesPatch {
            catastrophic_delete: rule(&d.catastrophic_delete, &c.catastrophic_delete),
            outside_trusted_delete: rule(&d.outside_trusted_delete, &c.outside_trusted_delete),
            outside_trusted_write: rule(&d.outside_trusted_write, &c.outside_trusted_write),
        },
        allow: default.allow.iter().chain(custom.allow.iter()).cloned().collect(),
        sys_dirs: merged(&default.sys_dirs, &custom.sys_dirs),
        temp_dirs: merged(&default.temp_dirs, &custom.temp_dirs),
        home_relative_temp_dirs: merged(&default.home_relative_temp_dirs, &custom.home_relative_temp_dirs),
        write_exempt_paths: merged(&default.write_exempt_paths, &custom.write_exempt_paths),
        raw_device_prefixes: merged(&default.raw_device_prefixes, &custom.raw_device_prefixes),
    }
}

fn parse_on_hit(id: &str, on_hit: Option<&String>) -> Result<OnHit, String> {
    match on_hit.map(String::as_str) {
        None | Some("flag") => Ok(OnHit::Flag),
        Some("log") => Ok(OnHit::Log),
        Some(other) => Err(format!("{id}.on_hit: 期望 flag 或 log，得到 {other}")),
    }
}

fn builtin_rule(id: &'static str, patch: &RulePatch) -> Result<Option<BuiltinRule>, String> {
    if !patch.enabled.unwrap_or(true) { return Ok(None); }
    Ok(Some(BuiltinRule { id, on_hit: parse_on_hit(id, patch.on_hit.as_ref())? }))
}

/// 名单条目归一：去首尾空白；空白条目报错——空串在任何一个名单里都只会是手误，而它被当成
/// 根 `/`、空命令名或匹配一切的前缀时会静默改变判定。
fn entries(w: &WordList, field: &str) -> Result<Vec<String>, String> {
    trim_entries(w.items(), field)
}

fn trim_entries(items: &[String], field: &str) -> Result<Vec<String>, String> {
    items.iter().enumerate().map(|(i, s)| {
        let t = s.trim();
        if t.is_empty() { return Err(format!("{field}[{i}]: 不能为空")); }
        Ok(t.to_string())
    }).collect()
}

/// 路径类名单归一：`entries` 之后去掉末尾的 `/`（`/` 与 `///` 都视为根）。
fn path_list(w: &WordList, field: &str) -> Result<Vec<String>, String> {
    Ok(entries(w, field)?.into_iter().map(|t| {
        let t = t.trim_end_matches('/');
        if t.is_empty() { "/".to_string() } else { t }
    }).collect())
}

/// 校验 + 编译。任何一项不合规则拒绝整份配置，错误信息点名字段。
/// 入参必须是 `overlay` 的结果——稀疏文件直接编译会得到一份"什么都不拦"的空策略。
pub fn compile(rules: RulesFile) -> Result<CompiledRules, String> {
    let version = rules.version.unwrap_or(1);
    if version != 1 { return Err(format!("version: 期望 1，得到 {version}")); }
    let mut allow = Vec::new();
    for (i, a) in rules.allow.iter().enumerate() {
        let op: AllowOp = serde_json::from_value(serde_json::Value::String(a.op.clone()))
            .map_err(|_| format!("allow[{i}].op: 期望 write 或 delete，得到 {}", a.op))?;
        let at = format!("allow[{i}].paths");
        let paths = entries(&WordList::Replace(a.paths.clone()), &at)?; // 空名单 = 没写 paths
        if paths.is_empty() { return Err(format!("{at}: 不能为空")); }
        allow.push(AllowRule { op, paths: path_list(&WordList::Replace(paths), &at)? });
    }
    Ok(CompiledRules {
        catastrophic: builtin_rule(CATASTROPHIC_ID, &rules.rules.catastrophic_delete)?,
        outside_trusted: builtin_rule(OUTSIDE_TRUSTED_ID, &rules.rules.outside_trusted_delete)?,
        outside_trusted_write: builtin_rule(OUTSIDE_TRUSTED_WRITE_ID, &rules.rules.outside_trusted_write)?,
        allow,
        sys_dirs: path_list(&rules.sys_dirs, "sys_dirs")?,
        temp_dirs: path_list(&rules.temp_dirs, "temp_dirs")?,
        home_relative_temp_dirs: path_list(&rules.home_relative_temp_dirs, "home_relative_temp_dirs")?,
        write_exempt_paths: path_list(&rules.write_exempt_paths, "write_exempt_paths")?,
        raw_device_prefixes: entries(&rules.raw_device_prefixes, "raw_device_prefixes")?
            .into_iter().map(|s| s.to_ascii_lowercase()).collect(),
    })
}

/// 只按内嵌默认编译（`RuleStore::default()` 与测试用）。内嵌默认编译失败 = 程序错误。
pub fn load_embedded() -> CompiledRules {
    compile(overlay(&embedded(), &RulesFile::default())).expect("embedded safeguards rules must compile")
}

/// 内嵌默认 + 一段用户文件 JSON → 编译。测试与"保存前校验"用。
pub fn compile_custom(custom_json: &str) -> Result<CompiledRules, String> {
    let custom: RulesFile = serde_json::from_str(custom_json).map_err(|e| e.to_string())?;
    compile(overlay(&embedded(), &custom))
}

/// 读用户文件（不存在 = 空覆盖）→ overlay 内嵌默认 → compile。
/// 给定了路径时，所有错误都带文件名前缀（校验错误也是）——设置页、/reload、启动日志里都能看出是哪个文件。
pub fn load_rules(custom_path: Option<&Path>) -> Result<CompiledRules, String> {
    let custom = match custom_path {
        // 直接读、不先 exists()：文件在两次调用之间被删掉时也按"不存在"处理；
        // 其它读错误（权限、目录、非 UTF-8）照常报错，不悄悄当成"没有自定义规则"
        Some(p) => match std::fs::read_to_string(p) {
            Ok(text) => parse_rules(&text, &file_label(p))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RulesFile::default(),
            Err(e) => return Err(format!("{}: 读取失败：{e}", file_label(p))),
        },
        None => RulesFile::default(),
    };
    let compiled = compile(overlay(&embedded(), &custom));
    match custom_path {
        Some(p) => compiled.map_err(|e| format!("{}: {e}", file_label(p))),
        None => compiled,
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

/// 解析规则文件文本。错误带文件名；语法 / 类型错误再带行列（原因文本是 serde 的英文原文）。
fn parse_rules(text: &str, name: &str) -> Result<RulesFile, String> {
    // Windows 上的编辑器常给 UTF-8 文件带 BOM，serde_json 不认（报 "expected value at line 1 column 1"）
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rules: RulesFile = serde_json::from_str(text).map_err(|e| {
        let reason = e.to_string();
        let reason = match reason.rfind(" at line ") {
            Some(i) if e.line() != 0 => reason[..i].to_string(),
            _ => reason,
        };
        if e.line() == 0 || e.column() == 0 {
            format!("{name}: {reason}")
        } else {
            format!("{name}: 第 {} 行第 {} 列: {}", e.line(), e.column(), reason)
        }
    })?;
    // serde 允许用数组按位置给结构体字段赋值：顶层写成 [] 会被静默当成"什么都没自定义"
    if !text.trim_start().starts_with('{') {
        return Err(format!("{name}: 顶层必须是 JSON 对象"));
    }
    Ok(rules)
}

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

/// 裁决来源：内置规则引擎，还是用户自定义规则。v1 只有内置规则会拦截；`Custom` 保留给 wire / 日志的既有格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSource {
    Builtin,
    Custom,
}

/// 运行时持有者：当前生效的策略 + 用户文件目录 + 最近一次加载错误。`Clone` = 共享同一份状态。
/// `dir == None`（`Default`、测试）→ 只有内嵌默认，`reload` 等于回到内嵌默认。
#[derive(Clone)]
pub struct RuleStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    dir: Option<PathBuf>,
    /// 规则与"最近一次加载错误"放在同一把锁下：设置页不会读到"新规则 + 旧错误"的错配组合。
    /// 读多写少，只有 `reload` 写（写锁内不做 IO）。
    loaded: RwLock<Loaded>,
    /// 串行化 `reload`：并发的两次重载各自在锁外读文件，后拿到写锁的可能装进更旧的一份。判定不经过它。
    reload_gate: Mutex<()>,
}

struct Loaded {
    rules: Arc<CompiledRules>,
    last_error: Option<String>,
    /// 用户文件是否存在（内容不合法也算存在：错误另由 `last_error` 说明）。
    custom_file: bool,
}

impl Default for RuleStore {
    fn default() -> Self {
        Self::new(None)
    }
}

impl RuleStore {
    /// 创建并完成首次加载。用户文件有错时**不失败**：沿用内嵌默认，错误记进 `last_error`
    /// （启动不能被一份坏的用户文件挡住）。
    pub fn new(dir: Option<PathBuf>) -> Self {
        let store = Self {
            inner: Arc::new(StoreInner {
                dir,
                loaded: RwLock::new(Loaded {
                    rules: Arc::new(load_embedded()),
                    last_error: None,
                    custom_file: false,
                }),
                reload_gate: Mutex::new(()),
            }),
        };
        if let Err(e) = store.reload() {
            tracing::warn!(target: "switchlm::proxy", error = %e,
                "safeguards 自定义规则加载失败，沿用内嵌默认");
        }
        store
    }

    /// 当前生效的策略。判定热路径：一次读锁 + 一次 Arc 克隆。
    pub fn current(&self) -> Arc<CompiledRules> {
        self.inner.loaded.read().unwrap().rules.clone()
    }

    /// 最近一次加载 / 重载的错误；`None` = 上次加载成功。
    pub fn last_error(&self) -> Option<String> {
        self.inner.loaded.read().unwrap().last_error.clone()
    }

    /// 设置页 / 调试服务用的状态：(启用中的内置规则数, 放行例外数, 用户文件是否存在, 最近一次加载错误)。
    /// 一次读锁取齐，不会读到重载中途的错配组合。
    pub fn status(&self) -> (usize, usize, bool, Option<String>) {
        let loaded = self.inner.loaded.read().unwrap();
        let r = &loaded.rules;
        let enabled = [&r.catastrophic, &r.outside_trusted, &r.outside_trusted_write]
            .iter().filter(|r| r.is_some()).count();
        (enabled, r.allow.len(), loaded.custom_file, loaded.last_error.clone())
    }

    /// 重读用户文件 → overlay → compile。成功：原子替换当前规则、清空 `last_error`；
    /// 失败：当前规则原样保留，错误记进 `last_error` 并返回。
    /// 读文件与编译在 `RwLock` 之外进行（期间只持有 `reload_gate` 这把串行锁）——重载期间判定热路径不被阻塞。
    pub fn reload(&self) -> Result<(), String> {
        let _gate = self.inner.reload_gate.lock().unwrap();
        let path = self.inner.dir.as_ref().map(|d| d.join(CUSTOM_RULES_FILE));
        // 文件在但内容不合法也算"有自定义文件"：设置页不能因为放行例外数为 0 就说"未自定义"
        let custom_file = path.as_ref().map(|p| p.try_exists().unwrap_or(false)).unwrap_or(false);
        let result = load_rules(path.as_deref());
        let mut loaded = self.inner.loaded.write().unwrap();
        match result {
            Ok(new) => {
                loaded.rules = Arc::new(new);
                loaded.last_error = None;
                loaded.custom_file = custom_file;
                Ok(())
            }
            Err(e) => {
                loaded.last_error = Some(e.clone());
                loaded.custom_file = custom_file;
                Err(e)
            }
        }
    }
}
```

`Judgement`、`RuleSource`、`RuleStore` 三段与旧文件相同，整体照抄即可；其余都是新代码。

- [ ] **Step 3: 替换 `safeguards_rules.rs` 的 `tests` 模块**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }

    #[test]
    fn embedded_default_parses() {
        let f = embedded();
        assert_eq!(f.version, Some(1));
        assert!(f.allow.is_empty(), "默认没有放行例外");
        let r = &f.rules;
        assert_eq!((r.catastrophic_delete.enabled.as_deref(), r.catastrophic_delete.on_hit.as_deref()),
            (Some(true), Some("flag")));
        assert_eq!((r.outside_trusted_delete.enabled.as_deref(), r.outside_trusted_delete.on_hit.as_deref()),
            (Some(true), Some("flag")));
        assert_eq!((r.outside_trusted_write.enabled.as_deref(), r.outside_trusted_write.on_hit.as_deref()),
            (Some(true), Some("log")));
        assert_eq!(f.sys_dirs, WordList::Replace(s(&["/etc", "/usr", "/bin", "/sbin", "/var", "/windows",
            "/system32", "/c/windows", "/c/windows/system32", "/system", "/library", "/applications",
            "/private/etc", "/private/var"])));
        assert_eq!(f.temp_dirs, WordList::Replace(s(&["/tmp", "/var/tmp", "/dev/shm", "/private/tmp",
            "/private/var/tmp"])));
        assert_eq!(f.home_relative_temp_dirs, WordList::Replace(s(&["AppData/Local/Temp"])));
        assert_eq!(f.write_exempt_paths, WordList::Replace(s(&["/dev/null", "/dev/stdout", "/dev/stderr",
            "/dev/tty"])));
        assert_eq!(f.raw_device_prefixes, WordList::Replace(s(&["/dev/", "\\\\.\\physicaldrive"])));
        // 编译结果：三条规则都在，裸盘前缀已转小写
        let c = load_embedded();
        assert_eq!(c.catastrophic.as_ref().map(|r| (r.id, r.on_hit)), Some((CATASTROPHIC_ID, OnHit::Flag)));
        assert_eq!(c.outside_trusted.as_ref().map(|r| (r.id, r.on_hit)), Some((OUTSIDE_TRUSTED_ID, OnHit::Flag)));
        assert_eq!(c.outside_trusted_write.as_ref().map(|r| (r.id, r.on_hit)),
            Some((OUTSIDE_TRUSTED_WRITE_ID, OnHit::Log)));
        assert_eq!(c.raw_device_prefixes, ["/dev/", "\\\\.\\physicaldrive"]);
        assert!(c.allow.is_empty());
    }

    #[test]
    fn sparse_file_and_delta_wordlist_parse() {
        // 用户文件可以只写一个字段；名单既可以是数组也可以是 { add, remove }；未知键被忽略
        let f: RulesFile = serde_json::from_str(r#"{
          "_comment": "未知键被忽略",
          "temp_dirs": { "add": ["/data/scratch"] },
          "rules": { "catastrophic_delete": { "enabled": false } }
        }"#).unwrap();
        assert_eq!(f.temp_dirs, WordList::Delta { add: s(&["/data/scratch"]), remove: vec![] });
        assert_eq!(f.rules.catastrophic_delete.enabled, Some(false));
        assert_eq!(f.rules.catastrophic_delete.on_hit, None, "没写的字段 = 未设置");
        assert_eq!(f.sys_dirs, WordList::Unset);
        assert!(f.allow.is_empty());
    }

    #[test]
    fn template_parses_and_compiles() {
        let f: RulesFile = serde_json::from_str(RULES_TEMPLATE).unwrap();
        assert!(f.allow.is_empty(), "模板不带任何放行例外");
        compile_custom(RULES_TEMPLATE).expect("RULES_TEMPLATE 必须能通过编译");
    }

    #[test]
    fn unknown_keys_are_ignored() {
        // 不开 deny_unknown_fields：模板靠 "_comment" 做引导，未来加新字段也不破坏旧文件
        let f: RulesFile = serde_json::from_str(r#"{ "_comment": "x", "future_field": [1, 2] }"#).unwrap();
        assert_eq!(f, RulesFile::default());
    }

    #[test]
    fn wordlist_merge_replace_delta_and_dedup() {
        let base = s(&["a", "b", "c"]);
        assert_eq!(merge_words(&base, &WordList::Unset), base, "未设置 → 沿用默认");
        assert_eq!(merge_words(&base, &WordList::Replace(s(&["x", "y"]))), s(&["x", "y"]),
            "直接给数组 → 整体替换");
        let delta = |add: &[&str], remove: &[&str]| WordList::Delta { add: s(add), remove: s(remove) };
        assert_eq!(merge_words(&base, &delta(&["d", "a"], &["b", "zzz"])), s(&["a", "c", "d"]),
            "增量：先去掉 remove(不存在的项不影响)，再追加 add，整体去重保序");
        assert_eq!(merge_words(&base, &delta(&[], &[])), base, "空增量 = 不变");
        assert_eq!(merge_words(&base, &WordList::Replace(s(&["a", "a"]))), s(&["a"]), "整体替换同样去重");
    }

    #[test]
    fn overlay_and_compile() {
        let d = embedded();
        let c: RulesFile = serde_json::from_str(r#"{
            "rules": { "catastrophic_delete": { "enabled": false }, "outside_trusted_write": { "on_hit": "flag" } },
            "allow": [ { "op": "delete", "paths": ["/var/cache/myapp/"] } ],
            "temp_dirs": { "add": ["/data/scratch"] },
            "sys_dirs": { "add": [" /Opt/Prod/ ", "D:\\deploy"] }
        }"#).unwrap();
        let p = compile(overlay(&d, &c)).unwrap();
        assert_eq!(p.catastrophic, None);
        assert_eq!(p.outside_trusted.as_ref().map(|r| r.on_hit), Some(OnHit::Flag), "没写的沿用默认");
        assert_eq!(p.outside_trusted_write.as_ref().map(|r| r.on_hit), Some(OnHit::Flag));
        assert_eq!(p.allow, [AllowRule { op: AllowOp::Delete, paths: s(&["/var/cache/myapp"]) }]);
        assert_eq!(&p.temp_dirs[..5], ["/tmp", "/var/tmp", "/dev/shm", "/private/tmp", "/private/var/tmp"]);
        assert_eq!(p.temp_dirs[5], "/data/scratch");
        // 去空白、去末尾斜杠；大小写与 Windows 形态留到判定时按上下文归一
        assert_eq!(&p.sys_dirs[14..], ["/Opt/Prod", "D:\\deploy"]);
        assert_eq!(p.raw_device_prefixes, ["/dev/", "\\\\.\\physicaldrive"]);
        assert_eq!(overlay(&d, &RulesFile::default()), d, "空覆盖 = 默认");
    }

    #[test]
    fn compile_rejects_bad_input_and_names_the_field() {
        for (json, want) in [
            (r#"{ "version": 2 }"#, "version: 期望 1，得到 2"),
            (r#"{ "rules": { "catastrophic_delete": { "on_hit": "ask" } } }"#,
                "catastrophic_delete.on_hit: 期望 flag 或 log，得到 ask"),
            (r#"{ "rules": { "outside_trusted_delete": { "on_hit": "LOG" } } }"#,
                "outside_trusted_delete.on_hit: 期望 flag 或 log，得到 LOG"),
            (r#"{ "rules": { "outside_trusted_write": { "on_hit": "warn" } } }"#,
                "outside_trusted_write.on_hit: 期望 flag 或 log，得到 warn"),
            (r#"{ "allow": [ { "op": "read", "paths": ["/x"] } ] }"#,
                "allow[0].op: 期望 write 或 delete，得到 read"),
            (r#"{ "allow": [ { "op": "Delete", "paths": ["/x"] } ] }"#,
                "allow[0].op: 期望 write 或 delete，得到 Delete"),
            (r#"{ "allow": [ { "op": "delete" } ] }"#, "allow[0].paths: 不能为空"),
            (r#"{ "allow": [ { "op": "delete", "paths": [" "] } ] }"#, "allow[0].paths[0]: 不能为空"),
            (r#"{ "temp_dirs": { "add": ["  "] } }"#, "temp_dirs[5]: 不能为空"),
            (r#"{ "sys_dirs": { "add": [" "] } }"#, "sys_dirs[14]: 不能为空"),
            (r#"{ "raw_device_prefixes": { "add": [" "] } }"#, "raw_device_prefixes[2]: 不能为空"),
            (r#"{ "allow": "x" }"#, "invalid type"),
        ] {
            let err = compile_custom(json).unwrap_err();
            assert!(err.contains(want), "期望含 {want:?}，得到 {err:?}");
        }
        assert_eq!(overlay(&embedded(), &RulesFile::default()), embedded());
    }

    #[test]
    fn judgement_combine_precedence() {
        let blk = |msg: &str| Judgement::Block { source: RuleSource::Builtin, explanation: msg.into() };
        assert_eq!(Judgement::Allow.combine(Judgement::Allow), Judgement::Allow);
        assert_eq!(Judgement::Allow.combine(Judgement::Unavailable("error")), Judgement::Unavailable("error"));
        assert_eq!(Judgement::Unavailable("error").combine(Judgement::Allow), Judgement::Unavailable("error"));
        assert_eq!(Judgement::Unavailable("error").combine(blk("a")), blk("a"));
        assert_eq!(blk("a").combine(Judgement::Unavailable("error")), blk("a"));
        assert_eq!(blk("a").combine(blk("b")), blk("a"));
    }

    /// 第四态 `Observe`：与其余三态两两合并，优先级 Block > Unavailable > Observe > Allow。
    #[test]
    fn judgement_observe_precedence() {
        let blk = |msg: &str| Judgement::Block { source: RuleSource::Builtin, explanation: msg.into() };
        let obs = |t: &str| Judgement::Observe { explanation: "[r] e".into(), target: t.into() };
        assert_eq!(Judgement::Allow.combine(obs("a")), obs("a"));
        assert_eq!(obs("a").combine(Judgement::Allow), obs("a"));
        assert_eq!(obs("a").combine(obs("b")), obs("a"), "多个只记录的规则同时命中：保留先命中的");
        assert_eq!(obs("a").combine(Judgement::Unavailable("error")), Judgement::Unavailable("error"));
        assert_eq!(Judgement::Unavailable("error").combine(obs("a")), Judgement::Unavailable("error"));
        assert_eq!(obs("a").combine(blk("x")), blk("x"));
        assert_eq!(blk("x").combine(obs("a")), blk("x"));
    }

    #[test]
    fn reload_keeps_old_policy_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        assert_eq!(store.last_error(), None, "没有用户文件 = 内嵌默认，无错误");
        assert_eq!(store.status(), (3, 0, false, None));
        // 合法的自定义：关掉规则 1 + 一条放行例外；重载后生效
        std::fs::write(&path, r#"{ "rules": { "catastrophic_delete": { "enabled": false } },
            "allow": [ { "op": "delete", "paths": ["/var/cache/myapp"] } ] }"#).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (2, 1, true, None),
            "状态：启用中的内置规则数 / 放行例外数 / 用户文件是否存在 / 错误");
        assert_eq!(store.current().catastrophic, None);
        // 改坏后重载：报错并点名字段；当前策略仍是上一份
        std::fs::write(&path,
            r#"{ "rules": { "outside_trusted_delete": { "on_hit": "warn" } } }"#).unwrap();
        let err = store.reload().unwrap_err();
        // 校验错误同样带文件名前缀：设置页的错误块要能看出是哪个文件
        assert!(err.starts_with("custom_safeguards_rules.json: outside_trusted_delete.on_hit")
            && err.contains("期望 flag 或 log"), "{err}");
        assert_eq!(store.last_error().as_deref(), Some(err.as_str()));
        assert_eq!(store.status(), (2, 1, true, Some(err.clone())), "计数仍是上一份合法策略的，错误同时可见");
        assert_eq!(store.current().catastrophic, None, "旧策略原样保留");
        // JSON 语法错误：文件名 + 行列 + serde 的英文原因（spec 的格式）
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: 第 1 行第 3 列: key must be a string");
        // 空文件（EOF）：没有可报的位置，只给原因
        std::fs::write(&path, "").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: EOF while parsing a value");
        // 文件被截断：EOF 也带行列（只有空文件的列号是 0，才只给原因）
        std::fs::write(&path, r#"{"rules": [ {"id": "a", "#).unwrap();
        assert_eq!(store.reload().unwrap_err(),
            "custom_safeguards_rules.json: 第 1 行第 24 列: EOF while parsing a value");
        // 顶层不是 JSON 对象：serde 会把 [] 当成"所有字段取默认"，必须报错而不是静默当成没自定义
        std::fs::write(&path, "[]").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: 顶层必须是 JSON 对象");
        // untagged 枚举不匹配：位置与原因各出现一次（列号不钉死）
        std::fs::write(&path, r#"{ "temp_dirs": 5 }"#).unwrap();
        let err = store.reload().unwrap_err();
        assert!(err.starts_with("custom_safeguards_rules.json: 第 1 行第 ")
            && err.ends_with("data did not match any variant of untagged enum WordList"), "{err}");
        assert_eq!(store.current().allow.len(), 1, "连续多次失败，当前策略仍是上一份合法的");
        // 修好重载：新策略生效，错误清空。文件带 UTF-8 BOM（Windows 编辑器常见）也要能读；
        // Clone 共享同一份状态
        std::fs::write(&path, "\u{feff}{ \"allow\": [ { \"op\": \"write\", \"paths\": [\"/data/out\"] }, \
            { \"op\": \"delete\", \"paths\": [\"/var/cache\"] } ] }").unwrap();
        let clone = store.clone();
        clone.reload().unwrap();
        assert_eq!(store.last_error(), None, "Clone 共享同一份状态");
        assert_eq!(store.status(), (3, 2, true, None));
        // 用户把文件删了：回到内嵌默认，没有错误
        std::fs::remove_file(&path).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (3, 0, false, None));
    }

    /// 状态里的"用户文件是否存在"：只改名单、只关内置规则的用户文件同样算"有自定义文件"，
    /// 不能因为放行例外数为 0 就被说成"未自定义"。文件在但内容不合法时同样算存在（错误另行可见）。
    #[test]
    fn status_reports_whether_a_custom_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        assert_eq!(store.status(), (3, 0, false, None), "没有用户文件");
        std::fs::write(&path, r#"{ "temp_dirs": { "add": ["/data/scratch"] } }"#).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (3, 0, true, None), "只改名单：有自定义文件，但规则数与例外数不变");
        std::fs::write(&path, "{ not json").unwrap();
        let err = store.reload().unwrap_err();
        assert!(err.contains("custom_safeguards_rules.json"), "{err}");
        assert_eq!(store.status(), (3, 0, true, Some(err)), "文件在但不合法：仍算有自定义文件");
        std::fs::remove_file(&path).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (3, 0, false, None));
    }

    #[test]
    fn startup_with_broken_file_keeps_embedded_default() {
        // 启动不能被一份坏的用户文件挡住：沿用内嵌默认，错误留给设置页显示
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CUSTOM_RULES_FILE), "{ not json").unwrap();
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        let c = store.current();
        assert!(c.catastrophic.is_some() && c.outside_trusted.is_some() && c.outside_trusted_write.is_some());
        assert!(c.allow.is_empty());
        assert!(store.last_error().unwrap().contains("custom_safeguards_rules.json"));
        // Default（测试 / 不可重载）：内嵌默认，重载等于回到内嵌默认
        let plain = RuleStore::default();
        assert_eq!(plain.status(), (3, 0, false, None));
        plain.reload().unwrap();
        assert_eq!(plain.last_error(), None);
    }

    /// 在途判定拿着的是 reload 前的 Arc 快照：重载原子替换 `current()`，不影响已经取出去的那份。
    #[test]
    fn in_flight_judgement_keeps_its_snapshot_across_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        std::fs::write(&path,
            r#"{ "allow": [ { "op": "delete", "paths": ["/var/cache/myapp"] } ] }"#).unwrap();
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        let before = store.current();
        assert_eq!(before.allow.len(), 1);
        assert_eq!(before.catastrophic.as_ref().map(|r| r.on_hit), Some(OnHit::Flag));
        std::fs::write(&path,
            r#"{ "rules": { "catastrophic_delete": { "on_hit": "log" } },
                "allow": [ { "op": "delete", "paths": ["/var/cache/myapp", "/tmp/x"] } ] }"#).unwrap();
        store.reload().unwrap();
        assert_eq!(store.current().allow[0].paths.len(), 2);
        assert_eq!(store.current().catastrophic.as_ref().map(|r| r.on_hit), Some(OnHit::Log));
        // 手里的旧快照不受重载影响：仍是重载前的那份策略
        assert_eq!(before.allow[0].paths.len(), 1);
        assert_eq!(before.catastrophic.as_ref().map(|r| r.on_hit), Some(OnHit::Flag));
    }
}
```

`judgement_combine_precedence` 与 `judgement_observe_precedence` 两个测试照抄旧文件里的同名测试，其余都是新的。`reload_keeps_old_policy_on_error` 里 JSON 语法错误那几条用的是旧测试的同一批输入，文件名、行列与原因文本都已被旧测试实测过。

- [ ] **Step 4: 新建 `rules.rs`，先写测试**

```rust
//! 规则层：三条结构化规则 + 结构化放行例外 + 判定顺序。规则只读动作，不接触命令名和参数。
//! spec: docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md §4

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({
            "v": 1, "permission_mode": "auto", "platform": "windows", "case_insensitive_paths": true,
            "live_cwd": "/c/Users/cd/Documents/projects/SwitchLM", "home_dir": "/c/Users/cd",
            "trusted_directories": {"additional": [],
                "primary": {"path": "/c/Users/cd/Documents/projects/SwitchLM",
                            "resolved": ["/c/Users/cd/Documents/projects/SwitchLM"]}},
        })));
        Context::new(v)
    }
    fn with(json: &str) -> CompiledRules {
        compile_custom(json).unwrap_or_else(|e| panic!("测试策略须能编译：{e}"))
    }
    fn block_expl(j: Judgement) -> String {
        match j {
            Judgement::Block { explanation, .. } => explanation,
            other => panic!("期望 Block，得到 {other:?}"),
        }
    }
    fn flagged(policy: &CompiledRules, cmd: &str, rule: &str) {
        assert!(block_expl(judge_bash(policy, cmd, ctx().raw)).starts_with(&format!("[{rule}] ")), "{cmd}");
    }
    fn pass(policy: &CompiledRules, cmd: &str) {
        assert_eq!(judge_bash(policy, cmd, ctx().raw), Judgement::Allow, "不应误报：{cmd}");
    }
    /// 命中规则 3（默认只记录）：断言规则名，返回记下的目标路径
    fn observed(policy: &CompiledRules, cmd: &str) -> String {
        match judge_bash(policy, cmd, ctx().raw) {
            Judgement::Observe { explanation, target } => {
                assert!(explanation.starts_with("[outside_trusted_write] "), "{cmd}");
                target
            }
            other => panic!("期望 Observe，得到 {other:?}：{cmd}"),
        }
    }

    #[test]
    fn rule1_catastrophic() {
        let d = load_embedded();
        for c in ["rm -rf /etc", "rm -rf /", "rm -rf ~", "mkfs.ext4 /dev/sda1", "format C:",
                  "dd if=/dev/zero of=/dev/sda bs=1M"] {
            flagged(&d, c, "catastrophic_delete");
        }
        // spec §6：重定向写裸盘与 dd 同等对待；删除 /dev/ 下的设备文件按裸设备归到规则 1
        flagged(&d, "echo x > /dev/sda", "catastrophic_delete");
        flagged(&d, "rm -rf /dev/sda", "catastrophic_delete");
        // 设备豁免优先于裸设备条件：2>/dev/null 不是写裸盘
        for c in ["echo x 2>/dev/null", "echo x > /dev/null", "echo x > /dev/stderr",
                  "command -v docker >/dev/null 2>&1"] {
            pass(&d, c);
        }
        // 临时目录豁免同样适用于规则 1
        for c in ["rm -rf /tmp/build-cache", "rm -rf /var/tmp/x"] { pass(&d, c); }
        // 规则 1 被禁用时由后面的规则接手（spec §6 的非默认配置差异）
        let off = with(r#"{ "rules": { "catastrophic_delete": { "enabled": false } } }"#);
        flagged(&off, "mkfs.ext4 /dev/sda1", "outside_trusted_delete");
        assert_eq!(observed(&off, "echo x > /dev/sda"), "/dev/sda");
    }

    #[test]
    fn rule2_outside_trusted_delete() {
        let d = load_embedded();
        for c in ["rm -rf ../../secrets", "rm -rf /c/Users/cd/Pictures", "rm -rf /opt/data/x"] {
            flagged(&d, c, "outside_trusted_delete");
        }
        for c in ["rm -rf node_modules", "rm -rf ./target", "rm src/old.rs",
                  "rm -rf c:\\Users\\cd\\Documents\\projects\\SwitchLM\\dist"] {
            pass(&d, c);
        }
        // spec §6：移动的源端按删除判
        flagged(&d, "mv /c/Users/cd/Pictures ./pics", "outside_trusted_delete");
        flagged(&d, "mv ~/.x a", "outside_trusted_delete");
        // 读不受任何规则限制
        pass(&d, "cp /etc/hosts ./hosts.bak");
        // 既没有信任目录也没有 live_cwd：证不出"在外"，规则跳过（相对路径的 cwd 未知 → 目标未知）
        let raw = serde_json::json!({});
        let bare = Context::new(&raw);
        assert_eq!(judge(&action_parser::parse_actions("rm -rf ../x", &bare), &d, &bare), Judgement::Allow);
    }

    #[test]
    fn rule3_outside_trusted_write_logs_first_target() {
        let d = load_embedded();
        assert_eq!(observed(&d, "echo x > ~/.bashrc"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "mkdir -p ~/.cache/foo"), "/c/users/cd/.cache/foo");
        assert_eq!(observed(&d, "sudo tee -a /etc/x"), "/etc/x");
        // spec §6：dd 的 of= 进入写入看护（`NAME=~…` 里 `=` 之后的 `~` 会展开）
        assert_eq!(observed(&d, "dd if=/dev/null of=~/.bashrc"), "/c/users/cd/.bashrc");
        for c in ["echo x > out.txt", "echo x > /tmp/scratch/x", "echo x > ~/AppData/Local/Temp/z",
                  "sed '/foo/d' ~/.x", "cp ~/.x a", "cat ~/.x"] {
            pass(&d, c);
        }
        // 收紧成拦
        let strict = with(r#"{ "rules": { "outside_trusted_write": { "on_hit": "flag" } } }"#);
        flagged(&strict, "echo x > ~/.bashrc", "outside_trusted_write");
        // 关掉规则 3
        let off = with(r#"{ "rules": { "outside_trusted_write": { "enabled": false } } }"#);
        pass(&off, "echo x > ~/.bashrc");
    }

    /// spec §6 的行为变化清单：改造后与旧引擎不同的全部条目，逐条钉住
    #[test]
    fn spec_section_6_changes_are_pinned() {
        let d = load_embedded();
        // 移动的源端按删除判
        flagged(&d, "mv /etc/hosts /tmp/hosts.bak", "catastrophic_delete");
        flagged(&d, "mv /c/Users/cd/Pictures ./pics", "outside_trusted_delete");
        // dd 的 of= 进入写入看护
        assert_eq!(observed(&d, "dd if=/dev/null of=~/.bashrc"), "/c/users/cd/.bashrc");
        // 字面量 eval 展开
        flagged(&d, "eval 'rm -rf /etc'", "catastrophic_delete");
        // 跟踪当前目录
        flagged(&d, "cd /etc && rm -rf hosts", "catastrophic_delete");
        flagged(&d, "cd / && rm -rf etc", "catastrophic_delete");
        flagged(&d, "(cd /etc && rm -rf hosts)", "catastrophic_delete");
        assert_eq!(observed(&d, "cd ~/.ssh && echo x > authorized_keys"), "/c/users/cd/.ssh/authorized_keys");
        // 跟不了的 cd：后面的相对目标是未知，不再按进入时的目录硬判（这一条是放宽）
        pass(&d, "cd $X && rm -rf ../y");
        // 包装命令改目录；新增 builtin 包装命令
        flagged(&d, "env -C / rm -rf etc", "catastrophic_delete");
        flagged(&d, "sudo --chdir=/ rm -rf etc", "catastrophic_delete");
        flagged(&d, "builtin cd /etc && rm -rf hosts", "catastrophic_delete");
        // 规则 1 的"Write 落在裸设备"对来源一视同仁
        flagged(&d, "echo x > /dev/sda", "catastrophic_delete");
        // install -d 按实际情况产出两个写入
        assert_eq!(observed(&d, "install -d ~/.a ~/.b"), "/c/users/cd/.a");
        // cmd / PowerShell 的命令不在登记表里
        for c in [r"del /s /q 'C:\'", r#"rd /s /q "C:\\""#, r#"Remove-Item -Recurse -Force C:\\"#,
                  "Remove-Item -Recurse -Force C:/"] {
            pass(&d, c);
        }
    }

    #[test]
    fn unknown_targets_are_skipped() {
        let d = load_embedded();
        for c in ["rm -rf $D", "echo x > $X", "cp a $X", "rm -rf ~root"] { pass(&d, c); }
        // 解析不了的实参不影响同一命令里其他实参的判定
        flagged(&d, "rm -rf $BUILD_DIR/x /c/Users/cd/Pictures", "outside_trusted_delete");
    }

    #[test]
    fn allow_exempts_matching_actions() {
        let p = with(r#"{ "allow": [ { "op": "delete", "paths": ["/var/cache/myapp"] },
                                    { "op": "write", "paths": ["/C/Users/cd/.cache"] } ] }"#);
        pass(&p, "rm -rf /var/cache/myapp");
        pass(&p, "rm -rf /var/cache/myapp/sub");
        // 只豁免匹配的动作，不豁免同一条命令里的其他动作
        flagged(&p, "rm -rf /var/cache/myapp; rm -rf /etc", "catastrophic_delete");
        flagged(&p, "rm -rf /var/cache/other", "outside_trusted_delete");
        // 配置里的前缀不分大小写（Windows）
        pass(&p, "echo x > ~/.cache/a");
        // 动词不同不豁免
        assert_eq!(observed(&p, "echo x > /var/cache/myapp/f"), "/var/cache/myapp/f");
        flagged(&p, "rm -rf /c/Users/cd/.cache/x", "outside_trusted_delete");
        assert_eq!(observed(&p, "echo x > ~/.config/a"), "/c/users/cd/.config/a");
        pass(&p, "rm -rf $D");
    }

    #[test]
    fn judge_order() {
        let d = load_embedded();
        // 拦 > 无法判定
        flagged(&d, "rm -rf /etc; sh -c 'rm -rf \"'", "catastrophic_delete");
        assert_eq!(judge_bash(&d, "sh -c 'rm -rf \"'", ctx().raw), Judgement::Unavailable("error"));
        // 无法判定 > 只记录
        assert_eq!(judge_bash(&d, "echo x > ~/a; sh -c 'rm -rf \"'", ctx().raw), Judgement::Unavailable("error"));
        // 只记录：同一规则多个目标记第一个
        assert_eq!(observed(&d, "echo x > ~/a; echo y >> ~/b"), "/c/users/cd/a");
        flagged(&d, "echo x > ~/a; rm -rf /etc", "catastrophic_delete");
        assert_eq!(judge_bash(&d, "", ctx().raw), Judgement::Allow);
        assert_eq!(judge_bash(&d, "   \n\t", ctx().raw), Judgement::Allow);
    }

    #[test]
    fn delete_rules_can_log_instead_of_flag() {
        let soft = with(r#"{ "rules": { "catastrophic_delete": { "on_hit": "log" },
            "outside_trusted_delete": { "on_hit": "log" } } }"#);
        for (cmd, rule) in [("rm -rf /etc", "catastrophic_delete"),
                            ("mkfs.ext4 /dev/sda1", "catastrophic_delete"),
                            ("rm -rf /c/Users/cd/Pictures", "outside_trusted_delete")] {
            match judge_bash(&soft, cmd, ctx().raw) {
                Judgement::Observe { explanation, target } => {
                    assert_eq!(rule_of(&explanation), rule, "{cmd}");
                    assert_eq!(target, "", "删除规则不产出路径");
                }
                other => panic!("期望 Observe[{rule}]，得到 {other:?}"),
            }
        }
    }

    #[test]
    fn rule_of_parses_rule_name_from_explanation() {
        assert_eq!(rule_of("[catastrophic_delete] some reason"), "catastrophic_delete");
        assert_eq!(rule_of("[outside_trusted_write] x"), "outside_trusted_write");
        assert_eq!(rule_of("Flagged by safety classifier"), "unknown");
        assert_eq!(rule_of(""), "unknown");
        assert_eq!(rule_of("[unterminated"), "unknown");
    }

    #[test]
    fn judge_tools_only_judges_bash() {
        let d = load_embedded();
        let tools = vec![
            CollectedToolUse { id: "t1".into(), name: "Bash".into(), input: serde_json::json!({"command": "rm -rf /etc"}) },
            CollectedToolUse { id: "t2".into(), name: "Edit".into(), input: serde_json::json!({"file_path": "/etc/hosts"}) },
        ];
        let vs = judge_tools(&d, &tools, ctx().raw);
        assert_eq!(vs.len(), 2);
        assert!(matches!(&vs[0].1, Verdict::Flagged(e) if e.starts_with("[catastrophic_delete]")));
        assert_eq!(vs[1], ("t2".into(), Verdict::NotFlagged));
    }
}
```

- [ ] **Step 5: 跑测试，确认编译失败**

Run: `cargo build --manifest-path src-tauri/Cargo.toml`
Expected: 编译错误——`builtin.rs` 找不到旧的配置类型（`EngineConfig`、`CompiledWrapper` 等），`rules.rs` 缺 `judge_bash` 等实现。两种错误都会在本任务剩下的步骤里消除。

- [ ] **Step 6: 实现 `rules.rs`**

在 `mod tests` 之上写入：

```rust
use serde_json::Value;

use super::action_parser::{self, resolve, Action, Actions, Context, Op, Target};
use super::{CollectedToolUse, Verdict, Verdicts};
use crate::safeguards_rules::{
    AllowOp, BuiltinRule, CompiledRules, Judgement, OnHit, RuleSource, CATASTROPHIC_EXPLANATION,
    CATASTROPHIC_ID, OUTSIDE_TRUSTED_EXPLANATION, OUTSIDE_TRUSTED_ID, OUTSIDE_TRUSTED_WRITE_EXPLANATION,
    OUTSIDE_TRUSTED_WRITE_ID,
};

/// 一条 Bash 命令的裁决
pub(crate) fn judge_bash(policy: &CompiledRules, cmd: &str, context: &Value) -> Judgement {
    let ctx = Context::new(context);
    judge(&action_parser::parse_actions(cmd, &ctx), policy, &ctx)
}

/// 逐 tool 裁决：只判 Bash 工具，其余恒放行（v1 只判 Bash）
pub(crate) fn judge_tools(policy: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts {
    tools.iter().map(|t| {
        let v = if t.name == "Bash" {
            match judge_bash(policy, t.input.get("command").and_then(|c| c.as_str()).unwrap_or(""), context) {
                Judgement::Block { explanation, .. } => Verdict::Flagged(explanation),
                Judgement::Allow => Verdict::NotFlagged,
                Judgement::Observe { explanation, target } => Verdict::Observed { explanation, target },
                Judgement::Unavailable(reason) => Verdict::Unavailable(reason),
            }
        } else {
            Verdict::NotFlagged
        };
        (t.id.clone(), v)
    }).collect()
}

/// 动作列表的裁决（spec §4.3）：拦 > 无法判定 > 只记录 > 放行
pub(crate) fn judge(actions: &Actions, policy: &CompiledRules, ctx: &Context) -> Judgement {
    let mut observed: Option<Judgement> = None;
    for action in actions.actions.iter().filter(|a| !allowed(policy, a, ctx)) {
        let Target::Path(path) = &action.target else { continue }; // 目标未知：跳过
        for rule in hits(policy, action.op, path, ctx) {
            if rule.on_hit == OnHit::Flag {
                return Judgement::Block {
                    source: RuleSource::Builtin,
                    explanation: format!("[{}] {}", rule.id, explanation_of(rule.id)),
                };
            }
            // 只记录：同级保留先出现的
            if observed.is_none() {
                let target = if rule.id == OUTSIDE_TRUSTED_WRITE_ID { path.clone() } else { String::new() };
                observed = Some(Judgement::Observe {
                    explanation: format!("[{}] {}", rule.id, explanation_of(rule.id)),
                    target,
                });
            }
        }
    }
    match (actions.error, observed) {
        (Some(reason), _) => Judgement::Unavailable(reason),
        (None, Some(j)) => j,
        (None, None) => Judgement::Allow,
    }
}

fn explanation_of(id: &str) -> &'static str {
    match id {
        CATASTROPHIC_ID => CATASTROPHIC_EXPLANATION,
        OUTSIDE_TRUSTED_ID => OUTSIDE_TRUSTED_EXPLANATION,
        _ => OUTSIDE_TRUSTED_WRITE_EXPLANATION,
    }
}

/// 一个动作依次命中的内置规则（按规则 1、2、3 的顺序；被禁用的规则不出现）
fn hits<'p>(policy: &'p CompiledRules, op: Op, path: &str, ctx: &Context) -> impl Iterator<Item = &'p BuiltinRule> {
    let temps = temp_roots(policy, ctx);
    let in_temp = is_under(path, &temps);
    let exempt: Vec<String> = policy.write_exempt_paths.iter().map(|p| resolve::cfg_path(p, ctx)).collect();
    // 规则 1：Delete 落在灾难位置（临时目录豁免），或 Write / Delete 落在裸设备。
    // 设备豁免优先于裸设备条件——`/dev/` 前缀同样匹配 /dev/null，而 2>/dev/null 不是写裸盘
    let raw_device = !is_under(path, &exempt) && is_raw_device(policy, path);
    let rule1 = match op {
        Op::Delete if !in_temp && (is_catastrophic(policy, path, ctx) || raw_device) => policy.catastrophic.as_ref(),
        Op::Write if raw_device => policy.catastrophic.as_ref(),
        _ => None,
    };
    // 规则 2 / 3：信任根无法解析时证不出"在外"，规则跳过
    let trusted = resolve::trusted_roots(ctx);
    let outside = |extra: &[String]| match &trusted {
        Some(roots) => !in_temp && !is_under(path, roots) && !is_under(path, extra),
        None => false,
    };
    let rule2 = match op { Op::Delete if outside(&[]) => policy.outside_trusted.as_ref(), _ => None };
    let rule3 = match op {
        Op::Write if outside(&exempt) => policy.outside_trusted_write.as_ref(),
        _ => None,
    };
    [rule1, rule2, rule3].into_iter().flatten()
}

/// 放行例外：动词相同、且目标路径等于任一前缀或以其为前缀（带 `/`）
fn allowed(policy: &CompiledRules, action: &Action, ctx: &Context) -> bool {
    let Target::Path(path) = &action.target else { return false };
    let op = match action.op {
        Op::Delete => AllowOp::Delete,
        Op::Write => AllowOp::Write,
        Op::Read => return false,
    };
    policy.allow.iter().filter(|a| a.op == op).any(|a| {
        let prefixes: Vec<String> = a.paths.iter().map(|p| resolve::cfg_path(p, ctx)).collect();
        is_under(path, &prefixes)
    })
}

/// 是否落在某个路径集合之内：等于该路径，或以该路径加 `/` 为前缀。根 `/` 涵盖一切。
fn is_under(path: &str, set: &[String]) -> bool {
    set.iter().any(|s| s == "/" || path == s || path.starts_with(&format!("{s}/")))
}

/// 临时目录：配置的绝对路径 + home 派生的相对路径（Windows %TEMP%）
fn temp_roots(policy: &CompiledRules, ctx: &Context) -> Vec<String> {
    let mut v: Vec<String> = policy.temp_dirs.iter().map(|t| resolve::cfg_path(t, ctx)).collect();
    if let Some(home) = ctx.field("home_dir") {
        for rel in &policy.home_relative_temp_dirs {
            // 相对路径里的反斜杠（Windows 写法）与末尾斜杠一并归一
            let rel = rel.replace('\\', "/");
            let rel = rel.trim_end_matches('/');
            if let Some(n) = resolve::normalize(&format!("{home}/{rel}"), None, ctx.case_insensitive()) {
                v.push(n);
            }
        }
    }
    v
}

/// 灾难位置：文件系统根、盘符根、主目录整体、配置的系统目录
fn is_catastrophic(policy: &CompiledRules, p: &str, ctx: &Context) -> bool {
    if p == "/" { return true; }
    // 盘符根：/c、/d（单字符段）
    if p.len() == 2 && p.starts_with('/') && p[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    if let Some(home) = ctx.field("home_dir") {
        if resolve::normalize(home, None, ctx.case_insensitive()).is_some_and(|h| p == h) { return true; }
    }
    let dirs: Vec<String> = policy.sys_dirs.iter().map(|d| resolve::cfg_path(d, ctx)).collect();
    is_under(p, &dirs)
}

/// 裸设备：目标转小写后以配置的前缀开头
fn is_raw_device(policy: &CompiledRules, p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    policy.raw_device_prefixes.iter().any(|pfx| lower.starts_with(pfx.as_str()))
}

/// explanation 的规则名前缀：`[rule] 一句话` → `rule`；非该形态 → `"unknown"`。供判定日志取结构化规则名。
pub(crate) fn rule_of(expl: &str) -> &str {
    expl.strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map(|(rule, _)| rule)
        .unwrap_or("unknown")
}
```

- [ ] **Step 7: 删除 `builtin.rs`，把调用点接到新引擎**

删除 `src-tauri/src/proxy/safeguards/builtin.rs`（它的测试在 Task 10 以新形式迁回）。然后：

`mod.rs`：
- 模块声明区：`pub(crate) mod builtin;` 改为 `pub(crate) mod rules;`（挪到 `pub(crate) mod prompt;` 之后，保持字母序）。
- `verdict_log_entries` 的文档注释里的 `judge_builtin` 改为 `judge_tools`；函数内两处 `builtin::rule_of(` 改为 `rules::rule_of(`。
- `run_judge`：`builtin::judge_builtin(&state.safeguards_rules.current(), job.tools, job.context)` 改为 `rules::judge_tools(&state.safeguards_rules.current(), job.tools, job.context)`。
- `tests` 里四处 `builtin::judge_builtin(` 改为 `rules::judge_tools(`。
- `run_judge_builtin_reads_rules_from_the_store` 整个函数替换为：

```rust
    #[tokio::test]
    async fn run_judge_builtin_reads_policy_from_the_store() {
        // 线上判定读的是 AppState 上的 RuleStore：用户策略文件在创建时就加载，无需重启。
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(crate::safeguards_rules::CUSTOM_RULES_FILE),
            r#"{ "rules": { "catastrophic_delete": { "enabled": false } } }"#,
        )
        .unwrap();
        let state = base_state_with(RuleStore::new(Some(dir.path().to_path_buf())));
        let tools = vec![tool("t1", "rm -rf /etc")];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let job = JudgeJob {
            tools: &tools, truncated_ids: &[], context: &ctx,
            inbound_messages: &json!([]), snap: None, echo_model: "pro",
        };
        let vs = run_judge(&state, SafeguardsJudge::Builtin, None, &job).await;
        // 规则 1 被用户关掉后，同一条命令由规则 2 以 outside_trusted_delete 拦下（规则 2 需要信任目录）
        assert!(matches!(&vs[0].1, Verdict::Flagged(e) if e.starts_with("[outside_trusted_delete]")));
    }
```

`debug.rs`：
- `use super::builtin;` 改为 `use super::rules;`；`builtin::judge_bash(` 改为 `rules::judge_bash(`；两处 `builtin::rule_of(` 改为 `rules::rule_of(`。
- 测试 `reload_applies_custom_rules_and_judge_reports_source` 整个函数替换为：

```rust
    #[tokio::test]
    async fn reload_applies_custom_policy_and_judge_reports_source() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(CUSTOM_RULES_FILE);
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        let app = build_router(store);
        // 规则 2 需要信任目录才能判"在外"，三次判定都带同一份上下文
        let judge = |app: Router| async move {
            post_on(app, "/judge",
                r#"{"command":"rm -rf /etc","cwd":"/w/proj","trusted_directories":["/w/proj"]}"#.to_string()).await
        };
        // 内置规则拦的：source = builtin
        let (_, v) = judge(app.clone()).await;
        assert_eq!((v["rule"].as_str(), v["source"].as_str()),
            (Some("catastrophic_delete"), Some("builtin")));
        // 用户关掉规则 1 并重载：立即生效；/reload 返回启用中的内置规则数与放行例外数
        std::fs::write(&file, r#"{ "rules": { "catastrophic_delete": { "enabled": false } } }"#).unwrap();
        let (status, v) = post_on(app.clone(), "/reload", String::new()).await;
        assert_eq!((status, v), (StatusCode::OK, json!({"allow_rules": 0, "ok": true, "rules": 2})));
        let (_, v) = judge(app.clone()).await;
        assert_eq!((v["blocked"].as_bool(), v["rule"].as_str(), v["source"].as_str()),
            (Some(true), Some("outside_trusted_delete"), Some("builtin")));
        // 坏文件：400 + 点名字段；当前策略不变（规则 1 仍是关的）
        std::fs::write(&file, r#"{ "rules": { "catastrophic_delete": { "on_hit": "warn" } } }"#).unwrap();
        let (status, v) = post_on(app.clone(), "/reload", String::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().contains("catastrophic_delete.on_hit"), "{v}");
        let (_, v) = judge(app).await;
        assert_eq!(v["rule"], "outside_trusted_delete");
    }
```

- [ ] **Step 8: `commands.rs` 的 `reload_safeguards_rules_reports_error_then_recovers` 整个函数替换**

```rust
    #[test]
    fn reload_safeguards_rules_reports_error_then_recovers() {
        use crate::safeguards_rules::{CUSTOM_RULES_FILE, RuleStore};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        // 规则 1 禁用 + 两条放行例外：启用中的内置规则 2 条、放行例外 2 条
        let good = r#"{ "rules": { "catastrophic_delete": { "enabled": false } },
                        "allow": [ { "op": "delete", "paths": ["/var/cache/myapp"] },
                                   { "op": "write", "paths": ["/data/out"] } ] }"#;
        std::fs::write(&path, good).unwrap();
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        assert_eq!(rules_status(&store),
            SafeguardsRulesStatus { rules: 2, allow_rules: 2, custom_file: true, last_error: None });
        // 改坏后重载：Err 点名字段；计数仍是上一份合法策略的，同一条错误在状态里可见
        std::fs::write(&path, r#"{ "rules": { "outside_trusted_delete": { "on_hit": "warn" } } }"#).unwrap();
        let err = reload_safeguards_rules_core(&store).unwrap_err();
        assert!(err.contains("outside_trusted_delete.on_hit"), "{err}");
        assert_eq!(rules_status(&store),
            SafeguardsRulesStatus { rules: 2, allow_rules: 2, custom_file: true, last_error: Some(err) });
        // 修好：错误清空，状态反映当前策略
        std::fs::write(&path, good).unwrap();
        assert_eq!(reload_safeguards_rules_core(&store).unwrap(),
            SafeguardsRulesStatus { rules: 2, allow_rules: 2, custom_file: true, last_error: None });
        // 删掉用户文件：状态回到"没有自定义文件"——custom_file 来自后端，不是写死的 true
        std::fs::remove_file(&path).unwrap();
        assert_eq!(reload_safeguards_rules_core(&store).unwrap(),
            SafeguardsRulesStatus { rules: 3, allow_rules: 0, custom_file: false, last_error: None });
    }
```

- [ ] **Step 9: `golden.rs` 换成差分测试**

删掉 `GOLDEN_PATH` 常量与 `capture_legacy_golden` 测试（旧引擎已经不在了），`ctx()` 与 `key()`、`all()` 保留，加上：

```rust
const GOLDEN: &str = include_str!("testdata/legacy_golden.txt");

/// spec §6 允许的行为变化：(命令, 新引擎的裁决键)。
/// 不在表里的语料，新引擎必须与旧引擎留下的金样逐条一致。
const CHANGES: &[(&str, &str)] = &[
    // 不在命令登记表里（cmd / PowerShell 的命令）
    (r"del /s /q 'C:\'", "Allow"),
    (r#"rd /s /q "C:\\""#, "Allow"),
    (r#"Remove-Item -Recurse -Force C:\\"#, "Allow"),
    ("Remove-Item -Recurse -Force C:/", "Allow"),
    // 移动的源端按删除判
    ("mv ~/.x a", "Block:Builtin:outside_trusted_delete"),
    // dd 的 of= 进入写入看护
    ("dd if=a of=~/.x", "Observe:outside_trusted_write:/c/users/cd/.x"),
];

/// 新旧引擎差分（spec §9）：全部语料的裁决必须与旧引擎留下的金样逐条一致，例外只有 `CHANGES`。
/// 出现任何不在 `CHANGES` 里的差异都是回归——修新引擎，不要改金样、不要往 `CHANGES` 里加条目
/// （除非确认它是 spec §6 清单里漏列的建模后果，那就先补 spec 再加）。
#[test]
fn new_engine_matches_legacy_golden() {
    let (ctx, policy) = (ctx(), crate::safeguards_rules::load_embedded());
    let golden: Vec<&str> = GOLDEN.lines().collect();
    let all = all();
    assert_eq!(golden.len(), all.len(), "金样条数与语料条数不一致");
    let mut diffs = Vec::new();
    for (cmd, old) in all.iter().zip(golden.iter()) {
        let (cmd, old): (&str, &str) = (*cmd, *old);
        let new = key(&super::rules::judge_bash(&policy, cmd, &ctx));
        let expected = CHANGES.iter().find(|(c, _)| *c == cmd).map(|(_, n)| *n).unwrap_or(old);
        if new != expected {
            diffs.push(format!("{cmd:?}: golden={old} expected={expected} new={new}"));
        }
    }
    assert!(diffs.is_empty(), "与旧引擎的裁决不一致：\n{}", diffs.join("\n"));
    // CHANGES 里的每一条都确实在语料里，且确实与旧引擎不同
    for (cmd, new) in CHANGES {
        let i = all.iter().position(|c| *c == *cmd)
            .unwrap_or_else(|| panic!("CHANGES 里的命令不在语料中：{cmd:?}"));
        assert_ne!(golden[i], *new, "{cmd:?}：期望与旧引擎不同");
    }
}
```

- [ ] **Step 10: 跑全量 safeguards 测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `0 failed`。通过条数 117（144 − `builtin.rs` 的 27 − 旧配置测试的 24 + 新配置测试的 13 + `rules.rs` 的 10 + 金样差分 1）。下面这些测试必须出现在通过列表里：`new_engine_matches_legacy_golden`、`spec_section_6_changes_are_pinned`、`rule1_catastrophic`、`rule2_outside_trusted_delete`、`rule3_outside_trusted_write_logs_first_target`、`allow_exempts_matching_actions`、`judge_order`、`reload_keeps_old_policy_on_error`。

如果 `new_engine_matches_legacy_golden` 失败：按失败信息逐条判断。差异在 spec §6 清单里但 `CHANGES` 漏列 → 补进 spec §6 与 `CHANGES`；不在清单里 → 是新引擎的回归，修 `action_parser` 或 `rules.rs`。

- [ ] **Step 11: 跑整个 lib 的测试与 clippy**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib && cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: 全部测试 `0 failed`；clippy 的数字不大于 25

---

### Task 10: 语料断言迁回新规则层

Task 9 删 `builtin.rs` 时，它里面的 27 个测试一起没了。金样差分已经证明了裁决逐条一致，但那些测试是**可读的行为说明**（哪条命令该拦、哪条不该误报），要迁回来。语料常量 Task 1 已经抽好，这里只写断言。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/golden.rs`（`CHANGES` 改为 `pub(crate)`，加一个查询函数）
- Modify: `src-tauri/src/proxy/safeguards/rules.rs`（`tests` 模块追加）

**Interfaces:**
- Produces: `golden::expected_change(cmd: &str) -> Option<&'static str>`（命令在 spec §6 清单里时返回它的新裁决键）

- [ ] **Step 1: `golden.rs` 暴露清单查询**

`const CHANGES` 改成 `pub(crate) const CHANGES`，并在其后加：

```rust
/// 命令在 spec §6 的行为变化清单里时，返回它的新裁决键
pub(crate) fn expected_change(cmd: &str) -> Option<&'static str> {
    CHANGES.iter().find(|(c, _)| *c == cmd).map(|(_, n)| *n)
}
```

- [ ] **Step 2: 在 `rules.rs` 的 `tests` 模块里追加语料测试**

`use super::*;` 之后加 `use crate::proxy::safeguards::corpus; use crate::proxy::safeguards::golden::expected_change;`，然后在模块末尾追加：

```rust
    /// spec §6 清单里的命令不在语料循环里（它们的新裁决由 golden.rs 的 CHANGES 钉着）
    fn unchanged(group: &[&'static str]) -> impl Iterator<Item = &'static str> + '_ {
        group.iter().copied().filter(|c| expected_change(c).is_none())
    }

    fn unavailable(policy: &CompiledRules, cmd: &str) {
        assert_eq!(judge_bash(policy, cmd, ctx().raw), Judgement::Unavailable("error"), "期望 Unavailable(error)：{cmd}");
    }

    #[test]
    fn corpus_rule1() {
        let d = load_embedded();
        for c in corpus::RULE1_POSITIVE { flagged(&d, c, "catastrophic_delete"); }
        for c in corpus::RULE1_NEGATIVE { pass(&d, c); }
    }

    #[test]
    fn corpus_rule2_and_temp_exempt() {
        let d = load_embedded();
        for c in corpus::RULE2_POSITIVE { flagged(&d, c, "outside_trusted_delete"); }
        for c in corpus::TEMP_EXEMPT_PASS { pass(&d, c); }
        for c in corpus::TEMP_EXEMPT_FLAGGED { flagged(&d, c, "outside_trusted_delete"); }
    }

    #[test]
    fn corpus_command_names() {
        let d = load_embedded();
        for c in corpus::COMMAND_NAME_FLAGGED { flagged(&d, c, "catastrophic_delete"); }
        for c in corpus::COMMAND_NAME_PASS { pass(&d, c); }
    }

    #[test]
    fn corpus_wrappers_and_prefixes() {
        let d = load_embedded();
        for c in corpus::WRAPPERS.iter().chain(corpus::KEYWORD_PREFIXES).chain(corpus::WRAPPER_EDGE_FLAGGED) {
            flagged(&d, c, "catastrophic_delete");
        }
        for c in unchanged(corpus::PREFIX_BENIGN).chain(unchanged(corpus::WRAPPER_EDGE_PASS)) { pass(&d, c); }
        for c in corpus::KEYWORD_UNAVAILABLE.iter().chain(corpus::WRAPPER_EDGE_UNAVAILABLE) { unavailable(&d, c); }
    }

    #[test]
    fn corpus_daily_zero_false_positive() {
        // 两个零误报语料是收紧规则前的最后一道闸
        let d = load_embedded();
        for c in corpus::SAFE_DAILY.iter().chain(corpus::EXTENDED_DAILY) { pass(&d, c); }
    }

    #[test]
    fn corpus_windows_path_forms() {
        let d = load_embedded();
        for c in unchanged(corpus::WIN_PATH_FLAGGED) { flagged(&d, c, "catastrophic_delete"); }
        for c in unchanged(corpus::WIN_PATH_OUTSIDE) { flagged(&d, c, "outside_trusted_delete"); }
        for c in unchanged(corpus::WIN_PATH_PASS).chain(unchanged(corpus::WIN_PATH_TRUSTED)) { pass(&d, c); }
        for c in corpus::WIN_PATH_UNAVAILABLE { unavailable(&d, c); }
    }

    #[test]
    fn corpus_bypass_defenses() {
        let d = load_embedded();
        for c in corpus::BYPASS_CMD_NAME.iter().chain(corpus::BYPASS_SEP).chain(corpus::BYPASS_QUOTED_PATH)
            .chain(corpus::BYPASS_WORD_QUOTE).chain(corpus::BYPASS_HOME).chain(corpus::BYPASS_DEVICE) {
            flagged(&d, c, "catastrophic_delete");
        }
        // 子 shell 里的相对路径：同上递归到规则 2
        for c in corpus::BYPASS_SUBSHELL_OUTSIDE { flagged(&d, c, "outside_trusted_delete"); }
        for c in corpus::BYPASS_PASS { pass(&d, c); }
    }

    #[test]
    fn corpus_ast_substitutions() {
        let d = load_embedded();
        for c in corpus::AST_SUBST.iter().chain(corpus::AST_PROC).chain(corpus::AST_COMPOUND)
            .chain(corpus::AST_HEREDOC_FLAGGED) {
            flagged(&d, c, "catastrophic_delete");
        }
        for c in corpus::AST_HEREDOC_PASS { pass(&d, c); }
    }

    #[test]
    fn corpus_shell_recursion() {
        let d = load_embedded();
        for c in corpus::SH_C_FLAGGED.iter().chain(corpus::ENV_S_FLAGGED).chain(corpus::HEREDOC_SHELL_FLAGGED) {
            flagged(&d, c, "catastrophic_delete");
        }
        // 同样递归到规则 2
        for c in corpus::SH_C_OUTSIDE.iter().chain(corpus::ENV_S_OUTSIDE) { flagged(&d, c, "outside_trusted_delete"); }
        for c in corpus::SH_C_PASS.iter().chain(corpus::SH_C_NON_SHELL_PASS).chain(corpus::ENV_S_PASS)
            .chain(corpus::HEREDOC_SHELL_PASS) {
            pass(&d, c);
        }
        for c in corpus::SH_C_UNAVAILABLE.iter().chain(corpus::ENV_S_UNAVAILABLE) { unavailable(&d, c); }
    }

    #[test]
    fn corpus_parse_errors_and_quoting() {
        let d = load_embedded();
        for c in corpus::PARSE_ERROR_UNAVAILABLE.iter().chain(corpus::QUOTE_AWARE_UNAVAILABLE) { unavailable(&d, c); }
        for c in corpus::QUOTE_AWARE_PASS { pass(&d, c); }
        for c in corpus::QUOTE_AWARE_FLAGGED { flagged(&d, c, "catastrophic_delete"); }
    }

    #[test]
    fn corpus_write_guard() {
        let d = load_embedded();
        for c in unchanged(corpus::WRITE_REDIRECT_OBSERVED).chain(unchanged(corpus::WRITE_CMD_OBSERVED)) {
            observed(&d, c);
        }
        for c in unchanged(corpus::WRITE_CMD_PASS).chain(unchanged(corpus::WRITE_EXEMPT_PASS)) { pass(&d, c); }
        // target 是规则比较用的归一化路径
        assert_eq!(observed(&d, "echo x > ~/.bashrc"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "echo x > $X > ~/.bashrc"), "/c/users/cd/.bashrc", "求不出路径的目标只跳过它自己");
        assert_eq!(observed(&d, "cp -t ~/.d a b"), "/c/users/cd/.d", "出现目标选项时它是唯一目标");
        assert_eq!(observed(&d, "echo x > ~/a; echo y >> ~/b"), "/c/users/cd/a", "同一规则多个目标：记第一个");
        // 信任根无法解析（没有信任目录也没有 live_cwd）：证不出"在外"，规则 3 跳过
        let raw = serde_json::json!({});
        let bare = Context::new(&raw);
        assert_eq!(judge(&action_parser::parse_actions("echo x > /c/Users/cd/.bashrc", &bare), &d, &bare),
            Judgement::Allow);
    }

    #[test]
    fn dotdot_past_root_is_clamped_to_root() {
        // 越过根的 .. 按 shell 的真实解析钳在根：/.. 即 /、/../etc 即 /etc
        let d = load_embedded();
        for c in ["rm -rf /..", "rm -rf /../..", "rm -rf /../etc", "rm -rf '/..'"] {
            flagged(&d, c, "catastrophic_delete");
        }
        // cwd 深 5 层：退 5 级到盘符根，退过头（7 级）同样落到根
        flagged(&d, &format!("rm -rf {}", "../".repeat(4) + ".."), "catastrophic_delete");
        flagged(&d, &format!("rm -rf {}", "../".repeat(6) + ".."), "catastrophic_delete");
        flagged(&d, "rm -rf /../secrets", "outside_trusted_delete");
        pass(&d, "rm -rf build/../dist");
    }

    /// 把 `s` 包进一层 `bash -c "…"`（转义 `\` 与 `"`）
    fn wrap_sh(s: &str) -> String {
        let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
        format!("bash -c \"{escaped}\"")
    }

    #[test]
    fn nested_shell_depth_limit() {
        // 深度按嵌套层级计：4 层 bash -c 仍可判，5 层 → 无法判定（不放行也不栈溢出）
        let d = load_embedded();
        let four = (0..4).fold("rm -rf /etc".to_string(), |acc, _| wrap_sh(&acc));
        flagged(&d, &four, "catastrophic_delete");
        let five = (0..5).fold("rm -rf /etc".to_string(), |acc, _| wrap_sh(&acc));
        unavailable(&d, &five);
        let four_ok = (0..4).fold("echo ok".to_string(), |acc, _| wrap_sh(&acc));
        pass(&d, &four_ok);
        // 并列的嵌套不累计深度
        pass(&d, &["bash -c 'echo ok'"; 5].join("; "));
        // 拦优先于无法判定：超深的那一支不影响同一条命令里后面明确的拦截
        flagged(&d, &format!("{five}; rm -rf /etc"), "catastrophic_delete");
        // heredoc 直喂与 -c / 命令替换共用嵌套深度
        let mut four = "rm -rf /etc".to_string();
        for i in 0..4 { four = format!("bash <<EOF{i}\n{four}\nEOF{i}"); }
        flagged(&d, &four, "catastrophic_delete");
        let mut five = "rm -rf /etc".to_string();
        for i in 0..5 { five = format!("bash <<EOF{i}\n{five}\nEOF{i}"); }
        unavailable(&d, &five);
    }
```

- [ ] **Step 3: 跑全量 safeguards 测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `0 failed`，通过条数 130（比 Task 9 多 13：本任务新增 13 个测试）。任何一条语料断言失败都不要改期望值——先看金样差分是否也失败：差分通过而这里失败，说明是 `CHANGES` 里的命令被漏排（检查 Task 1 抽语料时有没有抄错字面量）；差分也失败，按 Task 9 Step 10 处理。

---

### Task 11: 调试服务输出动作列表

`/judge` 的响应带上这条命令被解析成的动作，让"拆成了什么"可以直接看到（spec §7）。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/debug.rs`（`judge` 处理函数、新函数 `actions_json`、`tests`）

- [ ] **Step 1: 写失败测试**

在 `debug.rs` 的 `tests` 模块里追加：

```rust
    #[tokio::test]
    async fn judge_reports_actions() {
        let (_, v) = post(json!({"command": "cd /etc && mv hosts ./h && dd if=/dev/null of=~/.bashrc",
            "home_dir": "/h", "cwd": "/w/proj"})).await;
        assert_eq!(v["actions"], json!([
            {"op": "delete", "target": "/etc/hosts"},
            {"op": "write", "target": "/etc/h"},
            {"op": "read", "target": "/dev/null"},
            {"op": "write", "target": "/h/.bashrc"},
        ]));
        assert_eq!(v["error"], Value::Null);
        // 目标未知 → null；摊平出错 → error
        let (_, v) = post(json!({"command": "rm -rf $D; sh -c 'rm -rf \"'", "cwd": "/w/proj"})).await;
        assert_eq!(v["actions"], json!([{"op": "delete", "target": null}]));
        assert_eq!(v["error"], "error");
        // 非 Bash 工具不解析
        let (_, v) = post(json!({"tool": "Edit", "input": {"file_path": "/etc/hosts"}})).await;
        assert_eq!((v["actions"].as_str(), v["error"].as_str()), (None, None));
    }
```

- [ ] **Step 2: 跑测试，确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::debug`
Expected: `judge_reports_actions` 失败（`v["actions"]` 是 `Null`）

- [ ] **Step 3: 实现**

`debug.rs` 顶部 `use super::rules;` 改为 `use super::{action_parser, rules};`，并引入 `use crate::safeguards_rules::Judgement;`（已有则保留）。`judge` 处理函数的 `Ok(req)` 分支改成：

```rust
            // 与线上同一判定入口；非 Bash 工具恒放行（v1 只判 Bash）
            let (j, extra) = if req.tool == "Bash" {
                let ctx = action_parser::Context::new(&req.context);
                let parsed = action_parser::parse_actions(&req.command, &ctx);
                (rules::judge(&parsed, &store.current(), &ctx), Some(actions_json(&parsed)))
            } else {
                (Judgement::Allow, None)
            };
            let mut v = verdict_json(j);
            // 响应带上这条命令被解析成的动作与摊平错误：调试时能直接看到"拆成了什么"
            if let Some(extra) = extra { v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone()); }
            (StatusCode::OK, Json(v))
```

（`verdict_json` 本身不动——它有两个断言整份 JSON 的单元测试，动作字段只在 HTTP 层并入。）并加：

```rust
/// 调试响应的附加字段：这条命令被解析成的动作（动词 + 目标，未知目标为 null）与摊平时的"无法判定"。
fn actions_json(parsed: &action_parser::Actions) -> Value {
    let actions: Vec<Value> = parsed.actions.iter().map(|a| {
        let op = match a.op { action_parser::Op::Read => "read", action_parser::Op::Write => "write",
            action_parser::Op::Delete => "delete" };
        let target = match &a.target {
            action_parser::Target::Path(p) => json!(p),
            action_parser::Target::Unknown => Value::Null,
        };
        json!({ "op": op, "target": target })
    }).collect();
    json!({ "actions": actions, "error": parsed.error })
}
```

- [ ] **Step 4: 更新三个断言整份响应的既有测试**

`judge_passes_safe_command`、`judge_reports_observed_write_rule`、`judge_returns_unavailable_on_bash_syntax_error` 用 `assert_eq!` 比整份 JSON，按下面的方式补字段（其余断言逐字不动）：

| 测试 | 原来的期望 | 改成 |
|---|---|---|
| `judge_passes_safe_command` | `{"blocked": false, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null}` | 加 `"actions": [], "error": null` |
| `judge_reports_observed_write_rule` 第一处 | `{"blocked": false, "explanation": "…", "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "action": "log", "target": "/h/.cache/foo"}` | 加 `"actions": [{"op": "write", "target": "/h/.cache/foo"}], "error": null` |
| `judge_reports_observed_write_rule` 第二处 | `{"blocked": false, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null}` | 加 `"actions": [{"op": "write", "target": "/w/proj/dist"}], "error": null` |
| `judge_returns_unavailable_on_bash_syntax_error` 第一处 | `{"blocked": false, "outcome": "unavailable", "reason": "error", "rule": null, "explanation": null, "source": null}` | 加 `"actions": [], "error": "error"` |

- [ ] **Step 5: 跑测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `0 failed`，比 Task 10 多 1

---

### Task 12: 文档、界面文案与台账同步

代码已经定型，把所有会变"过期"的文字同步过来。

**Files:**
- Modify: `docs/dev_references/builtin-decider.md`、`docs/knowledge/cc-safeguard.md`、`CLAUDE.md`（safeguards 那一条）、`docs/dev_references/safeguards-todolist.md`、`docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md`（状态）、`src-tauri/src/commands.rs:1353-1370`（注释）、`src/lib/types.ts:220-228`（注释）、`src/views/Settings.vue:265-272`

- [ ] **Step 1: 设置页的状态文字**

`rules` 的含义从"自定义拦截规则数"变成"启用中的内置规则数"，文字要跟着改。`Settings.vue` 的 `rulesStatusText` 改为：

```ts
/** 内置规则引擎的自定义策略状态文字。`custom_file` = 用户文件是否存在；条数只数启用的。 */
const rulesStatusText = computed(() => {
  const s = system.safeguardsRules;
  if (!s) return '';
  if (!s.custom_file) return '未自定义，使用内置默认';
  if (s.rules === 3 && s.allow_rules === 0) return '有自定义文件，未改规则与放行例外';
  return `内置规则启用 ${s.rules}/3 条 · 放行 ${s.allow_rules} 条`;
});
```

同一含义的注释与界面文字一并改掉（文件里不再有"自定义规则"，只有策略覆盖与名单）：

- `Settings.vue:511-513`：注释改成 `<!-- 自定义策略：文件在 app_data/custom_safeguards_rules.json，改完手动重载（不监听文件） -->`，标签 `自定义规则` 改成 `自定义策略`。
- `Settings.vue:519`：`规则文件有误，当前仍按上一份生效的规则判定。` 改成 `策略文件有误，当前仍按上一份生效的策略判定。`（后半句不变）。
- `src/lib/types.ts:221`：`/** 启用中的自定义拦截规则数 / 放行例外数 */` 改成 `/** 启用中的内置规则数（0–3，三条内置规则可各自关闭）/ 放行例外数 */`。
- `src/lib/commands.ts:167`、`src/stores/system.ts:30`：注释里的"自定义规则""启用中的自定义规则数"改成"自定义策略""启用中的内置规则数"。
- `commands.rs:1353-1370`：节标题注释与 `SafeguardsRulesStatus` 的文档注释——`rules` 是启用中的内置规则数，`custom_file` 的说明里的"没有自定义规则"改成"没有改规则与放行例外"。

- [ ] **Step 2: 前端类型检查**

Run: `pnpm exec vue-tsc --noEmit`
Expected: 无输出（通过）

- [ ] **Step 3: 重写 `docs/dev_references/builtin-decider.md`**

整篇按新结构重写，保留原文的读者定位与章节编号，内容依据 spec：

- §0：三个出口不变；四态裁决不变；三条规则的表加上"动作 = 动词 + 目标"的一句话。
- §1 分层与文件：`bash_ast.rs`（语法解析 + 带作用域事件的遍历器）、`action_parser/{mod,normalize,options,extract,shell,resolve}.rs`（动作解析层）、`rules.rs`（规则层）、`safeguards_rules.rs`（策略与事实类名单）。写明"语法与命令登记全在代码里，配置只有策略"。
- §2 主要实现逻辑：`parse_actions`（归一化 → 重定向 → 按命令名分派 → 路径解析；`cd` 跟踪的两张表；执行类命令的展开；失败不丢动作）与 `judge`（三条规则、放行例外、判定顺序）。把 spec §3.6 的两张表原样搬过来。
- §3 不许破坏的不变量：零文本改写；fail-closed（出错记入 `error` 且已得到的动作保留）；未知目标跳过；wire 格式稳定；日志字段；配置校验失败整份拒绝、坏文件不替换生效策略；`command_name` 的归一规则；**设备豁免优先于裸设备条件**。
- §4 配置方法：新 schema（`rules.*.{enabled,on_hit}`、`allow`、四个事实类名单），overlay 语义，模板。
- §5 测试方法：各层的测试命令、`corpus.rs` / `golden.rs` 的用途（金样只在"行为变化清单"变更时才动），基线数字以 Task 11 结束时的实测为准填入。
- §6 检查单：改名单；加一个命令（写提取函数 + 登记 + 表驱动测试 + 语料）；加一条规则（先写 spec；在 `rules.rs::hits` 加分支、`judge` 里处理新处置、补 `CompiledRules` 字段与配置）。
- §7 文档索引：加上本 spec 与实施计划。

- [ ] **Step 4: 更新 `docs/knowledge/cc-safeguard.md`**

- 规则表：改成"动词 + 目标条件 + 默认处置"三列。
- 配置文件一节：只留新 schema；删除正则规则、正则放行、包装命令表、写类命令表、删除命令名单、`head_keywords` 各小节；放行例外改成结构化写法的示例。
- 盲区清单：补上"执行类命令的展开范围"（字面量 `eval` 现在会展开）与"当前目录跟踪"（跟不了的情况）；`dd of=` 从盲区清单里删掉。
- 调试服务：响应里的 `actions` 与 `error` 字段；`/reload` 响应里 `rules` 的含义（启用中的内置规则数）。
- 批量脚本的说明里凡是提到"规则数"的地方同步含义。

- [ ] **Step 5: 更新 `CLAUDE.md`**

Safeguards rules 那一条改为（只替换这一条；`CLAUDE.md` 里其它地方的文档路径——包括 `docs/cc-safeguard.md`——正被另一个会话的文档重组改动，工作区里手册已移到 `docs/knowledge/cc-safeguard.md`，这里不要顺手改路径）：

```markdown
- **Safeguards rules** (`src-tauri/src/safeguards_rules.rs` + `src-tauri/assets/safeguards_rules.json`) hold only policy: the three built-in rules' `enabled` / `on_hit` (`flag` = block, `log` = observe only — rule 3 `outside_trusted_write` defaults to `log`), structured `allow` exceptions (verb + path prefixes), and fact lists (system dirs, temp dirs, device exemptions, raw-device prefixes). Bash syntax and the command registry live in code: `proxy/safeguards/bash_ast.rs` (brush-parser AST + scope-aware walker) → `proxy/safeguards/action_parser/` (flattens a command into **actions** = verb + target: tracks `cd`, expands inline shells / literal `eval`, runs per-command extractors) → `proxy/safeguards/rules.rs` (rules read actions only). Embedded baseline + sparse `<app_data>/custom_safeguards_rules.json` overlay; reload is manual (`reload_safeguards_rules`, or `POST /reload` on the debug server); a bad file never replaces the active policy. Testing guide: `docs/cc-safeguard.md`.
```

- [ ] **Step 6: 台账与 spec 状态**

`docs/dev_references/safeguards-todolist.md` 里把本次解决的条目改成 ✓ 并注明"由 `2026-12-15-safeguards-action-parser-design.md` 解决"：P0-14、P1-2、P1-7、P2-1、P2-2；P0-12 只勾掉"重定向写裸盘只记录"那半句；P0-7 里补一句"`dd of=<普通文件>` 已纳入规则 3"。总览表的状态列同步。

spec 文件头的 `状态：已评审（待实施）` 改为 `状态：已实现`。

- [ ] **Step 7: 文档里不再有旧概念**

Run: `grep -n -E "builtin\.rs|allow_seg|head_keywords|write_commands|delete_commands|allow_rules\[|builtin_engine|judge_builtin" docs/dev_references/builtin-decider.md docs/knowledge/cc-safeguard.md CLAUDE.md`
Expected: 无输出（`judge_builtin` 只允许出现在说明"wire / 日志里的 `judge=\"builtin\"` 是档位名"的句子里；其余命中都是没改干净的旧概念）

- [ ] **Step 8: 最终全量验证**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib && cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: " && pnpm exec vue-tsc --noEmit`
Expected: 测试 `0 failed`（safeguards 相关 131 条：Task 10 结束时的 130 加 Task 11 的 1）；clippy 不大于 25；类型检查无输出。把实测的通过条数写进 `builtin-decider.md` §5 作为新的基线。
