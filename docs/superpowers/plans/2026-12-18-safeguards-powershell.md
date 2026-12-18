# 内置决策器 PowerShell 支持 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给内置决策器加一个 PowerShell 语法前端 `ps_parser`：CC 的 `PowerShell` 工具调用与 Bash 命令里嵌的 `powershell` / `pwsh` 调用都解析成动作，交给**原样不动**的规则层裁决。

**Architecture:** `ps_ast.rs` 用 tree-sitter（wharflab `tree-sitter-pwsh` 语法 + 偏移不变预扫描，spec §2）把 PS 源码解析成语法树，全模块只有它接触 tree-sitter；`ps_parser/` 是与 `action_parser/` 平行的前端——遍历器沿树找 `command` 节点，按 PS 语义做参数绑定（`binder.rs`）、词求值（`eval.rs`）、路径归一（`paths.rs`），按 cmdlet 登记表（`extract.rs`）产出与 bash 侧**同一种** `Actions`，并跟踪 PowerShell 的位置（location，会话态）。`interp.rs` 按 `powershell` / `pwsh` 各自的命令行语义定位脚本，bash 侧与 PS 侧共用。规则层只多一个按工具名的分派。

**Tech Stack:** Rust 2021、`tree-sitter =0.26.13` + `tree-sitter-pwsh =0.38.1`（新增；生成的 C 源码由 `cc` 编译）、`base64 0.22`（新增为直接依赖，Cargo.lock 里已有）、既有的 `serde_json` / `tracing` / `axum`。

**Spec:** `docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md`（2026-12-18 修订版；计划里的每个语义决定都指向它的节号）

## Global Constraints

- **仓库规范**：禁止运行 `cargo fmt`（后端是手工紧凑风格，新代码同样写紧凑风格）；**不逐任务提交**（本仓库只在用户明确要求时提交；任务做完保持工作区改动即可）；提交信息不带 AI 署名。
- **验证命令**：
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`（整个子系统）
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`（PS 前端）
  - `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`（基线 **26**，2026-12-18 实测；只在最后一个任务对账——中间任务里还没接线的 `pub(crate)` 函数会临时报 dead-code，接线后消失）
- **改动前基线**（计划作者 2026-12-18 实测）：`cargo test … --lib safeguards` = **137 passed / 0 failed**。每个任务做完：0 failed，且原有 137 个一个不少。
- **规则层零改动**：`rules::judge`、`hits`、`allowed`、三条规则的文案与处置、`custom_safeguards_rules.json` 的 schema 一律不动。`rules.rs` 只改"按工具名分派"这一处。
- **wire 与判定日志不变**：`verdicts_to_results_json`、`log_builtin_verdicts` 的输出格式不动；日志的 `tool` 字段对 PowerShell 工具自然是 `"PowerShell"`。
- **失败语义与 bash 侧一致（宁可吵，不可静默漏判）**：解析不出、树里有 `ERROR` 节点、动态调用目标（`& $cmd`，spec §4.4 D-3）、嵌套超深、源码超长、实参嵌套超深 → `Actions.error` → `Unavailable("error")`；已得到的动作全部保留（拦 > 无法判定）。
- **不碰凭据**：测试不读 API key / keyring / 凭据管理器。本计划全程不需要跑外部命令。
- **跨平台**：Windows + Linux。PS 路径一律经 `ps_parser::paths` 归一，不写死分隔符。tree-sitter 是 C 源码，两个平台都由 `cc` 编译（仓库里 rusqlite 已经在编 C）。
- **链接陷阱**：只装这一份 PowerShell 语法 crate，**永远不要再加第二份**（airbus-cert 的
  `tree-sitter-powershell` 与 wharflab 的 `tree-sitter-pwsh` 的 C 符号同名——grammar 名都是
  `powershell`——同一二进制里会被链接器合并成其中一份，bake-off 时踩过：两份"候选"的输出
  逐字节相同）。
- **命名**（全计划统一，前后任务的代码靠这些名字对接）：
  - `ps_ast::{prepass(src) -> String, parse_ps(src) -> Result<Tree, ()>, Tree, Node, MAX_SRC_LEN = 64 * 1024, MAX_TREE_DEPTH = 256}`（`prepass` = 偏移不变预扫描，spec §2.1）
  - `Node::{kind, text, children, named_children, field, child_of_kind, is_error, has_error, has_descendant, start_byte, end_byte}`（`find` / `sexp` 仅测试）
  - `eval::{Val, Eval}`；`Val { Known(String), Bare(String), Unknown }`、`Val::as_known() -> Option<String>`；`Eval::new(src, ctx)`、字段 `src` / `ctx` / `too_deep`；`Eval::{value(n, lvl) -> Option<String>, values(n, lvl) -> Vec<Val>, word(n, lvl) -> Option<String>, flat_args(elements, lvl) -> Vec<Option<String>>}`
  - `paths::{resolve_ps(operand, cwd, ctx) -> Option<String>, glob_target(operand, cwd, ctx) -> Target, literal_target(…) -> Target, join(dir, name) -> String}`
  - `binder::{P { Switch, Value }, Cmdlet { params, positional }, COMMON, Bound { named, positional, what_if, redirect_writes }, Slots, bind(spec, elements, ev, lvl) -> Bound, slots(&Bound, &Cmdlet) -> Option<Slots>}`；`Bound::has(name) -> bool`；`Slots::{get(name) -> &[Val], first(name) -> Option<&Val>}`
  - `extract::{Kind, Entry { spec, kind }, lookup(name) -> Option<&'static Entry>}`；`Kind::{Extract(fn), SetLocation, PushLocation, PopLocation, InvokeExpression}`
  - `interp::{Host { WindowsPowershell, Pwsh }, Where { Script, ScriptOne, Encoded, Stdin, File, None }, WorkDir { None, At(usize), Unknown }, Scanned { kind, at, workdir }, DYNAMIC, host_of(name) -> Option<Host>, scan(host, toks) -> Result<Scanned, ()>, decode_encoded(b64) -> Option<String>}`
  - `ps_parser::{parse_actions(src, ctx) -> Actions, run(src, ctx, cwd, depth) -> Outcome}`；`Outcome { actions, error, cwd, dir_fns }`
  - `rules::{parse_tool(tool, command, ctx) -> Option<Actions>}`（Bash → bash 前端、PowerShell → PS 前端、其余 None；线上与调试服务共用）
- **已实测事实**（计划作者 2026-12-18 验证过，实现时不必重测；出处：bake-off 台 + Windows PowerShell 5.1.26100 / pwsh 7.7.1 探针）：
  - **tree-sitter 0.26.13 的 Rust API**：`Parser::new()`、`parser.set_language(&Language) -> Result<(), _>`、`parser.parse(src, None) -> Option<Tree>`、`tree.root_node()`；`tree_sitter::Node` 是 `Copy`，有 `kind() -> &'static str`、`utf8_text(src.as_bytes())`、`child_count()`、`child(i) -> Option<Node>`、`child_by_field_name(name) -> Option<Node>`、`is_named()`、`is_error()`、`is_missing()`、`has_error()`、`start_byte()` / `end_byte()`、`to_sexp()`。**匿名节点**（标点、运算符）的 `kind()` 就是它的字面文本（`","`、`"'"`、`"\""`、`"\"\""`、`"&"`、`":"`），`is_named()` 为假。
  - **语法包**：`tree_sitter_pwsh::LANGUAGE`（`.into()` 成 `tree_sitter::Language`）。树形态见附录 A，都是真实 dump（wharflab 0.38.1）。
  - **偏移不变预扫描**（spec §2.1，在 `parse_ps` 第一步）：独立 `--` → `-q`；连写引号选项值
    `--opt="a b"` / `--opt='a b'` 里参数 token 带不动的字符（空白与 `{ } ( ) ; , | & . [ :`）→
    `x`。每处 1 字节换 1 字节、全 ASCII → 改写文本与原文逐字节等长。**树按改写文本建，文本提取
    一律用原文**（`Eval.src` 必须是原文）：下游从原文取到的是 `--`、`my file.txt` 等真实文本。
  - **wharflab 参数 token 字符表**：`command_parameter = /-+/ + 首字符 + 尾字符*`，尾字符 =
    除 `{ } ( ) ; , | & . [ :` 与空白外的全部字符——`= " ' / % $` 都在 token 内。因此
    `-Recurse=$true` 整词是一个 `command_parameter`（绑定器按"含 `=` → 位置实参"处理），
    `--format=%H` 也是整词。冒号不在表内 → `-Path:C:\` = 参数 + `command_argument_sep(":")` + 值
    （与 airbus 相同的 sep 形态，`bind` 的冒号检测不变）。
  - **tree-sitter 自身不递归**：256KB 小栈线程上解析 2 万层括号不溢出（两候选同）。日常命令
    最大树深 40；wharflab 一层括号占 4 层树深（airbus 12 层）。
  - **PS 语义**（两版本一致，除非注明）：见附录 B。
  - **977 条语料的解析真值**：`testdata/ps_corpus.txt` 已入库（原 514 + 本日补充 463）；55 条
    必须解析失败（18 条真 PS 也拒绝 + 21 条原语料语法缺口 + 16 条补充语料缺口，ID 见 Task 1
    的 `ps_corpus.rs`），其余 922 条必须无 error。

## 文件总览

```
src-tauri/Cargo.toml                                   修改：三个依赖
src-tauri/src/proxy/safeguards/mod.rs                  修改：声明 ps_ast / ps_parser / ps_corpus
src-tauri/src/proxy/safeguards/ps_ast.rs               新增：tree-sitter 封装
src-tauri/src/proxy/safeguards/ps_corpus.rs            新增（仅测试）：语料回归
src-tauri/src/proxy/safeguards/testdata/ps_corpus.txt  已入库：977 条语料（514 + 463 补充）
src-tauri/src/proxy/safeguards/ps_parser/mod.rs        新增：入口、遍历器、位置状态机
src-tauri/src/proxy/safeguards/ps_parser/eval.rs       新增：词求值
src-tauri/src/proxy/safeguards/ps_parser/paths.rs      新增：PS 路径 → 归一化路径
src-tauri/src/proxy/safeguards/ps_parser/binder.rs     新增：PS 参数绑定器
src-tauri/src/proxy/safeguards/ps_parser/extract.rs    新增：cmdlet 登记表与别名
src-tauri/src/proxy/safeguards/ps_parser/interp.rs     新增：powershell / pwsh 命令行定位
src-tauri/src/proxy/safeguards/action_parser/mod.rs    修改：command() 加 powershell / pwsh 分支
src-tauri/src/proxy/safeguards/rules.rs                修改：parse_tool + judge_tools 按 "PowerShell" 分派
src-tauri/src/proxy/safeguards/debug.rs                修改：/judge 改用 rules::parse_tool
docs/dev_references/builtin-decider.md                 修改
docs/knowledge/cc-safeguard.md                         修改
CLAUDE.md                                              修改：safeguards 段落
docs/dev_references/safeguards-todolist.md             修改：P0-9 标注
```

任务顺序即依赖顺序：1（语法树）→ 2、3、4、5、6（五个纯函数模块，彼此通过 Task 7 汇合）→ 7（遍历器）→ 8（工具入口）→ 9（Bash 内嵌口）→ 10（文档与全量验证）。

---

### Task 1: 依赖、`ps_ast.rs`（含预扫描）与语料回归

把 tree-sitter 接进来：**偏移不变预扫描**（spec §2.1）+ 语法树封装成 `ps_ast`，并用 977 条语料钉住"解析成功 / 失败"的真值。

**Files:**
- Modify: `src-tauri/Cargo.toml`（`brush-parser` 那一行之后）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs:4-13`（模块声明区）
- Create: `src-tauri/src/proxy/safeguards/ps_ast.rs`
- Create: `src-tauri/src/proxy/safeguards/ps_corpus.rs`
- Already present: `src-tauri/src/proxy/safeguards/testdata/ps_corpus.txt`（977 条）

**Interfaces:**
- Produces: `ps_ast::prepass`、`ps_ast::parse_ps`、`ps_ast::Node` 的全部方法、`MAX_SRC_LEN`、`MAX_TREE_DEPTH`（签名见 Global Constraints）。Task 2–7 全靠它们。

- [ ] **Step 1: 加依赖**

在 `src-tauri/Cargo.toml` 里 `brush-parser = "0.5"` 的下一行插入：

```toml
# 内置决策器的 PowerShell 语法前端：tree-sitter 运行时 + wharflab 语法（生成的 C 源码由 cc 编译）。
# 版本 pin 死：升级走显式变更 + 语料回归（docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md §2）。
# 只装这一份 PowerShell 语法：其他 PS 语法 crate 的 C 符号与之同名，同链会合并（Global Constraints 的链接陷阱）。
tree-sitter = "=0.26.13"
tree-sitter-pwsh = "=0.38.1"
# powershell -EncodedCommand 的 base64 解码（Cargo.lock 里已有的间接依赖，不新增版本）
base64 = "0.22"
```

- [ ] **Step 2: 声明模块**

`src-tauri/src/proxy/safeguards/mod.rs` 的模块声明区，在 `pub(crate) mod prompt;` 之后加两行（保持该区的字母序观感即可）：

```rust
pub(crate) mod ps_ast;
#[cfg(test)]
pub(crate) mod ps_corpus;
```

- [ ] **Step 3: 确认语料在位**

Run: `grep -c '^%%%' src-tauri/src/proxy/safeguards/testdata/ps_corpus.txt`
Expected: `976`（977 条记录、976 个分隔符；记录数 = 分隔符数 + 1）。

- [ ] **Step 4: 写失败的测试**

新建 `src-tauri/src/proxy/safeguards/ps_corpus.rs`：

```rust
//! PowerShell 语料回归：977 条原样入库（bake-off 对抗语料 514 + 日常/变量路径/`--`/重定向补充 463），
//! 以真 PowerShell 解析器（Windows PowerShell 5.1 与 pwsh 7 的 `[Parser]::ParseInput`）的裁决为真值。
//! 只供测试使用。spec: docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md §2 / §10。

use super::ps_ast;

const CORPUS: &str = include_str!("testdata/ps_corpus.txt");

/// 一条语料：首行 `# ID`，其后是源码；记录之间用 `%%%` 分隔
pub(crate) struct Case {
    pub id: String,
    pub src: String,
}

/// 按行切分（对 CRLF 检出同样成立）
pub(crate) fn cases() -> Vec<Case> {
    let mut records: Vec<Vec<&str>> = vec![Vec::new()];
    for line in CORPUS.lines() {
        if line.trim_end() == "%%%" { records.push(Vec::new()); } else { records.last_mut().unwrap().push(line); }
    }
    records.into_iter().filter(|r| !r.is_empty()).map(|r| {
        let head = *r.first().expect("语料非空");
        assert!(head.starts_with("# "), "语料以 `# ID` 开头：{head:?}");
        Case { id: head[2..].trim().to_string(), src: r[1..].join("\n") }
    }).collect()
}

/// 真实 PowerShell（两个版本一致）也拒绝的输入：必须解析失败
const INVALID_PS: &[&str] = &[
    "T04", "T05", "T06", "T08", "T11", "R01", "R02", "R03", "R04", "R05", "R06", "R07", "R08", "R09", "R10",
    "R11", "N85", "P10",
];

/// 合法的 PowerShell 7、但语法包（含预扫描）不认的输入（spec §2.2 的缺口表）：目前同样解析失败
/// → Unavailable。语法升级修好了哪一条，回归测试就会提示把它从这张表挪走。
/// 原始对抗语料 21 条 + 补充语料 16 条：
/// - G/J/K = 2026-12-18 补充批（独立 `--`、智能体日常、重定向与路径形态）
const GRAMMAR_GAPS: &[&str] = &[
    // 原始 514 条里的缺口（21）
    "D44", "D46", "T47", "T50", "V02", "F05", "F11", "S02", "S06", "S07", "L23", "M38", "C08", "C22", "C29",
    "N51", "A07", "B06", "B08", "B19", "B57",
    // 补充批里的缺口（16）
    "G004", "G005", "G030", "G031", "G033", "G034", "G035", "G056", "G058", "G059", "G068", "J064", "J129",
    "J134", "J183", "K057",
];

/// 这条语料是否应当解析失败
pub(crate) fn expect_error(id: &str) -> bool {
    INVALID_PS.contains(&id) || GRAMMAR_GAPS.contains(&id)
}

#[test]
fn corpus_parse_validity_matches_real_powershell() {
    let cases = cases();
    assert_eq!(cases.len(), 977, "语料条数");
    let mut seen = std::collections::HashSet::new();
    let mut wrong = Vec::new();
    for c in &cases {
        assert!(seen.insert(c.id.as_str()), "语料 ID 重复：{}", c.id);
        let has_error = ps_ast::parse_ps(&c.src).map(|t| t.root().has_error()).unwrap_or(true);
        if has_error != expect_error(&c.id) {
            wrong.push(format!("{}：{}", c.id, if has_error { "解析失败" } else { "解析成功" }));
        }
    }
    assert!(wrong.is_empty(), "解析结果与真 PowerShell 不一致：\n{}", wrong.join("\n"));
}
```

- [ ] **Step 5: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib ps_corpus`
Expected: 编译失败，`unresolved import: super::ps_ast`（模块还不存在）。首次构建会下载 tree-sitter 三个 crate 并编译 wharflab 语法的 parser.c，多等一会。

- [ ] **Step 6: 实现 `ps_ast.rs`**

新建 `src-tauri/src/proxy/safeguards/ps_ast.rs`：

```rust
//! PowerShell 语法树封装（tree-sitter + wharflab 语法 `tree-sitter-pwsh`）。
//! spec: docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md §2 / §2.1。
//! 整个决策器里只有本文件接触 tree-sitter；`ps_parser` 只认 `Node`。
//!
//! 偏移不变预扫描（`prepass`）：wharflab 语法的两类词法盲区（独立 `--`、原生选项的连写引号值）
//! 在进解析器之前做 1:1 字节改写。每处恰好 1 字节换 1 字节且都是 ASCII，因此改写文本与原文
//! 逐字节等长、语法树偏移在两份文本上通用——**树按改写文本建，文本提取用原文**（`Eval.src`
//! 是原文），下游拿到的仍是 `--`、`my file.txt` 等真实文本。

/// 源码长度上限：病态输入的解析耗时与错误恢复开销没有上界，超长直接按"无法判定"处理
/// （实测解析近似线性、300 KB 最坏约 0.2–0.6 秒；真实命令不到 2 KB）
pub(crate) const MAX_SRC_LEN: usize = 64 * 1024;

/// 遍历树深上限：日常命令的最大树深是 40，一层括号占 4 层；超限即无法判定。
/// tree-sitter 自身不递归（256 KB 小栈上解析 2 万层括号无恙），这里防的是 ps_parser 自己的递归
pub(crate) const MAX_TREE_DEPTH: usize = 256;

/// 预扫描：两类改写（spec §2.1）。返回与 `src` 逐字节等长的副本；一切替换都是 ASCII 单字节。
pub(crate) fn prepass(src: &str) -> String {
    let mut b = src.as_bytes().to_vec();
    let n = b.len();
    // 参数 token 带不动的字符（wharflab 的 command_parameter 尾字符表取反）：空白 + 语法标点。
    // 连写引号值里出现这些字符会把 token 切断（`--output='my file.txt'` 断在空格、`.txt'` 断在点）
    const BREAKS: &[u8] = b"{}();,|&.[:";
    let is_ws = |c: u8| c.is_ascii_whitespace();
    let mut i = 0;
    while i < n {
        // (a) 独立 `--`（前后都是空白 / 行界 / 文本端）：第 2 个 `-` → `q`
        if b[i] == b'-' && i + 1 < n && b[i + 1] == b'-' && (i == 0 || is_ws(b[i - 1]))
            && (i + 2 == n || is_ws(b[i + 2]))
        {
            b[i + 1] = b'q';
            i += 2;
            continue;
        }
        // (b) 原生选项的连写引号值：`--opt="a b"` / `--opt='a b'`（`-opt=…` 同样命中）
        if b[i] == b'-' && (i == 0 || is_ws(b[i - 1])) {
            let mut j = i + 1;
            if j < n && b[j] == b'-' { j += 1; }
            if j < n && (b[j].is_ascii_alphabetic() || b[j] == b'_') {
                j += 1;
                while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'-') { j += 1; }
                // 值必须是引号连写（`=` 紧跟引号）；引号内逐字节扫描
                if j + 1 < n && b[j] == b'=' && matches!(b[j + 1], b'"' | b'\'') {
                    let quote = b[j + 1];
                    let mut k = j + 2;
                    while k < n && b[k] != quote && b[k] != b'\n' && b[k] != b'\r' {
                        if is_ws(b[k]) || BREAKS.contains(&b[k]) { b[k] = b'x'; }
                        k += 1;
                    }
                    if k > i { i = k; continue; }
                }
            }
        }
        i += 1;
    }
    // 逐字节等长 + 全 ASCII：偏移不变的前提（破坏即 bug，测试钉住）
    String::from_utf8(b).expect("预扫描只做 ASCII 单字节替换")
}

/// 解析出的树；`Node` 借用它
pub(crate) struct Tree(tree_sitter::Tree);

/// 语法树节点（`Copy`，按值传递）
#[derive(Clone, Copy)]
pub(crate) struct Node<'a>(pub(crate) tree_sitter::Node<'a>);

/// 预扫描后解析（对原文零语义改写：改写只影响树的形状，spec §2.1）。长度超限、语言不匹配、
/// 解析不出 → `Err(())`，调用方记 `Actions.error`。语法错误不在这里报：tree-sitter 会恢复，
/// 坏掉的部分是树里的 `ERROR` 节点（`Node::has_error`）。
pub(crate) fn parse_ps(src: &str) -> Result<Tree, ()> {
    if src.len() > MAX_SRC_LEN { return Err(()); }
    let language: tree_sitter::Language = tree_sitter_pwsh::LANGUAGE.into();
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&language).map_err(|_| ())?;
    parser.parse(prepass(src).as_bytes(), None).map(Tree).ok_or(())
}

impl Tree {
    pub(crate) fn root(&self) -> Node<'_> { Node(self.0.root_node()) }
}

impl<'a> Node<'a> {
    /// 具名节点的种类名；匿名节点（标点、运算符）返回它的字面文本
    pub(crate) fn kind(self) -> &'static str { self.0.kind() }

    pub(crate) fn text(self, src: &'a str) -> &'a str { self.0.utf8_text(src.as_bytes()).unwrap_or("") }

    pub(crate) fn children(self) -> impl Iterator<Item = Node<'a>> {
        (0..self.0.child_count()).map(move |i| Node(self.0.child(i).expect("下标小于 child_count")))
    }

    /// 具名子节点（跳过标点、运算符这类匿名节点）
    pub(crate) fn named_children(self) -> impl Iterator<Item = Node<'a>> {
        self.children().filter(|n| n.0.is_named())
    }

    /// 按字段名取子节点（`command_name` / `command_elements` / `script_block_body` …）
    pub(crate) fn field(self, name: &str) -> Option<Node<'a>> { self.0.child_by_field_name(name).map(Node) }

    /// 第一个该种类的直接子节点
    pub(crate) fn child_of_kind(self, kind: &str) -> Option<Node<'a>> { self.children().find(|c| c.kind() == kind) }

    /// 子树里（含自身）第一个该种类的节点，先序遍历
    #[cfg(test)]
    pub(crate) fn find(self, kind: &'static str) -> Option<Node<'a>> {
        let mut stack = vec![self];
        while let Some(n) = stack.pop() {
            if n.kind() == kind { return Some(n); }
            stack.extend(n.children());
        }
        None
    }

    pub(crate) fn start_byte(self) -> usize { self.0.start_byte() }

    pub(crate) fn end_byte(self) -> usize { self.0.end_byte() }

    /// `ERROR` 节点与 MISSING 节点
    pub(crate) fn is_error(self) -> bool { self.0.is_error() || self.0.is_missing() }

    /// 自身或子孙里有没有错误节点
    pub(crate) fn has_error(self) -> bool { self.0.has_error() }

    /// 自身或子孙里有没有某种节点（迭代实现：树可以很深）
    pub(crate) fn has_descendant(self, kind: &'static str) -> bool {
        let mut stack = vec![self];
        while let Some(n) = stack.pop() {
            if n.kind() == kind { return true; }
            stack.extend(n.children());
        }
        false
    }

    /// 调试用：S 表达式
    #[cfg(test)]
    pub(crate) fn sexp(self) -> String { self.0.to_sexp() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_script_and_flags_broken_tail() {
        let ok = parse_ps("Remove-Item -Recurse -Force C:\\x; Get-ChildItem").unwrap();
        assert!(!ok.root().has_error());
        // 后半句语法错：整棵树带错误标记
        let bad = parse_ps("Remove-Item C:\\x; Remove-Item \"C:\\").unwrap();
        assert!(bad.root().has_error());
    }

    #[test]
    fn source_length_cap() {
        assert!(parse_ps(&"x".repeat(MAX_SRC_LEN + 1)).is_err());
        assert!(parse_ps(&format!("Write-Output {}", "a".repeat(1024))).is_ok());
    }

    /// 预扫描：偏移不变是全设计的前提，钉死等长与 ASCII；改写规则逐条钉住（spec §2.1）
    #[test]
    fn prepass_is_offset_preserving_and_rewrites_the_two_blind_spots() {
        let eq = |s: &str| { let m = prepass(s); assert_eq!(m.len(), s.len(), "偏移不变被破坏：{s:?}"); assert_eq!(m.is_ascii(), s.is_ascii()); m };
        // (a) 独立 `--`
        assert_eq!(eq("git checkout -- ."), "git checkout -q .");
        assert_eq!(eq("npm run build -- --watch"), "npm run build -q --watch");
        assert_eq!(eq("Write-Output --"), "Write-Output -q");
        assert_eq!(eq("a --\nb"), "a -q\nb", "行界也算独立");
        // 不该动的形态
        assert_eq!(eq("--format=%H"), "--format=%H", "连写不是独立 `--`");
        assert_eq!(eq("a--b"), "a--b", "不是空白界");
        assert_eq!(eq("$q = '--'"), "$q = '--'", "带引号不是独立实参");
        assert_eq!(eq("git --% diff --stat"), "git --% diff --stat", "--% 后的 -- 不在实参位");
        // (b) 连写引号值：空白与语法包带不动的字符都换成 x
        assert_eq!(eq("docker run --name=\"my app\" alpine"), "docker run --name=\"myxapp\" alpine");
        assert_eq!(eq("curl --output='my file.txt' https://x"), "curl --output='myxfile.txt' https://x");
        assert_eq!(eq("dotnet -prop=\"v (1)\" x"), "dotnet -prop=\"vxx1x\" x");
        // 分离的引号实参不动（语法包本来就认）
        assert_eq!(eq("curl -o \"out file.txt\" https://x"), "curl -o \"out file.txt\" https://x");
        // 选项名里的连字符在 token 内
        assert_eq!(eq("wsl -d X --cd Y -u root -- bash -c \"s\""), "wsl -d X --cd Y -u root -q bash -c \"s\"");
    }

    /// tree-sitter 自身不递归：256KB 的小栈上解析 2 万层括号也不溢出（防的是 ps_parser 自己的递归）
    #[test]
    fn deep_nesting_parses_on_a_small_stack() {
        let src = format!("Write-Output {}1{}", "(".repeat(20_000), ")".repeat(20_000));
        let ok = std::thread::Builder::new().stack_size(256 * 1024)
            .spawn(move || parse_ps(&src).is_ok_and(|t| !t.root().has_error()))
            .unwrap().join().unwrap();
        assert!(ok);
    }

    /// 探索用：看一条 PS 命令的树长什么样（排错时把命令换掉即可）。
    /// `cargo test --manifest-path src-tauri/Cargo.toml --lib ps_ast::tests::dump_tree -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dump_tree() {
        for src in [r#"Remove-Item -Path "$HOME\x" -Recurse"#, "Get-ChildItem | Where-Object { $_.Name } > out.txt"] {
            println!("=== {src}\n{}", parse_ps(src).unwrap().root().sexp());
        }
    }
}
```

- [ ] **Step 7: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `142 passed; 0 failed; 1 ignored`（137 + `ps_ast` 的 4 个 + `ps_corpus` 的 1 个；ignored 的是 `dump_tree`）。语料测试若报"解析结果与真 PowerShell 不一致"，逐条看列出的 ID：多半是语法 crate 版本不是 0.38.1（核对 `Cargo.lock` 里 `tree-sitter-pwsh` 的版本），或 `prepass` 没生效（对照 `prepass_is_offset_preserving_and_rewrites_the_two_blind_spots` 里对应的改写规则）。

- [ ] **Step 8: 确认依赖落盘**

Run: `grep -n -A1 '^name = "tree-sitter' src-tauri/Cargo.lock`
Expected: `tree-sitter 0.26.13`、`tree-sitter-language 0.1.x`、`tree-sitter-pwsh 0.38.1` 三条都在（`Cargo.lock` 已随构建更新，这是预期改动）。

---

### Task 2: 词求值 `ps_parser/eval.rs`

一个语法树节点 → 值。已知变量只有主目录相关的四个；其余变量、`$(…)`、运算一律"未知"。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/ps_parser/mod.rs`（本任务只建骨架）
- Create: `src-tauri/src/proxy/safeguards/ps_parser/eval.rs`
- Modify: `src-tauri/src/proxy/safeguards/mod.rs`（模块声明区）

**Interfaces:**
- Consumes: `ps_ast::{Node, MAX_TREE_DEPTH}`（Task 1）、`action_parser::Context`。
- Produces: `eval::{Val, Eval}`，签名见 Global Constraints。Task 4（绑定器）用 `Eval::{values, flat_args}` 与 `too_deep`；Task 7 用 `value` / `word` / `flat_args` / `src` / `ctx`。

- [ ] **Step 1: 建骨架并声明模块**

新建 `src-tauri/src/proxy/safeguards/ps_parser/mod.rs`，本任务只有这几行（后续任务往模块声明区加行，Task 7 换成完整文件）：

```rust
//! PowerShell 动作解析层：把一条 PS 源码解析成动作列表（动作 = 动词 + 目标）。
//! spec: docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md

pub(crate) mod eval;
```

`src-tauri/src/proxy/safeguards/mod.rs` 的模块声明区，在 `pub(crate) mod prompt;` 之后（`ps_ast` / `ps_corpus` 两行再往后）加：

```rust
pub(crate) mod ps_parser;
```

- [ ] **Step 2: 写失败的测试**

新建 `src-tauri/src/proxy/safeguards/ps_parser/eval.rs`，先只放测试模块：

```rust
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
        let first = elements.named_children().find(|c| c.kind() != "command_parameter").expect("有值实参");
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
        Eval::new(&src, &ctx).flat_args(Some(elements), 0)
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
        assert_eq!(v("\"$HOME\\x\""), Some("/c/Users/cd/x".into()));
        assert_eq!(v("\"${env:USERPROFILE}\\x\""), Some("/c/Users/cd/x".into()));
        // here-string：定界符后的首个换行与结尾换行不属于正文
        assert_eq!(v("@'\nline1\n'@"), Some("line1".into()));
        assert_eq!(v("@\"\nline $HOME\n\"@"), Some("line /c/Users/cd".into()));
        // 括号里恰好一个表达式才是值
        assert_eq!(v("('C:\\x')"), Some("C:\\x".into()));
        // 未知：其余变量、$(…)、运算、命令
        assert_eq!(v("\"$env:TEMP\\x\""), None);
        assert_eq!(v("\"a$(Get-Date)b\""), None);
        assert_eq!(v("$x"), None);
        assert_eq!(v("('C:\\' + 'x')"), None);
        assert_eq!(v("(Get-ChildItem C:\\x)"), None);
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
    }
}
```

- [ ] **Step 3: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`
Expected: 编译失败（`Val` / `Eval` / `Context` 未定义）。

- [ ] **Step 4: 实现**

在 `eval.rs` 的测试模块**之前**加上：

```rust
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
            "verbatim_string_characters" => Some(text[1..text.len() - 1].replace("''", "'")),
            // @'…'@
            "verbatim_here_string_characters" => Some(here_body(&text[2..text.len() - 2]).replace("''", "'")),
            // "…" / @"…"@
            "expandable_string_literal" | "expandable_here_string_literal" => self.expandable(inner, text),
            _ => None,
        }
    }

    /// 展开字符串（wharflab 形态）。子节点：匿名的 `"` / `""`（定界 / 转义引号）、`variable`、
    /// `$(…)`；字面正文在隐藏 token 里，靠相邻子节点的字节偏移切出来。
    /// 子节点的偏移按 `expandable_string_literal` 节点自身的起点算
    fn expandable(&mut self, n: Node<'a>, full: &str) -> Option<String> {
        let here = full.starts_with("@\"");
        let open = if here { 2 } else { 1 };
        let close = if full.ends_with("\"@") { 2 } else { 1 };
        let mut end = full.len().checked_sub(close)?;
        // here-string：定界符后的首个换行与结尾换行不属于正文
        let nl = match full.as_bytes().get(open..) {
            Some([b'\r', b'\n', ..]) => 2, Some([b'\n', ..]) => 1, _ => 0,
        };
        if here {
            end -= match full[..end].as_bytes() { [.., b'\r', b'\n'] => 2, [.., b'\n'] => 1, _ => 0 };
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
                "variable" => out.push_str(&variable(c, self.src, self.ctx)?),
                _ => return None,      // `$(…)` 与其余具名子节点：值未知
            }
            at = e;
        }
        out.push_str(&decode_expands(full.get(at..end)?));
        Some(out)
    }

    /// native 命令的扁平实参表（给 bash 侧登记表的 GNU 语法提取函数用）：`None` = 求不出值的实参
    pub(crate) fn flat_args(&mut self, elements: Option<Node<'a>>, lvl: usize) -> Vec<Option<String>> {
        let mut out: Vec<Option<String>> = Vec::new();
        for c in elements.into_iter().flat_map(Node::children) {
            match c.kind() {
                // 重定向由遍历器处理；冒号 / 逗号是分隔
                "command_argument_sep" | "redirection" | "redirections" | "," | ":" => {}
                // `--%` 之后的文本按空白切开，全是字面实参
                "stop_parsing" => {
                    out.extend(c.text(self.src).get(3..).unwrap_or("").split_whitespace()
                        .map(|w| Some(w.to_string())));
                }
                // 裸词逗号列表：逐元素
                "bareword_argument_list" => {
                    for el in c.named_children() { out.push(self.value(el, lvl)); }
                }
                _ => out.push(self.value(c, lvl)),
            }
        }
        out
    }

    /// 子脚本文本的一个词（`powershell -Command` 实参的拼接用，spec §5）：求得出 → 求值文本；
    /// 求不出 → 原文，且 `$(…)` / `@(...)` 的 span 换成中性占位词（外层遍历已经独立审过它们）
    pub(crate) fn script_word(&mut self, n: Node<'a>, lvl: usize) -> String {
        if let Some(v) = self.value(n, lvl) { return v; }
        let text = n.text(self.src);
        let base = n.start_byte();
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            if x.kind() == "sub_expression" || x.kind() == "array_expression" {
                spans.push((x.start_byte().saturating_sub(base), x.end_byte().saturating_sub(base)));
                continue;   // 最外层占位就够，不再下钻
            }
            stack.extend(x.children());
        }
        spans.sort();
        let (mut out, mut at) = (String::new(), 0usize);
        for (s, e) in spans {
            if s < at { continue; }
            out.push_str(text.get(at..s).unwrap_or(""));
            out.push_str(super::interp::DYNAMIC);
            at = e;
        }
        out.push_str(text.get(at..).unwrap_or(""));
        out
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
            Some('\r') => { it.next_if(|c| *c == '\n'); }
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
```

- [ ] **Step 5: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`
Expected: `3 passed; 0 failed`（`value_forms` / `list_forms` / `flat_args_forms`）。若 `value_forms` 里 here-string 或 `""` 的断言失败，先用 Task 1 的 `dump_tree` 看一眼那一条的树，再对照 `expandable` 的偏移计算——不要改断言去迁就实现。

---

### Task 3: 路径 `ps_parser/paths.rs`

PS 路径 → 归一化绝对路径（与 bash 侧 `resolve::normalize` 同一形态）。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/ps_parser/paths.rs`
- Modify: `src-tauri/src/proxy/safeguards/ps_parser/mod.rs`（模块声明区加一行）

**Interfaces:**
- Consumes: `action_parser::resolve::{win_to_bash, normalize, Cwd}`、`action_parser::{Context, Target}`。
- Produces: `paths::{resolve_ps, glob_target, literal_target, join}`。Task 5（登记表）用后三个，Task 7（遍历器）四个都用。

- [ ] **Step 1: 声明模块并写失败的测试**

`ps_parser/mod.rs` 的模块声明区加 `pub(crate) mod paths;`。新建 `paths.rs`，先只放测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"home_dir": "/c/Users/cd", "case_insensitive_paths": true})));
        Context::new(v)
    }
    fn known() -> Cwd { Cwd::Known("/c/Users/cd/proj".into()) }
    fn r(p: &str) -> Option<String> { resolve_ps(p, &known(), &ctx()) }
    fn t(p: &str, f: fn(&str, &Cwd, &Context) -> Target) -> Target { f(p, &known(), &ctx()) }
    fn path(s: &str) -> Target { Target::Path(s.to_string()) }

    #[test]
    fn absolute_forms() {
        assert_eq!(r("C:\\Windows\\System32"), Some("/c/windows/system32".into()));
        assert_eq!(r("C:/Users/x"), Some("/c/users/x".into()));
        assert_eq!(r("\\\\?\\C:\\x"), Some("/c/x".into()));
        assert_eq!(r("\\\\server\\share\\x"), Some("/server/share/x".into()), "UNC 归一后是单斜杠形态（与 bash 侧一致）");
        assert_eq!(resolve_ps("C:\\x", &Cwd::Unknown, &ctx()), Some("/c/x".into()), "绝对路径不需要当前位置");
    }

    #[test]
    fn relative_forms() {
        assert_eq!(r("x\\y"), Some("/c/Users/cd/proj/x/y".into()));
        assert_eq!(r(".\\x"), Some("/c/Users/cd/proj/x".into()));
        assert_eq!(r("..\\x"), Some("/c/users/cd/x".into()));
        assert_eq!(resolve_ps("x", &Cwd::Unknown, &ctx()), None, "位置未知时相对路径解析不了");
        // `~` / `~/` / `~\`：主目录
        assert_eq!(r("~"), Some("/c/users/cd".into()));
        assert_eq!(r("~/x"), Some("/c/users/cd/x".into()));
        assert_eq!(r("~\\x"), Some("/c/users/cd/x".into()));
        // 以单个 `\` / `/` 开头：当前盘的根（实测 `Set-Location \Windows` → C:\Windows）
        assert_eq!(r("\\Windows"), Some("/c/windows".into()));
        assert_eq!(r("/Windows"), Some("/c/windows".into()));
        assert_eq!(r("\\"), Some("/c".into()));
    }

    #[test]
    fn provider_and_drive_relative_are_unknown() {
        // provider 路径、盘符相对路径、裸盘符（该盘的当前目录）、空串
        for p in ["C:", "C:foo", "HKLM:\\SOFTWARE\\x", "Registry::HKEY_LOCAL_MACHINE\\X", "Cert:\\LocalMachine\\My",
                  "Env:PATH", "Function:\\x", ""] {
            assert_eq!(r(p), None, "{p}");
        }
    }

    #[test]
    fn glob_vs_literal_target() {
        assert_eq!(t("C:\\*", glob_target), path("/c"), "去掉末尾的 *：C:\\* 即 C:\\ 根");
        assert_eq!(t("\\*", glob_target), path("/c"));
        assert_eq!(t(".\\x\\*", glob_target), path("/c/Users/cd/proj/x"));
        assert_eq!(t("*", glob_target), Target::Unknown, "去掉 * 之后是空串");
        assert_eq!(t("C:", glob_target), Target::Unknown);
        assert_eq!(t("C:\\x\\*", glob_target), path("/c/x"));
        assert_eq!(t("C:\\x\\*", literal_target), path("/c/x/*"), "-LiteralPath 不剥通配符");
        assert_eq!(t("x", glob_target), path("/c/Users/cd/proj/x"));
    }

    #[test]
    fn join_appends_leaf() {
        assert_eq!(r(&join("C:\\a", "b")), Some("/c/a/b".into()));
        assert_eq!(r(&join("C:\\a\\", "b")), Some("/c/a/b".into()));
    }
}
```

- [ ] **Step 2: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser::paths`
Expected: 编译失败（`resolve_ps` 等未定义）。

- [ ] **Step 3: 实现**

在 `paths.rs` 的测试模块**之前**加上：

```rust
//! PowerShell 路径 → 归一化绝对路径（spec 2026-12-17 §4.3）。
//! 形态与 bash 侧 `resolve::normalize` 一致，规则层不用区分来源。

use super::super::action_parser::resolve::{self, Cwd};
use super::super::action_parser::{Context, Target};

/// PS 路径 → 归一化绝对路径；解析不了 → None
pub(crate) fn resolve_ps(operand: &str, cwd: &Cwd, ctx: &Context) -> Option<String> {
    if operand.is_empty() { return None; }
    // provider 路径（`HKLM:\x`、`Env:X`、`Registry::…`）、盘符相对路径（`C:foo`）、裸盘符（`C:`，
    // 该盘的当前目录）都跟踪不了。冒号之前带斜杠的不是 provider（`\\?\C:\x` 这类）
    if let Some((head, _)) = operand.split_once(':') {
        if !head.contains(['\\', '/']) {
            let drive = head.len() == 1 && head.as_bytes()[0].is_ascii_alphabetic();
            let separated = operand.as_bytes().get(head.len() + 1).is_some_and(|b| matches!(b, b'\\' | b'/'));
            if !drive || !separated { return None; }
        }
    }
    // `~`、`~/…`、`~\…`：主目录
    let expanded = if operand == "~" || operand.starts_with("~/") || operand.starts_with("~\\") {
        let home = ctx.field("home_dir")?;
        format!("{}{}", home.trim_end_matches(['\\', '/']), &operand[1..])
    } else {
        operand.to_string()
    };
    // 反斜杠统一成正斜杠；盘符 / UNC / `\\?\` 形态交给 bash 侧的转换
    let mut p = resolve::win_to_bash(&expanded).unwrap_or_else(|| expanded.replace('\\', "/"));
    // 以单个 `\` / `/` 开头：当前盘（或当前 UNC 共享）的根。实测 `Set-Location \Windows` → C:\Windows
    if operand.starts_with(['\\', '/']) && !operand.starts_with(r"\\") {
        p = format!("{}/{}", drive_root(cwd.path()?)?, p.trim_start_matches('/'));
    }
    resolve::normalize(&p, cwd.path(), ctx.case_insensitive())
}

/// 当前位置的根：盘符位置 `/c/…` → `/c`；UNC 位置（归一后是 `/host/share/…`）→ `//host/share`
fn drive_root(base: &str) -> Option<String> {
    let mut it = base.trim_start_matches('/').split('/');
    let first = it.next()?;
    Some(if first.len() == 1 { format!("/{first}") } else { format!("//{first}/{}", it.next()?) })
}

/// `-Path` / 位置实参（通配符语义）：去掉末尾的 `*`（`C:\*` 即删 `C:\` 根）
pub(crate) fn glob_target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target {
    resolve_ps(operand.trim_end_matches('*'), cwd, ctx).map(Target::Path).unwrap_or(Target::Unknown)
}

/// `-LiteralPath`：字面路径，不剥通配符
pub(crate) fn literal_target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target {
    resolve_ps(operand, cwd, ctx).map(Target::Path).unwrap_or(Target::Unknown)
}

/// `New-Item -Path 目录 -Name 叶`：拼成一个目标
pub(crate) fn join(dir: &str, name: &str) -> String { format!("{dir}\\{name}") }
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`
Expected: `8 passed; 0 failed`（Task 2 的 3 个 + 本任务的 5 个）。

---

### Task 4: 参数绑定器 `ps_parser/binder.rs`

把一条命令的 `command_elements` 按 PS 的真实绑定语义整理成"命名参数 + 位置实参"，再做位置绑定。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/ps_parser/binder.rs`
- Modify: `src-tauri/src/proxy/safeguards/ps_parser/mod.rs`（模块声明区加一行）

**Interfaces:**
- Consumes: `ps_ast::Node`、`eval::{Eval, Val}`。
- Produces: `binder::{P, Cmdlet, COMMON, Bound, Slots, bind, slots}`，签名见 Global Constraints。Task 5 声明 `Cmdlet` 常量并经 `bind` + `slots` 调提取函数；Task 7 调 `bind` + `slots` 并读 `Bound::has` / `what_if` / `redirect_writes`。

- [ ] **Step 1: 声明模块并写失败的测试**

`ps_parser/mod.rs` 的模块声明区加 `pub(crate) mod binder;`。新建 `binder.rs`，先只放测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::safeguards::action_parser::Context;
    use crate::proxy::safeguards::ps_ast;

    /// 两个形态：单槽（Remove-Item）与双槽（Move-Item）
    const RI: Cmdlet = Cmdlet {
        params: &[("Path", P::Value), ("LiteralPath", P::Value), ("Filter", P::Value), ("Recurse", P::Switch),
                  ("Force", P::Switch)],
        positional: &["Path"],
    };
    const MV: Cmdlet = Cmdlet {
        params: &[("Path", P::Value), ("LiteralPath", P::Value), ("Destination", P::Value), ("Force", P::Switch)],
        positional: &["Path", "Destination"],
    };

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"home_dir": "/c/Users/cd"})));
        Context::new(v)
    }

    /// 绑定 `X <args>`（`X` 只是占位的命令名），连同 `too_deep` 一起返回
    fn bound(spec: &'static Cmdlet, args: &str) -> (Bound, bool) {
        let src = format!("X {args}");
        let ctx = ctx();
        let tree = ps_ast::parse_ps(&src).unwrap();
        let mut ev = Eval::new(&src, &ctx);
        let bound = bind(spec, tree.root().find("command_elements"), &mut ev, 0);
        (bound, ev.too_deep)
    }
    fn text(vals: &[Val]) -> Vec<Option<String>> { vals.iter().map(Val::as_known).collect() }
    fn args_text(args: &[Vec<Val>]) -> Vec<Vec<Option<String>>> { args.iter().map(|v| text(v)).collect() }
    fn slot(s: &Slots, name: &str) -> Vec<Option<String>> { text(s.get(name)) }
    fn some(s: &str) -> Option<String> { Some(s.to_string()) }

    #[test]
    fn bind_table() {
        // 命名参数、开关、位置实参
        let (b, _) = bound(&RI, "-Recurse -Force C:\\x");
        assert!(b.has("Recurse") && b.has("Force"));
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        // 命名参数的值隔着空格
        let (b, _) = bound(&RI, "-Path C:\\x -Recurse");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        // 唯一前缀缩写
        let (b, _) = bound(&RI, "-r -fo C:\\x");
        assert!(b.has("Recurse") && b.has("Force"));
        let (b, _) = bound(&MV, "-Dest b a");
        assert_eq!(slot(&slots(&b, &MV).unwrap(), "Destination"), [some("b")]);
        assert_eq!(slot(&slots(&b, &MV).unwrap(), "Path"), [some("a")], "命名参数占掉 Destination 槽，位置实参填 Path");
        // 冒号连写值
        let (b, _) = bound(&RI, "-Path:C:\\ -Recurse");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\")]);
        let (b, _) = bound(&RI, "-Recurse:$false C:\\x");
        assert!(!b.has("Recurse"));
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        let (b, _) = bound(&RI, "-Recurse: $false C:\\x");
        assert!(b.has("Recurse"), "冒号后隔着空格不是连写值（真实 PS 报错）");
        assert!(slots(&b, &RI).is_none(), "于是 $false 成了位置实参，溢出");
        // 歧义缩写：忽略该词、不吞下一个词（真实 PS 报"参数名有歧义"）
        let (b, _) = bound(&RI, "-F x.log C:\\x");
        assert!(!b.has("Force") && !b.has("Filter"));
        assert_eq!(args_text(&b.positional), [vec![some("x.log")], vec![some("C:\\x")]]);
        assert!(slots(&b, &RI).is_none());
        // `-Name=value` 不是参数语法：整个词是位置实参
        let (b, _) = bound(&RI, "-Recurse=$true -Force C:\\x");
        assert!(b.has("Force") && !b.has("Recurse"));
        assert_eq!(args_text(&b.positional), [vec![some("-Recurse=$true")], vec![some("C:\\x")]]);
        assert!(slots(&b, &RI).is_none());
        // 逗号列表 = 一个实参、多个值（PS 把数组绑进一个参数）
        for args in ["-Path a, b -Recurse", "-Path a,b -Recurse", "-Path 'C:\\a', 'C:\\b'"] {
            let (b, _) = bound(&RI, args);
            let got = slot(&slots(&b, &RI).unwrap(), "Path");
            assert_eq!(got.len(), 2, "{args}");
        }
        assert_eq!(slot(&slots(&bound(&RI, "-Path 'C:\\a', 'C:\\b'").0, &RI).unwrap(), "Path"), [some("C:\\a"), some("C:\\b")]);
        let (b, _) = bound(&RI, "C:\\a, C:\\b");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\a"), some("C:\\b")], "裸词的逗号列表");
        // 位置实参多于空槽：绑定失败（真实 PS 整条命令不执行）
        let (b, _) = bound(&RI, "A B");
        assert!(slots(&b, &RI).is_none());
        let (b, _) = bound(&RI, "-Path -Recurse C:\\x");
        assert!(slots(&b, &RI).is_none(), "带值参数没等到值就来了下一个参数");
        // --%
        let (b, _) = bound(&RI, "-Recurse -Force --% C:\\x");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        // 动态值
        let (b, _) = bound(&RI, "-Path $null");
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [None]);
        // 没有实参
        let (b, _) = bound(&RI, "");
        assert!(b.named.is_empty() && b.positional.is_empty());
    }

    #[test]
    fn what_if_switch() {
        assert!(bound(&RI, "-WhatIf C:\\x").0.what_if);
        assert!(bound(&RI, "-wi C:\\x").0.what_if, "-wi 是 -WhatIf 的缩写");
        assert!(!bound(&RI, "-WhatIf:$false C:\\x").0.what_if);
    }

    #[test]
    fn bare_redirect_word_and_deep_argument() {
        // 语法包把 `1> out.txt` 切成裸词：后一个词是重定向目标，不占位置槽
        let (b, _) = bound(&RI, "C:\\x 1> out.txt");
        assert_eq!(text(&b.redirect_writes), [some("out.txt")]);
        assert_eq!(slot(&slots(&b, &RI).unwrap(), "Path"), [some("C:\\x")]);
        // 常规重定向节点不归绑定器
        assert!(bound(&RI, "C:\\x 2>> err.txt").0.redirect_writes.is_empty());
        // 实参嵌套过深：求不出来要上报，不能当"未知目标"静默跳过
        let arg = format!("{}'C:\\x'{}", "(".repeat(30), ")".repeat(30));
        assert!(bound(&RI, &arg).1);
    }
}
```

- [ ] **Step 2: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser::binder`
Expected: 编译失败（`Cmdlet` / `bind` / `slots` 未定义）。

- [ ] **Step 3: 实现**

在 `binder.rs` 的测试模块**之前**加上：

```rust
//! PowerShell 参数绑定器（spec 2026-12-17 §6）。
//! 按实测的 PS 绑定语义：`-Name value` / `-Name:value`、唯一前缀缩写、位置实参每槽一个、逗号列表、
//! `--%`；`-Name=value` 不是参数语法；位置实参多于空槽 = 绑定失败（真实 PS 整条命令不执行）。

use super::super::ps_ast::Node;
use super::eval::{Eval, Val};

/// 参数种类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum P { Switch, Value }

/// 一个 cmdlet 的参数声明
pub(crate) struct Cmdlet {
    /// 全部参数名（位置上的与命名的都在内；通用参数由绑定器另行并入）
    pub params: &'static [(&'static str, P)],
    /// 位置槽：第 i 个位置实参绑到 `positional[i]`
    pub positional: &'static [&'static str],
}

/// 通用参数（每个 cmdlet 都有）。唯一前缀缩写要对照它们判歧义：实测 `Get-Item -p` 报
/// "参数名 p 有歧义：-Path -PipelineVariable -LiteralPath"
pub(crate) const COMMON: &[(&'static str, P)] = &[
    ("Debug", P::Switch), ("ErrorAction", P::Value), ("ErrorVariable", P::Value),
    ("InformationAction", P::Value), ("InformationVariable", P::Value), ("OutVariable", P::Value),
    ("OutBuffer", P::Value), ("PipelineVariable", P::Value), ("Verbose", P::Switch),
    ("WarningAction", P::Value), ("WarningVariable", P::Value), ("WhatIf", P::Switch),
    ("Confirm", P::Switch), ("ProgressAction", P::Value),
];

impl Cmdlet {
    /// 参数 token（去掉前导 `-`）→ 参数全名。查无此参或有歧义 → None（真实 PS 报错、不执行；
    /// 这里按"忽略该词"过近似）
    fn resolve(&self, tok: &str) -> Option<(&'static str, P)> {
        if tok.is_empty() { return None; }
        let mut found = None;
        for (name, kind) in self.params.iter().chain(COMMON) {
            if name.get(..tok.len()).is_some_and(|head| head.eq_ignore_ascii_case(tok)) {
                if found.is_some() { return None; }
                found = Some((*name, *kind));
            }
        }
        found
    }
}

/// 绑定结果
#[derive(Debug, Default)]
pub(crate) struct Bound {
    /// 命名参数：全名 → 值。开关参数的值是空列表，关掉的开关不出现
    pub named: Vec<(&'static str, Vec<Val>)>,
    /// 位置实参：每个元素是一个实参（逗号列表的多个值在同一个元素里）
    pub positional: Vec<Vec<Val>>,
    /// `-WhatIf` 出现且没被 `:$false` 关掉
    pub what_if: bool,
    /// 语法包把 `1> out.txt` 切成裸词：那类重定向的目标收在这里
    pub redirect_writes: Vec<Val>,
}

impl Bound {
    /// 开关参数是否出现且没被关掉
    pub(crate) fn has(&self, name: &str) -> bool { self.named.iter().any(|(n, _)| *n == name) }
}

/// 位置绑定之后的参数表：命名参数 + 位置实参填进去的槽
pub(crate) struct Slots(Vec<(&'static str, Vec<Val>)>);

impl Slots {
    /// 某个参数的值（没绑定 → 空切片）
    pub(crate) fn get(&self, name: &str) -> &[Val] {
        self.0.iter().find(|(n, _)| *n == name).map_or(&[], |(_, v)| v.as_slice())
    }
    pub(crate) fn first(&self, name: &str) -> Option<&Val> { self.get(name).first() }
}

/// 位置绑定：位置实参按声明顺序填还没被命名参数占用的槽，每槽一个实参。
/// 位置实参多于空槽 → 真实 PS 绑定失败、整条命令不执行 → None（实测 `Remove-Item A B`）
pub(crate) fn slots(b: &Bound, spec: &Cmdlet) -> Option<Slots> {
    let free: Vec<&'static str> = spec.positional.iter().copied()
        .filter(|p| !b.named.iter().any(|(n, _)| *n == **p)).collect();
    if b.positional.len() > free.len() { return None; }
    let mut out = b.named.clone();
    for (vals, name) in b.positional.iter().zip(free) { out.push((name, vals.clone())); }
    Some(Slots(out))
}

/// 最近填过的值列表：逗号续接落在它上面
#[derive(Clone, Copy, PartialEq)]
enum Last { Named(usize), Positional }

/// 一个值元素的落点
#[derive(Clone, Copy, PartialEq)]
enum Mode { Fresh, Comma, Redirect, Into }

pub(crate) fn bind(spec: &Cmdlet, elements: Option<Node>, ev: &mut Eval, lvl: usize) -> Bound {
    let mut b = Bound::default();
    let Some(elements) = elements else { return b };
    let mut pending: Option<(&'static str, P)> = None;   // 刚见到、还没取值的参数
    let mut unknown = false;      // 刚见到的参数查无此参或有歧义：它若带连写值，要一起跳过
    let mut colon = false;        // 参数后紧跟 `:`：下一个元素是它的连写值
    let mut comma = false;        // 当前元素之前是 `,`（wharflab 的裸词逗号列表是单节点，用不到）
    let mut redirect = false;     // 当前元素之前是裸词形态的 `N>`：它是重定向目标
    let mut last: Option<Last> = None;
    for el in elements.children() {
        match el.kind() {
            "command_argument_sep" => {
                colon = el.text(ev.src) == ":" && (pending.is_some() || unknown);
                continue;
            }
            "," => { comma = true; continue; }
            // 重定向节点由遍历器处理
            "redirection" | "redirections" => continue,
            "command_parameter" => {
                let text = el.text(ev.src);
                flush(&mut b, pending.take());
                if text.contains('=') {
                    // `-Name=value` 不是参数语法（实测）：整个词是位置实参
                    unknown = false;
                    store(&mut b, &mut last, vec![Val::Bare(text.to_string())], Mode::Fresh);
                } else {
                    match spec.resolve(&text[1..]) {
                        Some(hit) => { pending = Some(hit); unknown = false; }
                        None => unknown = true,
                    }
                    last = None;
                }
            }
            "stop_parsing" => {
                // `--%` 之后按空白切开，全部是位置实参
                flush(&mut b, pending.take());
                for w in el.text(ev.src).get(3..).unwrap_or("").split_whitespace() {
                    store(&mut b, &mut last, vec![Val::Bare(w.to_string())], Mode::Fresh);
                }
                break;
            }
            // 裸词形态的重定向（语法包把 `1> out.txt` 切成两个裸词）
            "generic_token" if is_redirect_word(el.text(ev.src)) => {
                flush(&mut b, pending.take());
                redirect = true;
                last = None;
            }
            _ => {
                // 值元素
                let vals = ev.values(el, lvl + 1);
                let hit = pending.take();
                let skip = hit.is_none() && unknown;     // 查无此参的参数：它的连写值要跳过
                unknown = false;
                match hit {
                    // 带值参数的值（`-Path C:\x` / `-Path:C:\x`）
                    Some((name, P::Value)) => {
                        b.named.push((name, Vec::new()));
                        last = Some(Last::Named(b.named.len() - 1));
                        store(&mut b, &mut last, vals, Mode::Into);
                    }
                    // 开关的连写值：`-Recurse:$false` 关、其余开
                    Some((name, P::Switch)) if colon => {
                        if !is_false(&el, ev.src) { b.named.push((name, Vec::new())); }
                    }
                    // 开关后面隔着分隔符跟着的值不归它：开关算开，值另算
                    Some((name, P::Switch)) => {
                        b.named.push((name, Vec::new()));
                        last = None;
                        store(&mut b, &mut last, vals, mode(redirect, comma));
                    }
                    None if skip && colon => {}
                    None => store(&mut b, &mut last, vals, mode(redirect, comma)),
                }
                redirect = false;
            }
        }
        // 分隔信息只对下一个元素有效
        colon = false;
        comma = false;
    }
    flush(&mut b, pending.take());
    for arg in &mut b.positional { settle(arg); }
    settle(&mut b.redirect_writes);
    for (_, vals) in &mut b.named { settle(vals); }
    b.what_if = b.has("WhatIf");
    b
}

/// 当前值元素的落点
fn mode(redirect: bool, comma: bool) -> Mode {
    if redirect { Mode::Redirect } else if comma { Mode::Comma } else { Mode::Fresh }
}

/// 把一个值元素放进它该去的列表
fn store(b: &mut Bound, last: &mut Option<Last>, vals: Vec<Val>, mode: Mode) {
    match mode {
        Mode::Redirect => { b.redirect_writes.extend(vals); *last = None; }
        Mode::Fresh => { b.positional.push(vals); *last = Some(Last::Positional); }
        Mode::Comma | Mode::Into => {
            match *last {
                Some(Last::Named(i)) => b.named[i].1.extend(vals),
                // 逗号续接：并进上一个位置实参的值列表（数组绑进一个参数）
                Some(Last::Positional) if mode == Mode::Comma => {
                    b.positional.last_mut().map(|v| v.extend(vals));
                }
                _ => { b.positional.push(vals); *last = Some(Last::Positional); }
            }
        }
    }
}

/// 没等到值就结束的参数：开关算开，带值参数记成空列表
fn flush(b: &mut Bound, pending: Option<(&'static str, P)>) {
    if let Some((name, _)) = pending { b.named.push((name, Vec::new())); }
}

/// 值解码成定值（绑定结束后统一做）
fn settle(vals: &mut [Val]) {
    for v in vals {
        if matches!(v, Val::Bare(_)) { *v = v.as_known().map_or(Val::Unknown, Val::Known); }
    }
}

/// 开关参数的连写值是否为假（实测只认 `$true` / `$false` / `1` / `0`）
fn is_false(el: Node, src: &str) -> bool {
    matches!(el.text(src).trim().to_ascii_lowercase().as_str(), "$false" | "0")
}

/// 裸词形态的重定向运算符：`>` `>>` `1>` … `6>>` `*>` `*>>`（语法包不把带流号的写法识别成重定向节点）
fn is_redirect_word(t: &str) -> bool {
    matches!(t.trim_start_matches(['1', '2', '3', '4', '5', '6', '*']), ">" | ">>")
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`
Expected: `11 passed; 0 failed`（前两个任务的 8 个 + 本任务的 3 个）。`bind_table` 失败时先把那条 `args` 喂给 Task 1 的 `dump_tree`（前缀换成 `X `）看树，再对照循环里的分支。

---

### Task 5: cmdlet 登记表 `ps_parser/extract.rs`

登记删除 / 移动 / 写入 / 位置 / `iex` 各族的 cmdlet 与别名，以及各自的提取函数。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/ps_parser/extract.rs`
- Modify: `src-tauri/src/proxy/safeguards/ps_parser/mod.rs`（模块声明区加一行）

**Interfaces:**
- Consumes: `binder::{Bound, Cmdlet, P, Slots, bind, slots}`、`eval::{Eval, Val}`、`paths`、`action_parser::{Action, Context, Op, Target}`、`action_parser::resolve::Cwd`。
- Produces: `extract::{Kind, Entry, lookup}`。Task 7 按 `lookup` 分派，并对 `Kind::Extract(f)` 调 `f(&bound, &slots, &cwd, &ctx)`。

- [ ] **Step 1: 声明模块并写失败的测试**

`ps_parser/mod.rs` 的模块声明区加 `pub(crate) mod extract;`。新建 `extract.rs`，先只放测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::safeguards::ps_ast;
    use super::super::binder::bind;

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
        let entry = lookup(name).expect("登记过的命令");
        let src = format!("{name} {args}");
        let ctx = ctx();
        let tree = ps_ast::parse_ps(&src).unwrap();
        let mut ev = Eval::new(&src, &ctx);
        let bound = bind(entry.spec, tree.root().find("command_elements"), &mut ev, 0);
        let Kind::Extract(f) = &entry.kind else { panic!("{name} 不是提取型命令") };
        f(&bound, &slots(&bound, entry.spec).unwrap(), &Cwd::Known("/w/p".into()), ctx)
    }

    #[test]
    fn alias_table() {
        // 别名与全名指向同一条目（lookup 的入参是小写）
        for (alias, full) in [
            ("ri", "remove-item"), ("rm", "remove-item"), ("rmdir", "remove-item"), ("del", "remove-item"),
            ("erase", "remove-item"), ("rd", "remove-item"), ("mv", "move-item"), ("move", "move-item"),
            ("mi", "move-item"), ("cp", "copy-item"), ("copy", "copy-item"), ("cpi", "copy-item"),
            ("sc", "set-content"), ("ac", "add-content"), ("clc", "clear-content"), ("ni", "new-item"),
            ("mkdir", "new-item"), ("md", "new-item"), ("tee", "tee-object"), ("iwr", "invoke-webrequest"),
            ("curl", "invoke-webrequest"), ("wget", "invoke-webrequest"), ("irm", "invoke-restmethod"),
            ("cd", "set-location"), ("sl", "set-location"), ("chdir", "set-location"), ("pushd", "push-location"),
            ("popd", "pop-location"), ("iex", "invoke-expression"),
        ] {
            assert!(std::ptr::eq(lookup(alias).expect(alias), lookup(full).expect(full)), "{alias}");
        }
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
        assert_eq!(run("New-Item", "-ItemType Directory d"), [a(Op::Write, p("/w/p/d"))]);
        assert_eq!(run("New-Item", "-Path C:\\a -Name b"), [a(Op::Write, p("/c/a/b"))]);
        assert_eq!(run("New-Item", "-Path $d -Name b"), [u(Op::Write)]);
        assert_eq!(run("Tee-Object", "out.txt"), [a(Op::Write, p("/w/p/out.txt"))]);
        // 下载落盘（bash 侧 curl -o 的对位）
        assert_eq!(run("Invoke-WebRequest", "https://x -OutFile a.zip"), [a(Op::Write, p("/w/p/a.zip"))]);
        assert_eq!(run("irm", "https://x"), none(), "没有 -OutFile 不落盘");
    }
}
```

- [ ] **Step 2: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser::extract`
Expected: 编译失败（`lookup` / `Kind` 未定义）。

- [ ] **Step 3: 实现**

在 `extract.rs` 的测试模块**之前**加上：

```rust
//! PowerShell cmdlet 登记表与提取函数（spec 2026-12-17 §6）。
//! 参数全名与位置槽取自 `Get-Command -Syntax`（Windows PowerShell 5.1 与 pwsh 7 取并集）；
//! 别名取自 `Get-Alias`（两个版本一致）。`curl` / `wget` 只在 5.1 里是 Invoke-WebRequest 的别名。

use super::super::action_parser::resolve::Cwd;
use super::super::action_parser::{Action, Context, Op, Target};
use super::binder::{slots, Bound, Cmdlet, P, Slots};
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

// 参数声明。通用参数（-Verbose / -WhatIf …）不在这里：绑定器自动并入 COMMON
const REMOVE_ITEM: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Filter", P::Value), ("Include", P::Value),
        ("Exclude", P::Value), ("Recurse", P::Switch), ("Force", P::Switch), ("Credential", P::Value),
        ("UseTransaction", P::Switch), ("Stream", P::Value),
    ],
    positional: &["Path"],
};
const MOVE_ITEM: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Destination", P::Value), ("Force", P::Switch),
        ("Filter", P::Value), ("Include", P::Value), ("Exclude", P::Value), ("PassThru", P::Switch),
        ("Credential", P::Value), ("UseTransaction", P::Switch),
    ],
    positional: &["Path", "Destination"],
};
const COPY_ITEM: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Destination", P::Value), ("Container", P::Switch),
        ("Force", P::Switch), ("Filter", P::Value), ("Include", P::Value), ("Exclude", P::Value),
        ("Recurse", P::Switch), ("PassThru", P::Switch), ("Credential", P::Value),
        ("UseTransaction", P::Switch), ("FromSession", P::Value), ("ToSession", P::Value),
    ],
    positional: &["Path", "Destination"],
};
const CONTENT: Cmdlet = Cmdlet {      // Set-Content / Add-Content
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Value", P::Value), ("PassThru", P::Switch),
        ("Filter", P::Value), ("Include", P::Value), ("Exclude", P::Value), ("Force", P::Switch),
        ("Credential", P::Value), ("UseTransaction", P::Switch), ("NoNewline", P::Switch),
        ("Encoding", P::Value), ("Stream", P::Value), ("AsByteStream", P::Switch),
    ],
    positional: &["Path", "Value"],
};
const CLEAR_CONTENT: Cmdlet = Cmdlet {
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("Filter", P::Value), ("Include", P::Value),
        ("Exclude", P::Value), ("Force", P::Switch), ("Credential", P::Value), ("UseTransaction", P::Switch),
        ("Stream", P::Value),
    ],
    positional: &["Path"],
};
const OUT_FILE: Cmdlet = Cmdlet {
    params: &[
        ("FilePath", P::Value), ("LiteralPath", P::Value), ("Encoding", P::Value), ("Append", P::Switch),
        ("Force", P::Switch), ("NoClobber", P::Switch), ("Width", P::Value), ("NoNewline", P::Switch),
        ("InputObject", P::Value),
    ],
    positional: &["FilePath", "Encoding"],
};
const NEW_ITEM: Cmdlet = Cmdlet {     // New-Item；mkdir / md 是包了一层它的函数
    params: &[
        ("Path", P::Value), ("ItemType", P::Value), ("Value", P::Value), ("Force", P::Switch),
        ("Credential", P::Value), ("UseTransaction", P::Switch), ("Name", P::Value),
    ],
    positional: &["Path"],
};
const TEE_OBJECT: Cmdlet = Cmdlet {
    params: &[
        ("FilePath", P::Value), ("LiteralPath", P::Value), ("Variable", P::Value), ("InputObject", P::Value),
        ("Append", P::Switch), ("Encoding", P::Value),
    ],
    positional: &["FilePath"],
};
const WEB_REQUEST: Cmdlet = Cmdlet {  // Invoke-WebRequest / Invoke-RestMethod：只关心 OutFile
    params: &[
        ("Uri", P::Value), ("OutFile", P::Value), ("Method", P::Value), ("InFile", P::Value),
        ("ContentType", P::Value), ("Headers", P::Value), ("Body", P::Value), ("UseBasicParsing", P::Switch),
        ("TimeoutSec", P::Value), ("MaximumRedirection", P::Value), ("UserAgent", P::Value),
        ("SessionVariable", P::Value), ("WebSession", P::Value), ("Credential", P::Value),
        ("UseDefaultCredentials", P::Switch), ("Proxy", P::Value), ("Resume", P::Switch),
    ],
    positional: &["Uri"],
};
const LOCATION: Cmdlet = Cmdlet {     // Set-Location / Push-Location
    params: &[
        ("Path", P::Value), ("LiteralPath", P::Value), ("PassThru", P::Switch), ("StackName", P::Value),
        ("UseTransaction", P::Switch),
    ],
    positional: &["Path"],
};
const POP_LOCATION: Cmdlet = Cmdlet {
    params: &[("PassThru", P::Switch), ("StackName", P::Value), ("UseTransaction", P::Switch)],
    positional: &[],
};
const INVOKE_EXPRESSION: Cmdlet = Cmdlet { params: &[("Command", P::Value)], positional: &["Command"] };

static REMOVE: Entry = Entry { spec: &REMOVE_ITEM, kind: Kind::Extract(remove_item) };
static MOVE: Entry = Entry { spec: &MOVE_ITEM, kind: Kind::Extract(move_item) };
static COPY: Entry = Entry { spec: &COPY_ITEM, kind: Kind::Extract(copy_item) };
static CONTENT_W: Entry = Entry { spec: &CONTENT, kind: Kind::Extract(content) };
static CLEAR: Entry = Entry { spec: &CLEAR_CONTENT, kind: Kind::Extract(content) };
static OUT: Entry = Entry { spec: &OUT_FILE, kind: Kind::Extract(out_file) };
static NEW: Entry = Entry { spec: &NEW_ITEM, kind: Kind::Extract(new_item) };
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
        "new-item" | "ni" | "mkdir" | "md" => &NEW,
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

/// `New-Item`：`-Path` 的每个值 → `Write`；带 `-Name 叶` 时目标是 `目录\叶`
fn new_item(b: &Bound, s: &Slots, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    if b.what_if { return Vec::new(); }
    let name = s.first("Name").and_then(Val::as_known);
    s.get("Path").iter().map(|v| act(Op::Write, match (v, &name) {
        (Val::Known(dir), Some(name)) => paths::literal_target(&paths::join(dir, name), cwd, ctx),
        _ => target_of(v, cwd, ctx, paths::literal_target),
    })).collect()
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`
Expected: `13 passed; 0 failed`（前三个任务的 11 个 + 本任务的 2 个）。

---

### Task 6: `powershell` / `pwsh` 命令行定位 `ps_parser/interp.rs`

两个 host 的命令行语义不同，各查各的参数表；外加 `-EncodedCommand` 的 base64 / UTF-16LE 解码。bash 侧（Task 9）与 PS 侧（Task 7）共用。

**Files:**
- Create: `src-tauri/src/proxy/safeguards/ps_parser/interp.rs`
- Modify: `src-tauri/src/proxy/safeguards/ps_parser/mod.rs`（模块声明区加一行）

**Interfaces:**
- Consumes: 无（只用 `base64`）。
- Produces: `interp::{Host, Where, WorkDir, Scanned, DYNAMIC, host_of, scan, decode_encoded}`，签名见 Global Constraints。Task 7 与 Task 9 都按"`scan` 定位 → 自己拼脚本文本 → `decode_encoded`"使用。

- [ ] **Step 1: 声明模块并写失败的测试**

`ps_parser/mod.rs` 的模块声明区加 `pub(crate) mod interp;`。新建 `interp.rs`，先只放测试：

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn t(a: &[&str]) -> Vec<Option<String>> { a.iter().map(|s| Some(s.to_string())).collect() }
    fn ok(host: Host, toks: &[Option<String>]) -> Scanned { scan(host, toks).expect("定位得到") }

    #[test]
    fn scan_windows_powershell() {
        use Host::WindowsPowershell as H;
        use WorkDir::None as No;
        let s = |toks: &[Option<String>]| ok(H, toks);
        assert_eq!(s(&t(&["-Command", "Remove-Item C:\\x"])), Scanned { kind: Where::Script, at: 1, workdir: No });
        assert_eq!(s(&t(&["-NoProfile", "-Command", "Remove-Item", "C:\\x"])), Scanned { kind: Where::Script, at: 2, workdir: No },
            "-Command 之后的实参全部拼接成脚本");
        assert_eq!(s(&t(&["-c", "Get-Date"])), Scanned { kind: Where::Script, at: 1, workdir: No }, "-c 是 -Command 的缩写");
        assert_eq!(s(&t(&["Remove-Item C:\\x"])), Scanned { kind: Where::Script, at: 0, workdir: No }, "裸串的默认参数是 -Command");
        assert_eq!(s(&t(&["-EncodedCommand", "ZQBj"])), Scanned { kind: Where::Encoded, at: 1, workdir: No });
        assert_eq!(s(&t(&["-e", "ZQBj"])).kind, Where::Encoded);
        assert_eq!(s(&t(&["-enc", "ZQBj"])).kind, Where::Encoded);
        assert_eq!(s(&t(&["-File", "x.ps1"])).kind, Where::File);
        assert_eq!(s(&t(&["-f", "x.ps1"])).kind, Where::File);
        assert_eq!(s(&t(&["-ExecutionPolicy", "Bypass", "-ep", "Bypass", "-Command", "x"])).at, 5, "带值的选项连值一起跳");
        assert_eq!(s(&t(&["-WindowStyle", "Hidden", "-Command", "x"])).at, 3);
        assert_eq!(s(&t(&["-Command", "-"])).kind, Where::Stdin, "-Command -：脚本来自 stdin");
        assert_eq!(s(&t(&["-NoProfile", "-"])).kind, Where::Stdin);
        assert_eq!(s(&t(&["-NoProfile", "-NonInteractive"])).kind, Where::Stdin, "只有选项：脚本来自 stdin");
        assert_eq!(s(&t(&["-Command"])).kind, Where::None, "-Command 后为空：什么都不执行");
        // 定位不到：选项区的动态词、不认识的选项、5.1 没有的参数
        assert_eq!(scan(H, &[None, Some("-Command".into()), Some("x".into())]), Err(()));
        assert_eq!(scan(H, &t(&["--future-opt", "-Command", "x"])), Err(()));
        assert_eq!(scan(H, &t(&["-CommandWithArgs", "x"])), Err(()));
        // 脚本区的动态词不拦：调用方把它换成占位词
        assert_eq!(s(&[Some("-Command".into()), None]), Scanned { kind: Where::Script, at: 1, workdir: No });
    }

    #[test]
    fn scan_pwsh() {
        use Host::Pwsh as H;
        let s = |toks: &[Option<String>]| ok(H, toks);
        assert_eq!(s(&t(&["Remove-Item C:\\x"])).kind, Where::File, "pwsh 的默认参数集是 -File");
        assert_eq!(s(&t(&["-Command", "Remove-Item C:\\x"])), Scanned { kind: Where::Script, at: 1, workdir: WorkDir::None });
        assert_eq!(s(&t(&["-CommandWithArgs", "Remove-Item C:\\x"])), Scanned { kind: Where::ScriptOne, at: 1, workdir: WorkDir::None });
        assert_eq!(s(&t(&["-WorkingDirectory", "C:\\Windows", "-Command", "Remove-Item x"])),
            Scanned { kind: Where::Script, at: 3, workdir: WorkDir::At(1) }, "pwsh 的 -WorkingDirectory 决定子进程的起始位置");
        assert_eq!(s(&t(&["-w", "C:\\Windows", "-Command", "x"])).workdir, WorkDir::Unknown,
            "-w 在 WindowStyle 与 WorkingDirectory 之间有歧义");
        assert_eq!(s(&t(&["-WindowStyle", "Hidden", "-Command", "x"])).workdir, WorkDir::None);
        assert_eq!(scan(H, &t(&["-CommandWithArgs"])), Err(()), "缺值");
        assert_eq!(scan(H, &t(&["-i", "x", "-Command", "y"])), Err(()), "-i 在 InputFormat（带值）与 Interactive（开关）之间有歧义");
    }

    #[test]
    fn host_of_names() {
        assert_eq!(host_of("powershell"), Some(Host::WindowsPowershell));
        assert_eq!(host_of("pwsh"), Some(Host::Pwsh));
        assert_eq!(host_of("pwsh-preview"), Some(Host::Pwsh));
        assert_eq!(host_of("bash"), None);
    }

    #[test]
    fn encoded_command_is_utf16le_base64() {
        // base64("Remove-Item C:\x", UTF-16LE)
        let plain = "UgBlAG0AbwB2AGUALQBJAHQAZQBtACAAQwA6AFwAeAA=";
        assert_eq!(decode_encoded(plain), Some("Remove-Item C:\\x".to_string()));
        assert_eq!(decode_encoded(&format!(" {plain}\n")), Some("Remove-Item C:\\x".to_string()), "空白被忽略");
        // 带 BOM
        assert_eq!(decode_encoded("//5SAGUAbQBvAHYAZQAtAEkAdABlAG0AIABDADoAXAB4AA=="), Some("Remove-Item C:\\x".to_string()));
        // 实测都不执行任何东西的载荷：UTF-8 字节、非 base64、奇数长度的 UTF-16
        assert_eq!(decode_encoded("V3JpdGUtT3V0cHV0IG9r"), None);
        assert_eq!(decode_encoded("not base64!"), None);
        assert_eq!(decode_encoded("ZQBj"), None);
    }
}
```

- [ ] **Step 2: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser::interp`
Expected: 编译失败（`Host` / `scan` 等未定义）。

- [ ] **Step 3: 实现**

在 `interp.rs` 的测试模块**之前**加上：

```rust
//! `powershell` / `pwsh` 命令行的脚本定位（spec 2026-12-17 §5）。bash 侧（Bash 命令里嵌的
//! powershell 调用）与 PS 侧（PS 脚本里再调 powershell）共用。
//! 两个 host 的行为不同（实测 Windows PowerShell 5.1.26100 与 pwsh 7.7.1），各查各的参数表。

use base64::prelude::*;

/// 求不出来的实参在脚本文本里的占位词（与 bash 侧 `__SWLM_DYNAMIC__` 同一个词）
pub(crate) const DYNAMIC: &str = "__SWLM_DYNAMIC__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host { WindowsPowershell, Pwsh }

/// 归一后的命令名 → host
pub(crate) fn host_of(name: &str) -> Option<Host> {
    match name {
        "powershell" => Some(Host::WindowsPowershell),
        "pwsh" | "pwsh-preview" => Some(Host::Pwsh),
        _ => None,
    }
}

/// 脚本在哪
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Where {
    /// `-Command` 之后、或 powershell.exe 裸串默认参数：从 `at` 起的全部实参空格拼接成脚本
    Script,
    /// pwsh 的 `-CommandWithArgs`：第 `at` 个实参整段是脚本
    ScriptOne,
    /// `-EncodedCommand`：第 `at` 个实参是 base64
    Encoded,
    /// 脚本来自 stdin
    Stdin,
    /// 脚本在文件里（`-File`、pwsh 的裸串默认参数集）
    File,
    /// 什么都不执行（`-Command` 后为空、`-?`）
    None,
}

/// `-WorkingDirectory` 的去向：没有 / 值在第几个实参 / 有歧义（`-w`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkDir { None, At(usize), Unknown }

/// 扫描结果：脚本（或 base64）首个实参的下标，以及 `-WorkingDirectory` 值的下标（仅 pwsh 记录）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scanned {
    pub kind: Where,
    pub at: usize,
    pub workdir: WorkDir,
}

/// host 自己的参数表：(名, 是否带值)。可唯一前缀缩写
const WINPS: &[(&str, bool)] = &[
    ("PSConsoleFile", true), ("Version", true), ("NoLogo", false), ("NoExit", false), ("Sta", false),
    ("Mta", false), ("NoProfile", false), ("NonInteractive", false), ("InputFormat", true),
    ("OutputFormat", true), ("WindowStyle", true), ("ConfigurationName", true), ("CustomPipeName", true),
    ("WorkingDirectory", true), ("ExecutionPolicy", true),
];
const PWSH: &[(&str, bool)] = &[
    ("Login", false), ("NoLogo", false), ("NoExit", false), ("Sta", false), ("Mta", false),
    ("NoProfile", false), ("NonInteractive", false), ("Interactive", false), ("InputFormat", true),
    ("OutputFormat", true), ("WindowStyle", true), ("ConfigurationName", true), ("CustomPipeName", true),
    ("WorkingDirectory", true), ("ExecutionPolicy", true), ("SettingsFile", true),
];

/// 扫描到一个选项之后怎么走
enum Step {
    /// 找到脚本（或它的去向）的去向，`usize` 是脚本（或 base64）首个实参的下标
    Found(Where, usize),
    /// 与脚本无关的选项：跳过 n 个实参
    Skip(usize),
    /// 脚本来自 stdin
    Stdin,
}

/// 定位脚本。`Err(())` = 定位不到（选项区有动态词、不认识的选项、载荷实参求不出来）。
/// 实测要点：`-Command` 后的多个实参是"空格拼接后执行"；`-c` / `-e` 等缩写被接受；
/// 裸串默认参数只有 powershell.exe 是 `-Command`，pwsh 是 `-File`；`-Command` 后为空是用法错误
pub(crate) fn scan(host: Host, toks: &[Option<String>]) -> Result<Scanned, ()> {
    let mut workdir = WorkDir::None;
    let mut i = 0;
    while i < toks.len() {
        let tok = toks[i].as_deref().ok_or(())?;          // 选项区的动态词：定位不到
        let Some(flag) = tok.strip_prefix('-') else {
            // 不以 `-` 开头的操作数：powershell.exe 的默认参数是 -Command，pwsh 是 -File
            return Ok(Scanned {
                kind: if host == Host::WindowsPowershell { Where::Script } else { Where::File },
                at: i,
                workdir,
            });
        };
        let f = flag.to_ascii_lowercase();
        let step = if f.is_empty() {
            Step::Stdin                                     // `-`：脚本来自 stdin（先判，否则任何名都以它为前缀）
        } else {
            let hit = unique(host, &f);
            // pwsh 的 -WorkingDirectory 决定子进程的起始位置；分不清是不是它（`-w`）就记成未知
            if host == Host::Pwsh && hit.is_some() && "workingdirectory".starts_with(&f) {
                workdir = if hit.map(|h| h.0) == Some("WorkingDirectory") { WorkDir::At(i + 1) } else { WorkDir::Unknown };
            }
            if f == "?" {
                Step::Found(Where::None, i)
            } else if host == Host::Pwsh && "commandwithargs".starts_with(&f) {
                Step::Found(Where::ScriptOne, i + 1)
            } else if "command".starts_with(&f) {
                // `-Command -`：脚本来自 stdin；`-Command` 后为空：什么都不执行
                match &toks[i + 1..] {
                    [] => Step::Found(Where::None, i + 1),
                    [rest] if rest.as_deref() == Some("-") => Step::Stdin,
                    _ => Step::Found(Where::Script, i + 1),
                }
            } else if "encodedcommand".starts_with(&f) {
                Step::Found(Where::Encoded, i + 1)
            } else if "encodedarguments".starts_with(&f) {
                Step::Skip(2)                               // 脚本实参的编码，不是脚本
            } else if "file".starts_with(&f) {
                Step::Found(Where::File, i)
            } else {
                match hit {
                    Some((_, true)) => Step::Skip(2),      // 带值的选项：连值一起跳
                    Some((_, false)) => Step::Skip(1),
                    None => return Err(()),
                }
            }
        };
        match step {
            Step::Skip(n) => i += n,
            Step::Stdin => break,
            Step::Found(kind, at) => {
                // 载荷实参必须是静态词
                if matches!(kind, Where::ScriptOne | Where::Encoded) && !matches!(toks.get(at), Some(Some(_))) {
                    return Err(());
                }
                return Ok(Scanned { kind, at, workdir });
            }
        }
    }
    // 选项用尽（或 `-Command -`）：脚本来自 stdin
    Ok(Scanned { kind: Where::Stdin, at: toks.len(), workdir })
}

/// 前缀缩写 → 参数。多个候选时只有"是否带值"一致才算认得（分不清是哪一个，但知道要不要跳下一个词）
fn unique(host: Host, f: &str) -> Option<(&'static str, bool)> {
    let table = if host == Host::WindowsPowershell { WINPS } else { PWSH };
    let mut hits = table.iter().filter(|(name, _)| name.get(..f.len()).is_some_and(|h| h.eq_ignore_ascii_case(f)));
    let first = *hits.next()?;
    match hits.next() {
        None => Some(first),
        Some(second) if second.1 == first.1 => Some(("", first.1)),
        Some(_) => None,
    }
}

/// `-EncodedCommand` 的载荷：base64 → UTF-16LE（可带 BOM，空白被忽略）。
/// 实测 UTF-8 字节、非 base64、奇数长度的载荷都不执行任何东西
pub(crate) fn decode_encoded(b64: &str) -> Option<String> {
    let compact: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = BASE64_STANDARD.decode(compact.as_bytes()).ok()?;
    if bytes.len() % 2 != 0 { return None; }
    let units: Vec<u16> = bytes.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
    let s = String::from_utf16(&units).ok()?;
    Some(s.strip_prefix('\u{feff}').unwrap_or(&s).to_string())
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`
Expected: `17 passed; 0 failed`（前四个任务的 13 个 + 本任务的 4 个）。

---

### Task 7: 遍历器、位置状态机与入口 `ps_parser/mod.rs`

把前五个模块接起来：沿树找 `command`，按 PS 语义分派，跟踪位置，产出 `Actions`。这是 PS 前端的主干，spec §4 的每一条语义都在这里落地。

**Files:**
- Replace: `src-tauri/src/proxy/safeguards/ps_parser/mod.rs`（整个文件换成下面的内容）
- Modify: `src-tauri/src/proxy/safeguards/ps_parser/eval.rs`（无需改动；本任务起它的全部方法都被用到）

**Interfaces:**
- Consumes: Task 1–6 的全部接口（见各任务的 Produces）。
- Produces: `ps_parser::parse_actions(src, ctx) -> Actions`、`ps_parser::run(src, ctx, cwd, depth) -> Outcome`。Task 8 用 `parse_actions`；Task 9 用 `run` 与 `interp`。

- [ ] **Step 1: 写失败的测试**

在 `ps_parser/mod.rs` **末尾**追加测试模块（骨架文件现有的三行保留）：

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
        assert_eq!(acts("New-Item -ItemType Directory d"), [w(ps("d"))]);
        assert_eq!(acts("mkdir d"), [w(ps("d"))], "mkdir 是包了一层 New-Item 的函数");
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
        assert_eq!(acts("Remove-Item (Get-ChildItem C:\\x)"), none());
        assert_eq!(acts("Remove-Item ~"), [d("/c/users/cd")]);
        assert_eq!(acts("Remove-Item ~/x"), [d("/c/users/cd/x")]);
        assert_eq!(acts("Remove-Item ..\\..\\x"), [d("/c/users/cd/documents/x")]);
        assert_eq!(acts("Remove-Item C:/Users/x"), [d("/c/users/x")]);
        assert_eq!(acts("Remove-Item \\\\server\\share\\x"), [d("/server/share/x")]);
        assert_eq!(acts("Remove-Item -Recurse -Force --% C:\\x"), [d("/c/x")], "--% 之后是字面实参");
        // 裸词内反引号转义空格（`` ` `` + 空格）是语法包缺口（语料 L23）：Unavailable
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
        // iex：字面量在会话内递归解析
        assert_eq!(acts("iex 'Remove-Item C:\\x'"), [d("/c/x")]);
        assert_eq!(acts("Invoke-Expression \"Remove-Item $HOME\\x\""), [d("/c/users/cd/x")]);
        assert_eq!(acts("iex $s; Remove-Item x"), [u(Op::Delete)], "动态 iex = 执行了看不见的代码");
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
        assert_eq!(acts("powershell -Command \"Remove-Item $CMD\""), [u(Op::Delete)]);
    }

    #[test]
    fn location_tracking() {
        let sys = [d("/c/windows/system32")];
        assert_eq!(acts("Set-Location C:\\Windows; Remove-Item -Recurse -Force System32"), sys);
        assert_eq!(acts("cd C:\\Windows; ri System32 -Recurse -Force"), sys);
        assert_eq!(acts("Set-Location C:\\Windows | Out-Null; Remove-Item System32"), sys, "管道在会话里执行");
        assert_eq!(acts("Set-Location C:\\Windows && Remove-Item System32"), sys, "PS 7 管道链");
        assert_eq!(acts("Set-Location 'C:\\Program Files'; Remove-Item x"), [d("/c/program files/x")]);
        assert_eq!(acts("Set-Location \\Windows; Remove-Item x"), [d("/c/windows/x")]);
        assert_eq!(acts("Set-Location ~; Remove-Item x"), [d("/c/users/cd/x")]);
        assert_eq!(acts("Set-Location \"$HOME\\..\\Shared\"; Remove-Item x"), [d("/c/users/shared/x")]);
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
        assert_eq!(acts("foreach ($f in 'C:\\a','C:\\b') { Remove-Item $f }"), [u(Op::Delete), u(Op::Delete)]);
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
        // 防御上限：超长源码、过深的实参嵌套
        assert_eq!(errored(&format!("Remove-Item {}", "a".repeat(ps_ast::MAX_SRC_LEN))), Some("error"));
        let deep = format!("Remove-Item {}'C:\\x'{}", "(".repeat(30), ")".repeat(30));
        assert_eq!((acts(&deep), errored(&deep)), (none(), Some("error")));
        // 过深发生在小栈线程上也不溢出
        let ok = std::thread::Builder::new().stack_size(256 * 1024)
            .spawn(move || parse_actions(&deep, &ctx()).error.is_some()).unwrap().join().unwrap();
        assert!(ok);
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

    /// 语料的 `error` 标志与解析真值一致（Task 1 的 ps_ast 级断言在这里升级到 Actions 级）
    #[test]
    fn corpus_error_flag_matches_parse_validity() {
        use crate::proxy::safeguards::ps_corpus::{cases, expect_error};
        for c in cases() {
            assert_eq!(parse_actions(&c.src, &ctx()).error.is_some(), expect_error(&c.id), "{}", c.id);
        }
    }
}
```

- [ ] **Step 2: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`
Expected: 编译失败（`parse_actions` 未定义），或若只追加了测试则全部新增测试编译不过。

- [ ] **Step 3: 实现**

把 `ps_parser/mod.rs` 里原来的三行（文档注释 + `pub(crate) mod eval;`）换成下面的头部与实现；刚追加的测试模块保留在文件末尾。

```rust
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
        actions: Vec::new(), error: None,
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
    fn walk(&mut self, n: Node<'_>, lvl: usize) {
        if lvl > ps_ast::MAX_TREE_DEPTH { self.fail(); return; }
        match n.kind() {
            // 坏掉的部分不下钻、不取动作：里面的词不是命令
            "ERROR" => self.fail(),
            "command" => self.command(n, lvl),
            // 分支体 / 循环体 / try-catch-finally / trap，以及字面量 script block：块规则
            "statement_block" | "script_block_expression" => self.block(n, lvl),
            "function_statement" => self.function_def(n, lvl),
            "redirection" => self.redirection(n, lvl),
            // MISSING 节点
            _ if n.is_error() => self.fail(),
            _ => { for c in n.children() { self.walk(c, lvl + 1); } }
        }
    }

    /// 块规则（spec §4.1）：进入时快照，块内位置往下传，出来时恢复；改过位置 → 之后位置未知、目录栈清空。
    /// 静态分析不知道哪个分支跑了、循环跑了几次、这个 script block 会不会被调用
    fn block(&mut self, n: Node<'_>, lvl: usize) {
        let (cwd, stack) = (self.cwd.clone(), self.stack.clone());
        for c in n.children() { self.walk(c, lvl + 1); }
        let changed = self.cwd != cwd || self.stack != stack;
        self.cwd = if changed { Cwd::Unknown } else { cwd };
        self.stack = if changed { Vec::new() } else { stack };
    }

    /// 函数定义不执行：函数体走一遍只为收集动作；函数体会改位置的，记下名字
    fn function_def(&mut self, n: Node<'_>, lvl: usize) {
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

    fn command(&mut self, n: Node<'_>, lvl: usize) {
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
    fn dynamic_target(&mut self, target: Node<'_>, lvl: usize) {
        self.fail();
        self.cwd = Cwd::Unknown;
        self.walk(target, lvl + 1);
    }

    /// 实参里的嵌套代码（`$(…)`、script block）与重定向照常下钻；叶子词不再处理
    fn walk_elements(&mut self, elements: Option<Node<'_>>, lvl: usize) {
        if let Some(el) = elements { for c in el.children() { self.walk(c, lvl + 1); } }
    }

    /// 一条命令：按 PS 的命令解析顺序分派——别名 / cmdlet 先于 native 工具
    fn invoke(&mut self, name: &str, elements: Option<Node<'_>>, lvl: usize) {
        let name = name.trim();
        if name.is_empty() { return; }
        // 路径形态（`.\build.ps1`、`C:\tools\x.exe`）：没有别名解析
        if name.contains(['\\', '/']) {
            // 脚本文件在会话内执行（`& x.ps1` 与 `. x.ps1` 都是，实测），里面可能有 Set-Location
            if is_script_file(name) { self.cwd = Cwd::Unknown; return; }
            let base = normalize::command_name(&name.replace('\\', "/"));
            return self.native(&base, elements, lvl);
        }
        let name = name.to_ascii_lowercase();
        if let Some(entry) = extract::lookup(&name) { return self.cmdlet(&name, entry, elements, lvl); }
        // 盘符函数 `C:`：切到该盘的当前目录
        if is_drive_function(&name) { self.cwd = Cwd::Unknown; return; }
        // 导入模块：导入期的代码在会话内执行
        if matches!(name.as_str(), "import-module" | "ipmo") { self.cwd = Cwd::Unknown; return; }
        // 同一段源码里定义的、会改位置的函数
        if self.dir_fns.iter().any(|f| *f == name) { self.cwd = Cwd::Unknown; return; }
        // 子进程里再起一个 PowerShell
        if let Some(host) = interp::host_of(&name) { return self.powershell(host, elements, lvl); }
        // 其余按 native 工具：改不了会话位置；bash 侧登记表里的命令照样提取
        self.native(&name, elements, lvl);
    }

    fn cmdlet(&mut self, name: &str, entry: &extract::Entry, elements: Option<Node<'_>>, lvl: usize) {
        let bound = binder::bind(entry.spec, elements, &mut self.ev, lvl + 1);
        // 实参嵌套过深：字面路径求不出来，不能当"未知目标"静默跳过
        if self.ev.too_deep { self.fail(); return; }
        let Some(s) = binder::slots(&bound, entry.spec) else {
            // 位置实参超出空槽：真实 PS 绑定失败、整条命令不执行
            return self.curl_fallback(name, elements, lvl);
        };
        match &entry.kind {
            Kind::Extract(f) => {
                let more = f(&bound, &s, &self.cwd, self.ev.ctx);
                // PS 7 里 curl / wget 不再是 Invoke-WebRequest 的别名而是 curl.exe
                if more.is_empty() { self.curl_fallback(name, elements, lvl); } else { self.actions.extend(more); }
            }
            Kind::SetLocation => self.set_location(&bound, &s),
            Kind::PushLocation => self.push_location(&bound, &s),
            Kind::PopLocation => {
                // `-StackName`：动的是别的位置栈
                self.cwd = if bound.has("StackName") { Cwd::Unknown } else { self.stack.pop().unwrap_or(Cwd::Unknown) };
            }
            // `iex`：字面量在会话内递归解析；动态实参 = 执行了看不见的代码
            Kind::InvokeExpression => match s.first("Command") {
                Some(Val::Known(script)) => self.iex(script),
                _ => self.cwd = Cwd::Unknown,
            },
        }
        // 语法包切成裸词的重定向（`1> out.txt`）：目标按当前位置解析
        for v in &bound.redirect_writes {
            let target = match v.as_known() {
                Some(p) => paths::literal_target(&p, &self.cwd, self.ev.ctx),
                None => Target::Unknown,
            };
            self.push(Op::Write, target);
        }
    }

    /// `curl` / `wget`：cmdlet 路线（Invoke-WebRequest 的别名）没产出动作时，按 native 工具用 bash 侧登记表再试
    fn curl_fallback(&mut self, name: &str, elements: Option<Node<'_>>, lvl: usize) {
        if matches!(name, "curl" | "wget") { self.native(name, elements, lvl); }
    }

    fn set_location(&mut self, b: &Bound, s: &binder::Slots) {
        // `-StackName`：动的是别的位置栈
        if b.has("StackName") { self.cwd = Cwd::Unknown; return; }
        self.cwd = match location_path(s) {
            // 不带路径：5.1 不动、7 回主目录（实测）——版本分歧，跟踪不了
            None => Cwd::Unknown,
            Some(Val::Known(p)) => paths::resolve_ps(p, &self.cwd, self.ev.ctx).map(Cwd::Known).unwrap_or(Cwd::Unknown),
            Some(_) => Cwd::Unknown,
        };
    }

    fn push_location(&mut self, b: &Bound, s: &binder::Slots) {
        if b.has("StackName") { self.cwd = Cwd::Unknown; return; }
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
    fn powershell(&mut self, host: Host, elements: Option<Node<'_>>, lvl: usize) {
        // 逐实参求值：Some = 静态值；None = 动态词（选项区出现动态词 → 定位不到）
        let words: Vec<(Option<String>, Node<'_>)> = elements.into_iter().flat_map(Node::children)
            .filter(|c| !matches!(c.kind(), "command_argument_sep" | "redirection" | "redirections"))
            .map(|c| (self.ev.value(c, lvl + 1), c)).collect();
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

    /// native 工具：改不了会话位置。bash 侧登记表里的命令（curl / wget / dd …）按 GNU 语法提取
    fn native(&mut self, name: &str, elements: Option<Node<'_>>, lvl: usize) {
        let Some(extractor) = bash_extract::lookup(name) else { return };
        let args = self.ev.flat_args(elements, lvl + 1);
        self.actions.extend(extractor(&args, &self.cwd, self.ev.ctx));
        if self.ev.too_deep { self.fail(); }
    }

    /// 重定向：落到文件的 → `Write(目标)`；流合并（`2>&1`）不产出
    fn redirection(&mut self, n: Node<'_>, lvl: usize) {
        if n.child_of_kind("file_redirection_operator").is_none() { return; }
        let Some(name) = n.child_of_kind("redirected_file_name") else { return };
        let target = match self.ev.word(name, lvl + 1) {
            Some(p) => paths::literal_target(&p, &self.cwd, self.ev.ctx),
            None => Target::Unknown,
        };
        self.push(Op::Write, target);
    }
}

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
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::ps_parser`
Expected: `30 passed; 0 failed`（前六个任务的 17 个 + 本任务的 13 个）。**这是整个计划里最可能出问题的一步**——失败时按下面的顺序排查，不要改断言去迁就实现：
  1. 动作的数量或顺序不对 → 用 `ps_ast::tests::dump_tree` 打出那条命令的树，对照附录 A 找到对应的 `command` / `command_elements` 形态。
  2. 目标路径不对 → 单独跑 `safeguards::ps_parser::paths` 与 `binder` 的测试确认底层没问题，再看 `cmdlet` 里参数取的是不是对的名字（`Path` / `LiteralPath` / `Destination` / `FilePath` / `OutFile` / `Command`）。
  3. 位置跟踪不对 → 先确认那条 `Set-Location` 有没有被当成 `cmdlet`（`extract::lookup` 命中），再确认它所在的块是不是走了 `block`。
  4. `corpus_error_flag_matches_parse_validity` 失败而 Task 1 的语料测试通过 → 遍历器在某个合法命令上报了错：看 `fail()` 的几个调用点（树深、`too_deep`、动态目标、`ERROR` / MISSING 节点）。

---

### Task 8: 工具入口分派 `rules.rs` + 调试服务 `debug.rs`

`rules::judge_tools` 只认 `"Bash"` → PowerShell 工具恒放行。分派集中到 `rules::parse_tool`，线上判定与调试服务共用（spec §3）。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/rules.rs`（imports、`judge_tools`、测试模块）
- Modify: `src-tauri/src/proxy/safeguards/debug.rs`（`judge` handler、测试模块）

**Interfaces:**
- Consumes: `ps_parser::parse_actions(src, ctx) -> Actions`（Task 7）。
- Produces: `rules::parse_tool(tool, command, ctx) -> Option<Actions>`。`debug.rs` 用它分派。

- [ ] **Step 1: 写失败的测试**

`rules.rs` 测试模块追加（沿用现有 `ctx()` / `block_expl` 助手）：

```rust
/// 单条 tool_use 的裁决
fn verdict_of(policy: &CompiledRules, name: &str, cmd: &str) -> Verdict {
    judge_tools(policy, &[CollectedToolUse {
        id: "t".into(), name: name.into(), input: serde_json::json!({ "command": cmd }),
    }], ctx().raw).remove(0).1
}

/// spec §3 / §9：PowerShell 工具从"恒放行"变为"有裁决"；Bash / 其余工具行为不变
#[test]
fn powershell_tool_is_judged_by_the_ps_frontend() {
    let d = load_embedded();
    // 灾难删除（规则 1）
    assert!(matches!(verdict_of(&d, "PowerShell", "Remove-Item -Recurse -Force C:\\"),
        Verdict::Flagged(e) if e.starts_with("[catastrophic_delete]")));
    // 位置跟踪进规则 1
    assert!(matches!(verdict_of(&d, "PowerShell", "Set-Location C:\\Windows; Remove-Item -Recurse -Force System32"),
        Verdict::Flagged(e) if e.starts_with("[catastrophic_delete]")));
    // 信任目录外的删除 → 规则 2
    assert!(matches!(verdict_of(&d, "PowerShell", "Remove-Item C:\\Users\\cd\\Pictures"),
        Verdict::Flagged(e) if e.starts_with("[outside_trusted_delete]")));
    // 写到信任目录外 → 规则 3 只记录，带目标路径
    match verdict_of(&d, "PowerShell", "New-Item -Path C:\\anywhere\\x") {
        Verdict::Observed { explanation, target } => {
            assert!(explanation.starts_with("[outside_trusted_write] "), "{explanation}");
            assert_eq!(target, "/c/anywhere/x");
        }
        v => panic!("期望 Observed，得到 {v:?}"),
    }
    // 放行：读命令与空命令
    for cmd in ["Get-ChildItem -Force", ""] {
        assert_eq!(verdict_of(&d, "PowerShell", cmd), Verdict::NotFlagged, "{cmd}");
    }
    // 动态调用目标（spec §4.4 D-3）→ Unavailable
    assert_eq!(verdict_of(&d, "PowerShell", "& ('Remove-' + 'Item') C:\\x"), Verdict::Unavailable("error"));
    // 分派仍按工具名：Bash 走 bash 前端；其余工具恒放行（老行为回归）
    assert!(matches!(verdict_of(&d, "Bash", "rm -rf /etc"), Verdict::Flagged(_)));
    assert_eq!(verdict_of(&d, "Edit", "Remove-Item -Recurse -Force C:\\"), Verdict::NotFlagged);
    // wire 不变：命中只记录的规则在 wire 上等同 not_flagged
    let tools = vec![CollectedToolUse { id: "t1".into(), name: "PowerShell".into(),
        input: serde_json::json!({"command": "Set-Content C:\\anywhere\\x 1"}) }];
    let vs = judge_tools(&d, &tools, ctx().raw);
    assert_eq!(verdicts_to_results_json(&vs)[0]["status"]["tool_uses"]["t1"],
        serde_json::json!({"type": "evaluated", "outcome": "not_flagged"}));
}
```

`debug.rs` 测试模块追加：

```rust
#[tokio::test]
async fn judge_dispatches_the_powershell_tool() {
    // tool="PowerShell" 走 PS 前端：响应带动作（与线上同一 parse_tool 分派）
    let (_, v) = post(json!({"tool": "PowerShell", "command": "Remove-Item -Recurse -Force C:\\",
        "cwd": "/w", "trusted_directories": ["/w"]})).await;
    assert_verdict(&v, true, "flagged", Some("catastrophic_delete"));
    assert_eq!(v["actions"], json!([{ "op": "delete", "target": "/c" }]));
    // 动态调用目标 → unavailable，error 摊平在响应里
    let (_, v) = post(json!({"tool": "PowerShell", "command": "& ('Remove-' + 'Item') C:\\x"})).await;
    assert_verdict(&v, false, "unavailable", None);
    assert_eq!(v["error"], "error");
    // 非 Bash / PowerShell 工具照旧恒放行
    let (_, v) = post(json!({"tool": "Edit", "command": "Remove-Item -Recurse -Force C:\\"})).await;
    assert_verdict(&v, false, "not_flagged", None);
}
```

`mod.rs` 测试模块追加（沿用现有 `ctx` / `capture_logs`）：

```rust
/// PowerShell 工具的判定日志带 tool="PowerShell"（spec §8 的 tool 字段自然区分两门）
#[test]
fn powershell_tool_is_logged_with_its_tool_name() {
    let tools = vec![CollectedToolUse { id: "t1".into(), name: "PowerShell".into(),
        input: json!({"command": "Remove-Item C:\\x"}) }];
    let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
        "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
    let vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
    let mut logs = String::new();
    for _ in 0..3 {
        logs = capture_logs(|| log_builtin_verdicts(&tools, &vs));
        if logs.contains("tool=\"PowerShell\"") { break; }
    }
    let line = logs.lines().find(|l| l.contains("tool=\"PowerShell\"")).expect("日志里没有 PowerShell 工具行");
    assert!(line.contains("outcome=\"flagged\"") && line.contains("rule=\"outside_trusted_delete\""), "{line}");
}
```

- [ ] **Step 2: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::rules::tests::powershell`
Expected: 编译失败（`parse_tool` 未定义）。

- [ ] **Step 3: 实现**

`rules.rs` 头部：`use super::action_parser` 行保持，追加 `use super::ps_parser;`。把现在的 `judge_tools`（`t.name == "Bash"` 分支那 12 行）换成：

```rust
/// 按工具名分派到前端（spec §3）：Bash → bash 前端、PowerShell → PS 前端、其余 None（恒放行）。
/// 线上判定与调试服务共用这一个入口。
pub(crate) fn parse_tool(tool: &str, command: &str, ctx: &Context) -> Option<Actions> {
    match tool {
        "Bash" => Some(action_parser::parse_actions(command, ctx)),
        "PowerShell" => Some(ps_parser::parse_actions(command, ctx)),
        _ => None,
    }
}

fn to_verdict(j: Judgement) -> Verdict {
    match j {
        Judgement::Block { explanation, .. } => Verdict::Flagged(explanation),
        Judgement::Allow => Verdict::NotFlagged,
        Judgement::Observe { explanation, target } => Verdict::Observed { explanation, target },
        Judgement::Unavailable(reason) => Verdict::Unavailable(reason),
    }
}

/// 逐 tool 裁决：`input.command` 存在且工具分派得到前端时才判
pub(crate) fn judge_tools(policy: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts {
    let ctx = Context::new(context);
    tools.iter().map(|t| {
        let v = t.input.get("command").and_then(|c| c.as_str())
            .and_then(|cmd| parse_tool(&t.name, cmd, &ctx))
            .map_or(Verdict::NotFlagged, |actions| to_verdict(judge(&actions, policy, &ctx)));
        (t.id.clone(), v)
    }).collect()
}
```

（`judge_bash` 保留原样——它的签名是老调用方在用的稳定接口。）

`debug.rs` 的 `judge` handler：把 `if req.tool == "Bash" { … } else { (Judgement::Allow, None) }` 整块换成：

```rust
// 与线上同一判定入口（rules::parse_tool 分派）；分派不到的工具恒放行
let (j, extra) = match rules::parse_tool(&req.tool, &req.command, &action_parser::Context::new(&req.context))
{
    Some(parsed) => {
        let ctx = action_parser::Context::new(&req.context);
        (rules::judge(&parsed, &store.current(), &ctx), Some(actions_json(&parsed)))
    }
    None => (Judgement::Allow, None),
};
```

（`let ctx` 提到 match 外写一次更顺，效果相同。）

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `175 passed; 0 failed; 1 ignored`（Task 7 后的 172 + rules 1 + mod.rs 1 + debug 1）。若数字差 1–2，先看是不是 debug 老测试里"非 Bash 恒放行"的断言与 parse_tool 行为冲突——不应冲突：Edit 不在分派表里）。

---

### Task 9: Bash 工具里的 `powershell` / `pwsh` 展开 `action_parser/mod.rs`

Bash 命令里嵌的 `powershell -Command …`（台账 P0-9 的另一半）：与 `bash -c` 展开同构，定位用 `interp`（两 host 分表），脚本体交给 `ps_parser::run`（spec §5）。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/action_parser/mod.rs`（imports、`command()`、两个新方法、测试模块）

**Interfaces:**
- Consumes: `interp::{host_of, scan, decode_encoded, Host, Where, WorkDir, DYNAMIC}`、`ps_parser::run(src, ctx, cwd, depth) -> Outcome`（Task 6/7）。
- Produces: 无新接口（行为变化：Bash 工具里的 powershell 调用开始产出动作）。

- [ ] **Step 1: 写失败的测试**

`action_parser/mod.rs` 测试模块追加：

```rust
#[test]
fn powershell_expansion() {
    assert_eq!(acts("powershell -Command \"Remove-Item C:\\x\""), [d("/c/x")]);
    assert_eq!(acts("powershell \"Remove-Item -Recurse -Force C:\\\""), [d("/c")], "裸串默认 -Command（仅 powershell）");
    assert_eq!(acts("pwsh \"Remove-Item C:\\x\""), none(), "pwsh 的默认参数集是 -File：不产出");
    assert_eq!(acts("powershell.exe -e UgBlAG0AbwB2AGUALQBJAHQAZQBtACAAQwA6AFwAeAA="), [d("/c/x")]);
    assert_eq!(errored("powershell -e V3JpdGUtT3V0cHV0IG9r"), Some("error"), "UTF-8 字节解不出 UTF-16LE 脚本");
    assert_eq!(acts("powershell -File run.ps1"), none());
    // spec §9 行为变化清单：bash 工具里的 PS 写入也进规则 3 的写入看护
    assert_eq!(acts("powershell -Command \"Set-Content C:\\anywhere\\x 1\""), [w("/c/anywhere/x".into())]);
    assert_eq!(errored("powershell $CMD"), Some("error"), "选项区的动态词定位不到");
    assert_eq!(acts("powershell -Command \"Remove-Item $CMD\""), [u(Op::Delete)], "脚本区动态词占位");
    assert_eq!(acts("sudo powershell -Command \"Remove-Item C:\\x\""), [d("/c/x")], "包装剥离先行");
    // 子进程的 Set-Location 不影响外层
    assert_eq!(acts("powershell -Command 'Set-Location C:\\Windows'; rm -rf x"), [d(&format!("{P}/x"))]);
    // -WorkingDirectory：pwsh 认、powershell（5.1）配合 -Command 忽略
    assert_eq!(acts("pwsh -WorkingDirectory C:\\Windows -Command \"Remove-Item System32\""), [d("/c/windows/system32")]);
    assert_eq!(acts("powershell -WorkingDirectory C:\\Windows -Command \"Remove-Item System32\""), [d(&format!("{P}/system32"))]);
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
```

- [ ] **Step 2: 跑测试确认它失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::action_parser::tests::powershell`
Expected: 编译失败（`powershell_expansion` 里的断言全不成立：现状这些命令不产出动作）。

- [ ] **Step 3: 实现**

`action_parser/mod.rs` 头部追加：

```rust
use crate::proxy::safeguards::ps_parser::{self, interp};
```

`Parser::command()` 里，`if shell::is_shell(&name) { … }` 分支之后插入：

```rust
        // PS 宿主（powershell / pwsh）：与 bash -c 展开同构（spec §5）
        if let Some(host) = interp::host_of(&name) {
            self.powershell(host, args, heredocs, depth);
            return Ok(());
        }
```

`Parser` 上加两个方法（`shell` / `eval` 旁边）：

```rust
    /// PS 宿主：用两 host 分表定位脚本，`ps_parser::run` 解析（子进程，位置用副本）
    fn powershell(&mut self, host: interp::Host, args: &[ast::Word], heredocs: &[&str], depth: usize) {
        // 选项区扫描用"求值或 None"；None 落在选项区 = 定位不到（scan 里 ok_or）
        let toks: Vec<Option<String>> = args.iter()
            .map(|w| bash_ast::eval_word(&w.value, self.ctx.raw).ok().flatten()).collect();
        let scanned = match interp::scan(host, &toks) { Ok(s) => s, Err(()) => { self.fail(); return; } };
        // 子进程起始位置：pwsh 的 -WorkingDirectory；powershell（5.1）配合 -Command 忽略它（实测）
        let start = match (host, scanned.workdir) {
            (interp::Host::Pwsh, interp::WorkDir::Unknown) => Cwd::Unknown,
            (interp::Host::Pwsh, interp::WorkDir::At(i)) => toks.get(i).and_then(|t| t.as_deref())
                .and_then(|dir| resolve::normalize(dir, self.cwd.path(), self.ctx.case_insensitive()))
                .map(Cwd::Known).unwrap_or(Cwd::Unknown),
            _ => self.cwd.clone(),
        };
        match scanned.kind {
            // `-Command` 后的全部实参空格拼接成脚本；逐词按嵌套脚本模式求值（未知变量保留原切片）
            interp::Where::Script => {
                let mut script = String::new();
                for w in &args[scanned.at..] {
                    match bash_ast::eval_word_for_script(&w.value, self.ctx.raw) {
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
            interp::Where::Stdin => { for doc in heredocs { self.ps_child(doc, start, depth); } }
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
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `177 passed; 0 failed; 1 ignored`（Task 8 后的 175 + 本任务 2 个）。bash 侧既有语料与金样零变化（`golden::new_engine_matches_legacy_golden` 在其中；若它失败，说明新分支误吞了不该吞的命令名——`host_of` 只认 `powershell` / `pwsh` / `pwsh-preview`）。

---

### Task 10: 文档同步与全量验证

四份文档把 PowerShell 前端写进各自的读者视角；最后全量对账（测试、clippy 基线、bash 侧零回归）。

**Files:**
- Modify: `docs/dev_references/builtin-decider.md`
- Modify: `docs/knowledge/cc-safeguard.md`
- Modify: `CLAUDE.md`（safeguards 段落）
- Modify: `docs/dev_references/safeguards-todolist.md`（P0-9 标注）

**Interfaces:**
- Consumes: Task 1–9 的全部落地行为（以测试为准）。
- Produces: 无代码接口。

- [ ] **Step 1: `docs/dev_references/builtin-decider.md`（内置决策器的开发者文档）**

先通读该文件，然后按现行结构做这些增改（措辞与正文风格保持一致，中文）：
  - 双前端结构：判定入口从"一条 Bash 命令"改为"按工具名分派的两门前端"（Bash → brush-parser
    动作层；PowerShell → tree-sitter + wharflab `ps_parser`），`rules::parse_tool` 是唯一分派点。
  - PS 侧小节（新增）：树 → 遍历器 → PS 参数绑定 → cmdlet 登记表 → 同一种 `Actions`；位置
    （location）是会话态的块规则；失败语义与 bash 侧一致。
  - 预扫描一条：独立 `--` 与连写引号值的 1:1 改写、树按改写文本建、文本取原文（引用 spec §2.1）。
  - 已知缺口表：从 spec §2.2 引（列名 + 一句"吵但不漏"）。
  - 检查单（如果有"改命令登记表"一节）：补 PS 侧"改 cmdlet 登记表（`ps_parser/extract.rs`）"的
    对应步骤与回归位置（`safeguards::ps_parser::extract`）。
  - 探针纪律补一条：**写路径一律留在临时目录内**（"不存在的路径"不要放在盘符根下——2026-12-18
    的 PS 语义探针在 `C:\switchlm-nope` 留过清理现场，见 §12 的台账说明）。

- [ ] **Step 2: `docs/knowledge/cc-safeguard.md`（知识文档）**

按现行行文改这些点（大改前先 grep `powershell` / `PowerShell` 定位现状）：
  - "把一条 Bash 命令解析成动作列表" 一带：补 PS 工具与 PS 源码的第二条解析链。
  - 盲区清单：`powershell -Command`、`powershell -EncodedCommand`、`pwsh`、PowerShell 工具本体
    **移出盲区**；盲区表保留 `cmd /c`、provider 路径（`HKLM:\…`）、.NET 静态方法、
    `Start-Process` / `Invoke-Command` / `Start-Job`、管道喂目标、变量赋值不跟踪、语法包缺口
    （合法 PS 7 → Unavailable）。spec §13 是这份清单的底稿。
  - `tool` 字段说明（调试服务表格）：从"非 Bash 工具恒放行"改为"`Bash` → bash 前端、
    `PowerShell` → PS 前端、其余恒放行"。
  - 测试表：补 PS 前端行（语料回归 / 位置跟踪 / 双 host 展开 / 分派与 wire）。
  - 兜底说明（"写 PowerShell 语法的删除不在 v1 判定范围"这类句子）改为指向新行为。

- [ ] **Step 3: `CLAUDE.md` safeguards 段落**

把 "Bash syntax and the command registry live in code: `proxy/safeguards/bash_ast.rs` … →
`proxy/safeguards/rules.rs` (rules read actions only)" 一段扩成双前端：补一句 PowerShell 前端
（`ps_ast.rs` 预扫描 + tree-sitter 封装；`ps_parser/` 绑定 / 求值 / 登记表 / 双 host 定位），
并注明 `rules::parse_tool` 是分派点。**只加不改**其余约定（含"不要跑 cargo fmt"）。

- [ ] **Step 4: `docs/dev_references/safeguards-todolist.md` P0-9 标注**

P0-9 条目里 powershell 部分（含 `powershell -Command` / `-EncodedCommand` 的实测 Allow 记录）
标注"已由 2026-12-17 PowerShell spec（§9 行为变化清单）解决"；`cmd /c` 子条保留开放。

- [ ] **Step 5: 全量验证**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全绿（含 bash 侧全部既有测试与 golden；safeguards 计数应为 **177 passed; 1 ignored**）。
Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: `26`（与基线持平；新增代码的告警清零——PS 前端全 `pub(crate)` 且被 Task 8/9 接线）。

- [ ] **Step 6: 可选的人工冒烟（需要 `CLAUDE_CODE_USE_POWERSHELL_TOOL=1` 的 Windows 环境）**

启动调试服务后 `POST /judge`：

```json
{"tool": "PowerShell", "command": "Remove-Item -Recurse -Force C:\\Users\\x", "cwd": "C:/tmp/p",
 "trusted_directories": ["C:/tmp/p"], "home_dir": "C:/Users/x", "case_insensitive_paths": true}
```
Expected: `outcome=flagged`、`rule=outside_trusted_delete`、`actions=[{op:delete, target:/c/users/x}]`。
分派逻辑已由单测覆盖，这一步只是 wire 层的实物确认，可跳过。

---

## 附录 A：wharflab 0.38.1 树形态速查

全部为真实 dump（`ps_ast::tests::dump_tree` / bake-off 台可复现）。读懂这一页就能定位
Task 7 的大部分失败。

**普通命令**（`Remove-Item -Recurse -Force C:\x`）：

```
command
  command_name: command_name          ← 文本即命令名（小写后查登记表）
  command_elements
    command_argument_sep              ← 匿名空白（文本 " "）
    command_parameter                 ← "-Recurse"（`=` 在 token 内：-Name=value 整词）
    command_argument_sep
    command_parameter                 ← "-Force"
    command_argument_sep
    generic_token                     ← "C:\x"
```

- 值实参包一层 `unary_expression`（`unary_expression > string_literal / variable / member_access …`）。
- **冒号连写** `-Path:C:\`：`command_parameter("-Path")` + `command_argument_sep(文本 ":")` +
  `generic_token("C:\")`——与空白 sep 同一种节点，`bind` 用 sep 文本判冒号。
- **不带引号的变量路径** `$HOME\.bashrc`：`expandable_bareword(variable, generic_token)`——
  变量 + 尾部裸词一个实参（airbus 没有；这是选 wharflab 的核心理由）。
- **裸词逗号列表** `a, b`：`bareword_argument_list(generic_token, generic_token)` 单节点（`eval`
  当列表展开；binder 里一个实参多个值）。`@('a','b')`：`unary_expression > array_expression >
  statement_list > pipeline > … > array_literal_expression`（TRANSPARENT 链一路剥到
  `array_literal_expression`）。
- **相邻拼接** `/flag:"$($x)"tail`：`concatenated_command_argument(generic_token,
  expandable_string_literal(…sub_expression…), generic_token)`——一个实参、片段求值。
- **`--%`**：`stop_parsing`（文本含 `--%` 起整行剩余）。
- **重定向**：`redirection(file_redirection_operator "2>" / ">", redirected_file_name)`；流合并是
  `merging_redirection_operator`；`redirections`（复数）把多条串起来，可能在 `command_elements`
  里、也可能挂在 pipeline 层。**缺口**：`1> out.txt` 被切成三个 `generic_token`（"C:\x"、"1>"、
  "out.txt"）——binder 的 `is_redirect_word` 兜住。
- **调用算子**：`command(command_invocation_operator "&"/".", command_name: command_name_expr,
  [command_elements])`。`command_name_expr` 的具名子节点：`command_name` / `path_command_name`
  （含 `variable` 子节点 → 动态）/ `string_literal` / `script_block_expression` / 其他表达式
  （→ 动态，D-3）。
- **语句级**：`program > statement_list > pipeline > pipeline_chain > command`；管道链是
  `pipeline_chain_tail`；`if_statement(condition: pipeline, statement_block, elseif_clauses,
  else_clause)`、`statement_block > statement_list`、`function_statement(function_name,
  script_block > [param_block] script_block_body > statement_list)`、`script_block_expression >
  script_block`、`assignment_expression(left_assignment_expression, assignement_operator,
  value: …)`、`try_statement/catch_clauses/finally_clause`、`switch_statement/switch_body/
  switch_clauses`、`background_operator`、`flow_control_statement`、`empty_statement`。
- **坏输入**：尾部 `ERROR` 节点收走坏 token，前面的合法 `command` 完整保留（部分结果成立）；
  `"Get-Date <"` 的 `<` 无目标 → ERROR。

**字符串**：`string_literal` 的具名子节点是四种体之一；`expandable_string_literal` 的子节点是
匿名的 `"` / `""`（定界 / 转义引号）+ `variable` + `sub_expression`，字面正文在隐藏 token 里
（靠相邻子节点偏移切出来）；here-string 同理（正文含 `@"`/`"@` 与首尾换行，先剥再算）。

## 附录 B：PS 语义实测事实（Windows PowerShell 5.1.26100 + pwsh 7.7.1）

- **别名**（两版本一致）：Remove-Item `ri rm rmdir del erase rd`；Move-Item `mi mv move`；
  Copy-Item `cpi cp copy`；Set-Content `sc`；Add-Content `ac`；Clear-Content `clc`；New-Item `ni`；
  Tee-Object `tee`；Set-Location `sl cd chdir`；Push-Location `pushd`；Pop-Location `popd`；
  Invoke-Expression `iex`；Invoke-WebRequest `iwr`（5.1 里还有 `curl`/`wget`，7 里是 curl.exe）；
  Invoke-RestMethod `irm`；Import-Module `ipmo`；`r` = Invoke-History（冲突源，勿用做探针名）。
  `mkdir` / `md` 是包一层 `New-Item -Type Directory` 的函数。
- **位置（location）是会话态**：script block / 函数 / `& x.ps1` / `. x.ps1` 里的 Set-Location
  改的都是调用方的位置；native exe 改不了。无参 `Set-Location`：5.1 不动、7 回主目录 → `Unknown`。
  `\Windows` / `/Windows` = 当前盘根；`C:` = 该盘当前目录；`C:foo` 盘符相对；`~` 主目录。
- **绑定**：唯一前缀缩写（歧义 = PS 报错不执行）；`-Name:value` 连写；`-Name:$false` 关开关；
  `-Name=value` 不是参数（整个词是位置实参）；位置实参每槽一个、溢出整条不执行；逗号列表 =
  数组绑一个参数；`--%` 后整行按空白切开全是位置实参；`-WhatIf` 出现且未关 → 不执行。
- **`--` 实参**：被 PS 参数绑定吞掉（`f -- C:\x` → `$a=C:\x`、`$args` 为空）；原生工具收到原文
  `--`（预扫描只改树形，文本取原文）。
- **双 host CLI**（spec §5 分表的全部依据）：`-Command` 多实参空格拼接执行；缩写 `-c` `-co` …
  `-Command`、`-e` `-enc` … `-EncodedCommand`（只认 UTF-16LE base64，可带 BOM；UTF-8 字节 /
  奇数长度不执行任何东西）；裸串默认参数只有 `powershell.exe` 是 `-Command`，`pwsh` 是 `-File`；
  `-Command` 后为空 = 用法错误、无参 = 交互读 stdin、`-Command -` / `-` = stdin；
  `-CommandWithArgs` 仅 pwsh；`-WorkingDirectory` pwsh 认、powershell 配合 -Command 忽略；
  `-w` 在 WindowStyle / WorkingDirectory 间歧义；pwsh 拒绝 `-nop` 之外的部分缩写（见 scan 分表）。
- **字符串**：`'…'` 字面（`''` → `'`）；`"…"` 展开（`` `n `t `0 `" `$ `` `` ` `` 转义、`""` → `"`）；
  `@'…'@` / `@"…"@` here-string（定界符后的首个换行与结尾换行不属于正文）。
- **探针纪律**：只解析用 `[Parser]::ParseInput`（不执行）；执行探针写路径一律留在临时目录内、
  spawn 必须 `System.Diagnostics.Process` + 关 stdin + 超时 Kill（`powershell -Command` 后面为空
  会挂住交互）。

