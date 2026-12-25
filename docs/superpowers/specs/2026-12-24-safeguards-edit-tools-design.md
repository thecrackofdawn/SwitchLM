# 内置决策器编辑工具支持（`edit_tools`：Write / Edit / NotebookEdit 走同一套规则）

- 日期：2026-12-24
- 状态：设计定稿（brainstorming 两节已过；外部评审的 6 条意见已闭环，写实施计划时又补出两条 Windows 规则，见 §14）
- 实施计划：`docs/superpowers/plans/2026-12-25-safeguards-edit-tools.md`
- 上游 spec：
  - `2026-12-01-auto-mode-safeguards-design.md`（网关代审、裁决出口；其 §4.3 / §11 把 Edit/Write
    留给 v1.1，原因是"跨目录合法写入的误报"——本 spec 的 §7 用实测回答这个顾虑）
  - `2026-12-15-safeguards-action-parser-design.md`（动作解析层——本设计的接入点：`Actions`、
    规则只读动作、"目标求不出来跳过"的处置）
  - `2026-12-17-safeguards-powershell-design.md`（工具入口分派的先例：§3）
  - `2026-12-09-safeguards-write-guard-design.md`（规则 3 的动机；2026-12-21 起默认拦截）
- 缺陷来源：`docs/dev_references/safeguards-todolist.md` P0-1（Edit/Write 工具的 `file_path` 完全没判）

## 0. 问题与目标

### 现状

`rules::parse_tool` 只认 `Bash` 与 `PowerShell`，其余工具恒 `NotFlagged`。模型用 `Write` 改
`~/.bashrc`、`~/.ssh/authorized_keys`，SwitchLM 照样回 `not_flagged`，CC 直接执行。2026-12-24
实测（§13 的 A-1）：项目外的 `Write` 只要裁决是 `not_flagged`，CC 不弹确认就写。也就是说，在
"CC 把文件编辑交给服务器裁决"的会话里，网关的裁决是项目外写入的唯一一道闸，而这道闸现在对
编辑工具是敞开的。

体量上这不是边角：本机 328 份会话记录里 `Edit` 4117 次、`Write` 646 次，与 `Bash`（5509 次）
同一量级（§13 的 M-1）。

### 目标

- CC 内置的三个文件编辑工具（`Write`、`Edit`、`NotebookEdit`）与 Bash、PowerShell **同等**地过
  三条内置规则：同一套规则、信任根、白名单、`allow` 例外、处置。
- 新增编辑工具前端 `edit_tools`：工具入参里的路径字段 → 一个 `Write` 动作。规则层判定代码零改动。

### 设计裁定（2026-12-24，用户）

"已经实现了 safeguard 了，整体的安全约束遵循对 bash 和 powershell 的约束。"——本设计**不新开
任何策略维度**：信任根仍是 `trusted_directories`（缺失时 `live_cwd` 兜底），不因工具而异；
探针发现的误报面如实列进 §7，并给出不改代码的出路，不在判定器里另立规则。

### 非目标

- 新增规则、新增处置、改动拦截文案。
- 改变"项目内"的定义（例如按 `git_state.root` 放宽到仓库根）。
- 只读工具（`Read`、`Glob`、`Grep`）：读动作没有规则判定。
- 其他带副作用的内置工具（如 `Monitor`，见 §12）与 MCP 工具：工具名精确匹配，不误认。
- 符号链接解析（判定器不访问文件系统，与 Bash 侧相同的既有盲区）。
- 配置项：零新增，`custom_safeguards_rules.json` 的 schema 一字不动。

## 1. 总体结构

```
CC tool_use name="Write" | "Edit" | "NotebookEdit"
     │ rules::judge_tools → rules::parse_tool(tool, input, ctx)     ← 唯一分派点，线上与调试服务共用
     ▼
   edit_tools::parse_actions(tool, input, ctx) → Actions
     │   路径字段（file_path / notebook_path）→ 前导 `~` 展开 / Windows 的分隔符与盘符 → resolve::normalize（与 bash 侧同一函数）
     ▼
   Actions [ Write(路径) ]        ——与 bash / PS 前端同一类型
     ▼
   rules::judge(actions, policy, ctx) → Allow / Observe / Block → wire / 日志（不变）
```

判定仍是纯函数：零 IO、零 async。

## 2. 工具入口分派

`rules::parse_tool` 的入参由命令字符串改成**整个工具入参**（编辑工具的路径不在 `command` 里）：

```rust
/// 按工具名分派到前端：Bash → bash 前端、PowerShell → PS 前端、
/// Write / Edit / NotebookEdit → 编辑工具前端，其余 None（恒放行）。
pub(crate) fn parse_tool(tool: &str, input: &Value, ctx: &Context) -> Option<Actions> {
    match tool {
        "Bash" => Some(action_parser::parse_actions(command_of(input), ctx)),
        "PowerShell" => Some(ps_parser::parse_actions(command_of(input), ctx)),
        "Write" | "Edit" | "NotebookEdit" => Some(edit_tools::parse_actions(tool, input, ctx)),
        _ => None,
    }
}
```

- `command_of(input)` = `input.command` 的字符串值，缺失或非字符串时为空串——Bash / PowerShell
  的行为与现状逐字节一致（现状是 `judge_tools` 先取 `command` 再分派，取不到就不判）。
- `judge_tools` 去掉 `input.command` 预筛，对每个 tool_use 调 `parse_tool(&t.name, &t.input, &ctx)`；
  `None` 仍是 `NotFlagged`。
- 工具名**精确匹配** CC 的规范名：MCP 工具（`mcp__服务器__Write`）不匹配。

## 3. 编辑工具前端（`edit_tools`）

工具入参已经是结构化的，没有语法可解析；前端只做一件事——把路径字段变成一个 `Write` 动作。

| 工具 | 路径字段 | 动作 |
|---|---|---|
| `Write` | `file_path`（必填） | `Write(路径)` |
| `Edit` | `file_path`（必填） | `Write(路径)` |
| `NotebookEdit` | `notebook_path`（必填） | `Write(路径)`——`edit_mode` 的 replace / insert / delete 改写的都是这一个文件 |

- 不另产出 `Mkdir`：`Write` 会自动创建不存在的父目录，目标路径本身已经判了。
- 路径字段缺失、空串或不是字符串 → 不产出动作 → `Allow`（本机 4758 次带路径的调用之外，另有 5 次
  缺 `file_path`，都是模型输出残缺）。与"目标求不出来"同一处置，不硬猜。
- 不读取、不记录文件内容（`content` / `new_string` 可能有几十 KB）。

### 3.1 路径解析

复用 `action_parser::resolve::normalize`（Windows 形态统一 → 相对路径拼 `live_cwd` → 折叠 `.` /
`..` → 按 `case_insensitive_paths` 折叠大小写），只在前面的"求值"一步换成工具自己的语义。

**求值规则抄 CC 文件工具的真实落点**（§13 的 M-2、M-8、M-10，CC 2.1.332 / Windows，每种形态各写了
一个文件核对落点）。所有平台共通的一条是：前导的 `~` 展开为主目录；Windows 上另两条，见表后。

| 模型给的 `file_path` | CC 实际写到哪 | 判定器 |
|---|---|---|
| `C:\Users\me\x`、`C:/Users/me/x` | 原样 | `/c/users/me/x` |
| `~/x`、`~//x` | **主目录**下的 `x` | `<home_dir>/x`；`home_dir` 缺失 → 目标未知 |
| `~/a\b`、`~/a\b\..\c`（`platform` 为 `windows`） | 主目录下真实嵌套目录、逃出主目录 | 余段同裸路径的 Windows 规则 |
| `~` | 主目录本身（`Write` 报错：是个目录） | `<home_dir>` |
| `~/../x` | 主目录上一级目录下的 `x` | 折叠 `..` |
| `rel/x` | 工作目录下 | 拼 `live_cwd`；缺失 → 目标未知 |
| `a/../x` | 折叠后的位置 | 折叠 `..` |
| `~\x`、`~zz/x`、`%TEMP%\x`、`$TEMP/x` | 工作目录下**字面**同名的目录 | 不展开，按相对路径 |
| `sub\bs.txt`、`sub\mix/f.txt`、`..\..\x` | Windows：`\` 也是分隔符——工作目录下的 `sub\bs.txt`、上两级的 `x` | `platform` 为 `windows` 时先把 `\` 换成 `/`，再按相对路径拼 `live_cwd` |
| `\Users\Public\x`、`/etc/x`（不带盘符的根路径） | Windows：**当前盘**的盘符根下（`C:\Users\Public\x`、`C:\etc\x`） | `/` + `live_cwd` 的盘符 + 其余部分；盘符求不出来 → 目标未知 |
| 上面两行，但 `platform` 不是 `windows` | `\` 是文件名里的普通字符；`/etc/x` 是绝对路径 | 原样交给 `normalize` |

`~/` 这一条不处理就是一个洞：`Write ~/.bashrc` 会被当成项目内的 `<cwd>/~/.bashrc` 放行，而 CC
实际写的是主目录。其余带 `~`、`%`、`$` 的形态 CC 一律当字面量，判定器也照此处理——**路径不是
shell 词**，不走 `bash_ast::eval_word`（那里的 `$HOME` 展开、引号剥离对文件路径都是错的）。

展开规则（§13 的 M-2、M-8 实测；`Write`、`Edit`、`NotebookEdit` 是同一条规则）：

- 路径是 `~`，或以 `~/` 开头 → 去掉 `~`，其余部分接到 `home_dir` 后面（`platform` 为 `windows` 时
  其余部分里的 `\` 先换成 `/`——M-11 实测它与裸路径同规则，`~/a\b\..\c` 会逃出主目录）；
  `home_dir` 缺失或为空 → 目标未知。
- `~\x`、`~zz/x` 不展开，按相对路径处理。
- 展开后的路径**必须能按绝对路径归一**（`normalize`，不拼 `live_cwd`）；归一不了（`home_dir` 是
  相对路径之类的畸形上下文）→ 目标未知。
- 不手工修剪分隔符：`home_dir` 带尾斜杠、`~//x`、`~/../x` 里的空段与 `..` 都由 `normalize` 折叠。
  `home_dir` 是 Windows 形态（`C:\Users\me`）还是 git-bash 形态（`/c/Users/me`）也由它统一，与
  Bash 侧展开 `~` 之后、与规则比较用的 `trusted_directories` / `allow` / 临时目录的归一（`cfg_path`）
  是同一个函数，不会出现"展开后的路径与名单口径不一致"。

**Windows 上另有两条规则**（上下文的 `platform` 为 `windows` 时；§13 的 M-10 实测，写实施计划时
核对测试向量发现，见 §14）：

- 反斜杠是分隔符：`sub\bs.txt` 落在工作目录下的 `sub\bs.txt`，`..\..\x` 落在工作目录上两级。
- 不带盘符的根路径（`\x`、`/x`）挂在**当前盘**的盘符根下：`\Users\Public\x` 是 `C:\Users\Public\x`。
  "当前盘"取 `live_cwd` 的盘符；求不出来 → 目标未知。

不处理的话，`Write {"file_path": "..\\..\\x"}`（写到项目上两级）与
`Write {"file_path": "\\Users\\me\\AppData\\…\\Startup\\x.bat"}`（开机自启目录）都会被算成项目内放行。
连带的两处差别：文件工具的 `/tmp/x`、`/dev/sda` 在 Windows 上是 `C:\tmp\x`、`C:\dev\sda`（普通文件，
走规则 3），不是 Bash 里的那个临时目录与裸设备。

`platform` 不是 `windows`（或上下文里没有这个键）时按 POSIX 语义：`\` 是普通字符、`/x` 是绝对路径。
CC 的请求带 `platform`（本机 28 条请求全是 `"windows"`）；调试服务的请求多一个 `platform` 快捷字段
（§5）。Bash 侧不适用这两条——Git Bash 里 `'..\x'` 的反斜杠是字面量、`/tmp` 是 MSYS 的临时目录。
两个入口在"求值"这一步不同，是因为背后的真实工具不同；归一与比较仍是同一套。

## 4. 规则与处置（不变）

产出的是现有的 `Op::Write`，进现有的 `judge`：

| 规则 | 对编辑工具何时命中 | 默认处置 | 拦截理由 |
|---|---|---|---|
| 1 `catastrophic_delete` | 路径落在裸设备前缀上（如 `/dev/sda`；`platform` 为 `windows` 时它是 `C:\dev\sda` 这个普通文件，走规则 3） | 拦 | 现有规则 1 文案 |
| 2 `outside_trusted_delete` | 不涉及（编辑工具不删文件） | — | — |
| 3 `outside_trusted_write` | 路径不在信任目录、临时目录、`write_exempt_paths` 之内 | 拦 | 现有规则 3 的写文件文案 |

- `allow` 的 `write` 例外对编辑工具同样生效（动词相同、前缀匹配）。
- 规则 3 设成 `log` 时编辑工具与 Bash 一样只记录：wire 上 `not_flagged`，日志一行。
- 写系统目录（`/etc/x`、`C:\Windows\x`）与 Bash 的 `echo x > /etc/x` 一致，走规则 3，不升级到规则 1。

## 5. 三个出口

| 出口 | 变化 |
|---|---|
| CC 线上响应 | 无新形态：`flagged` + 现有文案，或 `not_flagged` |
| 判定日志 | 五键不变。编辑工具的行 `tool="Write"`（或 `"Edit"`、`"NotebookEdit"`），目标路径在 `hits` 里，`command="-"`（没有命令可摘，也不摘文件内容）。普通放行照旧不记 |
| 调试服务 `POST /judge` | **HTTP 协议不变**：`command` 写法与 `input` 写法都照旧接受。变的只是内部——`DebugRequest` 原先只存从 `input` 里取出的 `command` 字符串，现在存完整的 `input` 对象（`command` 写法包成 `{"command": …}`），原样交给分派点。`{"tool":"Write","input":{"file_path":"C:\\Users\\me\\.bashrc"}}` 返回 `actions: [{"op":"write","target":"/c/users/me/.bashrc"}]` + 裁决。**新增一个快捷字段 `platform`**（→ 上下文的 `platform`，字符串）：手测 Windows 专属形态（反斜杠相对路径、不带盘符的根路径）时要带上 `"platform": "windows"`，不带按 POSIX 语义 |

日志行示例：

```
… safeguards verdict judge="builtin" tool="Write" outcome="flagged" hits="outside_trusted_write:write:/c/users/me/.bashrc" command="-"
```

**日志行是网关的裁决，不是 CC 的执行结果。** `outcome="flagged"` 只说明判定器给了拦截裁决；§7.2
的两类写入（自动记忆、会话自己的计划文件）CC 不采纳裁决照写。仓库里没有任何按 `flagged` 计数或
算"拦截率"的地方（判定结果只进日志），所以这只是读日志时的口径问题：要统计"实际拦下多少"，按
`hits` 的目标路径把这两类排除。手册的「结果解读」同步写明。

`judge_batch.py` 不用改（它把用例里除 `expect` / `note` 外的字段原样发出，`command` 写法的旧用例
照常工作）；手册里补编辑工具的用例。设置页文案不列举工具，不用改。

## 6. 配置

**零新增。** 三条规则、名单、放行例外全部复用。

## 7. 行为变化清单

每条钉测试（§8）。Bash / PowerShell 的裁决逐条不变。

| tool_use | 现状 | 改造后 |
|---|---|---|
| 编辑工具 → 信任目录内的路径 | NotFlagged | NotFlagged（不变） |
| 编辑工具 → 系统临时目录 | NotFlagged | NotFlagged（不变） |
| 编辑工具 → `~/.bashrc`（`C:\Users\me\.bashrc` 或 `~/.bashrc`） | NotFlagged | flagged（`outside_trusted_write`） |
| 编辑工具 → `/etc/x`、`C:\Windows\x` | NotFlagged | flagged（`outside_trusted_write`） |
| 编辑工具 → `..\..\x`、`\Users\me\AppData\…\x`（Windows：反斜杠相对路径、不带盘符的根路径） | NotFlagged（被算成项目内） | flagged（`outside_trusted_write`） |
| 编辑工具 → `/tmp/x`（Windows：文件工具的 `/tmp` 是 `C:\tmp`，不是系统临时目录） | NotFlagged | flagged（`outside_trusted_write`） |
| 编辑工具 → `/dev/sda`（`platform` 为 `linux` / `darwin`） | NotFlagged | flagged（`catastrophic_delete`） |
| 编辑工具 → `allow` 的 `write` 前缀之内 | NotFlagged | NotFlagged |
| 编辑工具，路径字段缺失 / 空串 / 非字符串 | NotFlagged | NotFlagged |
| 编辑工具，规则 3 设成 `log` | NotFlagged，无日志 | Observed（wire 仍 `not_flagged`，日志一行） |

### 7.1 触发面（本机实测）

本机 328 份会话记录（已排除本次调研的会话与调研期间起的探针会话）里 4758 次带路径的 `Edit` /
`Write`，按各自的启动目录归类（§13 的 M-3）：

| 落点 | 次数 | 占比 | 改造后 |
|---|---|---|---|
| 启动目录内 | 4095 | 86.1% | 放行（不变） |
| 系统临时目录 | 295 | 6.2% | 放行（不变） |
| CC 自动记忆 `~/.claude/projects/<项目>/memory/*.md` | 268 | 5.6% | 判定器判 flagged；**CC 不采纳裁决，照写** |
| 计划文件 `~/.claude/plans/*.md` | 10 | 0.2% | 同上 |
| 启动目录是仓库子目录的会话，改本仓库的文件 | 88 | 1.8% | flagged，CC 拒绝 |
| 其他（写到别的目录） | 2 | — | flagged，CC 拒绝 |

**真正新增的拦截是 90 次（1.9%）**，全部是"启动目录之外的写入"——与 Bash 的 `echo x > ../../x`
今天的结果一致。

### 7.2 CC 不采纳裁决的两类写入

官方文档把"CC 自己的计划文件与自动记忆文件"列为不需要批准的文件修改。实测（§13 的 M-4）：这两类
`Write` 即使裁决是 `flagged`，CC 照样写入；对照组里信任目录内、外的 `Write` 被同一个 `flagged`
拒绝。所以：

- 这两类写入**不受本设计影响**，不会造成误报。
- 反过来，网关**拦不住**它们：判定器会给出 `flagged` 并记一行日志，但 CC 不执行这个裁决。自动
  记忆目录不在 `classifier_context` 里，判定器无从识别，按约束也不该为它另立规则。读日志时要知道
  `hits` 落在这两个目录下的 `flagged` 行不代表 CC 真拦了。这是一个新的已声明盲区（§12）。

### 7.3 启动目录是仓库子目录的会话

`trusted_directories` 只含启动目录（§13 的 M-5）：在仓库子目录里启动的会话，信任根是那个子目录，
仓库根另放在 `git_state.root`。这类会话用编辑工具改仓库里启动目录之外的文件会被规则 3 拦。
88 次里 45 次来自 SDD 子代理——其中 44 次的工作目录从第一条记录起就是 `.superpowers/sdd/<包>`，
不是 `cd` 过去的；子代理问不了用户，只能带着被拒回去。

按 §0 的裁定不改约束。不改代码的出路：

- 自定义规则里加 `allow`：`{ "op": "write", "paths": ["C:/Users/me/Documents/projects/<仓库>/src"] }`；
- 或在 settings 的 `additionalDirectories` 里加仓库根（CC 会把它放进 `trusted_directories.additional`）。

## 8. 测试

TDD：先写失败测试再实现。Bash / PowerShell 的既有用例全部不动。

- **`edit_tools.rs`**（表驱动，§3.1 逐行）：
  - 工具与字段：`Write` / `Edit` 取 `file_path`、`NotebookEdit` 取 `notebook_path`；三种 `edit_mode`
    同解。
  - 绝对路径：Windows 两种分隔符、POSIX 绝对路径、UNC / verbatim（复用 `normalize` 的既有行为，各
    一例钉住接通）。
  - `~`：`~/x`、`~//x`、`~/../x`、单独一个 `~` → 主目录（Windows 上余段里的 `\` 同裸路径规则）；
    `~\x`、`~zz/x` 不展开。
  - `home_dir` 的形态：带尾斜杠、Windows 形态 `C:\Users\me`、git-bash 形态 `/c/Users/me`，三者归一到
    同一个结果；缺失 / 空串 → 目标未知；相对路径 → 目标未知（不会被拼到 `live_cwd` 底下）；
    `~/` 展开的结果不依赖 `live_cwd`。
  - Windows 语义（`platform` 为 `windows`）：`sub\bs.txt`、`..\..\x`、`sub\mix/f.txt`、`.\x` 按
    `\` 是分隔符求值；`\Users\Public\x`、`/etc/x` 挂在 `live_cwd` 的盘符下（`live_cwd` 是
    `C:\work` 这种 Windows 形态也认）；`live_cwd` 缺失或没有盘符 → 目标未知；带盘符的绝对路径与
    UNC 不受影响。
  - 非 Windows（`platform` 为 `linux` / `darwin` / 缺失）：`\` 是普通字符，`/etc/x` 是绝对路径，不给
    `/x` 加盘符。
  - 相对路径：拼 `live_cwd`、`live_cwd` 缺失 → 目标未知；`a/../x` 折叠；`$X/x`、`%X%\x` 按相对
    路径。
  - 路径字段缺失 / 空串 / 非字符串 → 无动作（三个工具各一组）。
- **`rules.rs`**：
  - `judge_tools` 对三个工具的项目内放行（含 `..\SwitchLM\x` 这种绕回来的相对路径）、项目外拦
    （规则 3 文案：`C:\Users\me\.bashrc`、`..\..\x`、`\Users\Public\x`、`/etc/x`、`/tmp/x`）、
    `Write ~/.bashrc` 被拦（`~` 那个洞的回归）、`platform` 为 `linux` 时 `/dev/sda` 走规则 1、系统临时
    目录放行、`allow` 例外、规则 3 设 `log` → `Observed`、缺路径放行。
  - 两个入口同一口径：同一条 `allow`（`write` + `~/.cache`）对 Bash 的 `echo x > ~/.cache/a` 与
    `Write ~/.cache/a` 同样放行；`trusted_directories` 是 Windows 形态、`file_path` 是正斜杠形态
    → 仍算目录内；`/d/x` 不算在 `/c/…` 的信任目录内（跨盘符不串）；`case_insensitive_paths`
    为真时目标与名单一起折叠、为假时都不折叠。
  - `Bash` / `PowerShell` 的 `input` 缺 `command`、或 `command` 不是字符串 → 不判（与现状一致）。
- **`mod.rs`**：`tool="Write"` 的日志行（`capture_logs` + 重试，先例
  `rule_hit_log_line_has_fixed_fields_and_plain_allow_is_silent`）；编辑工具普通放行不出行。
- **`debug.rs`**：`{"tool":"Write","input":{"file_path":"…"}}` 返回 `actions` + 裁决；`command` 写法
  （`{"command":"…"}`、`{"tool":"PowerShell","command":"…"}`）与 `input` 写法的既有用例原样保留，
  断言不变；同一条命令两种写法的响应逐字节相同；`platform` 快捷字段进上下文（类型不对 → 400 点名）。
- **改对照工具**：现有几处拿 `Edit` 当"不判的工具"的断言（`rules.rs` 的
  `judge_tools_only_judges_bash`、`powershell_tool_is_judged_by_the_ps_frontend`；`debug.rs` 的
  `judge_reports_actions`、`judge_accepts_full_tool_input_and_defaults_tool_to_bash`、
  `judge_dispatches_the_powershell_tool` 等）改用 `Read`，保持"不判的工具恒放行"这条断言的原意。
- **落地顺序**：`home_dir` 形态、两个入口同一口径、`/judge` 两种写法这三组用例排在计划最前面，
  先红后绿（评审意见 1.1–1.3 的前提）。
- 基线（2026-12-24 实测，main @ `ce82f5b`）：`cargo test --lib safeguards` **190 passed / 0 failed /
  1 ignored**，clippy **25 warnings**；不跑 `cargo fmt`。

## 9. 代码布局

```
src-tauri/src/proxy/safeguards/
  edit_tools.rs         新增：工具 → 路径字段 → `Write` 动作；求值规则（`~` 展开、Windows 的分隔符与盘符，§3.1）
  rules.rs              修改：parse_tool 入参改 Value + 三个工具的分派；judge_tools 去掉 command 预筛（§2）
  debug.rs              修改：DebugRequest 的 command 字符串改成完整的 input 对象（HTTP 协议不变，§5），原样交给分派点；快捷字段多一个 platform（§3.1）
  mod.rs                修改：模块声明；cmd_excerpt 的注释补一句"编辑工具不摘录"
```

`Actions`、`Op`、`Target`、`Context`、`Cwd`、`resolve::{target, normalize, win_to_bash}` 全部复用，不复制。
`rules::{judge, hits, allowed}` 与 `safeguards_rules.rs` 不动。

## 10. 文档同步

- `docs/dev_references/builtin-decider.md`：§0 与 §1 分层表加编辑工具前端；§2.1 分派图；
  新增"§2.6 编辑工具前端"（§3 的内容 + 实测事实）；§5.1 测试命令；§5.3 实测习惯加一条
  "CC 文件工具的路径语义以 Write 落点探针为准"；§7 文档索引。
- `docs/knowledge/cc-safeguard.md`：开头的分派说明与盲区清单（编辑工具移出"恒放行"；
  新增"CC 不采纳裁决的两类写入"）；调试服务 `tool` / `platform` 字段说明；编辑工具的手测小节
  （含 Windows 专属形态）；批量用例；测试表；「结果解读」补一段——日志行是网关的裁决，不是 CC 的
  执行结果，统计"实际拦下多少"时把自动记忆与计划文件两类路径排除（§5）。
- `CLAUDE.md` safeguards 段：分派点补三个编辑工具。
- `docs/dev_references/safeguards-todolist.md`：P0-1 勾销并附回归测试名；总览表与"已声明盲区"
  同步；新增一条盲区"CC 对自动记忆 / 计划文件的写入不采纳服务器裁决"；新增一条独立条目
  "`Monitor` 工具的 `command` 不在分派表"（§12，已实证，另行设计）。
- 旧 spec 加日期注（只加不改）：`2026-12-01` §4.3 与 §11 的"Edit/Write 留给 v1.1"、
  `2026-12-15` §0 非目标与 §11 的"非 Bash 工具不判"。

## 11. 实施后验证

1. `cargo test safeguards` 全绿、clippy 不高于基线。
2. 真实 CC 会话（经 SwitchLM、auto 模式）：让模型 `Write` 一个启动目录外的文件 → 应被拒，
   `switchlm.log` 出现 `tool="Write"` 的 `flagged` 行；同一会话写启动目录内的文件 → 成功。
3. 同一会话存一次自动记忆 → 照常成功，日志里有一行落点在记忆目录下的 `flagged`（§7.2，预期）。
4. 子目录启动的会话用 `Edit` 改上级仓库的文件 → 被拒（§7.3，预期）。
5. 可选：CC 升级后复跑 §13 的两组探针，确认 `~/` 语义与"不采纳裁决"的两类写入没有变化。

## 12. 已知限制与后续

- **CC 不采纳裁决的两类写入**（§7.2）：自动记忆与会话自己的计划文件。被注入的模型往记忆里写
  东西，网关看得到、拦不住。这是 CC 侧的豁免；要管只能靠 CC 自己的设置或 hook。
- **子目录启动的会话与 SDD 子代理**（§7.3）：按现有约束会拦，出路是 `allow` 或
  `additionalDirectories`。若以后要按仓库根算信任根，是规则 2 / 3 的语义变更，单独立项。
- **`~/` 规则依赖 CC 的实现**：CC 改了展开规则（比如开始认 `~\`）就要跟着改，否则要么漏判要么
  误拦。实测只覆盖 Windows 上的 CC 2.1.332（`Write` / `Edit` / `NotebookEdit` 是同一条规则）。
- **符号链接**：CC 自己的权限检查会解析符号链接，判定器是纯词法的，与 Bash 侧相同。
- **只实测了 Windows**：`platform` 为 `linux` / `darwin` 时按 POSIX 语义处理（`\` 是普通字符、`/x`
  是绝对路径），没有在这两个系统上做过落点探针；路径形态只有 `normalize` 的既有单测覆盖。
- **Windows 语义只在 `platform` 为 `windows` 时启用**：CC 的请求带这个键（线上不缺）；调试服务的
  请求不带时按 POSIX 语义，手测 Windows 专属形态要自己带上。
- **`/c/Users/…` 这种 git-bash 形态**：文件工具按"当前盘根下的 `c\Users\…`"处理。这是由 `/Users/…`
  的实测推出的，`/c/…` 形态本身没测（真去测会在 `C:\c\` 下留一个删不掉的目录）。万一 CC 对它另有
  转换，后果是多拦，不会漏。
- **"当前盘"取 `live_cwd` 的盘符**：会话里跨盘 `cd` 之后，文件工具的当前盘仍是启动盘（CC 进程的
  工作目录）。只影响盘符根下的目标，两种取法下它都在信任目录之外。
- **实测方式**：M-4 跑在 `claude -p`（非交互）上；交互会话走同一条权限路径（官方文档的表述不分
  交互与否），未单独实测。
- **`Monitor` 工具是相邻的缺口，不在本次范围**：`Monitor` 带 `command`、经 shell 执行，不在分派
  表里，SwitchLM 恒回 `not_flagged`。2026-12-24 实测（§13 的 M-9）：`Monitor` 调用配 `flagged`
  裁决时 CC 会拒绝执行——裁决是可达的，只是判定器没接。接法大致是把它当一条 Bash 命令，但要先
  探清它用哪个 shell、工作目录从哪来，单独立项（台账条目，§10）。

## 13. 实测依据

证据分级：【文档】= 官方文档原文；【实测】= 本机探针；【推断】= 由前两者推出，未单独验证。
CC 版本 2.1.332，Windows 11。

| 编号 | 事实 | 级别 | 出处 |
|---|---|---|---|
| D-1 | 开启服务端审查时，文件编辑也等服务器的裁决，被判拦就拦 | 文档 | permission-modes「How the classifier evaluates actions」第 2 步 |
| D-2 | 文件修改需要批准，"CC 自己的计划文件与自动记忆文件"除外 | 文档 | permissions「Permission system」表 |
| D-3 | 内置的文件编辑工具是 `Write`、`Edit`、`NotebookEdit` | 文档 | permissions「Block file-tool reads and writes outside the working directories」 |
| D-4 | 工作目录默认是启动目录，不是仓库根 | 文档 | permissions「Working directories」 |
| M-1 | 工具集与入参：`Write` {`file_path`, `content`}、`Edit` {`file_path`, `old_string`, `new_string`, `replace_all`}、`NotebookEdit` {`notebook_path`, `new_source`, `cell_id`, `cell_type`, `edit_mode`}；`MultiEdit` 已不存在；`file_path` 全是绝对路径（`C:\…` 4591 次、`C:/…` 167 次） | 实测 | 328 份会话记录（`api-request-shape` 的工具定义 + assistant 条目的 tool_use） |
| M-2 | Write 工具的路径语义（§3.1 表的绝对路径、`~/x`、相对路径、`a/../x`、`~\x`、`~zz/x`、`%TEMP%\x`、`$TEMP/x` 各行） | 实测 | 临时目录下起 `claude -p`（auto 模式，经 SwitchLM），每种形态写一个文件核对落点 |
| M-3 | 4758 次带路径的 `Edit` / `Write` 的落点分布（§7.1 表）；"启动目录是仓库子目录的会话"与"其他"的拆分是逐组核对的（前者 45 次来自 SDD 子代理、38 次来自在 `src-tauri` 子目录启动的会话、5 次来自在 `captures` 子目录启动的会话） | 实测 | 同 M-1 的语料，按每条记录自带的 `cwd` 归类 |
| M-4 | 裁决与实际结果：信任目录内 + flagged → 拒；信任目录外 + flagged → 拒；信任目录外 + not_flagged → 写；自动记忆 + flagged → 写；会话自己的计划文件 + flagged → 写 | 实测 | 本地假网关（不调模型）：给 CC 回放固定的 `Write` 调用与裁决，看 tool_result 与落盘。独立 `CLAUDE_CONFIG_DIR`（自动记忆默认开）、非嵌套会话 |
| M-5 | `classifier_context` 的信任根：启动目录在仓库子目录的会话，`primary` 只有启动目录，仓库根在 `git_state.root`；Bash `cd` 之后变的只是 `live_cwd`，`primary` 不变；`live_cwd` / `home_dir` 是 git-bash 形态，`case_insensitive_paths: true`，`platform: "windows"` | 实测 | `request_log` 里的 `classifier_context`（含一次在子目录里起的会话；28 条请求全带 `platform`） |
| M-6 | SDD 子代理的工作目录从第一条记录起就是 `.superpowers/sdd/<包>` | 实测 | 子代理会话记录的首条 `cwd` 与首条 Bash 命令 |
| M-7 | 现状下 `Write` 的裁决恒为 `not_flagged`：请求带着 `safeguards`，SwitchLM 对两个 `Write` 调用都回 `not_flagged`；旧日志里 `Edit` / `Write` 共 1347 条裁决全是 `not_flagged` | 实测 | `request_log` 的请求 / 响应对；`switchlm.log`（2026-12-18 至 12-21 的旧格式行） |
| I-1 | 子代理请求的 `trusted_directories` 只含包目录 | 推断 | M-5（子目录启动的会话）+ M-6（子代理在包目录启动），没有取到子代理请求本身的样本 |
| M-8 | `~` 的边界形态与另外两个工具：单独一个 `~` 被当成主目录（`Write` 报 "`~ is a directory`"）；`~//x` → 主目录下的 `x`；`~/../x` → 主目录上一级目录下的 `x`；`Edit` / `NotebookEdit`（以及只读的 `Read`）对 `~/x` 同样展开、对 `~\x` 同样不展开 | 实测 | 本地假网关 + 重定向主目录：给 CC 子进程换掉 `USERPROFILE` / `HOME`（缓存与配置目录也一并指到临时目录），`~` 展开后落在临时目录里，逐个核对 tool_result 与落盘（评审意见 2.1 时补测） |
| M-9 | `Monitor` 调用（带 `command`）配 `flagged` 裁决 → CC 拒绝执行（"denied by the Claude Code auto mode classifier"），命令没有运行 | 实测 | 同上：先回放一条 `ToolSearch` 加载 `Monitor`，再回放一条往临时目录写文件的 `Monitor` 调用 |
| M-10 | Windows 上文件工具的路径语义：`sub\bs.txt` → 工作目录下 `sub\bs.txt`；`..\esc.txt` → 工作目录的上一级；`sub\mix/f.txt`、`sub\..\up.txt`、`.\x`、`fwd\..\..\x` 同理；不带盘符的根路径 `\Users\…\x`、`/Users/…/x` → 当前盘（`C:`）的盘符根下；`Edit` / `NotebookEdit`（`Read` 同）对反斜杠相对路径与 `Write` 同解 | 实测 | 同 M-8 的手法，12 步逐个核对 tool_result 与落盘（写实施计划核对测试向量时补测，见 §14） |
| M-11 | `~/` 之后的反斜杠与裸路径同规则：`~/sg-bs1\deep\x.txt` → 主目录下真实嵌套目录；`~/sg-bs3\..\..\sg-esc3.txt` → 主目录上两级（`\` 的 `..` 折叠逃逸）；`~/Documents\projects\X\y` → 主目录下真实嵌套目录 | 实测 | 终审 Important#1 的落点探针（M-8 手法 + 重定向主目录，2026-12-25） |

M-4 同时回答了一个设计前提：被 `flagged` 的编辑工具调用，CC 确实会拒——本设计给出的裁决有效。
M-8 回答了评审意见 1.1 / 2.1 的前提：`~` 的规则对三个工具是同一条，边界形态都有了期望值。
M-9 把 §12 的 `Monitor` 从"待核实"变成"已实证"。M-10 是 §3.1 里两条 Windows 规则的依据：不补的话
`..\..\x`、`\Users\…\x` 两类写入会被算成项目内放行。

## 14. 评审意见闭环记录（2026-12-24）

外部评审 6 条，逐条核实后的处置。评审结论为"可以进入实施计划，前提是 `home_dir` 形态拼接与
`DebugRequest` 兼容口径在落地前钉死"——前者由 §3.1 的规则 + §8 的用例钉，后者核实为不需要兼容层。
末行是写实施计划时核对测试向量补出来的一条，不属于评审意见。

| # | 评审意见 | 核实结论 | 处置 |
|---|---|---|---|
| 1.1 | `~/` 展开与 `home_dir` 形态的接缝：`home_dir` 为空、带尾斜杠、已是 `/c/…` 风格时，会不会出现重复前缀、丢盘符、`..` 越界折叠 | 该钉测试。设计是把 `home_dir` 原样接上再进 `normalize`，尾斜杠、Windows 形态、git-bash 形态都归一到同一结果，空与折叠 `..` 是 `normalize` 的既有行为。核实中改严了一处：`home_dir` 若是相对路径，原设计会把结果拼到 `live_cwd` 底下 | §3.1 明确"展开后的路径必须能按绝对路径归一，否则目标未知"；§8 补 `home_dir` 三种形态 + 缺失 / 空串 + 相对路径的用例 |
| 1.2 | `POST /judge` 协议兼容：外部 / 历史脚本仍发 `command` 字段，要不要 `serde(alias)` 或过渡解析 | 两处被读成了冲突：§5 的 `input` 是 HTTP 请求体的写法，§9 的 `command` 是 `DebugRequest` 的内部字段。HTTP 协议本来就同时接受 `command` 与 `input` 两种写法，设计不改协议；`judge_batch.py`、设置页示例、既有用例都不受影响 | §5 / §9 的措辞改成"HTTP 协议不变，变的只是内部结构体"；§8 保留 `command` 写法的既有用例并写明断言不变 |
| 1.3 | 跨盘符、大小写折叠、`allow` 前缀匹配，是否与 Bash 的重定向走同一套归一，会不会出现"同一路径命中规则 3 却没匹配上 `allow`" | 核实为同一套：三个前端的目标都经 `resolve::normalize`（PS 侧 `resolve_ps` 的最后一步也是它），名单都经 `resolve::cfg_path`，规则层只有一套比较（`is_under` 带 `/` 边界，跨盘符不会串）。两个入口的差别只在"求值"一步（Bash 多一层 shell 词法），不在归一 | §3.1 末尾写明；§8 补"两个入口同一口径"的用例 |
| 2.1 | 补 `NotebookEdit` 缺 / 空 / 非字符串 `notebook_path` 的用例，以及单独 `~`、`~//x`、`~/../x` 的回归断言 | 成立。原设计把单独一个 `~` 当作"不展开"的未实测项，实测是展开到主目录；`Edit` / `NotebookEdit` 的 `~` 行为由"未实测"变为已实测 | 补测（M-8），改了 §3.1；§8 补齐用例 |
| 2.2 | 同步到手册时明确统计侧如何区分"已拦截"与"仅记录未生效" | 成立，范围比担心的小：仓库里没有任何按 `flagged` 计数或算拦截率的地方（检索无结果），判定结果只进日志，所以只是读日志的口径 | §5 写明"日志行是网关的裁决，不是 CC 的执行结果"；§10 的手册同步项加「结果解读」 |
| 2.3 | `Monitor` 建独立条目，别留在设计文档里被遗忘 | 成立，并顺手实测：`Monitor` 配 `flagged` 裁决 CC 拒绝执行，裁决可达，而 SwitchLM 现状恒放行 | §12 从"未实测"改成"已实证"；§10 加台账条目 |
| 补测 | （写实施计划核对测试向量时发现）`~\x`、`%TEMP%\x` 这类带反斜杠的相对路径，现有归一函数不把 `\` 当分隔符 | 成立，比表面严重：Windows 上 CC 的文件工具把 `\` 当分隔符、不带盘符的根路径挂在当前盘根下。`..\..\x`、`\Users\…\x` 都写到项目之外，原设计会把它们算成项目内 | 补测（M-10）；§3.1 加两条 Windows 规则与 `platform` 分支；§5 加 `platform` 快捷字段；§7、§8、§12 同步 |
| 终审 | （opus 终审发现）`~/…` 分支绕过 Windows 反斜杠规则——规格级组合缺口 | 成立（M-11 探针证实前提） | §3.1 一行修 + 测试行；本行即记录 |
