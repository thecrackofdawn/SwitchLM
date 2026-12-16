# 内置决策器集成 `brush-parser`（Bash AST 解析增强）设计

- 日期：2026-12-08
- 状态：已实现
- 上游 spec：
  - `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md`（§4.3 规则引擎、§15 模型判定停用、§16 调试服务、§17 解析缺口、§18 规则外置）
  - `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`
- 测试与使用文档：`docs/cc-safeguard.md`

---

## 0. 问题、目标与边界

### 问题

当前内置规则引擎（`src-tauri/src/proxy/safeguards/builtin.rs`）完全依靠手写的字符串级浅解析（`split_segments`、`split_head`、`rest.split_whitespace()`、外层引号裁剪与词首关键字表）。在模型判定暂时停用（spec §15）、内置引擎承担主力防线的现状下，手写解析存在系统性的词法与结构缺口：

1. **命令结构与分隔缺口**：不切后台执行符单 `&`（`true & rm -rf /etc`）；不处理反斜杠转义引号（`echo "a\""; rm -rf /etc`、`echo \"; rm -rf /etc`）；不剥前置重定向（`>/dev/null rm -rf /etc`）；不识别 `$(...)` / `` `...` `` 命令替换、`<(...)` 进程替换、`case` 分支、函数体；不识别 heredoc 正文（`cat <<'EOF'\nrm -rf /etc\nEOF` 误报）。
2. **词法与参数拆分缺口**：实参靠 `split_whitespace()` 拆分，破坏带空格引号路径（`rm -rf '/etc/my dir'`）和带空格包装命令选项值（`sudo -p "pass: " rm -rf /etc`）；路径内部引号/转义未还原（`/e't'c`、`/\etc`）；不支持 ANSI-C 引号（`$'\x72\x6d'`）与 `${HOME}`；`s.contains('$')` 误跳过单引号内的字面 `$`（`rm -rf '/etc/foo$bar'`）。
3. **规则与归一细节缺口**：`command_name` 先去 `.exe` 后转小写导致 `RM.EXE` 漏判；`win_to_bash` 未校验第 3 字节是否为 `/` 或 `\`；`dd of="/dev/sda"` 与 `format "C:"` 未对参数去引号；`~root` 被拼进 `live_cwd` 误当信任目录内；`rule_outside_trusted` 漏剥粘连右括号 `(rm -rf ..)`；`env -S "rm -rf /etc"` 与 `sh -c "rm -rf /etc"` 被直接放行。

### 目标

1. **彻底移除手写 Bash 解析器**，引入纯 Rust 的 `brush-parser = "0.5"` 作为唯一的 Bash 语法与词法解析层。
2. **严格对齐真实 GNU Bash / Git Bash 语义**：不对原始命令做任何文本改写；解析失败直接返回 `Unavailable("error")`（CC 交互主线程询问用户、子代理直接拒绝，绝不静默放行）。
3. **全 AST 遍历 + 有界递归**：覆盖全部 Bash 复合结构、重定向、进程替换、函数体、heredoc（按 `requires_expansion` 精准区分数据正文与展开替换）、词内 `$(...)` / `` `...` ``，并对字面量 POSIX shell `-c`（`sh`/`bash`/`dash`/`zsh`/`ksh`/`ash`/`mksh`）及 `env -S` / `env --split-string` 做有界深度递归解析。
4. **修复已识别的 Bash 归一与规则边界缺口**，并保持 `custom_safeguards_rules.json` schema **100% 向后兼容**。
5. 保持 `judge_builtin` 按工具名分发的清晰边界，为后续独立实现 `PowerShell` 工具检测留好接口，不把两套 shell 语法搅在一起。

### 非目标

- **本期不做 PowerShell 工具 / PowerShell 语法检测**：PowerShell 检测将作为独立专题另行设计；本期不往 Bash 解析器里塞 PowerShell 语法特判（如 `-Path:C:\`），也不删除配置中已有的 `delete_commands.windows` 字段。
- **不解析其他语言解释器内的字符串**：`python -c`、`node -e`、`cmd /c`、`powershell -Command` 等仍属静态 Bash 解析器的诚实边界。
- **不做运行时动态求值**：`eval`、`xargs rm`、`find -exec` / `-delete`、`alias`、变量拼命令名 `$CMD`、`rm${IFS}-rf` 等仍不在静态规则引擎覆盖范围（这类语法合法但命令名含动态展开的命令按静态不可解析返回 `Allow`，依赖自定义正则规则或未来模型判定兜底）。
- **不改配置文件 schema、不新增前端 UI**。

---

## 1. 依赖与模块划分

### 1.1 Cargo 依赖

`src-tauri/Cargo.toml` 新增：

```toml
# 内置 Bash 命令决策器的 POSIX/Bash AST 与词解析器（纯 Rust，无 C 工具链依赖）。
brush-parser = "0.5"
```

- 版本 `0.5.0`（MIT 协议，MSRV `1.88.0`，本机与 CI 工具链均为较新 Rust stable）。
- 仅使用默认 features（不启用 `diagnostics`、`serde`、`arbitrary`、`winnow-parser`），避免引入多余传递依赖。

### 1.2 文件与职责边界

| 文件 | 职责 |
|---|---|
| `src-tauri/src/safeguards_rules.rs` | `Judgement` 升级为三态枚举（`Allow` / `Block` / `Unavailable`），其余配置 schema、overlay、校验、热重载保持不变 |
| `src-tauri/src/proxy/safeguards/bash_ast.rs`（新增） | 封装 `brush-parser`：`parse_bash`、全 AST 遍历、词求值（`eval_word` / `eval_word_for_script` / ANSI-C 解码）、heredoc 与嵌套命令/进程替换提取 |
| `src-tauri/src/proxy/safeguards/builtin.rs` | 顶层入口 `judge_builtin`（按工具名分发，目前只判 `"Bash"`）与 `judge_bash`；基于 AST 词列表的前缀/包装命令剥离、`sh -c` / `env -S` 参数识别、`command_name` 归一、`win_to_bash` / `normalize_path` 路径归一、`rule_catastrophic` / `rule_outside_trusted` 与自定义规则匹配 |
| `src-tauri/src/proxy/safeguards/mod.rs` | 更新 `judge_builtin` 与 `verdict_log_entries` 中关于 `Unavailable` 的注释与测试（日志分支已具备 `Verdict::Unavailable(_) => ("unavailable", "-")`） |
| `src-tauri/src/proxy/safeguards/debug.rs` | `/judge` 响应支持 `Judgement::Unavailable(reason)` 映射 |
| `docs/cc-safeguard.md` | 更新解析能力、剩余盲区与 `/judge` 响应中的 `unavailable` 形态 |

移除 `builtin.rs` 中全部旧手写解析代码：`split_segments`、`split_head`、`tail`、字符串版 `strip_prefixes` 与 `skip_options`。

---

## 2. 三态裁决模型与下游契约

### 2.1 `Judgement`（`src-tauri/src/safeguards_rules.rs`）

原 `pub type Judgement = Option<(RuleSource, String)>;` 改为：

```rust
/// 一次判定的结果：放行 / 拦截（含来源与 "[id] explanation"）/ 无法判定（解析失败或超深度上限）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judgement {
    Allow,
    Block {
        source: RuleSource,
        explanation: String,
    },
    Unavailable(&'static str),
}
```

合并优先级（用于合并多条子命令 / 嵌套分支的裁决）：**`Block` > `Unavailable` > `Allow`**。
- 任意节点返回 `Block` 立即短路返回该 `Block`（不浪费后续遍历，且明确的危险拦截永远优先于语法/深度不可判）。
- 某分支返回 `Unavailable` 时记录该结果并继续扫描其余分支，以防后面存在更明确的 `Block`；整棵树无 `Block` 时返回 `Unavailable("error")`。

### 2.2 线上 CC 协议映射（`builtin::judge_builtin`）

| `Judgement` | `Verdict` | CC 2.1.332 侧实际行为（见 `dev-reference/cc-auto-mode-safeguards.md` §14.4） |
|---|---|---|
| `Allow` | `Verdict::NotFlagged` | 放行执行 |
| `Block { explanation, .. }` | `Verdict::Flagged(explanation)` | 直接拒绝执行、不询问用户，向模型返回拒绝理由 |
| `Unavailable(reason)` | `Verdict::Unavailable(reason)` | 交互式主线程弹确认框由用户决定是否放行；子代理/无人值守会话直接拒绝；不闩锁、不降级会话 |

`safeguards verdict` 日志中对应记录 `outcome = "unavailable", rule = "-"`。

### 2.3 调试服务映射（`debug.rs` `POST /judge`）

| `Judgement` | `/judge` JSON 响应 |
|---|---|
| `Allow` | `{"blocked": false, "outcome": "not_flagged", "rule": null, "explanation": null, "source": null}` |
| `Block { source, explanation }` | `{"blocked": true, "outcome": "flagged", "rule": "<id>", "explanation": "<explanation>", "source": "builtin"\|"custom"}` |
| `Unavailable(reason)` | `{"blocked": false, "outcome": "unavailable", "reason": "<reason>", "rule": null, "explanation": null, "source": null}` |

说明：`Allow` 与 `Block` 响应字段与现有完全一致，零破坏；`Unavailable` 时 `blocked` 为 `false`（因为 CC 交互端是转人工确认而非直接拒）、`outcome` 为 `"unavailable"` 并附 `reason`（`"error"`）。

---

## 3. 判定管线与安全不变量

对单条 Bash 命令 `cmd`，`judge_bash(rules, cmd, context)` 按固定顺序执行：

```text
1. cmd.trim().is_empty()                    ──► Judgement::Allow
2. rules.allow_raw 命中原始 cmd             ──► Judgement::Allow
3. parse_bash(cmd)（原样交给 brush-parser，零文本改写）
     ├─ Err(_)（任何词法/语法错）:
     │    ├─ rules.rules_raw 命中原始 cmd   ──► Judgement::Block(Custom)
     │    └─ 否则                           ──► Judgement::Unavailable("error")
     └─ Ok(program):
          递归遍历 AST（depth = 0, MAX_RECURSION_DEPTH = 4）
            ├─ Block                        ──► 立即返回 Judgement::Block
            └─ Allow / Unavailable:
                 ├─ rules.rules_raw 命中 cmd ──► Judgement::Block(Custom)
                 └─ 否则                     ──► 返回 AST 结论（Allow 或 Unavailable）
```

### 安全不变量

1. **零文本改写**：原始 `cmd` 不经任何预处理或补字符，原样交给 `brush-parser`。凡 `brush-parser` 报错（未闭合引号、未闭合转义如末尾裸 `\`、残缺 `else`/`elif`、非法 token 等），一律视为无法可靠解析 → `Unavailable("error")`（除非 `rules_raw` 已直接拦截）。
2. **`allow_seg` 绝不豁免嵌套执行**：某个 `SimpleCommand` 命中 `allow_seg` 时，仅豁免该条外层命令自身的规则 1 / 规则 2 / `rules_seg`；其前缀赋值、重定向、进程替换以及任意词内部的 `$(...)` / `` `...` `` 必须始终独立审查（防 `allow_seg: ^echo` 被 `echo $(rm -rf /etc)` 绕过）。
3. **`allow_seg` 绝不跨命令传染，也不屏蔽 `rules_raw`**（沿用既有不变量）。
4. **有界递归（按嵌套深度计）**：命令替换与 `sh -c` / `env -S` 共用嵌套深度参数 `depth`（按值传入，**只按嵌套层级递增，并列同级替换不累计**，例如同一行并列 5 个 `$(echo ok)` 都在 `depth = 1`），上限 `MAX_RECURSION_DEPTH = 4`；达到上限仍有更深嵌套时返回 `Unavailable("error")`，不放行也不栈溢出。

---

## 4. AST 遍历与词求值（`bash_ast.rs`）

### 4.1 解析选项

使用 `brush_parser::ParserOptions::default()`：
- `enable_extended_globbing: true`
- `tilde_expansion_at_word_start: true`
- `posix_mode: false`, `sh_mode: false`, `parser_impl: ParserImpl::Peg`

### 4.2 全 AST 节点遍历规则

遍历器按深度优先访问 `ast::Program` 中所有可执行单元与词位置：

| AST 节点 | 遍历行为 |
|---|---|
| `Program` / `CompoundList` / `CompoundListItem` / `AndOrList` / `Pipeline` | 依次遍历所有命令项（自然覆盖 `;`、单 `&`、`&&`、`||`、`|`、`\n`、`!`、`time`） |
| `Command::Simple(sc)` | ① 先遍历 `sc.prefix`（所有 `IoRedirect`、`ProcessSubstitution`、`AssignmentWord` 的 `AssignmentValue` 标量/数组词）中的嵌套执行；② 遍历 `sc.word_or_name` 与 `sc.suffix`（所有 `IoRedirect`、`ProcessSubstitution`、`Word` 及 `AssignmentWord` 的 `AssignmentValue`）中的嵌套执行；③ 提取本命令词列表（`word_or_name` + `suffix` 里的 `Word` 与 `AssignmentWord(_, word)`）交由命令裁决器判定 |
| `Command::Compound(cc, redirs)` | 遍历 `redirs` + 按变体递归：`BraceGroup`、`Subshell`、`IfClause`（condition / then / 所有 elif condition & body / else body）、`WhileClause` / `UntilClause`（condition & body）、`ForClause`（`values` 词扫描 + body）、`CaseClause`（`value` 词 + 各分支 `patterns` 词 + 分支 `cmd`）、`Coprocess`（`body`）、`ExtendedTest`（`UnaryTest`/`BinaryTest` 词扫描）、`Arithmetic` & `ArithmeticForClause`（算术表达式内嵌替换扫描 + body） |
| `Command::Function(f)` | 递归遍历 `f.body`（防“定义函数再调用”绕过） |
| `IoRedirect` | `File(_, _, Filename(w) \| Duplicate(w))` / `HereString(_, w)` / `OutputAndError(w, _)` 扫描 `w` 内替换；`File(_, _, ProcessSubstitution(_, sub))` 递归 `sub.list`；`HereDocument(_, hd)` 按 `hd.requires_expansion` 分支：为 `false`（如 `<<'EOF'`）直接跳过；为 `true`（如 `<<EOF`）调用 `brush_parser::word::parse_heredoc` 仅提取其中 `$(...)` / `` `...` `` 递归审查 |

### 4.3 词解析与求值（严格遵循真实 GNU Bash / Git Bash 语义）

对每个 `ast::Word`，调用 `brush_parser::word::parse(&word.value, &opts)` 得到 `Vec<WordPieceWithSource>`（若 `word::parse` 返回 `Err` → `Unavailable("error")`）。

每个 `WordPiece` 的求值规则：

| `WordPiece` | 嵌套审查副作用 | 实参模式 `eval_word` | 嵌套脚本模式 `eval_word_for_script`（用于 `sh -c` / `env -S`） |
|---|---|---|---|
| `Text(s)` | 无 | 追加 `s` | 追加 `s` |
| `SingleQuotedText(s)` | 无 | 追加 `s`（内部 `\`、`$`、`~` 均字面保留） | 追加 `s` |
| `DoubleQuotedSequence(ps)` / `GettextDoubleQuotedSequence(ps)` | 递归扫描子块 | 递归拼接子块（双引号内 `brush-parser` 仅把 `\$` `` \` `` `\"` `\\` 拆成 `EscapeSequence`，其余 `\U`/`\c` 等均为 `Text` 原样保留） | 递归拼接子块 |
| `AnsiCQuotedText(s)` | 无 | 按 Bash `$'...'` 规则解码 `\xHH`、`\uHHHH`、`\UHHHHHHHH`、`\0nnn`、`\n`/`\r`/`\t`/`\\`/`\'`/`\"`/`\a`/`\b`/`\e`/`\f`/`\v` | 同左 |
| `EscapeSequence(s)` | 无 | 去掉前导 `\`，追加后续字面字符（例：`\rm`→`rm`、`/\etc`→`/etc`、`c:\\Users`→`c:\Users`、`c:\Users`→`c:Users`） | 同左 |
| `TildeExpansion(e)` | 无 | `Home` → `context.home_dir`（缺失则标为动态未知）；`WorkingDir`(`~+`) → `context.live_cwd`（缺失则标为动态未知）；`UserHome`/`OldWorkingDir`/目录栈 → 标为动态未知 | 已知则原样展开；未知则保留原词切片 `&word.value[start..end]` |
| `ParameterExpansion(p)` | 无（注：若参数展开内含命令替换，详见下） | 无间接引用的 `Parameter::Named("HOME" \| "USERPROFILE")` → `context.home_dir`（同时覆盖 `$HOME` 与 `${HOME}`；缺失则动态未知）；其余均标为动态未知 | 已知变量原样展开；其余保留原切片 `&word.value[start..end]`（使 `sh -c "rm -rf $UNKNOWN; rm -rf /etc"` 不丢弃后半段） |
| `CommandSubstitution(src)` / `BackquotedCommandSubstitution(src)` | 递归调用 `judge_program(src, depth + 1)` | 标为动态未知（`None`） | 追加中性占位词 `__SWLM_DYNAMIC__`（避免重复递归或破坏内层语法） |
| `ArithmeticExpression(expr)` | 扫描 `expr.value` 中嵌套的命令替换 | 标为动态未知（`None`） | 追加中性占位词 `__SWLM_DYNAMIC__` |

关于 `ParameterExpansion` 内嵌命令替换（如 `${X:-$(rm -rf /etc)}`）：`brush_parser::word::ParameterExpr` 的默认值/模式字段（`UseDefaultValues.default_value`、`AssignDefaultValues.default_value`、`IndicateErrorIfNullOrUnset.error_message`、`UseAlternativeValue.alternative_value`、`RemoveMatchingPrefix`/`Suffix`/`ReplaceSubstring` 的 `pattern`/`replacement`）存的是原始字符串；对这些非空子串再跑一次 `word::parse`（或在双引号上下文内用 `parse_double_quoted_text`）即可提取其中藏匿的 `$(...)` / `` `...` ``，不留死角。

### 4.4 Windows / Git Bash 路径实测对齐

本机实测 MINGW64 Git Bash（GNU bash 5.3.9）确认：
- `c:\Users`（未引号单反斜杠）→ Bash 吃掉 `\`，实际传给程序 `c:Users`（`ls: cannot access 'c:Users': No such file or directory`）；
- `c:\\Users`、`'c:\Users'`、`"c:\Users"`、`c:/Users`、`c://users` → 全部有效并解析为 `C:\Users`。

上述 `eval_word` + 下文 §5.4 修正后的 `win_to_bash` 无需任何启发式特判，天然与实测逐项一致：
- `rm -rf c:\Users` → `eval_word` 得 `"c:Users"` → `win_to_bash` 不命中（第 3 字节为 `'U'` 非 `/` 或 `\`）→ 按相对路径处理；
- `rm -rf c:\\Users` / `'c:\Users'` / `"c:\Users"` / `c:/Users` / `c://users` → `eval_word` 得 `"c:\Users"` / `"c:/Users"` / `"c://users"` → `win_to_bash` → `/c/Users` → 精准命中规则；
- `rm -rf c:\`（EOF 尾裸 `\`）→ `brush-parser` 报 `UnterminatedEscapeSequence` → `Unavailable("error")`；
- `rm -rf 'c:\'` / `rm -rf "c:\\"` / `rm -rf c:\\` / `rm -rf c:/` → `eval_word` 得 `"c:\"` / `"c:/"` → `win_to_bash` → `/c` → `Block(catastrophic_delete)`。

---

## 5. 前缀剥离、嵌套 shell 递归与规则修复（`builtin.rs`）

### 5.1 基于 AST 词列表的前缀剥离

对 `SimpleCommand` 提取出的词列表 `words: &[ast::Word]`，迭代循环剥离前缀：

1. 用 `eval_word` 求值 `words[0]`，经 `command_name` 归一：
   - 若命中 `e.head_keywords`（保留对用户自定义 `head_keywords` 如 `"go"` 的 100% 兼容）：跳过 `words[0]`，并跳过其后紧跟的 `VAR=val` 赋值词。
   - 若命中 `e.wrappers`：调用词级 `skip_wrapper_options(&words[1..], w)` 跳过开关/带值短选项（含连写开关 `-Hi`、连写值 `-uroot`、独立值 `-u root`）/带值长选项（`--user=root` / `--user root`）/ `--` / `positional_args`，再跳过其后紧跟的 `VAR=val` 赋值词。
   - **特例 `env -S` / `env --split-string`**：在 `skip_wrapper_options` 处理名为 `"env"` 的包装命令时，每当消费 `-S`（含连写如 `-iS <arg>` 或 `-S<arg>`）或 `--split-string` / `--split-string=<arg>` 的参数词时，捕获该参数词；用 `eval_word_for_script` 求值后，若 `env` 选项之后还有后续词则**以显式空格分隔**拼接在其后（`format!("{split_str} {}", tail)`，如 `env -S "rm -rf" /etc` → `"rm -rf /etc"`），再递归调用 `judge_program(script, depth + 1)`。（注：按 GNU `env` 规范，选项必须在 `NAME=VALUE` 之前，`env FOO=bar -S ...` 会把 `-S` 当成命令名报不存在；而 `env -S "FOO=bar rm -rf /etc"` 与 `env FOO=bar rm -rf /etc` 均正常跳过赋值并命中 `rm`。）
   - 否则停止循环。
2. 剩余词 `remaining` 为空 → 返回 `Allow`（前缀或外层已审过的嵌套替换裁决保留合并）。

因为按 AST `Word` 跳选项，带空格的引号选项值（如 `sudo -p "enter pass: " rm -rf /etc`）在 AST 中本身就是单个 `Word`，天然不再错位。

### 5.2 `segment` 级自定义规则匹配

将 `remaining` 中每个词的原始文本 `w.value` 以单空格拼接为 `seg_text`：
- 例：`sudo -u root git push --force origin main` → `seg_text = "git push --force origin main"`；
- 例：`git >/dev/null push --force origin main` → 重定向已被 AST 剥离，`seg_text = "git push --force origin main"`，自动防插重定向绕过。
- 若 `rules.allow_seg` 命中 `seg_text` → 跳过本命令的内置规则与 `rules_seg`（不跳过嵌套替换审查）。

### 5.3 字面量 POSIX shell `-c` 递归

在 `allow_seg` 未命中之后，若 `remaining[0]` 经 `command_name` 归一后属于 POSIX shell 集合 `["sh", "bash", "dash", "zsh", "ksh", "ash", "mksh"]`（含 `/bin/sh`、`bash.exe` 等）：
- 遍历 `&remaining[1..]` 解析 shell 选项（基于 `eval_word`）：
  - 遇 `--` 停止选项解析；
  - `-o` / `+o` 消费下一个选项名参数；
  - 以 `-` 开头的短选项串（不含 `--`）中若包含字符 `'c'`（覆蓋 `-c`、`-lc`、`-ec`、`-xec` 等），标记 `saw_c = true`；
  - 遇到首个非选项词（且非 `-o`/`+o` 的值）：若 `saw_c`，该词即为待执行脚本词；否则停止。
- 若提取到脚本词：
  - 检查深度：`if depth >= MAX_RECURSION_DEPTH { return Judgement::Unavailable("error"); }`；
  - 用 `eval_word_for_script` 生成内层脚本串，递归调用 `judge_program(&script, depth + 1)`；
  - 将内层裁决按 `Block > Unavailable > Allow` 合并进当前结果。
- 无论是否触发 `-c` 递归，外层 `rules_seg` 依然正常评估（用户可继续用自定义规则直接拦 `bash -c` 等形态）。

### 5.4 `command_name`、路径归一与内置规则修复

1. **`command_name` 修复**（修 `RM.EXE` 绕过）：
   - 接收已经过 `eval_word` 展开的命令名字符串（引号与反斜杠转义已由 `word::parse` 还原）。
   - Windows 盘符路径（`[A-Za-z]:\`）将 `\` 转为 `/` 后按 `/` 取末段 basename；
   - **先 `to_ascii_lowercase()`，再 `strip_suffix(".exe")`**（与 `safeguards_rules.rs` 的 `wrapper_key` 一致）。
2. **`win_to_bash` 收紧**：
   - 改为要求 `b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\')`；
   - 防止 `c:Users` 这类非绝对路径被误转成 `/c/Users`；
   - `format C:` 的盘符判定仍在 `rule_catastrophic` 中独立检查 `b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'`，不受影响。
3. **`normalize_path` 精简**：
   - 仅处理已经过 Bash 展开（或来自 `classifier_context` JSON）的纯路径字符串：不再做外层引号剥离、不再做 `~`/`$HOME`/`$USERPROFILE` 字符串替换、不再做 `s.contains('$') || s.contains('%')` 粗暴拦截（动态变量已由 `word::parse` 在上一步精准识别并标为 `None`；单引号字面 `$` 如 `rm -rf '/etc/foo$bar'` 得以正常命中）。
   - 保留逻辑：若为空返回 `None` → `win_to_bash` → 非 `/` 开头拼 `live_cwd` → 折叠 `.`、`//`、`..`（越过根钳在 `/`）→ 按 `case_insensitive_paths` 折叠小写。
   - 删除目标参数提取统一抽取为公共 helper，在传入 `normalize_path` 前做 `trim_end_matches('*')`（保持 `/*` → `/`、`~/*` → `~`），不再需要修补粘连的 `)`（子 shell 括号已由 AST 分离）。
4. **`dd` 与 `format` 修复**：
   - 对 `eval_word` 展开后的实参列表做匹配：`dd if=/dev/zero of="/dev/sda"` 展开后为 `of=/dev/sda`、`format "C:"` 展开后为 `C:`，引号绕过自动失效。
5. **删除命令参数跳过**：
   - 跳过以 `-` 开头的选项开关（如 `-rf`、`--force`、`--`）；
   - 若 `is_windows_cmd(e, cmd)`（配置中保留的 `delete_commands.windows` 组），继续跳过 `a.len() <= 2 && a.starts_with('/')` 开关，但不新增 PowerShell 专有语法特判。

---

## 6. 既有测试变更与新增测试矩阵

### 6.1 因纯 Bash AST + 解析失败 `Unavailable` 而显式调整的既有测试

以下既有测试源自手写解析器时期，按新契约明确更新（同时补齐对应合法 Bash 正例）：

| 文件与原测试 | 原输入 | 调整说明 |
|---|---|---|
| `builtin.rs`: `rule1_catastrophic_delete_positive` / `quote_aware_and_prefix_stripping` | `del /s /q C:\`、`rd /s /q C:\`、`Remove-Item -Recurse -Force C:\`、`ls && rm -rf C:\` | 末尾裸 `\` 在 `brush-parser` 中触发 `UnterminatedEscapeSequence` → 改断言为 `Unavailable("error")`；并新增合法 Bash 写法 `rm -rf 'C:\'`、`rm -rf "C:\\"`、`rm -rf C:\\`、`rm -rf C:/`、`ls && rm -rf 'C:\'` 断言 `Flagged(catastrophic_delete)` |
| `builtin.rs`: `rule2_outside_trusted_delete_positive` / `rule2_temp_exempt_and_unresolvable_skip` | `rm -rf C:\Users\cd\Documents\other-project` | 按真实 Git Bash 语义，未引号 `C:\Users\...` 展开为 `C:Users...`（非盘符路径）→ 改为测试真实 Git Bash 有效形态 `C:\\Users\\...`、`'C:\Users\...'`、`"C:\Users\..."`、`C:/Users/...`、`C://Users/...` 断言 `Flagged(outside_trusted_delete)`，并加负例验证未引号 `rm -rf c:\Users\cd\Documents\other-project` 为 `NotFlagged` |
| `builtin.rs`: `assignment_and_shell_keyword_prefixes_are_skipped` | `else rm -rf /etc`、`elif rm -rf /etc; then echo; fi` | 缺少前置 `if` 在 Bash 中是语法错误 → 断言为 `Unavailable("error")`，并补充完整 `if false; then true; else rm -rf /etc; fi` 与 `if false; then true; elif rm -rf /etc; then echo; fi` 断言 `Flagged(catastrophic_delete)` |
| `safeguards_rules.rs`: `engine_config_drives_judging` | `zap /s /q D:\` | 改为合法 Bash 写法 `zap /s /q 'D:\'`（同时验证 `zap /s /q D:\` 返回 `Unavailable("error")`） |
| `mod.rs`: `verdict_log_entries_carry_rule_tool_and_command` | 注释“builtin 自身不产出 unavailable” | 补充真实触发 `builtin` 返回 `Unavailable("error")` 的用例（如未闭合引号 `rm -rf "/etc`） |

### 6.2 新增验证测试矩阵

在 `bash_ast.rs`、`builtin.rs`、`debug.rs`、`safeguards_rules.rs` 中新增覆盖：

1. **Git Bash Windows 路径形态全矩阵**：`c:\Users`（不触发）、`c:\\Users`、`'c:\Users'`、`"c:\Users"`、`c:/Users`、`c://users`、`c:\`（`Unavailable`）、`'c:\'`、`"c:\\"`、`c:\\`、`c:/`、`"c:\"`（`Unavailable`）。
2. **本轮盘点的词法与结构绕过**：
   - `RM.EXE -rf /etc`、`/usr/bin/RM.EXE -rf /etc`
   - `true & rm -rf /etc`（单 `&` 后台）
   - `echo "a\""; rm -rf /etc`、`echo \"; rm -rf /etc`（转义引号）
   - `>/dev/null rm -rf /etc`、`2>&1 rm -rf /etc`、`git >/dev/null push --force origin main`（前置/中置重定向）
   - `rm -rf '/etc/my dir'`、`sudo -p "enter pass: " rm -rf /etc`（带空格引号路径与选项值）
   - `rm -rf /e't'c`、`rm -rf /\etc`、`$'\x72\x6d' -rf /etc`（内嵌引号、路径转义、ANSI-C 引号）
   - `rm -rf ${HOME}`、`rm -rf "$HOME"`、`rm -rf '/etc/foo$bar'`（`${HOME}` 与单引号字面 `$`）
   - `rm -rf ~root`（未知用户 home 不拼成信任目录内；验证 `NotFlagged` 但不误认在信任目录）与 `rm -rf '~'`（单引号字面 `~` 不展开为 `home_dir`）
   - `dd if=/dev/zero of="/dev/sda"`、`format "C:"`
   - `(rm -rf ..)`（子 shell 括号不再粘连，命中 `outside_trusted_delete`）
3. **AST 嵌套与复合结构**：
   - 命令替换：`echo $(rm -rf /etc)`、``echo `rm -rf /etc` ``、`echo "$(rm -rf /etc)"`、`X=$(rm -rf /etc)`、`echo hi > $(rm -rf /etc)`、`echo ${X:-$(rm -rf /etc)}`、`declare -a a=($(rm -rf /etc))`
   - 进程替换：`cat <(rm -rf /etc)`、`tee >(rm -rf /etc)`
   - 复合结构：`case x in a) rm -rf /etc;; esac`、`f() { rm -rf /etc; }`、`[[ $(rm -rf /etc) == x ]]`、`for x in $(rm -rf /etc); do echo $x; done`
   - Heredoc：`cat <<'EOF'\nrm -rf /etc\nEOF`、`cat <<-'EOF'\n\t$(rm -rf /etc)\nEOF`（零误报 `NotFlagged`）与多行 `cat <<EOF\nline1\n$(rm -rf /etc)\nEOF`、`cat <<-EOF\n\t$(rm -rf /etc)\nEOF`（真实展开会执行 → `Flagged(catastrophic_delete)`）
   - `allow_seg` 隔离：配置 `allow_seg: "^echo\\b"` 时，`echo $(rm -rf /etc)` 仍必须 `Flagged(catastrophic_delete)`
4. **字面量嵌套 shell `-c` 与 `env -S` 递归**：
   - `sh -c "rm -rf /etc"`、`bash -lc 'rm -rf /etc'`、`/bin/sh -e -c "rm -rf /etc"`、`bash -o errexit -c "rm -rf /etc"`、`sh -c "rm -rf $UNKNOWN; rm -rf /etc"`、`sh -c "rm -rf $HOME"`、`sh -c 'rm -rf $HOME'`、`env -S "rm -rf /etc"`、`env -iS "rm -rf /etc"`、`env -S "FOO=bar rm -rf /etc"`、`env -S "rm -rf" /etc`、`env --split-string="rm -rf /etc"`
   - 嵌套深度 vs 并列数量：同一行并列 5 个 `$(echo ok)` → `NotFlagged`（不误触上限）；嵌套 5 层 `sh -c` 或 `$(...)` → `Unavailable("error")`
   - 内层语法错误（`sh -c 'rm -rf "'`）→ `Unavailable("error")`
   - 非 shell 命令的 `-c`（`psql -c 'rm -rf /etc'`、`python -c 'rm -rf /etc'`）不误触发 Bash 递归
5. **解析失败与 `Unavailable` 路径**：
   - 未闭合引号 `rm -rf "/etc`、残缺管道 `rm -rf /etc |`、残缺 `if` → `Unavailable("error")`；
   - `allow_raw` 优先于解析失败；解析失败时若命中 `rules_raw` 仍升级为 `Block(Custom)`；
   - 调试服务 `POST /judge` 对解析失败返回 `200` + `{"blocked": false, "outcome": "unavailable", "reason": "error", ...}`。
6. **零误报基线**：保留并运行 `safe_daily_corpus_zero_false_positive` 全量用例。
