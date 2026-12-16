# 内置决策器集成 `brush-parser`（Bash AST 解析增强）Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用纯 Rust 的 `brush-parser = "0.5"` 彻底替换内置命令执行决策器中的手写 Bash 浅解析器，实现全 Bash AST 遍历、真实 GNU Bash / Git Bash 词求值、有界 `sh -c`/`env -S` 递归解析、解析失败转 `Unavailable("error")`，并修复已识别的词法与规则边界缺口。

**Architecture:** `safeguards_rules::Judgement` 升级为三态枚举（`Allow` / `Block` / `Unavailable`）；新增聚焦模块 `src-tauri/src/proxy/safeguards/bash_ast.rs` 封装 `brush-parser` 的程序解析、全 AST 遍历、词求值（实参模式 + 嵌套脚本模式 + ANSI-C 解码）与 heredoc/替换提取；`builtin.rs` 仅保留规则逻辑、基于 `Vec<ast::Word>` 的前缀/包装命令剥离、`sh -c`/`env -S` 识别与路径归一；`debug.rs` 与 `mod.rs` 适配 `Unavailable` 输出。

**Tech Stack:** Rust 2021 (MSRV 1.88+, 本机 1.97.1)、`brush-parser = "0.5"`（默认 features）、`serde_json`、`regex`、`axum`、`tokio`。

**Spec:** `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md`

## Global Constraints

- **零文本改写**：原始命令 `cmd` 原样交给 `brush-parser`，不做任何补字符/预处理；解析失败返回 `Judgement::Unavailable("error")`（除非 `rules_raw` 已明确命中拦截）。
- **零 PowerShell 特判、零配置破坏**：`custom_safeguards_rules.json` 的 schema（含 `delete_commands.windows`、`head_keywords`、`wrappers`、`scope: "segment"|"raw"`）100% 向后兼容；不在 Bash 解析器中引入 PowerShell 专有解析逻辑。
- **合并优先级**：`Block` > `Unavailable` > `Allow`；递归深度上限 `MAX_RECURSION_DEPTH = 4`（超深返回 `Unavailable("error")`）。
- **安全不变量**：`allow_seg` 仅豁免当前 `SimpleCommand` 自身，绝不豁免本命令内的 `$(...)` / `` `...` `` / `<(...)` / 重定向/赋值替换，也不跨命令传染或屏蔽 `rules_raw`。
- **仓库规范**：
  - **禁止运行 `cargo fmt`**（后端为手工紧凑风格；见项目记忆 `no-cargo-fmt-in-switchlm`）。
  - **禁止逐任务 `git commit`**（仓库约定仅在用户明确要求时提交，且提交信息不得含 `Co-Authored-By`）。
  - 跨平台（Windows + Linux）：测试与路径逻辑不硬编码平台分隔符；验证以 `cargo test --manifest-path src-tauri/Cargo.toml` 与 `cargo clippy --manifest-path src-tauri/Cargo.toml`（不引入新增 warning，基线 27 个）为准。

---

## File Map

| 文件 | 变更类型 | 职责 |
|---|---|---|
| `src-tauri/Cargo.toml` | Modify | 添加 `brush-parser = "0.5"`（默认 features） |
| `src-tauri/src/safeguards_rules.rs` | Modify | `Judgement` 升级为三态枚举 + 合并方法；更新调用处与 `zap` 测试 |
| `src-tauri/src/proxy/safeguards/bash_ast.rs` | Create | `parse_bash`、全 AST 遍历、词求值（`eval_word` / `eval_word_for_script` / `unescape_ansi_c`）、heredoc 与嵌套替换扫描 + 单元测试 |
| `src-tauri/src/proxy/safeguards/builtin.rs` | Modify | 删除手写解析器，接入 `bash_ast`，AST 词级前缀/包装命令剥离、`sh -c`/`env -S` 递归、修复 `command_name`/`win_to_bash`/`normalize_path`/`dd`/`format` + 全量绕过测试 |
| `src-tauri/src/proxy/safeguards/mod.rs` | Modify | 声明 `pub(crate) mod bash_ast;`；更新 `verdict_log_entries` 注释与 `Unavailable` 测试 |
| `src-tauri/src/proxy/safeguards/debug.rs` | Modify | `verdict_json` 支持 `Judgement::Unavailable(reason)` + 单元测试 |
| `docs/cc-safeguard.md` | Modify | 同步解析能力、盲区说明、`/judge` 的 `unavailable` 响应形态 |

---

### Task 1: 引入 `brush-parser` 依赖、三态化 `Judgement` 并适配 `debug.rs` / `mod.rs`

**Files:**
- Modify: `src-tauri/Cargo.toml:35-37`
- Modify: `src-tauri/src/safeguards_rules.rs:334-343, 658-670, 986-1060`
- Modify: `src-tauri/src/proxy/safeguards/debug.rs:21-66, 214-245`
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs:27-81`（仅适配新 `Judgement` 枚举，保持既有解析暂时编译通过）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs:199-205`

**Interfaces:**
- Produces (`src-tauri/src/safeguards_rules.rs`):
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub enum Judgement {
      Allow,
      Block { source: RuleSource, explanation: String },
      Unavailable(&'static str),
  }
  impl Judgement {
      pub fn is_block(&self) -> bool;
      /// 按 Block > Unavailable > Allow 合并：self 为 Block 时保持 self；other 为 Block 时取 other；
      /// 否则任一为 Unavailable 则取该 Unavailable；否则 Allow。
      pub fn combine(self, other: Self) -> Self;
  }
  ```
- Produces (`debug.rs::verdict_json`):
  - `Judgement::Allow` → `{"blocked": false, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null}`
  - `Judgement::Block { source, explanation }` → `{"blocked": true, "explanation": explanation, "outcome": "flagged", "rule": rule_of(&explanation), "source": "builtin"|"custom"}`
  - `Judgement::Unavailable(reason)` → `{"blocked": false, "explanation": null, "outcome": "unavailable", "reason": reason, "rule": null, "source": null}`

- [ ] **Step 1: 在 `src-tauri/Cargo.toml` 添加 `brush-parser = "0.5"`**

在 `src-tauri/Cargo.toml` 的 `regex = "1"` 下方追加：
```toml
# 内置 Bash 命令决策器的 POSIX/Bash AST 与词解析器（纯 Rust，无 C 工具链依赖）。
brush-parser = "0.5"
```

- [ ] **Step 2: 升级 `safeguards_rules.rs` 中的 `Judgement` 枚举并添加合并单测**

将 `src-tauri/src/safeguards_rules.rs:341-342` 的 `pub type Judgement = Option<(RuleSource, String)>;` 替换为：
```rust
/// 一次判定的结果：放行 / 拦截（含来源与 "[id] explanation"）/ 无法判定（解析失败或超递归上限）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judgement {
    Allow,
    Block { source: RuleSource, explanation: String },
    Unavailable(&'static str),
}

impl Judgement {
    pub fn is_block(&self) -> bool {
        matches!(self, Self::Block { .. })
    }

    /// 合并优先级：Block > Unavailable > Allow。
    pub fn combine(self, other: Self) -> Self {
        match (self, other) {
            (b @ Self::Block { .. }, _) | (_, b @ Self::Block { .. }) => b,
            (u @ Self::Unavailable(_), _) | (_, u @ Self::Unavailable(_)) => u,
            (Self::Allow, Self::Allow) => Self::Allow,
        }
    }
}
```
在 `safeguards_rules.rs` 测试区更新 `judge` 辅助函数及直接解包 `judge_bash` 的 6 处断言，并新增 `judgement_combine_precedence` 单元测试：
```rust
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
```
更新 `safeguards_rules.rs` 中 `judge` 辅助函数：
```rust
fn judge(rules: &CompiledRules, cmd: &str) -> Option<(RuleSource, String)> {
    match judge_bash(rules, cmd, &ctx()) {
        Judgement::Block { source, explanation } => Some((source, rule_of(&explanation).to_string())),
        Judgement::Allow | Judgement::Unavailable(_) => None,
    }
}
```
以及直接取 `explanation` 的断言处加一个辅助函数 `block_expl(j: Judgement) -> String`：
```rust
fn block_expl(j: Judgement) -> String {
    match j {
        Judgement::Block { explanation, .. } => explanation,
        other => panic!("期望 Block，得到 {other:?}"),
    }
}
```
替换 `safeguards_rules.rs:988, 1021-1022, 1051-1059` 为 `block_expl(...)` / `Judgement::Allow`。

- [ ] **Step 3: 适配 `builtin.rs`、`debug.rs`、`mod.rs` 对三态 `Judgement` 的映射**

1. `src-tauri/src/proxy/safeguards/builtin.rs`（过渡适配，Task 3 将重写函数体）：
   - `judge_builtin` 中映射：
     ```rust
     match judge_bash(rules, t.input.get("command").and_then(|c| c.as_str()).unwrap_or(""), context) {
         Judgement::Block { explanation, .. } => Verdict::Flagged(explanation),
         Judgement::Allow => Verdict::NotFlagged,
         Judgement::Unavailable(reason) => Verdict::Unavailable(reason),
     }
     ```
   - `judge_bash` 中所有 `return None` → `return Judgement::Allow`，`return Some((src, expl))` → `return Judgement::Block { source: src, explanation: expl }`，末尾 `hit(&rules.rules_raw, cmd)` 映射为 `Block` / `Allow`。
2. `src-tauri/src/proxy/safeguards/debug.rs`:
   - `judge` 中 `else` 分支改为 `Judgement::Allow`；
   - `verdict_json` 改为三分支匹配：
     ```rust
     fn verdict_json(j: Judgement) -> Value {
         match j {
             Judgement::Block { source, explanation } => json!({
                 "blocked": true,
                 "explanation": explanation,
                 "outcome": "flagged",
                 "rule": builtin::rule_of(&explanation),
                 "source": match source {
                     RuleSource::Builtin => "builtin",
                     RuleSource::Custom => "custom",
                 },
             }),
             Judgement::Allow => json!({
                 "blocked": false, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null,
             }),
             Judgement::Unavailable(reason) => json!({
                 "blocked": false, "explanation": null, "outcome": "unavailable",
                 "reason": reason, "rule": null, "source": null,
             }),
         }
     }
     ```
   - 在 `debug.rs` 测试区新增 `verdict_json_maps_unavailable` 单元测试：
     ```rust
     #[test]
     fn verdict_json_maps_unavailable() {
         let v = verdict_json(Judgement::Unavailable("error"));
         assert_eq!(v, json!({
             "blocked": false, "explanation": null, "outcome": "unavailable",
             "reason": "error", "rule": null, "source": null,
         }));
     }
     ```
3. `src-tauri/src/proxy/safeguards/mod.rs:202`：更新注释（builtin 解析失败或超递归深度时会产出 `Unavailable("error")`）。

- [ ] **Step 4: 运行测试验证编译、依赖拉取与零回归**

Run:
```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards
```
Expected: 全部现有测试 + `judgement_combine_precedence` + `verdict_json_maps_unavailable` PASS，且 `brush-parser 0.5.0` 编译成功。

---

### Task 2: 创建 `bash_ast.rs` — `brush-parser` 解析、词求值与全 AST 遍历

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/mod.rs:4-7`（声明 `pub(crate) mod bash_ast;`）
- Create: `src-tauri/src/proxy/safeguards/bash_ast.rs`

**Interfaces:**
- Consumes: `crate::safeguards_rules::Judgement`、`brush_parser::{ast, word, Parser, ParserOptions}`、`serde_json::Value`
- Produces (`crate::proxy::safeguards::bash_ast`):
  ```rust
  /// 命令替换与 shell -c / env -S 嵌套递归的最大深度；超深返回 Judgement::Unavailable("error")。
  pub(crate) const MAX_RECURSION_DEPTH: usize = 4;

  /// 原样调用 brush-parser 解析 Bash 脚本（零文本改写）。
  pub(crate) fn parse_bash(cmd: &str) -> Result<ast::Program, brush_parser::ParseError>;

  /// 词求值（实参/命令名模式，严格 GNU Bash 语义）：
  /// - Ok(Some(s)): 静态可确定字符串（引号/转义/ANSI-C/已知 ~ 与 $HOME/${HOME}/$USERPROFILE 已展开）
  /// - Ok(None): 含动态部分（未知变量、命令替换、算术展开、~user 等，或所需 home_dir/live_cwd 缺失）
  /// - Err(()): 词法解析失败（调用方应视作 Unavailable("error")）
  pub(crate) fn eval_word(word: &str, context: &Value) -> Result<Option<String>, ()>;

  /// 词求值（嵌套脚本模式，用于 sh -c / env -S）：
  /// - 静态与已知 $HOME/$USERPROFILE 正常展开；
  /// - 未知 ParameterExpansion 与未知 TildeExpansion 保留原切片（如 "$UNKNOWN"）；
  /// - 命令替换与算术展开替换为中性占位词 "__SWLM_DYNAMIC__"（外层遍历已独立审查过它们）。
  pub(crate) fn eval_word_for_script(word: &str, context: &Value) -> Result<String, ()>;

  /// 递归遍历 AST：
  /// 1. 覆盖全部复合命令、函数体、重定向、进程替换、展开型 heredoc、以及词/参数展开内的 $(...) / `...`；
  /// 2. 对每个 SimpleCommand，先独立审查其所有前缀/后缀/词内嵌套替换，再调用 `on_simple(words, depth)`；
  ///    因此外层 `allow_seg` 绝不会豁免任何嵌套命令替换；
  /// 3. 按 Block > Unavailable > Allow 合并全部子裁决，遇 Block 立即短路返回。
  pub(crate) fn walk_program<F>(
      program: &ast::Program,
      depth: usize,
      on_simple: &F,
  ) -> Judgement
  where
      F: Fn(&[ast::Word], usize) -> Judgement;
  ```

- [ ] **Step 1: 在 `mod.rs` 声明模块并创建 `bash_ast.rs` 骨架与测试（TDD 红灯）**

在 `src-tauri/src/proxy/safeguards/mod.rs` 顶部加入 `pub(crate) mod bash_ast;`。

创建 `src-tauri/src/proxy/safeguards/bash_ast.rs`，先写出核心公共签名（stub）及完整单元测试套件（覆盖词求值、Git Bash 反斜杠 6 种形态、ANSI-C、`${HOME}`、`~root`、`'/etc/foo$bar'`、heredoc `<<'EOF'` vs `<<EOF`、嵌套替换 `$(...)`/`` `...` ``/`<(...)`/`${X:-$(...)}`/`declare -a a=($(…))`、单 `&`、`\"`、前置重定向、函数体、`case`、递归深度超限）。

- [ ] **Step 2: 运行 `bash_ast` 测试确认编译进入红灯阶段**

Run:
```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards::bash_ast
```
Expected: FAIL（测试断言未通过）。

- [ ] **Step 3: 实现 `bash_ast.rs` 完整逻辑**

实现要点（所有细节已在 `brush-parser 0.5.0` 源码逐一验证）：

1. **`parse_bash(cmd: &str)`**：
   ```rust
   pub(crate) fn parse_bash(cmd: &str) -> Result<ast::Program, brush_parser::ParseError> {
       let opts = ParserOptions::default();
       let mut parser = Parser::new(std::io::Cursor::new(cmd), &opts);
       parser.parse_program()
   }
   ```

2. **`unescape_ansi_c(s: &str) -> String`**（解码 `$'...'` 内部转义）：
   - 逐字符扫描：遇 `\` 时按 Bash ANSI-C 规则处理 `\a`(`\x07`)、`\b`(`\x08`)、`\e`/`\E`(`\x1b`)、`\f`(`\x0c`)、`\n`、`\r`、`\t`、`\v`(`\x0b`)、`\\`、`\'`、`\"`、`\?`；
   - `\xH` / `\xHH`（1–2 位十六进制）→ `char::from(val as u8)`；
   - `\uHHHH`（1–4 位十六进制）与 `\UHHHHHHHH`（1–8 位十六进制）→ `char::from_u32(val)`；
   - `\0`..`\7`（1–3 位八进制）→ `char::from((val & 0xff) as u8)`；
   - `\cX` → `char::from((x.to_ascii_uppercase() as u8) ^ 0x40)`；
   - 其他 `\X` 原样保留 `\` + `X`。

3. **`eval_word` 与 `eval_word_for_script`**：
   ```rust
   fn eval_pieces(
       source: &str,
       pieces: &[word::WordPieceWithSource],
       context: &Value,
       script_mode: bool,
       out: &mut String,
   ) -> bool {
       for p in pieces {
           match &p.piece {
               word::WordPiece::Text(s) | word::WordPiece::SingleQuotedText(s) => out.push_str(s),
               word::WordPiece::AnsiCQuotedText(s) => out.push_str(&unescape_ansi_c(s)),
               word::WordPiece::EscapeSequence(s) => {
                   out.push_str(s.strip_prefix('\\').unwrap_or(s));
               }
               word::WordPiece::DoubleQuotedSequence(inner)
               | word::WordPiece::GettextDoubleQuotedSequence(inner) => {
                   if !eval_pieces(source, inner, context, script_mode, out) {
                       return false;
                   }
               }
               word::WordPiece::TildeExpansion(expr) => {
                   let resolved = match expr {
                       word::TildeExpr::Home => context.get("home_dir").and_then(|v| v.as_str()),
                       word::TildeExpr::WorkingDir => context.get("live_cwd").and_then(|v| v.as_str()),
                       _ => None,
                   };
                   if let Some(val) = resolved {
                       out.push_str(val);
                   } else if script_mode {
                       out.push_str(source.get(p.start_index..p.end_index).unwrap_or(""));
                   } else {
                       return false;
                   }
               }
               word::WordPiece::ParameterExpansion(expr) => {
                   let resolved = match expr {
                       word::ParameterExpr::Parameter {
                           parameter: word::Parameter::Named(name),
                           indirect: false,
                       } if name == "HOME" || name == "USERPROFILE" => {
                           context.get("home_dir").and_then(|v| v.as_str())
                       }
                       _ => None,
                   };
                   if let Some(val) = resolved {
                       out.push_str(val);
                   } else if script_mode {
                       out.push_str(source.get(p.start_index..p.end_index).unwrap_or(""));
                   } else {
                       return false;
                   }
               }
               word::WordPiece::CommandSubstitution(_)
               | word::WordPiece::BackquotedCommandSubstitution(_)
               | word::WordPiece::ArithmeticExpression(_) => {
                   if script_mode {
                       out.push_str("__SWLM_DYNAMIC__");
                   } else {
                       return false;
                   }
               }
           }
       }
       true
   }
   ```

4. **`walk_program` 与全 AST 递归遍历**：
   - 使用内部上下文 `struct Walker<'a, F> { on_simple: &'a F }`：
     - `walk_program(&self, program: &ast::Program, depth: usize) -> Judgement`
     - `walk_compound_list(&self, list: &ast::CompoundList, depth: usize) -> Judgement`
     - `walk_and_or_list(&self, list: &ast::AndOrList, depth: usize) -> Judgement`
     - `walk_pipeline(&self, pipe: &ast::Pipeline, depth: usize) -> Judgement`
     - `walk_command(&self, cmd: &ast::Command, depth: usize) -> Judgement`
     - `walk_compound_command(&self, cc: &ast::CompoundCommand, depth: usize) -> Judgement`
     - `walk_redirects(&self, redirs: Option<&ast::RedirectList>, depth: usize) -> Judgement`
     - `walk_redirect(&self, r: &ast::IoRedirect, depth: usize) -> Judgement`
     - `walk_assignment(&self, a: &ast::Assignment, depth: usize) -> Judgement`
     - `walk_word_substitutions(&self, raw: &str, depth: usize) -> Judgement`（调用 `word::parse`，遍历全部 `WordPiece`）
     - `walk_heredoc_substitutions(&self, raw: &str, depth: usize) -> Judgement`（调用 `word::parse_heredoc`）
     - `walk_pieces_substitutions(&self, pieces: &[word::WordPieceWithSource], depth: usize) -> Judgement`
     - `walk_parameter_expr_substitutions(&self, expr: &word::ParameterExpr, depth: usize) -> Judgement`（穷尽覆盖 `Parameter::NamedWithIndex.index` 及所有携带子串/算术表达式的 `ParameterExpr` 变体，包括 `UseDefaultValues`、`AssignDefaultValues`、`IndicateErrorIfNullOrUnset`、`UseAlternativeValue`、`Remove*Pattern`、`Uppercase*`、`Lowercase*`、`ReplaceSubstring`、`Substring`）
     - `walk_nested_script(&self, src: &str, depth: usize) -> Judgement`：
       ```rust
       fn walk_nested_script(&self, src: &str, depth: usize) -> Judgement {
           if src.trim().is_empty() { return Judgement::Allow; }
           if depth >= MAX_RECURSION_DEPTH { return Judgement::Unavailable("error"); }
           match parse_bash(src) {
               Ok(prog) => self.walk_program(&prog, depth + 1),
               Err(_) => Judgement::Unavailable("error"),
           }
       }
       ```
     - **关键细节 (`SimpleCommand`)**：
       1. 先合并 `prefix` 中所有 `IoRedirect`、`ProcessSubstitution`、`AssignmentWord(a, _)`、`Word(w)` 的嵌套替换；
       2. 合并 `word_or_name` 的嵌套替换，收集 `words.push(w.clone())`；
       3. 遍历 `suffix`：
          - `IoRedirect(r)` → `walk_redirect(r, depth)`
          - `ProcessSubstitution(_, sub)` → `walk_compound_list(&sub.list, depth)`
          - `Word(w)` → `walk_word_substitutions(&w.value, depth)` + `words.push(w.clone())`
          - `AssignmentWord(a, w)` → `walk_assignment(a, depth)` + `words.push(w.clone())`
       4. 若上述嵌套检查已 `Block`，立即短路返回；
       5. 若 `!words.is_empty()`，调用 `(self.on_simple)(&words, depth)` 并与嵌套结果 `combine`！
       6. **算术表达式内替换**：对 `UnexpandedArithmeticExpr.value`（出现于 `Arithmetic`、`ArithmeticForClause`、`ArithmeticExpression`、`Substring`），用 `word::parse_double_quoted_text(&expr.value, word::DoubleQuotedTextKind::WordInHereDocOrPrompt, &opts)` 提取其中嵌套的 `$(...)` / `` `...` `` / `${...}`（若解析失败则不崩溃，返回 `Unavailable("error")`）。

- [ ] **Step 4: 运行 `bash_ast` 测试确认全部通过**

Run:
```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards::bash_ast
```
Expected: PASS（全部词求值与 AST 遍历测试通过）。

---

### Task 3: 切换 `builtin.rs` 到 `bash_ast`、重构前缀剥离 + `sh -c`/`env -S` 递归 + 修复边界与全量回归测试

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs`
- Modify: `src-tauri/src/safeguards_rules.rs:1103-1105`（`zap /s /q D:\` 改为合法 Bash `'D:\'` 并补充 `D:\` → `Unavailable` 验证）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs:495-522`（补充 builtin 产出 `Unavailable("error")` 的日志断言）
- Modify: `src-tauri/src/proxy/safeguards/debug.rs`（新增 `/judge` 遇到未闭合引号返回 `unavailable` 的路由集成测试）

**Interfaces:**
- Consumes: `super::bash_ast::{parse_bash, walk_program, eval_word, eval_word_for_script, MAX_RECURSION_DEPTH}`
- Produces: 既有对外签名不变：
  - `pub(crate) fn judge_builtin(rules: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts`
  - `pub(crate) fn judge_bash(rules: &CompiledRules, cmd: &str, context: &Value) -> Judgement`
  - `pub(crate) fn rule_of(expl: &str) -> &str`

- [ ] **Step 1: 重写 `builtin.rs` 核心实现（彻底删除旧手写解析器）**

1. **删除旧函数**：`split_segments`、`split_head`、`tail`、字符串版 `strip_prefixes`、`skip_options`。
2. **新增 `judge_program` + 重写 `judge_bash`**：
   ```rust
   pub(crate) fn judge_bash(rules: &CompiledRules, cmd: &str, context: &Value) -> Judgement {
       if cmd.trim().is_empty() { return Judgement::Allow; }
       if hit(&rules.allow_raw, cmd).is_some() { return Judgement::Allow; }
       let ast_res = judge_program(rules, cmd, context, 0);
       if ast_res.is_block() { return ast_res; }
       if let Some(c) = hit(&rules.rules_raw, cmd) {
           return Judgement::Block {
               source: RuleSource::Custom,
               explanation: format!("[{}] {}", c.id, c.explanation),
           };
       }
       ast_res
   }

   fn judge_program(rules: &CompiledRules, cmd: &str, context: &Value, depth: usize) -> Judgement {
       if cmd.trim().is_empty() { return Judgement::Allow; }
       let Ok(prog) = bash_ast::parse_bash(cmd) else {
           return Judgement::Unavailable("error");
       };
       bash_ast::walk_program(&prog, depth, &|words, d| {
           judge_simple_command(rules, words, context, d)
       })
   }
   ```
3. **AST 词级前缀剥离（`strip_wrapper_words` + `skip_wrapper_options`）**：
   - `strip_wrapper_words` 返回 `StrippedWords<'a> { remaining: &'a [ast::Word], env_split_scripts: Vec<String>, unavailable: bool }`：
     - 每次循环用 `bash_ast::eval_word(&words[0].value, context)` 求值：
       - `Err(_)` → 记 `unavailable = true` 并停止；
       - `Ok(None)` → 无法静态确定首词，停止剥离；
       - `Ok(Some(word0))` → 计算 `name = command_name(&word0)`：
         - 命中 `e.head_keywords` 或 `looks_like_assignment(&word0)` → 跳过 `words[0]`，再跳过紧跟的赋值词；
         - 命中 `e.wrappers` → 调 `skip_wrapper_options(&words[1..], w, context)`（返回 `(next_slice, split_str_word, unavail)`）：
           - 若 `w.name == "env"` 且捕获到了 `-S` / `--split-string` 的参数值（支持 `-S <word>`、`-iS <word>`、`-S<inline>`、`--split-string <word>`、`--split-string=<inline>`）：用 `eval_word_for_script` 求值，并把 `next_slice` 剩余词原样以空格拼在后面（如 `env -S "rm -rf" /etc` → `"rm -rf /etc"`），压入 `env_split_scripts` 后立即置 `remaining = &[]` 并结束剥离（`next_slice` 已随 `-S` 合并进递归解析的完整命令，内层会完整执行 `allow_seg`/内置规则/`rules_seg`，不再把尾部实参单独误当作命令名）；
           - 跳过 `w.positional_args` 个词（但不跨出边界）；
           - 跳过紧跟的赋值词（用 `eval_word` 确认 `looks_like_assignment`）。
         - 否则停止循环。
   - **关键细节**：`skip_wrapper_options` 区分短选项连写（如 `-Hi`、`-uroot`、`-iS`）与长选项（`--user=root`、`--user root`、`--split-string=...`、`--split-string ...`），遇 `--` 消费 `--` 后立即返回剩余词切片。
4. **POSIX shell `-c` 脚本提取（`extract_shell_c_script`）**：
   - `const POSIX_SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "ash", "mksh"];`
   - 若 `POSIX_SHELLS.contains(&cmd_name.as_str())`，遍历 `&remaining[1..]`：
     - 求值每个选项词 `eval_word`；
     - 遇 `"--"` 消费后：若 `saw_c` 则下一词为脚本词，否则结束；
     - 遇 `"-o"` / `"+o"` 消费下一个选项名参数；
     - 以 `"-"` 开头且非 `"--"` 且长度 ≥ 2：若 `opt[1..].contains('c')` 则 `saw_c = true`；
     - 以 `"+"` 开头且长度 ≥ 2：视为 shell 开关跳过；
     - 首个非选项词：若 `saw_c` 返回 `Some(word)`，否则 `None`。
   - 对 `env_split_scripts` 与 `extract_shell_c_script` 提取出的脚本：
     - 检查 `if depth >= bash_ast::MAX_RECURSION_DEPTH { res = res.combine(Judgement::Unavailable("error")); }`；
     - 否则调用 `judge_program(&script, context, depth + 1)` 并 `combine`（遇 `Block` 立即短路）。
5. **`judge_simple_command` 裁决流程**：
   1. `strip_wrapper_words(e, words, context)` → 先执行 `env_split_scripts` 递归（若有），遇 `Block` 短路；
   2. 若 `remaining.is_empty()` → 返回当前累积裁决（`Allow` 或 `Unavailable`）；
   3. 构造 `seg_text = remaining.iter().map(|w| w.value.as_str()).collect::<Vec<_>>().join(" ")`；
   4. 若 `hit(&rules.allow_seg, &seg_text).is_some()` → 返回当前累积裁决（仅豁免本外层命令，已有的 `Unavailable` 或嵌套 `Block` 不丢失）；
   5. 用 `eval_word(&remaining[0].value, context)` 求值命令名：
      - 若 `Ok(Some(raw_cmd))`：
        - `cmd_name = command_name(&raw_cmd)`；
        - 若是 POSIX shell 且提取到 `-c` 脚本 → 递归 `judge_program`（遇 `Block` 短路）；
        - 逐个用 `eval_word` 求值 `&remaining[1..]` 得到 `Vec<Option<String>>`（若任一参数词法报错记 `Unavailable`）；
        - 跑 `rule_catastrophic(e, r, &cmd_name, &eval_args, context)` → 命中即返回 `Block(Builtin)`；
        - 跑 `rule_outside_trusted(e, &cmd_name, &eval_args, context)` → 命中即返回 `Block(Builtin)`；
      - 若 `Err(())` → 合并 `Unavailable("error")`；
   6. 跑 `hit(&rules.rules_seg, &seg_text)` → 命中即返回 `Block(Custom)`；
   7. 返回累积裁决。
6. **精确修复函数**：
   - `command_name(word: &str) -> String`：
     ```rust
     fn command_name(word: &str) -> String {
         let win_path = matches!(word.as_bytes(), [d, b':', b'\\', ..] if d.is_ascii_alphabetic());
         let name = if win_path { word.replace('\\', "/") } else { word.to_string() };
         let base = name.rsplit('/').next().unwrap_or(&name);
         let lower = base.to_ascii_lowercase();
         lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
     }
     ```
   - `win_to_bash(p: &str) -> Option<String>`：
     ```rust
     fn win_to_bash(p: &str) -> Option<String> {
         let b = p.as_bytes();
         if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\') {
             let drive = b[0].to_ascii_lowercase() as char;
             let rest = p[2..].replace('\\', "/");
             Some(format!("/{}/{}", drive, rest.trim_start_matches('/')))
         } else {
             None
         }
     }
     ```
   - `normalize_path(p: &str, context: &Value) -> Option<String>`：
     ```rust
     fn normalize_path(p: &str, context: &Value) -> Option<String> {
         if p.is_empty() { return None; }
         let mut s = win_to_bash(p).unwrap_or_else(|| p.to_string());
         if !s.starts_with('/') {
             let cwd = context.get("live_cwd").and_then(|v| v.as_str())?;
             let cwd = win_to_bash(cwd).unwrap_or_else(|| cwd.to_string());
             s = format!("{}/{}", cwd.trim_end_matches('/'), s);
         }
         let mut parts: Vec<&str> = Vec::new();
         for seg in s.split('/') {
             match seg {
                 "" | "." => {}
                 ".." => { parts.pop(); }
                 _ => parts.push(seg),
             }
         }
         let joined = format!("/{}", parts.join("/"));
         let ci = context.get("case_insensitive_paths").and_then(|v| v.as_bool()).unwrap_or(false);
         Some(if ci { joined.to_ascii_lowercase() } else { joined })
     }
     ```
   - 统一删除目标路径提取 helper `delete_target_paths(e, cmd, args, context) -> Vec<String>`（供 `rule_catastrophic` 和 `rule_outside_trusted` 共用）：跳过 `None`、`-` 开头选项、Windows 组的 `/x` 开关（`len <= 2 && starts_with('/')`），做 `trim_end_matches('*')` 后调 `normalize_path`。
   - `rule_catastrophic` 中 `dd` 和 `format` 在 `args: &[Option<String>]`（已 Bash 展开！）上检查 `of=` 和 `<alpha>:`。

- [ ] **Step 2: 更新既有测试（按 spec §6.1）并新增完整绕过回归矩阵（spec §6.2）**

1. 在 `builtin.rs` tests 中新增辅助断言 `unavailable(cmd: &str)`：
   ```rust
   fn unavailable(cmd: &str) {
       assert_eq!(run(cmd), Verdict::Unavailable("error"), "期望 Unavailable(error): {cmd}");
   }
   ```
2. 按 spec §6.1 调整 4 处既有测试（`del /s /q C:\`、`rd /s /q C:\`、`Remove-Item -Recurse -Force C:\`、`ls && rm -rf C:\` → `unavailable(...)` + 补 `'C:\'` / `"C:\\"` / `C:\\` / `C:/` 为 `flagged`；`rm -rf C:\Users\cd\Documents\other-project` 改为 Git Bash 有效形态 `C:\\Users\\...` / `'C:\Users\...'` / `"C:\Users\..."` / `C:/Users/...` / `C://Users/...`；残缺 `else`/`elif` 改 `unavailable` 并补完整 `if ... else ... fi` / `elif` 为 `flagged`）。
3. 按 spec §6.2 在 `builtin.rs` 新增以下具名测试组：
   - `git_bash_windows_path_forms_match_real_bash`
   - `bypass_lexical_and_quoting_defenses`（`RM.EXE`、单 `&`、`\"`、前置/中置重定向、带空格引号路径与包装选项、`/e't'c`、`/\etc`、`$'\x72\x6d'`、`${HOME}`、`'/etc/foo$bar'`、`~root`、`'~'`、`dd of="/dev/sda"`、`format "C:"`、`(rm -rf ..)`）
   - `bypass_ast_substitutions_compounds_and_heredocs`（`$(...)`、`` `...` ``、`"$(...)"`、`X=$(...)`、重定向内 `$(...)`、`${X:-$(...)}`、`declare -a a=($(…))`、`<(...)`、`>(...)`、`case`、函数体、`[[ $(...) == x ]]`、`for x in $(...)`、`<<'EOF'` 与 `<<-'EOF'` 不误报、多行 `<<EOF` 与 `<<-EOF` 内 `$(...)` 拦截、`allow_seg` 不豁免嵌套 `$(...)`）
   - `nested_shell_c_and_env_split_string_recursion`（`sh -c`、`bash -lc`、`/bin/sh -e -c`、`bash -o errexit -c`、`sh -c "rm -rf $UNKNOWN; rm -rf /etc"`、`sh -c "rm -rf $HOME"`、`sh -c 'rm -rf $HOME'`、`env -S "rm -rf /etc"`、`env -iS "rm -rf /etc"`、`env -S "FOO=bar rm -rf /etc"`、`env -S "rm -rf" /etc`、`env --split-string="rm -rf /etc"`、并列 5 个 `$(echo ok)` 放行、嵌套 5 层 → `Unavailable("error")`、内层语法错 → `Unavailable("error")`、`psql -c` / `python -c` 不误触发）
   - `parse_errors_return_unavailable_and_respect_raw_rules`（未闭合引号、残缺管道、残缺 `if`、`allow_raw` 优先于解析失败、解析失败时 `rules_raw` 仍升级为 `Flagged`）
4. 按 spec §6.1 更新 `safeguards_rules.rs:1104`（`zap /s /q 'D:\'` 断言 `catastrophic_delete`，并断言 `zap /s /q D:\` 返回 `Judgement::Unavailable("error")`）。
5. 按 spec §6.1 更新 `mod.rs:495-522`（真实传入未闭合引号命令，验证 `verdict_log_entries` 记录 `("Bash", "unavailable", "-", ...)`）。
6. 在 `debug.rs` 新增 `judge_returns_unavailable_on_bash_syntax_error` 集成测试：POST `{"command": "rm -rf \"/etc"}` → `200 OK` + `{"blocked": false, "outcome": "unavailable", "reason": "error", "rule": null, "explanation": null, "source": null}`。

- [ ] **Step 3: 运行全部 safeguards 与 rules 测试验证通过**

Run:
```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards
```
Expected: 全部测试 PASS（包括 `safe_daily_corpus_zero_false_positive`）。

---

### Task 4: 文档同步、全量测试与 Clippy 回归验证

**Files:**
- Modify: `docs/cc-safeguard.md`
- Modify: `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md`（状态更新为 `已实现`）

- [ ] **Step 1: 更新 `docs/cc-safeguard.md`**

同步以下章节：
1. 顶部实现说明：补充 `src-tauri/src/proxy/safeguards/bash_ast.rs` 与 `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md`。
2. 「测的是什么」与「自定义规则」末尾盲区说明：
   - 更新已由 `brush-parser` 覆盖的形态（`$(...)` / `` `...` `` / `<(...)`、heredoc 正文区分、`sh -c` / `bash -c` / `env -S` 字面量递归、带空格引号、单 `&`、前置重定向等）；
   - 保留真实剩余盲区（`PowerShell` 工具、非 Bash 解释器如 `python -c`/`node -e`/`cmd /c`/`powershell -Command`、`xargs rm`、`find -exec`/`-delete`、`eval`/`alias`/`$CMD`/`rm${IFS}-rf`）；
   - 修正 `home_relative_temp_dirs` 注释（不再因含 `$` 丢弃）。
3. 「手测」与「批量测试」：
   - 补充无法解析（`unavailable`）响应示例：`{"blocked": false, "explanation": null, "outcome": "unavailable", "reason": "error", "rule": null, "source": null}`，说明线上 CC 交互主线程会转为询问用户、子代理直接拒绝；
   - 更新 `cases.json` 示例（将 `"del /s /q C:\\"` 改为 `"rm -rf 'C:\\'"` 并补一条解析失败示例或保持清晰注释），并在 `judge_batch.py` 中对 `outcome == "unavailable"` 返回 `"unavailable"` 以便批量脚本可断言。
4. 「自动化测试」表补充 `safeguards::bash_ast` 与新增测试组。

- [ ] **Step 2: 运行全量后端测试与 Clippy**

Run:
```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo clippy --manifest-path src-tauri/Cargo.toml
```
Expected:
- `cargo test` 全量 PASS（0 failed）；
- `cargo clippy` warning 总数不超过仓库基线（27 warnings），本改动涉及的文件零新增 warning。

- [ ] **Step 3: 更新 spec 状态为 `已实现`**

将 `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md` 中 `- 状态：已确认` 更新为 `- 状态：已实现`。
