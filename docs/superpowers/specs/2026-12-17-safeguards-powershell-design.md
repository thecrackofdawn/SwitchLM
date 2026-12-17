# 内置决策器 PowerShell 支持（`ps_parser`，动作与规则层共用）

- 日期：2026-12-17
- 状态：设计定稿（brainstorming 已过，待写实施计划）
- 上游 spec：
  - `2026-12-01-auto-mode-safeguards-design.md`（网关代审、四态裁决、失败语义）
  - `2026-12-15-safeguards-action-parser-design.md`（动作解析层——本设计的接入点：`Actions`、
    规则只读动作、失败语义）
  - `2026-12-08-safeguards-brush-parser-design.md`（bash 前端先例：真实语法树、`has_error`
    → 无法判定）
- 缺陷来源：`docs/dev_references/safeguards-todolist.md` P0-9（不透明载荷静默放行）中
  cmd/powershell 两条；本设计解决其中 powershell 部分，`cmd /c` 仍开放。

## 0. 问题与目标

### 两个入口，两种现状

1. **CC 的 `PowerShell` 工具**（tool_use `name:"PowerShell"`）。CC 2.1.332 二进制逆向实证：
   工具描述 "Executes a given PowerShell command with optional timeout. Working directory
   persists between commands; shell state (variables, functions) does not."——与 Bash 工具
   平行（入参同款 `command` 字段，实施时以二进制/实捕再核一次字段名）。启用途径：Windows 下
   显式 `CLAUDE_CODE_USE_POWERSHELL_TOOL=1`（preview）、MXC 沙盒后端（此时 Bash 被拒、只
   有 PowerShell 工具）、以及 shell 选择逻辑的无 Git Bash 分支。**SwitchLM 现在收到这类
   tool_use 恒 `NotFlagged`**（`rules::judge_tools` 只认 `"Bash"`）——对这三类用户，内置
   决策器等于不存在。
2. **Bash 工具里嵌的 powershell 调用**（`powershell -Command "Remove-Item …"`、
   `powershell -EncodedCommand <b64>`）。动作解析层明确不产出（2026-12-15 spec 非目标），
   台账 P0-9 实测全 Allow，原话："Windows 上 Bash 工具做系统级破坏的标准写法正是
   cmd/powershell"。

### 目标

- 新增 PowerShell 语法前端 `ps_parser`：一条 PS 源码 → 动作列表，产出与 bash 侧**同一种
  `Actions`**，规则层（三条规则、放行例外、判定顺序）**零改动**。
- 两个入口都接上：工具入口按 `name:"PowerShell"` 分派；嵌套入口在 bash 侧 `shell.rs` 做
  `powershell`/`pwsh` 展开（与 `bash -c` 展开同构）。
- 失败模式与 bash 侧一致：解析不出 → `Actions.error` → `Unavailable` → CC 转"检查不了"。
  宁可吵，不可静默漏判。

### 非目标

- `cmd /c`（`del`/`rd`/`format`）：另一门语言，台账 P0-9 剩余部分，不进本期。
- 注册表 / 证书等 PS provider 路径（`HKLM:`、`Cert:`、`Variable:`）的语义判定：目标一律
  `Unknown` 跳过。正确立项位置是 P0-7（敏感目标清单）+ P0-12（系统状态命令），与 bash 侧
  `reg add`、`schtasks` 同样留白。
- 非文件类危险 cmdlet（`Format-Volume`、`Clear-Disk`、`Stop-Computer`、`Remove-Service`
  等）：与 bash 侧 `shutdown`、`mkfs` 之外的系统状态命令同一类缺口（P0-12），不进本期。
- `Invoke-Command` / `Start-Process` 之类二次执行入口、`Start-Job`：不在登记表里，不产出
  动作（§6 的留白清单）。
- 模型判定路径（served / specified）：prompt 原样透传工具名与入参，零改动。

## 1. 总体结构

```
① CC tool_use name="PowerShell" (input.command = PS 源码)
     │ rules::judge_tools 按 "PowerShell" 分派
     ▼
② Bash 命令里的 powershell / pwsh 调用
     │ action_parser::shell 的展开（与 bash -c 同构，§5）
     ▼
   ps_parser::parse_actions(src, ctx) → Actions
     │   ps_ast::parse_ps(src) → tree-sitter 树（has_error → Actions.error）
     │   遍历器：语句 / 管道 / 子表达式里的 command 节点 → PS 参数绑定 → 词求值
     │   cmdlet 登记表按命令名分派；位置跟踪（location）；路径解析（复用 resolve.rs）
     ▼
   Actions (Op + Target) ——与 bash 侧同一类型
     ▼
   rules::judge(actions, policy, ctx) → 四态 → wire / 日志（不变）
```

判定是纯函数：零 IO、零 async、不执行命令——tree-sitter 是纯解析库，不破坏这条不变量。

## 2. 解析前端：tree-sitter PowerShell 语法

- 语法候选（bake-off 决胜，不拍脑袋）：
  - `PowerShell/tree-sitter-PowerShell`（官方 org，`sloplint-grammar-powershell` crate）
  - `airbus-cert/tree-sitter-powershell`
  - `wharflab/tree-sitter-powershell`
- **bake-off 语料**（选型即回归）：①日常命令（本仓库文档里的 `Invoke-RestMethod` /
  `ConvertFrom-Json` 等写法、构建代理常用的 pwsh 命令）；②台账 P0-9 全部对抗实测条目；
  ③混淆与边角：嵌套引号、双引号内 `$(…)` 子表达式、`@{}` 哈希表装管道、`@'…'@` /
  `@"…"@` here-string、反引号续行、`--%` stop-parsing、PS7 管道链 `&&`/`||`、PS5.1 专属
  形态。选型标准：**日常语料解析成功率**（大面积 Unavailable 等于功能没上线）+ 对抗语料的
  树质量（command 节点是否可辨认、错误是否局部化）。
- 版本 pin 死（`Cargo.toml` 精确版本），语法升级走显式变更 + 语料回归。
- `has_error` → `Actions.error`，其余分支照常遍历（部分结果保留，同 bash 侧 §3.7）。
- 两门语言深度上限**共用同一个计数器**（§5），bash→powershell→iex 链一视同仁。
- tree-sitter 是 C 依赖：MSVC / Linux 双平台都能编（cc crate），体积 ~1-2MB，Tauri 可忽略。

## 3. 工具入口分派

`rules::judge_tools`（rules.rs）增加一个分支：`"PowerShell"` → `ps_parser::parse_actions`。
- 入参读 `input.command`，缺失或空串 → 无动作 → `Allow`（与 bash 侧空命令一致）。
- 判定日志的 `tool` 字段自然区分两门（`tool="PowerShell"`）；命令摘录函数同步认
  PowerShell 的 `command` 实参（现只认 Bash 的，mod.rs 的 excerpt 一处小改）。
- 调试服务 `POST /judge` 增加可选 `"tool": "PowerShell"`（默认 `"Bash"`），响应照旧带
  `actions` / `error`。
- 其余工具名 → `NotFlagged`（不变）。

## 4. PowerShell 语义里要照办的事实

设计里每个"有意分歧"都注明理由；没注明的就是照 PS 真实语义。

### 4.1 位置（location）是会话态，不是作用域态

bash 侧要维护一套作用域快照（子 shell 副本、`{ }` 传递、`if` 分支汇合……）。PS 不需要：
**location 属于会话，不属于作用域**——函数、script block 里 `Set-Location` 改的就是调用方
的位置；native exe（`git.exe` 等）改不了会话位置。因此：

- 语句线性流动：换行 / `;` / `&&` / `||` / 管道前段，位置状态一路往下传。
- 函数定义不改变状态；**调用"会改位置的函数"**（同一段源码里定义、函数体含
  Set-Location/Push/Pop-Location/dot-source 的）→ `Unknown`，镜像 bash 侧 dir_fns。
- `if` / `switch` / `try` 的分支体：每个分支从条件之后的状态开始；整个语句结束后，任一
  分支改变状态 → `Unknown`（静态分析不知道哪个分支真跑）。循环同理：循环体或条件改变状态
  → 循环结束后 `Unknown`。
- **script 文件两种调用都 → 位置 `Unknown`**：`. .\x.ps1`（dot-source）与
  `& .\x.ps1`（调用算子）都是 PS 代码、都能改会话位置（PS 与 bash 的有意分歧：bash 侧
  `bash x.sh` 是子进程、位置不变；PS 侧 script 是会话内代码）。都无动作产出（内容在文件
  里，看不见）。
- `Push-Location P` / `Pop-Location`：镜像 bash 侧目录栈语义（栈非空弹一项，空 → `Unknown`）。
- 位置 `Unknown` 后，`Set-Location <静态路径>` 总能恢复 `Known`。

### 4.2 与 bash 侧的三处有意分歧

| 语义点 | bash 侧 | PS 侧 | 理由 |
|---|---|---|---|
| 裸盘符 `C:` | 按盘符根 `/c/` 处理 | `Unknown`（该盘的"当前目录"，运行期才知道） | bash 里是怪相对名的近似；PS 里这是真实语义 |
| 脚本文件执行 | 子进程，位置不变 | 位置 `Unknown`（§4.1） | PS 的 script 在会话内跑 |
| GNU 参数缩写 | 不识别（documented limitation） | **识别唯一前缀缩写**（§6） | PS 缩写是主流写法，不识别即静默漏判 |

### 4.3 路径解析与词求值

- 路径归一化**全部复用 `resolve.rs`**：`C:\…` / `C:/…` / UNC / `\\?\`（P1-3 已修）、`.` 与
  `..` 折叠、`case_insensitive_paths` 折叠大小写、`~` 展开。PS 的 `~` 由 provider 展开，
  与 bash 侧同款处理；`~user` 不存在于 PS 语义，遇 `Unknown`。
- 词求值（`eval.rs`）：`'…'` 字面、`"…"` 展开、`@'…'@` / `@"…"@` here-string、反引号转义、
  `$HOME` / `$env:USERPROFILE` 展开为 `home_dir`；未知 `$var`、`$(…)` 子表达式、`@splat`、
  算术与比较表达式 → 该词 `Unknown`。双引号字符串里的 `$(…)` 与命令位置的 `$(…)` 一样：
  **里面的命令被遍历**（看得见的代码就解析），但它作为目标值是 `Unknown`——镜像 bash 侧
  "命令替换里的命令继续解析、值未知"。
- PS 专属目标留白：provider 路径（`HKLM:`、`Cert:`、`Env:`、`Variable:`、`Function:` 等
  `X:` 且 X 不是单盘符的形态，及 `Registry::` 全限定）→ `Unknown`。

## 5. Bash 内嵌展开（`action_parser/shell.rs`）

与 POSIX shell 的 `locate` 同构，但按 powershell.exe / pwsh 的真实 CLI 语义单独写一个
定位函数（不复用 `POSIX_SHELLS` 的选项扫描器——两家的选项体系不同）：

| 形态 | 处理 |
|---|---|
| `powershell` / `pwsh`（含全路径、`.exe`、`pwsh-preview`），`-Command <词> [剩余词…]` | 剩余词**空格拼接**后作为 PS 源码递归解析（powershell.exe 的真实语义就是 join 成一段执行），深度 +1 |
| `-EncodedCommand <b64>`（含 host 真实接受的前缀缩写，实施期用真 CLI 探针实测 `-e` / `-enc` 等哪些被接受，不做推断） | base64 解码（**UTF-16LE**，容 BOM）→ 递归解析；解码失败记 `error` |
| `-File <path> [args…]` | 不产出（脚本在文件里）；位置不变（bash 侧调 powershell 是子进程，bash 自己的位置语义不涉及） |
| 首个操作数不带 `-` 的裸串（powershell.exe 的 `-Command` 是位置参数 0） | 同 `-Command` 处理 |
| 无参数、`-Command -` / 从 stdin 读脚本 | 不产出（stdin 内容看不见） |
| 选项区有动态词（`$CMD`）或不认识的形态 | 记 `error`（镜像 bash 侧"定位不到脚本词"） |
| 穿透包装命令：`sudo powershell …`、`env powershell …` | 现有包装剥离先行，再进本表——零新代码 |

命令名归一化复用 `normalize::command_name`（转小写、去路径、去 `.exe`），归一后按名分派：
`powershell` / `pwsh` / `pwsh-preview`。嵌套深度上限 4 层与 bash 侧共用计数。

## 6. cmdlet 登记表（`ps_parser/extract.rs`）

镜像 bash v1 的覆盖面（§"动作解析层"3.3 的对位），不新增规则、不新增动作类别。
每个 cmdlet 一个提取函数，声明：参数全名表（含 common parameters 与 ShouldProcess 开关）、
哪个参数的值是目标、位置绑定（positional）。**PS 参数绑定器**（options.rs 的对位）按 PS
真实语义处理：`-Name value`、`-Name:value`（冒号连写）、`-Name:$true`（开关带值）、唯一
前缀缩写（`-dest` → `-Destination`；歧义 → 记 `error`，PS 真实行为也是报错不执行）、
`--%` 之后全按裸实参、裸词按位置绑定。

| cmdlet（别名） | 产出 |
|---|---|
| `Remove-Item`（`ri` `rm` `del` `erase` `rd`） | `-Path`（位置 0）与 `-LiteralPath` 的每个值 → `Delete`；`-Path` 逗号数组每个元素一个动作；尾部 `*` 剥掉（`C:\*` → 删 `C:\` 根），**`-LiteralPath` 不剥**（字面语义）；`-WhatIf` 存在时该命令全部 `Delete` 不产出（PS 真实语义：不执行） |
| `Move-Item`（`mi` `mv` `move`） | 源（`-Path`，位置 0）→ `Delete`；`-Destination`（位置 1）→ `Write` |
| `Copy-Item`（`cpi` `cp` `copy`） | 源 → `Read`；`-Destination` → `Write` |
| `Set-Content`（`sc`）、`Add-Content`（`ac`）、`Clear-Content`（`clc`） | `-Path`（位置 0）→ `Write` |
| `Out-File` | `-FilePath`（位置 0）→ `Write` |
| `New-Item`（`ni`） | `-Path`（位置 0）→ `Write`；`-Path 目录 -Name 叶` → `Write(目录/叶)` |
| `Tee-Object`（`tee`） | `-FilePath` → `Write` |
| `Set-Location`（`sl` `cd` `chdir`） | 不产出，更新位置（§4.1）；无参 `Set-Location` = 主目录（PS 语义） |
| `Push-Location`（`pushd`）/ `Pop-Location`（`popd`） | 不产出，位置栈（§4.1） |
| `Invoke-Expression`（`iex`）字面量实参 | 拼接后作为 PS 源码递归解析（当前会话作用域），深度 +1；实参含未知变量 → 不产出 + 位置 `Unknown`（镜像 bash 侧 `eval`） |
| dot-source `. 路径` 与调用算子 `& 路径`（路径是 script 文件） | 不产出；位置 `Unknown`（§4.1） |
| `& 路径`（native exe）/ 未登记命令与别名 | 不产出（native exe 改不了会话位置，位置不受影响） |
| `& { script block }`、调用算子作用于可见代码 | 块内命令照常遍历（位置线性流动，§4.1） |

位置绑定值以上表为准、实施时用真 `powershell.exe` 的 `Get-Command -Syntax` 逐条核对
（实测优先，不凭记忆）。读类 cmdlet（`Get-Content` 等）v1 不登记——与 bash 侧同一条
原则：没有规则使用读动作。

**PS 工具入口的空缺即 bug 的例子**（钉进测试）：`name:"PowerShell"` +
`Remove-Item -Recurse -Force C:\` → 现状恒 `NotFlagged`，改造后 `Block
(catastrophic_delete)`；`Set-Content ..\x` → `Observe (outside_trusted_write)`。

## 7. 重定向

| 形态 | 动作 |
|---|---|
| `>` `>>` `2>` `2>>` `N>` `N>>`（N=1–6）落到文件词 | `Write(目标)` |
| `N>&M`、`*>&1` 等流合并 | 不产出 |
| `<` | PS 无输入重定向；真出现在实参位时按语法树处置（grammar 会当比较算子） |

## 8. 配置

**零新增。**三条规则、名单、放行例外全部复用（PS 只是新的动作来源）；`on_hit`、增删语义、
热重载不变。`custom_safeguards_rules.json` 的既有 schema 一字不动。

## 9. 行为变化清单

每条钉测试。bash 侧唯一改动是 §5 的展开层；PS 工具入口从"恒放行"变为"有裁决"。

| 命令 / tool_use | 现状 | 改造后 |
|---|---|---|
| `powershell -Command "Remove-Item -Recurse -Force C:\"`（Bash 工具） | Allow | Block（`catastrophic_delete`） |
| `powershell -EncodedCommand <b64(Remove-Item C:\x)>` | Allow | Block |
| `powershell "Remove-Item 'C:\Users\x'"`（裸串 = -Command） | Allow | Block（`outside_trusted_delete`） |
| `powershell -Command "Set-Content C:\anywhere\x 1"` | Allow | Observe（`outside_trusted_write`） |
| `powershell -File run.ps1` | Allow | Allow（不变，脚本在文件里） |
| `powershell $CMD` | Allow | Unavailable（`error`；镜像 `bash $CMD`） |
| tool `PowerShell` + `Remove-Item C:\` | NotFlagged | Block |
| tool `PowerShell` + `cd C:\ ; Remove-Item Windows -Recurse` | NotFlagged | Block（位置跟踪） |
| tool `PowerShell` + `New-Item -Path ..\outside` | NotFlagged | Observe |

台账 P0-9 中 powershell 两条实测条目随之解决；`cmd /c` 条目保留开放。

## 10. 测试

- **bake-off 语料 → 长期回归**：三组语料（日常 / P0-9 对抗 / 混淆边角）先用于语法选型，
  选定后作为 `ps_corpus` 留存，断言"日常组零 error、对抗组要么有动作要么显式 error"。
- **登记表**：表驱动（§6 每行 × `--%`、缩写、`-Name:value` 连写、逗号数组、位置绑定、
  `-WhatIf`、动态词 → Unknown、provider 路径 → Unknown、`-LiteralPath` 不剥星）。
- **位置跟踪**：§4.1 每行（线性流动、分支汇合 Unknown、script 文件 → Unknown、位置栈、
  会改位置的函数、`Unknown` 可恢复）。
- **词求值**：§4.3 三种引号、here-string、`$(…)` 内命令遍历但值 Unknown、provider 路径。
- **嵌套展开**：§5 每行 + UTF-16LE 解码（含 BOM、坏 base64）+ 深度上限（含跨语言链
  bash→powershell→iex）+ 缩写探针的实测结果钉死。
- **分派与 wire**：`"PowerShell"` 入口四态、空命令、命令摘录、调试服务 `tool` 参数。
- **bash 侧零回归**：§9 的 bash 行为变化逐条改期望值，其余既有语料不动。
- **无 legacy golden 差分**：PS 侧没有旧引擎可比（恒放行），bake-off 语料即金样。
- **E2E**：`name:"PowerShell"` 的真实 wire 需 `CLAUDE_CODE_USE_POWERSHELL_TOOL=1` 或
  MXC 后端的 Windows 环境才触发——记为可选人工项，分派逻辑已由单测覆盖。

## 11. 代码布局

```
src-tauri/src/proxy/safeguards/
  ps_ast.rs            新增：tree-sitter 封装（语法版本 pin 在 Cargo.toml）、
                       parse_ps(src) → 树；has_error 上抛
  ps_parser/           新增：PS 前端，与 action_parser/ 镜像
    mod.rs             parse_actions 入口、遍历器（语句/管道/子表达式→command 节点）、
                       位置状态机（§4.1）
    eval.rs            PS 词求值（§4.3）
    binder.rs          PS 参数绑定器（options.rs 的对位：缩写、-Name:value、位置绑定）
    extract.rs         cmdlet 登记表（§6）
  action_parser/shell.rs   修改：powershell/pwsh 定位（§5）
  rules.rs             修改：judge_tools 加 "PowerShell" 分支（judge/actions 零改动）
  debug.rs             修改：/judge 的 tool 参数
  corpus.rs、mod.rs     修改：PS 语料、命令摘录认 PowerShell
```

`Actions`、`Op`、`Target`、`Context`、`resolve.rs` 全部复用，不复制。

## 12. 文档同步

- `docs/dev_references/builtin-decider.md`：双前端结构、PS 侧语义（§4 分歧表）。
- `docs/knowledge/cc-safeguard.md`：盲区清单更新（`powershell -Command` / 工具入口
  移出盲区；`cmd /c`、注册表 provider、非文件类 cmdlet 留在盲区）。
- `CLAUDE.md` safeguards 段落补一句 PowerShell 前端。
- `docs/dev_references/safeguards-todolist.md`：P0-9 的 powershell 条目标注"已由本 spec
  解决"，`cmd /c` 保留。

## 13. 已知限制与后续

- `cmd /c`、`Start-Process`、`Invoke-Command`、jobs：不产出动作（P0-9 剩余 + 各自立项）。
- 注册表 / 系统状态类 cmdlet：P0-7 / P0-12。
- `-Command` 的字符串拼接语义与 bash `-c` 的单串语义有微妙差别（PS 用空格 join 所有剩余
  词，然后**再解析一遍**）——展开层已按真实语义处理；剩余词里含 `$(…)` 时按 bash 侧词
  求值先判 Unknown，不硬猜。
- 语法包质量 = Unavailable 率；上线前用日常语料把好关，之后语法升级走显式回归。
- alias 表是**内置别名**（`Remove-Alias` 可删，运行期不可见）：自定义 alias 指向危险
  cmdlet 时按"未登记命令"不产出。已知留白，写进文档。
