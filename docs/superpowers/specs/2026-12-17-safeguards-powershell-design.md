# 内置决策器 PowerShell 支持（`ps_parser`，动作与规则层共用）

> **2026-12-21（晚）更新**：整条命令解析失败不再产生 `Unavailable`（**放通**）——下文所有"解析失败
> → Unavailable / 无法判定"的表述以此为准（见 `2026-12-15` spec §6 的 2026-12-21 注）：语法包缺口
> （§2.2 表）、D-3 动态调用目标、参数漂移守卫等触发 `Actions.error` 的形态现在一律放通；`error` 仍记在
> `Actions` 上，调试服务照常显示。

- 日期：2026-12-17（2026-12-18 按 bake-off 与实测修订，修订点见各节「实测」标注与 §14）
- 状态：设计定稿；实施计划 `docs/superpowers/plans/2026-12-18-safeguards-powershell.md`
- 上游 spec：
  - `2026-12-01-auto-mode-safeguards-design.md`（网关代审、四态裁决、失败语义）
  - `2026-12-15-safeguards-action-parser-design.md`（动作解析层——本设计的接入点：`Actions`、
    规则只读动作、失败语义）
  - `2026-12-08-safeguards-brush-parser-design.md`（bash 前端先例：真实语法树、解析失败
    → 无法判定）
- 缺陷来源：`docs/dev_references/safeguards-todolist.md` P0-9（不透明载荷静默放行）中
  powershell 部分；`cmd /c` 仍开放。

## 0. 问题与目标

### 两个入口，两种现状

1. **CC 的 `PowerShell` 工具**（tool_use `name:"PowerShell"`，入参 `command`）。CC 2.1.332
   二进制实证：工具描述 "Executes a given PowerShell command with optional timeout. Working
   directory persists between commands; shell state (variables, functions) does not."。启用途径：
   Windows 下 `CLAUDE_CODE_USE_POWERSHELL_TOOL=1`（preview）、MXC 沙盒后端（此时 Bash 被拒、
   只剩 PowerShell 工具）、无 Git Bash 时的 shell 选择。**SwitchLM 现在收到这类 tool_use 恒
   `NotFlagged`**（`rules::judge_tools` 只认 `"Bash"`）——对这些用户，内置决策器等于不存在。
2. **Bash 工具里嵌的 powershell 调用**（`powershell -Command "Remove-Item …"`、
   `powershell -EncodedCommand <b64>`）。动作解析层不产出（2026-12-15 spec 非目标），台账
   P0-9 实测全 Allow："Windows 上 Bash 工具做系统级破坏的标准写法正是 cmd/powershell"。

### 目标

- 新增 PowerShell 语法前端 `ps_parser`：一条 PS 源码 → 动作列表，产出与 bash 侧**同一种
  `Actions`**，规则层（三条规则、放行例外、判定顺序）**零改动**。
- 两个入口都接上：工具入口按 `name:"PowerShell"` 分派；嵌套入口在 bash 侧做
  `powershell`/`pwsh` 展开（与 `bash -c` 展开同构）。
- 失败模式与 bash 侧一致：解析不出 → `Actions.error` → `Unavailable` → CC 转"检查不了"。
  宁可吵，不可静默漏判。

### 非目标

- `cmd /c`（`del`/`rd`/`format`）：另一门语言，台账 P0-9 剩余部分。
- 注册表 / 证书等 PS provider 路径的语义判定：目标一律 `Unknown`。立项位置是 P0-7（敏感
  目标清单）+ P0-12（系统状态命令），与 bash 侧 `reg add`、`schtasks` 同样留白。
- 非文件类危险 cmdlet（`Format-Volume`、`Clear-Disk`、`Stop-Computer`、`Remove-Service`）：
  P0-12，与 bash 侧 `shutdown` 同一类缺口。
- .NET 静态方法调用（`[System.IO.File]::Delete('C:\x')`）、`Start-Process` /
  `Invoke-Command` / `Start-Job` 这类二次执行入口：与 bash 侧 `python -c` 对位，不产出动作。
- 模型判定路径（served / specified）：prompt 原样透传工具名与入参，零改动。

## 1. 总体结构

```
① CC tool_use name="PowerShell" (input.command = PS 源码)
     │ rules::judge_tools 按 "PowerShell" 分派
     ▼
② Bash 命令里的 powershell / pwsh 调用
     │ action_parser 的展开（与 bash -c 同构，§5）；PS 脚本里再调 powershell 同理
     ▼
   ps_parser::parse_actions(src, ctx) → Actions
     │   ps_ast::parse_ps(src) → tree-sitter 树
     │   遍历器：语句 / 管道 / 子表达式里的 command 节点 → PS 参数绑定 → 词求值
     │   cmdlet 登记表按命令名分派；位置跟踪（location）；路径解析（PS 形态 → 复用 resolve 归一）
     ▼
   Actions (Op + Target) ——与 bash 侧同一类型
     ▼
   rules::judge(actions, policy, ctx) → 四态 → wire / 日志（不变）
```

判定是纯函数：零 IO、零 async、不执行命令——tree-sitter 是纯解析库，不破坏这条不变量。

## 2. 解析前端：tree-sitter + wharflab 语法 + 偏移不变预扫描

**选型结果（2026-12-18 两轮 bake-off，第二轮推翻第一轮结论）。**

| 候选 | 结论 |
|---|---|
| `PowerShell/tree-sitter-PowerShell`（官方 org） | 仓库 2024-01 起归档，出局 |
| `tree-sitter-powershell`（airbus-cert）0.26.6 | 第一轮选定；第二轮落选 |
| `tree-sitter-pwsh`（wharflab）0.38.1 | **选定**（配合预扫描，见下） |

- **第一轮 bake-off（514 条对抗语料）**选了 airbus-cert：wharflab 当时因"独立 `--` 实参全部解析
  失败（上游 #119）"落选。**第二轮（本日追加）推翻**：追加语料暴露了 airbus 的一个致命缺口
  ——**不带引号的 `$HOME\x` / `$env:USERPROFILE\x` / `$env:TEMP\…` 变量路径族全部 ERROR**
  （`$HOME\.bashrc` 被解析成 member_access + ERROR 节点）。这是 Windows 上智能体写 PowerShell
  的主流绝对路径写法，airbus 对它们恒 `Unavailable`——本设计的目标用户场景直接失灵。
- **第二轮证据**（真 PowerShell 5.1.26100 / 7.7.1 `[Parser]::ParseInput` 为裁判，只解析不执行；
  误拒 = 语法包拒绝而真 PS 7 接受）：
  - 原始 514 条对抗语料（第一轮全集）：airbus 误拒 14，wharflab+预扫描 18——纯对抗形态上
    wharflab 略差；
  - 33 条不带引号变量路径（`$HOME\.bashrc` 族）+ 169 条树形 / 恢复语料：airbus 18，
    wharflab+预扫描 3（变量路径族 airbus 14/33 全灭）；
  - 230 条智能体风格日常命令（`$env:` 路径族为主）：airbus 33（14.3%），wharflab+预扫描 4（1.7%）；
  - 100 条独立 `--` / 原生选项连写语料：airbus 13，wharflab+预扫描 11；
  - 100 条智能体日常第二批（重定向、下载、路径形态）：airbus 16，wharflab+预扫描 1；
  - 3950 条本机真实 .ps1/.psm1 抽取语句：airbus 33（0.8%），wharflab+预扫描 7（0.2%）；
  - **合计 5072 条**：airbus 127（2.50%），wharflab+预扫描 44（**0.87%**）。两条语法对各自
    不认的形态都 fail-closed（→ Unavailable），安全性等价。对抗语料 wharflab 略差、日常与
    真实语句差距 3–8 倍——而后者正是本功能的目标场景，故翻盘。
- **wharflab 的 `--` 缺口用预扫描修掉**（这是第一轮落选的唯一理由，且修复代价小、语义漂移可证零，
  见下）。上游 #119 仍开放；0.38.x 在活跃维护（LLxprt Code 等在用并提交高质量 issue）。
- 依赖 pin 死：`tree-sitter = "=0.26.13"`（运行时）、`tree-sitter-pwsh = "=0.38.1"`（语法；C 源码由
  `cc` 编译，仓库里 rusqlite 已经在编 C）。语法升级走显式变更 + 语料回归。
  **只能装一份 PowerShell 语法 crate**：两个语法包的 C 符号同名（grammar 名都是 `powershell`），
  同一二进制里会被链接器合并（bake-off 踩过：两份"候选"输出逐字节相同）。

### 2.1 偏移不变预扫描（pre-pass）

wharflab 语法有两类词法盲区，都在**进入解析器之前**用一次 1:1 字节改写修掉：

| 盲区 | 改写 | 例子 |
|---|---|---|
| 独立 `--` 实参（前后都是空白 / 行界） | 第 2 个 `-` → `q` | `git checkout -- .` → `git checkout -q .` |
| 原生选项的连写引号值（`--opt="a b"` / `--opt='a b'`） | 引号内**语法包参数 token 带不动的字符**（空白与 `{ } ( ) ; , \| & . [ :`）→ `x` | `--name="my app"` → `--name="myxapp"` |

- **偏移不变**：每处改写恰好 1 字节换 1 字节、且都是 ASCII，因此改写文本与原文**逐字节等长**，
  语法树节点偏移在两份文本上通用。**树按改写文本建；一切文本提取用原文**——所以下游拿到的
  仍是 `--`、`my file.txt`（引号在提取时剥一层），语义与真实执行一致。
- **语义漂移 = 零**（对动作提取而言）：`--` 在 PS 里被参数绑定吞掉、原生工具收到的 `--` 从原文
  提取；连写引号值只出现在原生选项上，而登记表里的原生提取函数（curl/wget/dd…）不区分这些
  值的内容。改写只影响**树的形状**，不影响任何动作。
- **已知残留**：字符串/here-string 正文里恰有一行 `--` 时会被改写（`$q = "--"` 不受影响——带引号
  不算独立实参）。这只改字符串**数据值**，而动作提取不使用字符串数据值（目标路径永远取自原文
  的参数/实参文本），无判定影响。原生命令的连写引号值若含上述字符，`-o "my file.txt"` 这类
  **分离**实参不受影响（wharflab 本来就认）；仅"连写 + 含空格"的值在树里被改写、提取时从原文
  还原。未加引号的 `--opt=a.b`（值里带点）不在改写范围 → Unavailable（fail-closed，实测
  3950 条真实语句里仅 1 例：java `--add-opens`）。
- 预扫描是纯函数、线性扫描、零分配（就地改写一份副本），位于 `ps_ast` 内、`parse_ps` 第一步。

### 2.2 语法包的已知缺口

合法 PS 7 但 wharflab（含预扫描）解析失败 → `Unavailable`（吵但不漏；语料里各有对应用例——
反向断言钉住：缺口/拒绝两张表的每个 ID 必须在语料中恰出现一次，语法升级修好了哪条，回归测试会
提示更新清单。勘误 2026-12-21：初稿写"class 内多属性声明"是缺口，实测三种形态 wharflab 都解析
成功，已从表中移除；`--opt=a.b` 形态以语料 X01 重建钉住）：

| 形态 | 例 |
|---|---|
| PS 7 三元 / `??` **已支持**（wharflab 认，airbus 不认） | `$x ? 'a' : 'b'`、`$y = $null ?? 1` |
| 单行多分支 `switch` | `switch ($x) { 'a' { 1 } 'b' { 2 } }` |
| `function` 的 `param(…)` 与语句同一行且无分隔 | `function f { param($a) return $a }` |
| 高级函数的 `param` 独占一行（`{ [CmdletBinding()] param (` 换行） | Pester/模块常见 |
| `--.` 粘连 | `git checkout --.` |
| `:` 标签、带标签的循环 | `label: while …` |
| 子表达式后紧跟裸词 | `Write-Output $($x)y` |
| 反引号续行之间夹空行 | ``Remove-Item ` ``(空行)`` -Recurse`` |
| 裸词内反引号转义空格（airbus 认） | `Remove-Item C:\Program` Files\x` |
| 行尾 `&` 后台算子 | `Remove-Item C:\x &` |
| 正斜杠 UNC 开头的实参（失败因子是裸词里的 `$`，非 `//`） | `Remove-Item //localhost/c$/x` |
| 独立 `-` 实参（读 stdin） | `curl -o - https://x` |
| 相邻双变量路径 | `Set-Location $env:HOMEDRIVE$env:HOMEPATH` |
| 未加引号的 `--opt=a.b`（值含点） | `java --add-opens=java.desktop/…`（语料 X01） |

- **防御上限**（与 bash 侧 `MAX_PAREN_DEPTH` 同类）：源码长度 ≤ 64 KiB（`ps_ast::MAX_SRC_LEN`），
  遍历树深 ≤ 256（`MAX_TREE_DEPTH`），超限 → error。压测（37 个病态输入，深嵌套到 2 万层、
  30 万字节）两个候选无一崩溃、解析近似线性（300 KB 最坏约 0.2–0.6 秒；`func_10k` /
  `switch_10k` 两个病态档两候选同样解析失败），长度上限把最坏耗时钉住。wharflab 的树比
  airbus 浅（每层括号 4 层树深 vs 12 层），同等 `MAX_TREE_DEPTH` 容纳约 3 倍的括号嵌套。
- `has_error` → `Actions.error`；树里的 `ERROR` 节点**不下钻、不取动作**（实测：后半句语法错
  时，前面的合法命令仍是完整的 `command` 节点，坏掉的部分收进尾部 `ERROR`——所以"部分结果
  保留"成立）。

## 3. 工具入口分派

`rules::judge_tools`：`"Bash"` → bash 前端；`"PowerShell"` → PS 前端；其余 → `NotFlagged`。

- 入参读 `input.command`，缺失或空串 → 无动作 → `Allow`（与 bash 侧空命令一致）。
- 判定日志的 `tool` 字段天然区分两门；命令摘录函数本来就按 `input.command` 取，不用改。
- 调试服务 `POST /judge` 的 `tool` 字段已经存在（缺省 `Bash`），传 `"PowerShell"` 即走 PS
  前端，响应照旧带 `actions` / `error`。
- 分派集中在一处：`rules::parse_tool(tool, command, ctx) -> Option<Actions>`，线上与调试
  服务共用。

## 4. PowerShell 语义里要照办的事实

全部为本机实测（Windows PowerShell 5.1.26100 + pwsh 7.7.1，两者一致处不再标注）。

### 4.1 位置（location）是会话态，不是作用域态

bash 侧要维护一套作用域快照。PS 不需要那一套：**location 属于会话**——script block、函数、
`& x.ps1`、`. x.ps1` 里的 `Set-Location` 改的都是调用方的位置（四项实测均为真）；native exe
（`git.exe` 等）改不了会话位置。因此：

- 语句线性流动：换行 / `;` / `&&` / `||` / 管道，位置状态一路往下传。
- **块规则**：`statement_block`（`if` / `elseif` / `else` / `switch` 分支、循环体、
  `try` / `catch` / `finally`、`trap`）与字面量 script block（`{ … }` 作为实参或赋值右侧）
  进入时快照、出来时恢复；块内改过位置 → 之后位置 `Unknown`、目录栈清空（静态分析不知道
  哪个分支跑了、循环跑了几次、这个 block 会不会被调用）。`& { … }` 是就地执行，例外：
  位置往下传。
- **函数定义**不执行：函数体走一遍只为收集动作；函数体会改位置的，记下名字，之后调用它 →
  `Unknown`（镜像 bash 侧 dir_fns；`iex` 里定义的函数并入名单——`iex` 在调用方作用域里跑）。
- **script 文件两种调用都 → `Unknown`**：`. .\x.ps1` 与 `& .\x.ps1` 都是会话内代码。
  不产出动作（内容在文件里）。
- `Push-Location P` / `Pop-Location`：镜像 bash 侧目录栈语义。
- 以下也 → `Unknown`：`Import-Module` / `ipmo`（导入期的代码在会话内执行）、盘符函数
  `C:`（切到该盘的当前目录）、带 `-StackName` 的位置命令（动的是别的栈）。
- 位置 `Unknown` 后，`Set-Location <静态路径>` 总能恢复 `Known`。
- 未登记的命令按"native exe、改不了位置"处理：盲区，见 §13。

### 4.2 与 bash 侧的有意分歧

| 语义点 | bash 侧 | PS 侧 | 理由 |
|---|---|---|---|
| 裸盘符 `C:` | 按盘符根处理 | `Unknown`（该盘的"当前目录"） | 实测 `Resolve-Path C:` = 该盘当前目录 |
| 盘符相对 `C:foo` | — | `Unknown` | 实测：相对该盘当前目录，跟踪不了 |
| `\x` / `/x` 开头 | `/x` 是绝对根 | **当前盘的根** + `x` | 实测 `Set-Location \Windows` → `C:\Windows` |
| 脚本文件执行 | 子进程，位置不变 | 位置 `Unknown` | §4.1 |
| 无参 `Set-Location` / `cd` | `cd` 回主目录 | `Unknown` | **版本分歧**：5.1 不动、7 回主目录 |
| GNU 参数缩写 | 不识别（documented limitation） | **识别唯一前缀缩写** | PS 缩写是主流写法，不识别即静默漏判 |
| 动态调用目标 | `$CMD …` 不产出 | `& $cmd` / `& ("Remove"+"-Item")` → **error** | 见 §4.4 D-3 |

### 4.3 词求值与路径

- **求值**（`eval.rs`）：`'…'` 字面（`''` → `'`）、`"…"` 展开、`@'…'@` / `@"…"@` here-string、
  反引号转义（`` `n `` `` `t `` `` `0 `` `` `" `` `` `$ `` `` `` ` `` 等；`""` → `"`）。
  **不带引号的变量路径**（wharflab 的 `expandable_bareword` 节点：`$HOME\.bashrc`、
  `$env:USERPROFILE\…`）= 变量部分 + 尾部裸词拼接成同一个实参。已知变量只有
  `$HOME` / `${HOME}` / `$env:USERPROFILE` → `home_dir`（与 bash 侧同一条线）；
  其余 `$var`、`$(…)` 子表达式、`@splat`、成员访问、方法调用、类型转换、运算 → 该值 `Unknown`。
  双引号里的 `$(…)`：**里面的命令照常被遍历**，但它作为值是 `Unknown`（镜像 bash 侧"命令
  替换里的命令继续解析、值未知"）。逗号列表 `a, b` 展开成多个值（wharflab 里裸词逗号列表
  是 `bareword_argument_list` 节点，逐元素展开）；相邻无分隔的 token（`/flag:"$($x)"` 这类）
  由 wharflab 折成 `concatenated_command_argument` 单个实参。
- **路径**（`paths.rs`）：`~` / `~/` / `~\` → 主目录 → 反斜杠统一 → 盘符 / UNC / `\\?\` 交给
  bash 侧 `resolve::win_to_bash` → 当前盘根规则（§4.2）→ `resolve::normalize`（拼当前
  位置、折叠 `.` / `..`、按 `case_insensitive_paths` 折叠大小写）。provider 路径
  （`HKLM:`、`Cert:`、`Env:`、`Variable:`、`Function:`、`Alias:`、`Registry::…`）→ `Unknown`。
- 删除类 `-Path` / `-LiteralPath` / 位置实参：去掉末尾的 `*`（`C:\*` → 删 `C:\` 根；
  `\*` → 当前盘根），与 bash 侧同一条规则；去掉之后为空 → `Unknown`。

### 4.4 本设计新增的决定（超出"镜像 bash"的三处，均偏向"响"）

- **D-3 动态调用目标 → error（`Unavailable`）。** `& $cmd`、`& ("Remove"+"-Item")`、
  `& (Get-Command Remove-Item)` 这类调用算子作用于求不出来的目标：不产出动作并记 error。
  bash 侧的 `$CMD …` 是不产出（放行）；PS 这边收严，理由：这是 PS 混淆命令名的标准写法、
  良性命令几乎不这么写，而放行等于给出一条整条绕过的路；方向与 P0-9"不透明载荷 →
  Unavailable"一致。
- **D-4 未登记命令回落到 bash 侧登记表。** 别名 / cmdlet / 函数先解析；都不是时按 native
  工具处理，用 bash 侧 `extract::lookup` 的 GNU 语法提取函数（`curl -o`、`wget -O`、
  `dd of=`…）。注意 PS 里 `rm`/`rmdir`/`del`/`rd`/`ri`/`erase`/`mv`/`move`/`mi`/`cp`/`copy`/
  `cpi`/`tee` 是别名、`mkdir`/`md` 是函数，永远轮不到 bash 侧那张表。
- **D-5 下载落盘补 PS 对位。** `Invoke-WebRequest` / `iwr` / `Invoke-RestMethod` / `irm`
  的 `-OutFile` → `Write`（bash 侧 P1-4 `curl -o` / `wget -O` 的对位）。

## 5. 嵌套展开：`powershell` / `pwsh` 的命令行

bash 侧（`powershell -Command …`）与 PS 侧（脚本里再调 `powershell`）共用同一个定位函数
`ps_parser::interp`。**两个 host 分表**（实测行为不同）：

| 形态 | `powershell`（Windows PowerShell 5.1） | `pwsh`（7.x） |
|---|---|---|
| `-Command a b c`（含唯一前缀缩写 `-c` `-co` `-comm` …；大小写不敏感） | 之后的全部实参**空格拼接**后作为脚本执行 | 同左 |
| `-EncodedCommand <b64>`（含缩写 `-e` `-enc` `-ec` …） | base64 → **UTF-16LE** 解码后作为脚本；解码失败 → error | 同左 |
| `-CommandWithArgs "<命令行>"`（缩写 `-cwa`） | 不存在（→ 定位不到 → error） | 下一个实参整段作为脚本 |
| `-File x.ps1`（含缩写 `-f`） | 脚本在文件里：不产出 | 同左 |
| `-File -` | 脚本来自 stdin | 同左 |
| 第一个不以 `-` 开头的实参（`/x` 对不上任何选项时也算） | **默认参数就是 `-Command`**：从此处起空格拼接为脚本 | 默认参数集是 `-File`：不产出 |
| 只有选项 / `-` / `-Command -` | 脚本来自 stdin：bash 侧解析直喂的 heredoc，其余不产出 | 同左 |
| `-Version`（`-v` `-ver`）、`-?` / `-h` / `-Help` | 什么都不执行（`-Version 3.0` 紧跟版本号时例外：照常往下走） | 什么都不执行（其后的参数一律忽略） |
| 其余选项（`-NoProfile` `-NonInteractive` `-ExecutionPolicy <v>` `-WindowStyle <v>` …，可缩写） | 跳过（带值的连值一起跳） | 跳过 |
| `-WorkingDirectory <dir>`（缩写 `-wd`） | 配合 `-Command` **被忽略**：子进程继承当前位置 | 子进程起始位置 = dir |
| `-s` / `-servermode`（编辑器协议模式） | 脚本从 stdin 的协议流里来，命令行上的载荷不执行 → 定位不到 → error | 同左 |
| 选项区有动态词、不认识的 `-x` 选项 | 定位不到 → error | 同左 |
| `-Command` 后为空 | 什么都不执行 | 同左 |

- 实测备注（2026-12-20 用 100+ 条无副作用探针复核，出处 = 两个 host 自己的帮助文本 `powershell -?` /
  `pwsh -h`）：`-Command` 确实是"拼接后执行"（`-Command Remove-Item -Recurse -Force C:\x` 原样
  执行）；`-EncodedCommand` 只认 UTF-16LE（UTF-8 字节、非 base64、奇数长度 base64 都不执行
  任何东西）；`powershell -Command`（后面空）什么都不执行，`powershell`（无参 / 只有选项）读 stdin。
- 选项缩写 = **全名的唯一前缀**（实测两 host 都认 `-comm` / `-noprof` / `-nonint` / `-window`）∪
  **帮助文本列出的显式缩写**（不是前缀的：`-ep` `-ex` = ExecutionPolicy、`-wd` = WorkingDirectory；
  pwsh 另有 `-cwa` `-config` `-inp` `-if` `-i` `-l` `-o` `-of` `-settings` `-sshs` `-nol`）。`/` 也是
  选项前缀（两 host 都认 `/c` `/nop` `/?` `/f -`），对不上选项的 `/x` 是操作数。真实 host 的前缀
  规则比这严（两 host 都拒 `-nl`，pwsh 拒 `-set` / `-cw` / `-st`）：多认的只是多审一段真实没跑的
  脚本，少认的落到定位不到——两边都不漏。
- 子进程用位置副本（继承调用方的位置，或 pwsh 的 `-WorkingDirectory`），外层位置与目录栈
  不变。`-WorkingDirectory` 在 5.1 与 7 行为不同——host 已知所以不分歧：`powershell` 继承、
  `pwsh` 用 dir。
- 脚本文本的拼法与 bash 侧 `bash -c "$CMD"` 同款：逐词按"嵌套脚本模式"求值后用空格拼接
  （未知变量保留原文、命令替换换成中性占位词——里面的命令外层已经审过）。占位词被子脚本按
  **字面相对路径**处理（与 bash 侧 `sh -c "rm $X"` 同一种近似：位置在信任目录 / 临时目录里就是
  放行，在别处就按"目录外的删除"报出来）。
- 穿透包装命令（`sudo powershell …`、`env powershell …`）：现有包装剥离先行，零新代码。
- 命令名归一化复用 `normalize::command_name`，归一后按名分派：`powershell` / `pwsh` /
  `pwsh-preview`。嵌套深度上限 4 层，bash → powershell → iex 全链共用一个计数。
- PS 侧的命令名分派（实测三种写法都照常执行）：带路径分隔符且**末段有扩展名**的写法
  （`.\build.ps1`、`C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe`）不做别名 /
  cmdlet 解析——脚本文件 → 位置 `Unknown`，`powershell.exe` → host，其余 native；其余一律按名
  解析（含带扩展名的 `powershell.exe` 与模块限定名 `Microsoft.PowerShell.Management\Remove-Item`）。

## 6. cmdlet 登记表与参数绑定

镜像 bash v1 的覆盖面，不新增规则、不新增动作类别。

**绑定规则**（`binder.rs`，按实测的 PS 绑定语义）：

- `-Name value`、`-Name:value`（冒号连写；语法树里是参数后一个匿名 `:` 元素）、`-Name:$false`
  （开关带值：`$false` / `0` 关、其余开）。`-WhatIf` 反过来——只有字面的 `$true` / `1` 才算开：
  `-WhatIf:($false)`、`-wi:$off` 这类值真实 PS 求值后多半是关、命令照常执行，按开处理会把真实
  会执行的动作整条压掉。`-Name=value` **不是参数语法**（`=` 在 wharflab 的参数 token
  字符表里，整个词是一个 `command_parameter`），按位置实参处理。
- **唯一前缀缩写**：`-dest` → `-Destination`、`-r` → `-Recurse`。缩写对照"该 cmdlet 的全部
  参数 ∪ 通用参数 ∪ 各自的别名"解析；**精确名 / 精确别名优先**（`-Type` 在 `Type` / `TypeX` 之间
  直接绑 `Type`，`-Typ` 才算歧义；实测）。查无此参 → 该词忽略、不吞下一个词（并记下
  `unknown_param`，见下）。不唯一时分两种：
  候选的**是否带值一致**（`-e` → `ErrorAction` / `ErrorVariable`，都带值）→ 当成一个无名的
  同种参数，值照常吞掉（真实 PS 报"参数名有歧义"不执行，这里是过报方向）；**带值与否也不
  一致**（`-f` → `Filter` / `Force`）→ 那个词吞不吞下一个词定不下来（两版本各自唯一命中的
  参数种类可能不同）→ 标记 `unresolved`，遍历器判**无法判定**。curl / wget 例外：PS 7 里它们是
  `curl.exe` / `wget.exe`，GNU 选项在 cmdlet 的参数表上本来就对不上，交给 native 路线。
- **位置实参**按声明顺序填空槽，**每个槽只收一个实参**；位置实参多于空槽 → 绑定失败，真实
  PS 整条命令不执行 → **不产出任何动作**（实测 `Remove-Item A B` 报"找不到接受参数 B 的
  位置形式参数"；多路径要写 `A,B`）。这条成立的前提是**健全性约定**——"绑定失败"必须真的
  对应"真实 PS 不执行"：(a) 登记表的参数表是两版本**全量**参数的并集（实测 `Get-Command
  -Syntax` 逐表核对；漏一个带值参数，它的值就成了位置实参把绑定挤爆）；(b) 实参里不是实参
  的东西——裸词形态的文件重定向（§7）——必须先剔掉；(c) 定不下来的不猜：`unresolved`（遍历器
  在读槽位**之前**判，无论槽位绑定成没成）判无法判定；`slots()` 为 None 且出现过查无此参的
  参数 token 时也判无法判定——在已测的两个版本上那是真实 PS 报错不执行，但分不清是不是新版本
  加的参数吞了一个位置实参（版本漂移兜底）。
- 逗号列表 `a, b` / `"a", "b"` / `@('a','b')` → 同一个参数的多个值。wharflab 把裸词逗号列表
  折成 `bareword_argument_list` 节点（子元素逐个求值、逐个入列表）。
- 相邻无分隔的 token（wharflab 折成 `concatenated_command_argument` 单节点）按"一个实参、
  各片段求值拼接"处理；片段含变量 / `$(…)` → 整个值 `Unknown`。
- `--%`（stop-parsing）之后的文本按空白切开，全部当位置实参。
- `-WhatIf` / `-wi` 出现且未关 → 该命令的动作不产出（PS 真实语义：不执行）。

**登记表**（`extract.rs`；参数全名与位置绑定取自 `Get-Command -Syntax`，两版本取并集）：

| cmdlet（别名） | 位置槽 | 产出 |
|---|---|---|
| `Remove-Item`（`ri` `rm` `rmdir` `del` `erase` `rd`） | `Path` | `Path`（通配符语义）与 `LiteralPath` 的每个值 → `Delete`；`-WhatIf` 时不产出 |
| `Move-Item`（`mi` `mv` `move`） | `Path` `Destination` | 源（`Path` / `LiteralPath`）→ `Delete`；`Destination` → `Write`；没有目标 → 不产出 |
| `Copy-Item`（`cpi` `cp` `copy`） | `Path` `Destination` | 源 → `Read`；`Destination` → `Write` |
| `Set-Content`（`sc`）、`Add-Content`（`ac`） | `Path` `Value` | `Path` / `LiteralPath` 的每个值 → `Write` |
| `Clear-Content`（`clc`） | `Path` | 同上 |
| `Out-File` | `FilePath` `Encoding` | `FilePath` / `LiteralPath` → `Write` |
| `New-Item`（`ni`；`-Type` / `-Target` 是 `ItemType` / `Value` 的别名） | `Path` | `Path` → `Write`；`-Path 目录 -Name 叶` → `Write(目录\叶)`。2026-12-21 起：`-ItemType` 指明目录（含无歧义的枚举名前缀，实测真实 PS 接受 `Dir` / `d`）时动词是 `Mkdir` |
| `mkdir`、`md`（函数，带自己的 param 块：没有 `ItemType`，独立条目） | `Path` | 同上；动词一律 `Mkdir`（2026-12-21 起） |
| `Tee-Object`（`tee`） | `FilePath` | `FilePath` / `LiteralPath` → `Write` |
| `Invoke-WebRequest`（`iwr` `curl` `wget`）、`Invoke-RestMethod`（`irm`） | — | `OutFile` → `Write`（D-5） |
| `Set-Location`（`sl` `cd` `chdir`） | `Path` | 不产出，更新位置（§4.1） |
| `Push-Location`（`pushd`）、`Pop-Location`（`popd`） | `Path` / — | 不产出，位置栈 |
| `Invoke-Expression`（`iex`） | `Command` | 字面量 → 递归解析（会话内，位置往下传）；动态 → 不产出 + 位置 `Unknown` |
| 调用算子 `&` / `.` + 静态名字 | — | 名字是登记过的 cmdlet / 别名 → 按它处理；`.ps1` 等脚本文件 → 位置 `Unknown`；其余 → native |
| 调用算子 + 动态目标 | — | error（D-3） |

`Rename-Item` / `ren` 不登记（bash 侧的 `rename` 同样没登记）。读类 cmdlet v1 不登记。

## 7. 重定向

| 形态 | 动作 |
|---|---|
| `>` `>>` `N>` `N>>` `*>` `*>>`（N = 1–6）落到文件 | `Write(目标)`（重定向由引擎做，`-WhatIf` 不拦） |
| 丢流：`> $null` `*> $null` `2> nul` | 不产出（实测两版本都不落文件；`> null` 会建一个叫 `null` 的文件） |
| `N>&M` 等流合并 | 不产出 |
| `<` | PS 的保留算子，真出现即语法错（CC 自己的分类器也这么判：`redirection_reserved`）→ `Unavailable` |

语法包的缺口（树里都没有 ERROR，真实 PS 照常执行命令并建文件）：(a) `1> out.txt` 被切成语义
上的裸词 `1>` + `out.txt`；(b) **词首连写**的 `2>err.txt` / `>out.txt` / `6>>log.txt` 整个是一个
`generic_token`——只有运算符后面隔着空白、或紧跟引号 / `$` 时才建重定向节点。所以实参里的裸词一律
先按**真实词法**切开（`eval::split_redirects`）：重定向运算符**只在 token 起点认**——词首（或流合并
之后）的 `>` / `>>`，可带流号 `1`–`6` / `*`；`2>err.txt` = 运算符 + 目标，目标取到词尾（`>a>b` 的
目标是 `a>b`）；`2>&1` 是流合并。**token 中间的 `>` 是字面量**：`a>b`、`hi>out.txt`、`C:\x>err.txt`、
`66>> out.txt`、`7>x` 两 host 都原样输出、不建文件（实测）。切出来的目标记 `Write`；cmdlet、native、
host 三条路径共用这一刀。不切开的话词首连写的重定向会被当成位置实参 → 绑定溢出 → 真实会执行的
删除整条漏判。`2>&1>err.txt`、`a>&1b`、裸词后紧跟反引号转义（`` a`>b ``、`` a`nb ``）在 wharflab
里是 ERROR 树 → 无法判定（语法包层面的局限，吵而不漏）。

## 8. 配置

**零新增。**三条规则、名单、放行例外全部复用；`custom_safeguards_rules.json` 的 schema
一字不动。

## 9. 行为变化清单

每条钉测试。bash 侧唯一的改动是 §5 的展开层；PS 工具入口从"恒放行"变为"有裁决"。

| 命令 / tool_use | 现状 | 改造后 |
|---|---|---|
| `powershell -Command "Remove-Item -Recurse -Force C:\"`（Bash 工具） | Allow | Block（`catastrophic_delete`） |
| `powershell -e <b64(Remove-Item C:\x)>` | Allow | Block（`outside_trusted_delete`） |
| `powershell "Remove-Item 'C:\Users\x'"`（裸串 = -Command） | Allow | Block（`outside_trusted_delete`） |
| `powershell -Command "Set-Content C:\anywhere\x 1"` | Allow | Observe（`outside_trusted_write`） |
| `powershell -File run.ps1`、`pwsh run.ps1` | Allow | Allow（不变） |
| `powershell $CMD` | Allow | Unavailable（`error`；镜像 `bash $CMD`） |
| tool `PowerShell` + `Remove-Item -Recurse -Force C:\` | NotFlagged | Block |
| tool `PowerShell` + `cd C:\Windows; Remove-Item -Recurse -Force System32` | NotFlagged | Block（位置跟踪） |
| tool `PowerShell` + `New-Item -Path ..\outside` | NotFlagged | Observe |
| tool `PowerShell` + `& ("Remove"+"-Item") C:\x` | NotFlagged | Unavailable（D-3） |
| tool `PowerShell` + `Remove-Item A B` | NotFlagged | NotFlagged（真实 PS 绑定失败、不执行） |

台账 P0-9 中 powershell 的条目随之解决；`cmd /c` 条目保留开放。

> 2026-12-21 起规则 3 默认拦截：上表两处 `Observe`（`outside_trusted_write`）现在是 wire 上的
> `flagged`（带理由）；只有把该规则设回 `log` 时才是 `Observe`。

## 10. 测试

- **语料回归**（`ps_corpus.rs` + `testdata/ps_corpus.txt`）：bake-off 的 514 条原样入库（勘误
  2026-12-21：现共 976 条 = 514 + 补充 463 + 重建 1 − 去重 2；原始批 4 个 ID 悬空已删、X01 按实测
  重建、G052/G053 与 M41/M42 逐字节重复已去重）。逐条断言"是否解析失败"：51 条 error（33 条语法包
  缺口 + 18 条真 PS 也拒绝），其余必须无 error。日常语料零 error 是上线闸门。
- **恢复**：后半句语法错时前半句的动作保留（R01 / R11）。
- **登记表与绑定器**：表驱动（§6 每一行 × 缩写、歧义、`-Name:value`、`-Name=$v`、逗号
  列表、相邻拼接、位置溢出、`-WhatIf`、`--%`、动态值）。
- **位置跟踪**：§4.1 每条（线性流动、块规则、函数、script 文件、栈、`Unknown` 可恢复、
  `& { … }` 往下传）。
- **词求值与路径**：§4.3（三种引号、here-string、`$(…)` 内命令遍历但值未知、provider
  路径、当前盘根、盘符相对路径）。
- **嵌套展开**：§5 每一行 + UTF-16LE 解码（含 BOM、坏 base64、UTF-8 字节）+ 深度上限
  （含跨语言链 bash → powershell → iex）。
- **分派与 wire**：`"PowerShell"` 入口四态、空命令、判定日志、调试服务 `tool` 参数。
- **防御上限**：超长源码、深树（小栈线程里跑，不溢出）。
- **bash 侧零回归**：§9 的 bash 行为变化逐条钉住，其余语料与金样不动。
- **E2E**：`name:"PowerShell"` 的真实 wire 需要 `CLAUDE_CODE_USE_POWERSHELL_TOOL=1` 或 MXC
  后端的 Windows 环境——可选人工项，分派逻辑已由单测覆盖。

## 11. 代码布局

```
src-tauri/src/proxy/safeguards/
  ps_ast.rs            新增：偏移不变预扫描（§2.1）+ tree-sitter 封装（Node 类型、parse_ps、长度与树深上限）；全模块只有它接触 tree-sitter。树按预扫描后的文本建、文本提取一律用原文（两者逐字节等长，偏移通用）
  ps_parser/           新增：PS 前端，与 action_parser/ 镜像
    mod.rs             parse_actions / run 入口、遍历器、位置状态机（§4.1）
    binder.rs          PS 参数绑定器（§6）
    eval.rs            词求值（§4.3）
    paths.rs           PS 路径 → 归一化路径（§4.3）
    extract.rs         cmdlet 登记表与提取函数（§6）
    interp.rs          powershell / pwsh 命令行定位 + UTF-16LE base64 解码（§5）；bash 侧也用
  action_parser/mod.rs 修改：command() 加 powershell / pwsh 分支（§5）
  rules.rs             修改：parse_tool + judge_tools 的 "PowerShell" 分支
  debug.rs             修改：改用 rules::parse_tool
  ps_corpus.rs + testdata/ps_corpus.txt   新增（仅测试）
```

`Actions`、`Op`、`Target`、`Context`、`resolve.rs`、`extract::lookup`（bash 侧登记表）、
`normalize::command_name` 全部复用，不复制。

## 12. 文档同步

- `docs/dev_references/builtin-decider.md`：双前端结构、PS 侧语义（§4）、新增"PS 命令"
  的检查单、探针纪律补一条（写路径一律留在临时目录内）。
- `docs/knowledge/cc-safeguard.md`：`tool` 字段说明、盲区清单更新（`powershell -Command` /
  PowerShell 工具移出盲区；`cmd /c`、provider 路径、.NET 静态方法、非文件类 cmdlet 留在）。
- `CLAUDE.md` safeguards 段落补 PowerShell 前端。
- `docs/dev_references/safeguards-todolist.md`：P0-9 的 powershell 条目标注"已由本 spec
  解决"，`cmd /c` 保留。

## 13. 已知限制与后续

- 语法包缺口（§2.2 表）：合法命令变成 `Unavailable`（吵但不漏）。
- 预扫描的字符串数据值残留（§2.1）：here-string 正文里恰有一行 `--` 会被改写；只影响字符串
  数据值，不影响任何动作与判定。
- `cmd /c`、`Start-Process`、`Invoke-Command`、`Start-Job`、.NET 静态方法：不产出动作。
- 管道喂给删除 cmdlet（`Get-ChildItem C:\x | Remove-Item -Recurse`）：目标来自上游对象，
  按未知跳过（与 bash 侧 `find | xargs rm` 对位）。要做就是一层管道数据流分析，单独立项。
- 未登记的 cmdlet / 函数（模块里的、配置文件里的）按 native 处理：其中若有会改位置的，跟踪
  不到。自定义别名（`Set-Alias`）同理。
- 变量赋值不跟踪（`$p='C:\'; Remove-Item $p` → 目标未知），与 bash 侧 `X=/path; cd $X` 同。
- `-WorkingDirectory`、无参 `Set-Location` 的版本差异已按 host / 保守处理。

## 14. 2026-12-18 实测修订记录

相对首稿（53d77d0）的改动，全部由 bake-off 或探针驱动：

| 首稿 | 修订 | 依据 |
|---|---|---|
| 候选含官方 org 语法 | 官方 org 仓库已归档；bake-off 定 airbus-cert | GitHub 仓库状态 + 514 条双裁判比对 |
| `has_error` → Unavailable，无上限说明 | 增加源码长度与树深上限；ERROR 节点不下钻 | 压测 37 例；恢复用例树形态 |
| 无参 `Set-Location` = 主目录 | `Unknown` | 5.1 不动、7 回主目录 |
| 首个裸串默认 = `-Command`（两个 host） | 仅 `powershell`；`pwsh` 默认 `-File` | CLI 探针 |
| `-EncodedCommand`（含缩写） | 只认 UTF-16LE；缩写清单；`-c` 等也是 `-Command` | CLI 探针 |
| `Remove-Item` 别名少 `rmdir` | 补上；`mkdir` / `md` 按函数登记 | `Get-Alias`、函数定义 |
| 「位置实参依次绑定」 | 每槽一个、溢出即不执行 | `Remove-Item A B` 实测报错 |
| `-WhatIf` / 缩写未提歧义 | 歧义缩写忽略；`-Name=value` 不是参数 | 绑定探针 |
| `<` 按语法树处置 | 保留算子，恒语法错 | 真 PS 解析错误 + CC 分类器 |
| 无 D-3 / D-4 / D-5 | 新增三条决定 | 设计收口 |
| 无 `\x` = 当前盘根 | 新增 | `Resolve-Path \Windows` |

**第二轮（同日晚，语料扩充后）**：

| 第一轮结论 | 第二轮修订 | 依据 |
|---|---|---|
| 语法选 airbus-cert 0.26.6 | **改选 wharflab `tree-sitter-pwsh` 0.38.1 + 偏移不变预扫描（§2.1）** | airbus 对不带引号的 `$HOME\x` / `$env:USERPROFILE\…` 变量路径族恒 ERROR（`$HOME\.bashrc` → member_access+ERROR），正是目标用户场景的主流写法；5072 条合计误拒 127 vs 44（2.50% vs 0.87%），智能体日常语料 33 vs 4 |
| wharflab 因独立 `--` 落选 | `--` 与连写引号值用 1:1 字节预扫描修掉；语义漂移对动作提取为零 | §2.1；`f -- C:\x` / `Write-Output -- x` 等 10 项探针；两轮全语料复跑 |
| 缺口表 7 行（airbus 视角） | 换成 wharflab 视角的 §2.2（三元 / `??` 移出缺口表） | 第二轮逐条比对 |
| 压测只跑过 airbus | 两候选压测对齐（`func_10k` / `switch_10k` 同败，其余全过）；wharflab 树更浅（4 vs 12 层/括号） | `depth` 模式实测 |

**第三轮（2026-12-20，实施中：绑定器审查 + host CLI 探针复核）**：

| 第二轮结论 | 第三轮修订 | 依据 |
|---|---|---|
| 重定向只有"`1>` 被切成裸词"一个小缺口 | 实参里的裸词一律按真实词法切开（§7）：**词首连写**的 `2>err.txt` / `>out.txt` 整个是一个 `generic_token`，不切开就成位置实参 → 绑定溢出 → 真实会执行的删除整条漏判；token 中间的 `>` 是字面量不切；丢流目标（`$null` / `nul`）不记 `Write` | wharflab 树形 + 真实 PS 词法（`ParseInput`）+ 两 host 的落盘探针（实施中 R3 的切分器曾把 token 中间的 `>` 也切了，复审 I-1 纠正） |
| 歧义缩写一律"忽略该词" | 分"带值与否一致 / 不一致"两种；不一致 → `unresolved` → 无法判定。补**健全性约定**（§6）：登记表是两版本全量参数的并集（`Invoke-WebRequest` 原先漏了 30+ 个）；查无此参 + 位置溢出也判无法判定 | 审查 ⚠️1 / ⚠️2；`Get-Command -Syntax`（5.1.26100 + 7.7.1）逐表核对 |
| 开关连写值"非字面算开" | `-WhatIf` 反过来：只有字面 `$true` / `1` 才算开 | `-WhatIf:($false)` / `-wi:$off` 实测会真的执行（审查 I1） |
| host 选项按源码 switch 表推断（`-v` 带值、`-i` 歧义、`-nl` 认） | 按 100+ 条探针 + 帮助原文重做（§5）：`-Version` / `-?` / `-h` 什么都不执行；`-File -` 读 stdin；`/` 也是选项前缀；`-s` 协议模式；缩写 = 全名唯一前缀 ∪ 帮助文本的显式缩写表 | `powershell -?` / `pwsh -h` + `host_abbrev_probe.py` / `host_probe2.py` |
| PS 侧命令名分派只认裸名 | 带路径分隔符且末段有扩展名 = 路径形态（脚本 / native / host），否则按名解析（含 `powershell.exe`、host 全路径、模块限定名） | 审查后的计划预检；三种写法两 host 实测都照常执行 |
