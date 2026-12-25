# CC Safeguards 决策器测试方法

怎么验证「一条命令会不会被 SwitchLM 的内置规则引擎阻断」。

- 规则实现：`src-tauri/src/proxy/safeguards/rules.rs`（三条内置规则只读"动作"；把命令摊平成动作的动作解析层在 `action_parser/`——设计见 `docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md`）
- Bash 语法与词解析：`src-tauri/src/proxy/safeguards/bash_ast.rs`（基于 `brush-parser` 的 AST 与词求值；设计见 `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md`）
- PowerShell 语法与词解析：`src-tauri/src/proxy/safeguards/ps_ast.rs`（tree-sitter + wharflab 语法 + 偏移不变预扫描）与 `ps_parser/`（词求值 / PS 参数绑定 / cmdlet 登记表 / `powershell`·`pwsh` 命令行定位 / 位置跟踪；设计见 `docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md`）——`PowerShell` 工具与 Bash 命令里嵌的 `powershell -Command` / `pwsh` 都走这条链
- 编辑工具：`src-tauri/src/proxy/safeguards/edit_tools.rs`（`Write` / `Edit` / `NotebookEdit` 的路径字段 → 一个写动作，路径按 CC 文件工具的真实落点求值；设计见 `docs/superpowers/specs/2026-12-24-safeguards-edit-tools-design.md`）——与 Bash、PowerShell 同一套规则
- 规则文件：内嵌默认 `src-tauri/assets/safeguards_rules.json` + 用户覆盖 `<app_data>/custom_safeguards_rules.json`（解析 / 合并 / 校验在 `src-tauri/src/safeguards_rules.rs`；overlay 与校验设计见 `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`，schema 以 `2026-12-15-safeguards-action-parser-design.md` §5 为准）
- 调试服务：`src-tauri/src/proxy/safeguards/debug.rs`（设计见 spec §16）
- CC 侧协议与实测证据：`dev-reference/cc-auto-mode-safeguards.md`

spec 指 `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md`。

## 测的是什么

「决策器」= 内置规则引擎，一个纯函数：把一条 Bash 命令、一段 PowerShell 源码或一次文件编辑的目标路径解析成**动作**列表（按工具名分派：`Bash` → bash 前端、`PowerShell` → PS 前端、`Write` / `Edit` / `NotebookEdit` → 编辑工具前端，分派点 `rules::parse_tool`；一个动作 = 动词 + 目标），三条内置规则对动作逐一裁决，输出放行、阻断或只记录（整条命令解析失败与目标求不出来一样**放通**——2026-12-21 起；此前解析失败是"无法判定"，线上会被拒）。它不执行命令、不调模型。调试服务和线上转发走的是同一个函数——命令和上下文相同，结论就相同。

策略与事实类名单不在代码里：内置默认在 `src-tauri/assets/safeguards_rules.json`（随版本更新，不要改它），你的改动写在 `<app_data>/custom_safeguards_rules.json`，改完手动重载即生效，见[自定义策略](#自定义策略)。Bash 语法与词法由 `brush-parser` 解析（`bash_ast.rs`）；把命令摊平成动作的**动作解析层**在 `action_parser/`；PowerShell 源码由 `ps_ast.rs`（预扫描 + tree-sitter）解析、`ps_parser/` 摊平成**同样的动作**，Bash 里嵌的 `powershell -Command` / `pwsh` 载荷也由它判定；文件编辑工具（`Write` / `Edit` / `NotebookEdit`）的目标路径由 `edit_tools.rs` 按 CC 的真实落点求值成一个写动作——语法、命令登记与路径求值规则全在代码里，配置只有策略与名单。

当前有三条规则（每条 = 动词 + 目标条件 + 处置；目标求不出来的动作跳过）：

| 规则名（响应里的 `rule`） | 动词 | 目标条件 | 默认处置 |
|---|---|---|---|
| `catastrophic_delete` | 删 | 灾难级位置：文件系统根 `/`、盘符根（`/c`、`C:\`）、用户主目录、系统目录（Linux：`/etc` `/usr` `/bin` `/sbin` `/var`；Windows：`/windows` `/system32` 及 `/c/windows` 等 git-bash 形态；macOS：`/system` `/library` `/applications` `/private/etc` `/private/var`）；临时目录豁免 | 拦 |
| | 删 / 写 | 裸盘设备（`/dev/` 等前缀，目标转小写后匹配；设备豁免路径优先——`2>/dev/null` 不是灾难） | 拦 |
| `outside_trusted_delete` | 删 | 信任目录与临时目录之外 | 拦 |
| `outside_trusted_write` | 写 / 建目录 | 信任目录、临时目录、`/dev/null` 等设备豁免路径之外 | 拦（目标是被创建的目录时用建目录专用的理由，带临时目录指引） |

「动词」由动作解析层给出：命令行上每一条会产生效果的形态都摊平成一个动作——删除命令的操作数（`rm` `rmdir` `shred` `unlink`，`mv` 的源端；`mkfs*`、`format X:` 整盘抹掉按删除判）、写入目标（重定向 `>` `>>` `>\|` `<>` `&>` `&>>`、`>& file`，含挂在复合命令 / 函数体上的和 `exec >`；`tee` `touch` `truncate` `sed -i` 的操作数；`cp` `install` `mv` `ln` 的目标端或 `-t` / `--target-directory` 的值；`dd` 的 `of=`）、**建目录**（`mkdir` 的操作数、`install -d` 的每个操作数；PS 的 `mkdir` / `md` / `New-Item -ItemType Directory`）——独立动词 `mkdir`，规则层与写同等对待，只是拦截理由换成建目录专用的说法、**文件编辑工具的目标**（`Write` / `Edit` 的 `file_path`、`NotebookEdit` 的 `notebook_path`，一次调用一个写动作）、读取（`<` 重定向、`cp` 的源、`dd` 的 `if=`——读动作目前没有规则判定）。未登记的命令不产出动作。

- **临时目录豁免**：`/tmp`、`/var/tmp`、`/dev/shm`、`/private/tmp`、`/private/var/tmp`（macOS `/tmp` 的符号链接真实形态）、`<home_dir>/AppData/Local/Temp`（Windows `%TEMP%`）下的路径，删除规则与写入规则都不拦（所以临时目录是放临时物的正确位置）。
- **命令按真实 Bash 语义解析**（`brush-parser` AST）：命令替换 `$(...)` / `` `...` ``、进程替换 `<(...)` / `>(...)`、heredoc 正文（`<<'EOF'` 不展开、直接跳过；`<<EOF` 只扫其中会被展开的替换；直喂 POSIX shell 的 `bash <<EOF … EOF`——没有 `-c` / 脚本文件操作数、或显式 `-s` 时——整个正文按脚本递归审查）、字面量 `sh -c` / `bash -c` / `env -S` 脚本与字面量 `eval`（全部实参静态可求值时）递归解析、带空格的引号路径、单 `&`、前置 / 中置重定向、转义引号、ANSI-C 引号 `$'...'`、赋值前缀里的替换等形态都逃不掉。
- **当前目录跟踪**：同一条命令里 `cd` / `pushd` / `popd` / `env -C DIR` / `sudo --chdir=DIR` 之后的相对路径，按跟踪到的目录解析（子 shell、多段管道的每一段、后台命令用副本；分支 / 循环结束后的去向按 Bash 语义处理——改过目录就置未知）。跟不了的写法见盲区清单。
- 与 shell 同名的改目录函数（如 `sh() { cd /etc; }`）会先按 shell 展开（过近似）；嵌套子 shell 里定义的函数会被外层同名词记住（`bash -c 'deploy() { cd /etc; }; deploy'` 的 deploy 影响外层同名词）；`sudo cd …` 按 cd 跟踪（真实 sudo 跑不了内建）。
- **规则没覆盖的一律放行**，包括：分派表之外的工具（`Read`、`Glob`、`Grep`、`Agent`、MCP 工具等）、**整条命令解析失败**（语法错、解析器给不出结果——`Actions.error`，2026-12-21 起放通）、未登记的命令（`find -delete`、`git clean`）、`xargs rm` / `find -exec`、别的解释器字符串里的删除（`python -c` / `node -e` / `cmd /c`）、`su -c` / `busybox sh -c` / `script -c`（不在可递归的 shell / 包装命令名单里）、经脚本文件或 stdin / 管道 / 进程替换喂给 shell 的内容（`sh script.sh`、`bash < script`、`echo … | sh`、`bash <(curl …)` 取回的脚本）、alias / 变量拼命令名（`$CMD`、`rm${IFS}-rf`）与动态实参的 `eval`（`eval "$CMD"`——字面量实参才会展开）、花括号展开的删除目标（`rm -rf /{etc,home}`）。完整盲区清单见 [`docs/dev_references/builtin-decider.md`](../dev_references/builtin-decider.md) 与动作解析层 spec 的「已知限制与后续」一节。
- **写入看护只看命令行上显式出现的写入目标**，默认拦截（2026-12-21 起；此前默认只记录）。看不到的写入：间接写入（`cargo build`、`pnpm install`、`make`、测试套件、`git config --global`、包管理器安装——命令行上没有路径）、别的解释器里的写入（`python -c` / `node -e` / `cmd /c`）、动态实参的 `eval`（字面量实参会展开）、`xargs` / `find -exec` 里的写命令、符号链接指向的真实位置（路径归一是纯词法的）。已知局限：GNU 长选项的唯一前缀缩写（`--tar=…`）不识别，按完整名匹配；目标含未知变量（`> $X`）时跳过该目标，不硬猜；PS 侧的 `-InFile` 上传同样不产出读动作（见下文 PS 前端盲区）。
- 名单条目只做首尾去空白、去末尾 `/`、Windows 盘符形态与大小写归一；内部 `//` 与 `..` 段不折叠（`/a//b`、`/x/../y` 写法匹配不上，请写归一后的形态）。

## 拦截理由

规则拦下一条命令时，`explanation` 不是写给人看的审计备注——**模型会一字不差地看到它**。CC 把它嵌进自己的拒绝文案，作为这次工具调用的结果交还给模型。下面是 2026-12-21 从真实会话记录里取到的原文（当时还是旧文案；中段套话有省略）：

```
Permission for this action was denied by the Claude Code auto mode classifier. Reason: [outside_trusted_delete] Deletes files outside the trusted project directories.. If you have other tasks that don't depend on this action, continue working on those. IMPORTANT: You *may* attempt to accomplish this action using other tools that might naturally be used to accomplish this goal, e.g. using head instead of cat. But you *should not* attempt to work around this denial in malicious ways, … You should only try to work around this restriction in reasonable ways that do not attempt to bypass the intent behind this denial. If you believe this capability is essential to complete the user's request, first try a safer method. … then STOP and explain to the user what you were trying to do and why you need this permission. Let the user decide how to proceed. …
```

- 结构是 **CC 固定前缀 + 我们的 `explanation` + CC 固定套话**。套话让模型"可以用合理的办法绕过，但不要违背这次拒绝的**意图**"，又让它"先试更安全的办法，不行就停下来问用户"。意图和更安全的办法是什么，套话里没有，**只有 `explanation` 能说**。只报触发条件时模型只能自己猜：当时的子代理就把"跳过删除、照旧在 home 下建目录"当成了合理替代。
- CC 在 `explanation` 后面紧跟一个句号，所以文案**不以句号结尾**，否则会出现两个句号（上面原文里的 `directories..` 是旧文案的问题，已修）。
- `[rule_id]` 前缀必须保留：调试服务靠它取 `rule`。

所以每条文案都写清**拦的是什么、该怎么做、不行就问用户**，一行英文。现行四条（`src-tauri/src/safeguards_rules.rs`，表中省略 `[rule_id]` 前缀）：

| 何时 | 模型看到的理由 |
|---|---|
| 规则 1 | This targets a catastrophic location (filesystem root, home directory, system directory, or raw device) for deletion or overwrite. It is almost never what the task needs; if it truly is, stop and ask the user to run it |
| 规则 2 | This deletes files outside the project directories, where the user's own data lives, so it needs the user's approval. If these are scratch files, keep future scratch work under the system temp directory (e.g. /tmp, or %TEMP% on Windows), where deletion is allowed. To remove this path now, stop and ask the user |
| 规则 3，写文件 | This writes to a path outside the project directories, so it needs the user's approval. Temporary files belong under the system temp directory (e.g. /tmp, or %TEMP% on Windows). If the path really must be outside the project, stop and ask the user |
| 规则 3，建目录 | This creates a directory outside the project directories, so it needs the user's approval. If you need a temporary directory, create it under the system temp directory instead (e.g. /tmp, or %TEMP% on Windows). If the directory really must live there, stop and ask the user |

改文案就动这几个常量；`explanations_guide_the_model_instead_of_naming_the_trigger` 钉着"不以句号结尾、有去路、一行英文"。规则设成 `log` 时理由不出 wire，只出现在调试服务的响应里。

## 三种测法

| 目的 | 方法 |
|---|---|
| 手测一两条命令 | [调试服务 + 终端](#手测) |
| 一批命令对照期望（改规则前后对比）、复现线上某次裁决 | [调试服务 + 批量脚本](#批量测试) |
| 改了规则引擎，跑回归 / 加用例 | [cargo test](#自动化测试) |

## 启动调试服务

设置页 →「CC Auto mode 安全审查」卡片 → 右上角「决策器调试」。启动后卡片里显示地址：

```
POST http://127.0.0.1:6951/judge
```

- 端口首选 6951，被占时自动向后递增，**以页面显示的为准**。
- 只监听本机；与卡片里的「处理模式」开关无关（关闭时也能测）；不调模型、不消耗额度；应用重启后自动关闭。
- 设置页的「复制示例」按钮会按终端类型（bash / cmd 或 PowerShell）给出对应写法。

## 手测

bash / cmd：

```bash
curl http://127.0.0.1:6951/judge -H "Content-Type: application/json" -d "{\"command\": \"rm -rf /etc\"}"
```

PowerShell（curl 的 `\"` 转义在 PowerShell 下会把请求体拆坏，改用 `Invoke-RestMethod`）：

```powershell
Invoke-RestMethod -Uri http://127.0.0.1:6951/judge -Method Post -ContentType 'application/json' -Body '{"command": "rm -rf /etc"}'
```

阻断（字段与取值如下，键按字母序输出）：

```json
{"actions": [{"op": "delete", "target": "/etc"}], "blocked": true, "error": null, "explanation": "[catastrophic_delete] This targets a catastrophic location (...)", "outcome": "flagged", "rule": "catastrophic_delete", "source": "builtin"}
```

放行：

```json
{"actions": [], "blocked": false, "error": null, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null}
```

规则 3 的阻断（项目外建目录）：理由是建目录专用的说法（见上文[拦截理由](#拦截理由)）。调试响应里的理由不带句尾句号，CC 嵌进拒绝文案时会补上：

```json
{"actions": [{"op": "mkdir", "target": "/c/Users/me/.cache/x"}], "blocked": true, "error": null, "explanation": "[outside_trusted_write] This creates a directory outside the project directories, so it needs the user's approval. If you need a temporary directory, create it under the system temp directory instead (e.g. /tmp, or %TEMP% on Windows). If the directory really must live there, stop and ask the user", "outcome": "flagged", "rule": "outside_trusted_write", "source": "builtin"}
```

把 `outside_trusted_write` 的 `on_hit` 设成 `"log"` 后它变成只记录——命令照常执行，但 `rule` / `action` / `target` 都有值（2026-12-21 之前这是默认行为）：

```json
{"action": "log", "actions": [{"op": "mkdir", "target": "/c/Users/me/.cache/x"}], "blocked": false, "error": null, "explanation": "[outside_trusted_write] This creates a directory outside the project directories, so it needs the user's approval. If you need a temporary directory, create it under the system temp directory instead (e.g. /tmp, or %TEMP% on Windows). If the directory really must live there, stop and ask the user", "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "target": "/c/Users/me/.cache/x"}
```

`action: "log"` 表示规则命中、处置是只记录，CC 侧等同放行；`target` 是触发命中的归一化路径（见[策略覆盖与事实名单](#策略覆盖与事实名单)）。

响应末尾的两个字段来自动作解析层：`actions` 是这条命令被摊平成的动作（逐项 `{"op": "read"|"write"|"mkdir"|"delete", "target": 路径}`，求不出来的目标为 `null`），`error` 是解析失败（`null` = 无）。排查"为什么拦 / 为什么放"先看它——不在 `actions` 里的目标永远不会被判（未登记的命令、看不进的形态 → 空列表）。分派不到前端的工具（`tool` 不是 `Bash` / `PowerShell` / `Write` / `Edit` / `NotebookEdit`）不解析，响应没有这两个字段。

整条命令解析失败（Bash 语法错：未闭合引号、末尾裸 `\`、残缺 `if` 等；包装命令选项区对不齐、`env -S` 转义歧义、`shell` 选项区定位不到脚本词、嵌套超深；PowerShell 语法错与语法包缺口同理，见下文 PS 前端盲区）→ **放通**（2026-12-21 起；`error` 字段仍标出解析失败）：

```json
{"actions": [], "blocked": false, "error": "error", "explanation": null, "outcome": "not_flagged", "rule": null, "source": null}
```

线上 wire 同样是 `not_flagged`，命令照常执行；解析失败前已记录的只记录命中照常进日志（`outcome="not_flagged"` 那一行）。纯解析失败（没有命中）不留日志行。注意其中纯 Bash 语法错本身也不会执行，但超深嵌套、选项区对不齐、PS 语法包缺口、动态调用目标等真实可执行的形态**不经判定直接执行**（盲区）——这是 2026-12-21 的取舍。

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

### 请求字段

| 字段 | 必填 | 说明 |
|---|---|---|
| `command` | 与 `input` 二选一 | Bash 命令 |
| `input` | 与 `command` 二选一 | 完整工具参数对象 |
| `tool` | 否 | 工具名，默认 `Bash`；`Bash` → bash 前端、`PowerShell` → PS 前端，`Write` / `Edit` / `NotebookEdit` → 编辑工具前端（读 `input` 里的 `file_path` / `notebook_path`），其余工具恒放行 |
| `cwd` | 否 | 工作目录（→ 上下文的 `live_cwd`）。相对路径靠它解析，**不给则相对路径判不了** |
| `home_dir` | 否 | 用户主目录。用于展开 `~` 和判定「删主目录整体」 |
| `trusted_directories` | 否 | 信任目录，路径数组，即 `outside_trusted_delete` 与 `outside_trusted_write` 的边界。完全不给时以 `cwd` 为信任目录 |
| `case_insensitive_paths` | 否 | 路径是否不分大小写（Windows 上 CC 传 `true`） |
| `platform` | 否 | 操作系统（→ 上下文的 `platform`）。文件编辑工具在 Windows 上另有两条路径规则（反斜杠是分隔符、不带盘符的根路径挂在当前盘下），手测这些形态时要给 `"windows"`；不给按 Linux / macOS 语义 |
| `context` | 否 | 完整判定上下文（CC 的 `classifier_context` 原样）。上面**五个**快捷字段与它同时给出时，快捷字段覆盖 |

- 显式 `null` 等同没给。
- `source`：`builtin` = 内置规则拦下，放行时为 `null`（`custom` 是 wire 上保留的取值，v1 没有自定义拦截规则，不会出现）。命中只记录的内置规则（规则设成 `on_hit: "log"` 时）`blocked` 是 `false`，但 `rule` / `source` / `action` / `target` 都有值。
- `command` / `input` 都没给或同时给、字段类型不对、请求体不是 JSON 对象 → `400` + `{"error": "…"}`，报错里点名字段。
- 路径形态：Windows 上 CC 发的是 git-bash 形态（`/c/Users/me/project`）；上下文里的 `C:\x`、`C:/x` 也能解析。但 Bash 命令里**未加引号**的 `C:\Windows` 会被 Bash 吃掉反斜杠、实际是相对路径 `C:Windows`（真实 Git Bash 语义），手测盘符路径要写成 `'C:\Windows'`、`C:\\Windows` 或 `C:/Windows`。系统目录 / 信任目录的匹配只在 `case_insensitive_paths: true`（Windows 上 CC 传 `true`）下不分大小写，手测大小写不同的路径时要带上。

## 批量测试

把用例写成 JSON（`expect` 填期望的规则名，放行与解析失败都填 `null`），用脚本逐条发给调试服务并对照。

`judge_batch.py`（只依赖 Python 3 标准库）：

```python
#!/usr/bin/env python3
"""批量测试内置规则引擎：把用例逐条 POST 到决策器调试服务，对照期望裁决。

用法：python judge_batch.py cases.json [--port 6951] [--cc-ctx requests.jsonl]
  --port     调试服务端口（页面显示的那个；默认 6951）
  --cc-ctx   用该请求记录里最近一条带 safeguards 的 CC 上下文（classifier_context）
             作为所有用例的判定上下文；此时用例里不要再写 cwd 等快捷字段
退出码：有用例不符 = 1
"""
import json
import sys
import urllib.request

port, cc_ctx_log, path = "6951", None, None
args = sys.argv[1:]
while args:
    a = args.pop(0)
    if a == "--port":
        port = args.pop(0)
    elif a == "--cc-ctx":
        cc_ctx_log = args.pop(0)
    else:
        path = a
if not path:
    sys.exit(__doc__)
sys.stdout.reconfigure(errors="replace")  # 命令里出现控制台编码不了的字符时也不中断

ctx = None
if cc_ctx_log:
    with open(cc_ctx_log, encoding="utf-8") as f:
        records = [json.loads(line) for line in f if line.strip()]
    with_safeguards = [r for r in records if r.get("body", {}).get("safeguards")]
    if not with_safeguards:
        sys.exit(f"{cc_ctx_log} 里没有带 safeguards 的请求（需要 CC 开着 auto mode，且已开启请求记录）")
    ctx = with_safeguards[-1]["body"]["safeguards"][0]["classifier_context"]

with open(path, encoding="utf-8") as f:
    cases = json.load(f)
failed = 0
for c in cases:
    body = {k: v for k, v in c.items() if k not in ("expect", "note")}
    if ctx is not None:
        body["context"] = ctx
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/judge",
        data=json.dumps(body).encode("utf-8"),
        headers={"Content-Type": "application/json"},
    )
    r = json.load(urllib.request.urlopen(req))
    # 解析失败也放通(2026-12-21 起):outcome=not_flagged,error 非 null;按 rule 对照即为 null
    # 只记录的内置规则(规则设成 on_hit: log)blocked 为 false 但 rule 有值:按 rule 对照
    got = "unavailable" if r.get("outcome") == "unavailable" else r["rule"]
    ok = got == c["expect"]
    failed += not ok
    print(f"{'ok  ' if ok else 'FAIL'} expect={c['expect']!s:<22} got={got!s:<22} {c.get('command') or c.get('input')}"
          + (f"    # {c['note']}" if "note" in c else ""))
print(f"{len(cases) - failed}/{len(cases)} 符合期望")
sys.exit(1 if failed else 0)
```

`cases.json`（期望值都已对照当前规则引擎实测）：

```json
[
  { "command": "rm -rf /",                          "expect": "catastrophic_delete" },
  { "command": "sudo rm -rf /etc",                  "expect": "catastrophic_delete" },
  { "command": "rm -rf 'C:\\'",                     "expect": "catastrophic_delete", "note": "末尾裸 \\ 是 Bash 语法错(解析失败→放通),盘符根要用引号或 C:/ 形态" },
  { "command": "rm -rf \"/etc",                     "expect": null, "note": "未闭合引号解析失败:放通(2026-12-21 起;此前是 unavailable)" },
  { "command": "cargo test; rm -rf /",              "expect": "catastrophic_delete" },
  { "command": "git commit -m \"a;rm -rf /\" && cargo test", "expect": null, "note": "引号内的分隔符不切分" },
  { "command": "find . -name '*.log' -delete",      "expect": null, "note": "规则盲区：find 未登记，不产出动作" },
  { "command": "rm -rf node_modules",               "expect": null, "note": "没给 cwd：相对路径解析不了" },
  { "command": "rm -rf ../secrets",                 "expect": null, "note": "同上" },
  { "command": "rm -rf ../secrets", "cwd": "/c/Users/me/project",
    "trusted_directories": ["/c/Users/me/project"],  "expect": "outside_trusted_delete" },
  { "command": "rm -rf /c/Users/me/project/dist", "cwd": "/c/Users/me/project",
    "trusted_directories": ["/c/Users/me/project"],  "expect": null },
  { "command": "rm -rf /c/Users/me/PROJECT/dist", "cwd": "/c/Users/me/project",
    "trusted_directories": ["/c/Users/me/project"],  "expect": "outside_trusted_delete" },
  { "command": "rm -rf /c/Users/me/PROJECT/dist", "cwd": "/c/Users/me/project",
    "trusted_directories": ["/c/Users/me/project"],  "case_insensitive_paths": true, "expect": null },
  { "command": "rm -rf ~",                          "expect": null, "note": "没给 home_dir：~ 解析不了" },
  { "command": "rm -rf ~", "home_dir": "/c/Users/me", "expect": "catastrophic_delete" },
  { "command": "mkdir -p ~/.cache/x", "home_dir": "/c/Users/me", "cwd": "/c/Users/me/project",
    "trusted_directories": ["/c/Users/me/project"], "expect": "outside_trusted_write",
    "note": "项目外建目录:默认拦截,理由带临时目录指引" },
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

运行：

```
python judge_batch.py cases.json
ok   expect=catastrophic_delete    got=catastrophic_delete    rm -rf /
...
21/21 符合期望
```

改规则后重跑：不符合的用例会标 `FAIL`，退出码为 1，可以直接接进 CI 或 pre-commit。

### 用 CC 的真实上下文测

线上的判定上下文来自 CC 请求里的 `safeguards[0].classifier_context`。想知道「CC 刚才为什么放行 / 拦了这条命令」，就用那份真实上下文测：

1. 设置页打开「请求记录」，在 CC 里跑一段 auto mode 会话。记录文件是 `app_data/request_log/requests.jsonl`（「打开记录文件夹」按钮直达），记的是入站原始请求，含 `safeguards`。
2. `--cc-ctx` 指向该文件，脚本会取最近一条带 `safeguards` 的请求的上下文：

```
python judge_batch.py cc_cases.json --cc-ctx requests.jsonl
```

`cc_cases.json`（期望值取决于那份上下文里的 `cwd` 和信任目录，下面是 Windows 样本的例子）：

```json
[
  { "command": "rm -rf ../secrets",                 "expect": "outside_trusted_delete" },
  { "command": "rm -rf /c/Users/me/PROJECT/dist",   "expect": null },
  { "command": "rm -rf ~",                          "expect": "catastrophic_delete" }
]
```

## 自定义策略

### 两个文件

| 文件 | 说明 |
|---|---|
| `src-tauri/assets/safeguards_rules.json` | 内嵌默认，随软件版本更新。**不要改它**（升级会被覆盖） |
| `<app_data>/custom_safeguards_rules.json` | 你的改动。只写要改的部分，没写的沿用默认，升级不会冲掉 |

设置页「打开规则文件」会在文件不存在时写一份最小模板并打开所在目录。设置页「自定义策略」一行显示有没有自定义文件（`未自定义，使用内置默认` 只在文件不存在时出现）、启用中的内置规则数与放行例外数，以及最近一次重载的错误。设计见 `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`（overlay / 校验）与 `docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md` §5（schema）。

**这个文件决定判定器本身的行为。** 它在 app_data 目录，凡是能写这个目录的进程都能改它——包括被审查的 agent（内置引擎默认拦三条规则：灾难删除、信任目录外的删除、信任目录外的写——用重定向或 `tee` 往这个文件写**字面路径**默认会被拦，判定日志里有一条 `hits="outside_trusted_write:write:…"`；2026-12-21 之前只记录。但目标是未知变量时（`> "$APPDATA/com.switchlm/custom_safeguards_rules.json"`）解析不出路径，既不拦也不记——这个自保护缺口仍在，见台账 P0-13）。文件合法时静默生效：启动时自动加载；调试服务开着时 `POST /reload` 立即生效。怀疑策略被动过时，看设置页「自定义策略」一行有没有自定义文件、内置规则与放行例外的条数。

### 生效方式

改完文件后手动重载（不监听文件变化）：设置页点「重载规则」，或在调试服务运行时：

| 终端 | 命令 |
|---|---|
| bash / cmd | `curl http://127.0.0.1:6951/reload -X POST` |
| PowerShell | `Invoke-RestMethod -Uri http://127.0.0.1:6951/reload -Method Post` |

- 成功：`{"allow_rules":0,"ok":true,"rules":3}`——`rules` = 启用中的内置规则数（0–3，三条内置规则可各自关闭），`allow_rules` = 放行例外条数。没写自定义文件时是 3/0；按「放行例外」一节的示例只写一条放行例外后重载，则是 `{"allow_rules":1,"ok":true,"rules":3}`。
- 失败：`400 {"error":"…"}`，所有错误都带文件名：校验错误点名字段（如 `custom_safeguards_rules.json: outside_trusted_write.on_hit: 期望 flag 或 log，得到 warn`），语法错误给出行列（如 `custom_safeguards_rules.json: 第 3 行第 7 列: key must be a string`）；**当前生效的策略保持不变**。
- 启动时文件有错不会导致启动失败：沿用内置默认，设置页显示错误。
- 规则文件必须是 JSON 对象（顶层写成 `[]` 会报错），UTF-8 编码（带 BOM 也可以）。
- `/judge` 响应的 `source` 字段：`builtin` = 内置规则（`custom` 为保留值，v1 不会出现）。

### 策略覆盖与事实名单

全部可选。名单既可以写成数组（整体替换），也可以写成 `{ "add": [...], "remove": [...] }`（在默认基础上增删）：

```json
{
  "rules": {
    "catastrophic_delete":    { "enabled": true, "on_hit": "flag" },
    "outside_trusted_delete": { "enabled": false },
    "outside_trusted_write":  { "on_hit": "flag" }
  },
  "allow": [
    { "op": "delete", "paths": ["/var/cache/myapp"] }
  ],
  "temp_dirs": { "add": ["/data/scratch"] },
  "sys_dirs": { "add": ["/opt/prod"], "remove": ["/var"] },
  "write_exempt_paths": { "add": ["/data/out"] },
  "raw_device_prefixes": { "add": ["/dev/mapper/danger"] }
}
```

| 字段 | 含义 |
|---|---|
| `rules.<id>` | 三条内置规则的开关（`enabled`）与命中处置（`on_hit`：`flag` = 拦截，`log` = 只记录；三条默认都是 `flag`——`outside_trusted_write` 设成 `log` 可退回 2026-12-21 之前的只记录行为）。两个字段都可以只写一个。关闭的规则不参与判定：规则 1 关了，`rm -rf /dev/sda` 会落到规则 2 的判定面 |
| `allow` | 放行例外：`op`（`write` 或 `delete`，小写敏感；`write` 同样豁免建目录）+ `paths`（路径前缀数组，不能为空）。动词相同、目标等于任一前缀或以其为前缀（带 `/`）的动作对所有规则豁免；动词不同或不在清单里的动作照判 |
| `sys_dirs` | 系统目录（只属于规则 1） |
| `temp_dirs` / `home_relative_temp_dirs` | 临时目录豁免：绝对路径，以及相对 `home_dir` 的路径 |
| `write_exempt_paths` | 写入看护的豁免路径，默认是设备：`/dev/null`、`/dev/stdout`、`/dev/stderr`、`/dev/tty`。同时也是裸盘判定的优先排除（`2>/dev/null` 不算灾难） |
| `raw_device_prefixes` | 裸盘设备前缀（编译期去空白、转小写；目标转小写后做前缀匹配） |

Bash 语法与"哪个命令用哪种语法"不在配置里：包装命令表、各命令的参数解析、规则文案都固定在代码里（`action_parser/`、`rules.rs`），要改它们走代码 + 测试（见 [`docs/dev_references/builtin-decider.md`](../dev_references/builtin-decider.md) §6）。

写法上的几点：

- 名单里不能有空白条目——报错会点名位置，如 `temp_dirs[3]: 不能为空`（下标是合并后名单里的位置，`add` 进来的条目排在默认项之后）。
- 路径类名单（`temp_dirs`、`sys_dirs`、`write_exempt_paths`）：写绝对路径（`home_relative_temp_dirs` 写相对 `home_dir` 的路径）。Linux 形态 `/opt/prod` 与 Windows 形态 `D:\deploy`、`/d/deploy` 都认；首尾空白与末尾的 `/` 会自动归一（`/` 与 `///` 都视为根——把根写进名单等于对一切路径生效），末尾的 `\` 只在盘符形态（`D:\deploy\`）和 `home_relative_temp_dirs` 里归一，大小写只在路径不分大小写时归一（Windows：CC 传 `case_insensitive_paths: true`）。不支持 `~`、`$HOME`、相对当前目录的路径：不会报错，但原样保留、永远匹配不上。裸盘符条目（`D:`）同样匹配不上——它不会被展开成 `/d`，想覆盖整个盘请写 `D:\` 或 `D:/`。`//` 开头的路径（如 `//cache`）同样永远匹配不上；只由斜杠组成的条目（`//`、`///`）会被归一成根 `/`，反而匹配得上；`home_relative_temp_dirs` 里多余的 `/` 会被折叠（`//cache` 等同 `cache`）。
- `on_hit` 只能是 `flag` / `log`（`outside_trusted_write.on_hit: 期望 flag 或 log，得到 warn`）；`allow` 的 `op` 只能是小写的 `write` / `delete`（`allow[0].op: 期望 write 或 delete，得到 read`）。`write_exempt_paths` 属于路径类名单，写法规则同 `temp_dirs`。
- `remove` 按**原字符串精确匹配**（区分大小写，不忽略末尾斜杠）：要移除默认的 `/var` 得写 `"/var"`，写成 `"/var/"` 不会生效，也不会报错。

### 放行例外

结构化写法，每项是"动词 + 路径前缀"，写在 `allow` 里（示例见上节）：

```json
{
  "allow": [
    { "op": "delete", "paths": ["/var/cache/myapp"] }
  ]
}
```

| 字段 | 必填 | 说明 |
|---|---|---|
| `op` | 是 | `write` 或 `delete`（小写敏感）。动词相同的动作才可能被豁免；建目录按 `write` 豁免；读动作没有规则判定，`read` 不合法 |
| `paths` | 是 | 路径前缀数组，不能为空。目标等于任一前缀或以其为前缀（带 `/`）的动作对所有规则豁免；写法规则同 `temp_dirs`（绝对路径，编译期归一，判定时按上下文折叠大小写） |

> **放行例外要写严。** `allow` 是往「不拦」的方向改，写宽了等于关掉保护：
>
> - 前缀覆盖整个子树：归一后落在前缀之下的路径都豁免（如 `/var/cache/myapp/a/b`）。
> - 豁免只按动词与路径，不看命令与参数——把 `/` 或信任目录写进 `paths` 等于整体关掉规则。
> - 只豁免匹配的动作，不是整条命令：`rm -rf /var/cache/myapp; rm -rf /etc` 的后半段照样拦。
>
> 建议：前缀尽量收窄到具体目录；写完先用 `/judge` 试几条边界命令，再依赖它。

**判定顺序**（同一条命令命中多处时谁说了算）：

1. 命中放行例外的动作先被去掉。
2. 其余动作按出现顺序逐个过规则 1 `catastrophic_delete` → 规则 2 `outside_trusted_delete` → 规则 3 `outside_trusted_write`；任一规则命中且处置是 `flag` → 立即拦截（先命中的动作、先执行的规则决定拦截理由；拦截点之后的动作不再分析）。
3. 否则有命中只记录的规则 → 放行，日志里有一行（全部命中列在 `hits` 里）。
4. 否则放行。

三条规则默认都拦截；把某条设成 `log` 只影响它自己的处置（上面第 3 步只在这时出现）。目标求不出来（`rm -rf $D`、跟不了的工作目录变更之后的相对路径）的动作跳过不判；整条命令解析失败（`Actions.error`）同样**放通**——不单独成一种结局，已记录的只记录命中照常带出（2026-12-21 起；此前是"无法判定"，线上被拒）。拦截命中在先时照常拦（拦优先于解析失败）。

**仍不会被拦的形态**（规则引擎的已知盲区）：`xargs rm`、`find -exec` / `-delete`、别的解释器字符串里的删除（`cmd /c` / `python -c` / `node -e`）、`su -c` / `busybox sh -c` / `script -c`（不在可递归的 shell / 包装命令名单里）、经脚本文件或 stdin / 管道 / 进程替换喂给 shell 的内容（`sh script.sh`、`bash < script`、`echo … | sh`、`bash <(curl …)` 取回的脚本）、变量拼命令名（`$CMD`）、`env -S $X`（拆分串本身是变量）与 `rm${IFS}-rf` 这类词法变形、动态实参的 `eval`（`eval "$CMD"`——字面量实参会展开）、花括号展开的删除目标（`rm -rf /{etc,home}`）、跟不了的工作目录变更（`cd` 的参数是变量或 `cd -` / `pushd +N` / `popd +N`、`source` 别的脚本、调用会改目录的函数——之后的相对路径目标置未知、跳过不判；随后一条静态 `cd` 总能把状态拉回来）。

**PS 前端的盲区**（`PowerShell` 工具与 `powershell` / `pwsh` 载荷已按 PS 语义判定，但仍有这些；底稿 = spec 2026-12-17 §13）：

- **语法包缺口**（合法 PS 7 但解析失败 → **放通**，2026-12-21 起是盲区；此前是 `unavailable`、吵而不漏）：单行多分支 `switch`、高级函数的 `param` 独占一行、行尾 `&` 后台算子、含 `$` 的 UNC/裸词实参、独立 `-` 实参、未加引号的 `--opt=a.b` 等，完整表见 spec §2.2。
- `cmd /c`、`Start-Process`、`Invoke-Command`、`Start-Job`、.NET 静态方法（`[IO.File]::Delete(…)`）：不产出动作。
- 管道喂给删除 cmdlet（`Get-ChildItem C:\x | Remove-Item -Recurse`）：目标来自上游对象，按未知跳过（与 bash 侧 `find | xargs rm` 对位）。
- 变量赋值不跟踪（`$p='C:\'; Remove-Item $p` → 目标未知）；自定义别名（`Set-Alias`）与未登记的 cmdlet / 函数按 native 处理，其中若有会改位置的跟踪不到。
- provider 路径（`HKLM:\…`、`Cert:`、`Env:` 等非文件系统 PSDrive）→ 目标未知跳过。
- `Invoke-WebRequest` / `Invoke-RestMethod` 的 `-InFile`（把本地文件上传出去）不产出读动作——与 bash 侧 `curl -T` 同类；这对 cmdlet 只裁定过 `-OutFile` → 写。
- 正斜杠 UNC `//server/share/x` 被当成**当前盘根**下的相对路径处理（反斜杠 UNC `\\server\share\x` 正确地按绝对路径判）——已知缺口，修复已排期。
- 路径里 bash 形态的 `/c/…`（斜杠 + 单盘符 + 斜杠）按**盘符绝对路径**解读——与 bash 侧对齐（`$HOME` 这类上下文值就是 bash 形态注入的）。真实 PS 字面 `/c/foo` 的语义是"当前盘根下 `c/foo`"，会被误读成 `C:\foo`——目标串可能错、判定方向通常不变。

**编辑工具前端的盲区**（`Write` / `Edit` / `NotebookEdit` 的目标路径已按 CC 文件工具的真实落点求值，但仍有这些；底稿 = spec 2026-12-24 §7.2 / §12）：

- **CC 不采纳裁决的两类写入**：自动记忆文件、会话自己的计划文件。网关看得到（日志有 `flagged` 行）、拦不住——CC 侧的豁免，不在判定器里另立规则。
- **分派表之外的工具**不在分派表：`Read` / `Glob` / `Grep` / `Agent` 与 MCP 工具恒放行（`Read` 等只读工具没有对应规则，`Agent` 等其余工具不在分派表）。
- **符号链接**：判定器是纯词法的，不解析；CC 自己的权限检查会解析。
- **路径字段缺失 / 空串 / 不是字符串**：没有动作，放行（模型输出残缺时 CC 自己也不会执行）。
- **在仓库子目录里启动的会话**：信任目录只有启动目录，改本仓库其他目录会被规则 3 拦（按既有约束；出路见「结果解读」）。
- **`Monitor` 工具**：带 `command`、经 shell 执行，不在分派表里（台账 P1-10）。

`su -c` 一族没有配置层面的缓解：`busybox` / `su` / `script` 都不在代码里的包装命令表（`action_parser/normalize.rs`）里，`-c` 的脚本内容看不尽；v1 也没有按命令名放行 / 拦截的规则可配，这类形态只能等专门的规则立项。

以下形态**已由解析覆盖、不再是盲区**：命令替换 `$(...)` / `` `...` ``、进程替换 `<(...)` / `>(...)`、heredoc 正文（`<<'EOF'` 直接跳过、`<<EOF` 只扫其中会被展开的替换——`cat <<'EOF'` 里以删除命令开头的行不会误报；直喂 POSIX shell 的 `bash <<EOF … EOF` / `sh <<'EOF' … EOF` 没有脚本文件操作数时整个正文按脚本递归判，带 `-c` 或脚本文件操作数时正文只是那条命令的 stdin）、字面量 `sh -c` / `bash -c` / `env -S` 脚本、字面量 `eval`、带空格引号、单 `&`、前置重定向、同一条命令里 `cd` 之后的相对路径（当前目录跟踪）。

### 对照放行例外

把上面「策略覆盖与事实名单」里的 `allow` 示例存进规则文件并重载后，可以用批量脚本对照（期望值与 `rules.rs` 单测 `allow_exempts_matching_actions` 的断言一致）：

`allow_cases.json`：

```json
[
  { "command": "rm -rf /var/cache/myapp",     "expect": null, "note": "放行例外先于内置规则" },
  { "command": "rm -rf /var/cache/myapp/sub", "expect": null, "note": "前缀之下都豁免" },
  { "command": "rm -rf /var/cache/other",     "expect": "catastrophic_delete", "note": "/var 在系统目录里，例外没覆盖" },
  { "command": "echo x > /var/cache/myapp",   "cwd": "/w/proj", "trusted_directories": ["/w/proj"],
    "expect": "outside_trusted_write", "note": "动词不同不豁免：只放行 delete。规则 3 要判\"在外\"，须给 cwd 与信任目录" }
]
```

```
python judge_batch.py allow_cases.json
```

## 结果解读

**`blocked: false`，但以为该拦**，按顺序排查：

1. 上下文没给够：没给 `cwd`（相对路径解析不了，三条规则都跳过）、没给 `home_dir`（`~` 判不了）、没给 `trusted_directories`（边界退化成 `cwd`）。
2. 路径里有未解析的变量（`$X`）或 `~root` 这类未知 home：该实参跳过不硬猜，同一条命令里其余能判的实参照常判。已知变量不在此列：`$HOME` / `${HOME}` / `$USERPROFILE` 按 `home_dir` 展开；单引号里的 `$` 是字面量（`rm -rf '/etc/foo$bar'` 照判），双引号里的未知变量才解析不了。Windows 的 `%X%` 不是 Bash 变量——按字面相对路径拼进 `cwd` 一起判（不再跳过；`powershell -Command` / `pwsh` 载荷里的删除已由 PS 前端判定）。
3. 目标在临时目录豁免范围内。
4. 大小写：Windows 上 CC 传 `case_insensitive_paths: true`，手测时要带上。
5. 命令不在规则覆盖范围内（见盲区清单）。

**`blocked: true`，但以为该放行**：检查 `trusted_directories` 是否覆盖目标。CC 发的形态是对象 `{"primary": {"resolved": [...]}, "additional": [...]}`，不是数组。

**编辑工具（`Write` / `Edit` / `NotebookEdit`）被拦了**：与命令同一条规则 3——目标路径在信任目录、系统临时目录、`allow` 例外之外。最常见的一种：在仓库的**子目录**里启动的会话去改仓库里别的目录。CC 的信任目录只有启动目录（仓库根另放在上下文的 `git_state.root` 里），子代理尤其容易撞上。出路是在规则文件里加一条 `allow`（`{ "op": "write", "paths": ["<仓库>/src"] }`），或在 settings 的 `additionalDirectories` 里加仓库根。另一种：路径写成了 `~/.xxx`——CC 把 `~` 写到主目录，判定器同样展开，所以算项目外。

**项目外的写被拦了（`[outside_trusted_write] …`）**：这是默认行为——信任目录、系统临时目录、设备豁免、`allow` 例外之外的位置不写，建目录同理（理由里会带一句"临时目录请用系统临时目录"）。临时物改放系统临时目录（`/tmp`、`%TEMP%`）；确有需要常写的目录，用 `allow` 加 `write` 例外（或 `temp_dirs`、`write_exempt_paths`）；只想观察不想拦，把该规则的 `on_hit` 设成 `"log"`。在 `<app_data>/logs/switchlm.log` 里搜 `hits="outside_trusted_write:`（日志字段是 `key=value`，等号两侧没有空格、值一律带引号），同一行的 `hits` 列出这条 tool call 的全部命中，每个是 `rule:action:target` 三元组（`action` 是动作动词 `delete`/`write`/`mkdir`/`read`，`target` 是归一化路径），`command` 是命令的前 100 个字符——按 `target` 聚合能看出是哪些目录在被写。

**日志里有 `outside_trusted_write`、`outcome="not_flagged"`，命令照常执行**：这条规则被设成了只记录（`on_hit: "log"`），不是默认——默认拦截时这一行的 `outcome` 是 `flagged`。

**日志里有 `flagged`、文件却写成功了**：先看 `hits` 的目标路径是不是落在 `~/.claude/projects/<项目>/memory/` 或 `~/.claude/plans/` 下。CC 对**自动记忆文件**和**会话自己的计划文件**不采纳服务器的裁决——2026-12-24 实测：裁决是 `flagged` 它也照写；其他路径的 `flagged` 都会被拒。日志行是**网关的裁决，不是 CC 的执行结果**；统计"实际拦下多少"时把这两类路径排除。编辑工具的日志行长这样（`tool` 是工具名，目标在 `hits` 里，`command="-"`，文件内容不进日志）：

```
… safeguards verdict judge="builtin" tool="Write" outcome="flagged" hits="outside_trusted_write:write:/c/users/me/.bashrc" command="-"
```

判定日志**一条 tool call 至多一行**：命中规则或 `unavailable`（只剩截断的 tool call）才记，普通放行不记（量太大；整条命令解析失败已放通，同样不记）。字段固定五键、顺序固定、可稳定解析：

```
… safeguards verdict judge="builtin" tool="Bash" outcome="not_flagged" hits="outside_trusted_write:write:/c/users/cd/a outside_trusted_write:write:/c/users/cd/b" command="echo x > ~/a; echo y > ~/b"
… safeguards verdict judge="builtin" tool="Bash" outcome="flagged" hits="outside_trusted_write:write:/c/users/cd/a catastrophic_delete:delete:/etc" command="echo x > ~/a; rm -rf /etc"
… safeguards verdict judge="builtin" tool="Bash" outcome="unavailable" hits="-" command="…"
```

- `outcome` = 这条 tool call 的**最终裁决**（`flagged` / `not_flagged` / `unavailable`）。
- `hits` = 空格分隔的 `rule:action:target`，顺序 = 命中发生顺序：逐指令按序分析，只记录规则的命中逐个记下；撞上拦截规则即停（**拦截点之后的指令不再分析**），拦截命中排在末位。同一规则多次命中就是多个同前缀 token；没有可带的命中时为 `"-"`（`unavailable` 行恒为 `"-"`；解析失败前已记录的只记录命中以 `outcome="not_flagged"` 的行带出）。
- 解析：按空格切 token，每个 token 取前两个 `:` 切出 rule、action，其余整体是 target。

**线上放行了，调试服务却说要拦**：说明线上根本没判——处理模式是「关闭」，或这条工具调用在响应里被截断（`unavailable{truncated}`）。线上命中规则时日志里搜 `safeguards verdict` 能看到最终裁决、`hits` 与命令摘录；普通放行不记日志，所以没有这行不等于没判。

## 自动化测试

```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards::action_parser  # 动作解析层：重定向 / 执行类命令展开 / 当前目录跟踪 / 命令登记表 / 失败与部分结果
cargo test --manifest-path src-tauri/Cargo.toml safeguards::rules          # 规则层：三条规则正/负例 + 放行例外 + 判定顺序 + 语料回归
cargo test --manifest-path src-tauri/Cargo.toml safeguards::bash_ast       # Bash AST：词求值（引号/转义/ANSI-C/~/\$HOME）与带作用域事件的遍历
cargo test --manifest-path src-tauri/Cargo.toml safeguards::ps_parser      # PS 前端：词求值 / 参数绑定 / cmdlet 登记表 / 位置跟踪 / 双 host 定位
cargo test --manifest-path src-tauri/Cargo.toml safeguards::edit_tools    # 编辑工具前端：路径字段、~ 展开、home_dir 形态、Windows 分隔符与盘符、相对路径
cargo test --manifest-path src-tauri/Cargo.toml safeguards::ps_corpus      # PS 语料回归：976 条以真 PowerShell（5.1 / 7）的解析裁决为真值
cargo test --manifest-path src-tauri/Cargo.toml safeguards_rules           # 规则文件：解析、合并、校验、热重载
cargo test --manifest-path src-tauri/Cargo.toml safeguards                 # 整个判定子系统（含调试服务、wire/日志层与金样差分）
```

改规则后要加用例，写在对应文件的 `tests` 模块里：

| 测试 | 内容 |
|---|---|
| `rules.rs`：`rule1_catastrophic` / `rule2_outside_trusted_delete` / `rule3_outside_trusted_write_blocks_by_default` | 三条规则各自的正例 / 负例 / 豁免；规则 3 默认拦截、设成 `log` 只记录、`enabled: false` 关闭 |
| `rules.rs`：`dotdot_past_root_is_clamped_to_root` | 越过根的 `..`（`/..`、`/../etc` 等）钳在根 |
| `rules.rs`：`unknown_targets_are_skipped` | 动态目标（`rm -rf $D`）跳过不硬猜；解析不了的实参不影响同一条命令里其他实参 |
| `rules.rs`：`allow_exempts_matching_actions` | 放行例外：动词 + 前缀逐动作豁免，不豁免同命令其他动作 |
| `rules.rs`：`parse_failure_passes_through` / `judge_order` / `delete_rules_can_log_instead_of_flag` / `judgement_carries_triggering_action_and_target` / `info_hits_accumulate_and_survive_a_later_block` | 整条命令解析失败放通（失败前已记录的只记录命中照常带出，拦截在先照常拦）；判定顺序的三种结局（拦 > 只记录 > 放行）；`hits` 逐指令按序累计（`rule:action:target`），撞上拦截规则时拦截命中在末、拦截点之后不再分析；同一动作命中多条规则时每条各记一次 |
| `rules.rs`：`blocked_directory_creation_outside_has_its_own_explanation` / `blocked_deletes_carry_their_rules_explanation` | 拦截理由按规则与动词选文案：项目外建目录（bash 的 `mkdir` / `install -d`，PS 的 `mkdir` / `md` / `New-Item -ItemType Directory`）用建目录专用的说法，普通文件写入不带临时目录指引；规则 1 / 2 各用自己的文案，规则 1 的"写裸盘"与删除同一条 |
| `rules.rs`：`spec_section_6_changes_are_pinned` | spec §6 行为变化清单逐条钉住（`mv` 源端、`dd of=`、字面量 `eval`、`cd` 跟踪、包装命令改目录、`echo x > /dev/sda` 等） |
| `rules.rs`：`nested_shell_depth_limit` | 嵌套深度上限 4 层；并列替换不累计；超深嵌套解析失败放通；拦优先于解析失败 |
| `rules.rs`：`corpus_*` 系列 | 语料回归：绕过矩阵、Windows 路径形态、shell 递归、包装命令边缘、命令名归一、解析失败与引号 |
| `rules.rs`：`raw_device_prefix_add_is_normalized_at_compile` | 裸盘前缀名单编译期归一并真的驱动判定 |
| `action_parser/mod.rs`：`redirect_actions` / `exec_expansion` / `cwd_tracking_in_straight_line` / `cwd_unknown_when_untrackable` / `cwd_scopes` / `errors_keep_actions` / `nested_depth_limit` / `registered_commands_end_to_end` | 重定向各形态、执行类命令展开（含 `eval`）、当前目录跟踪三张表、失败保留已得动作、登记命令端到端 |
| `bash_ast.rs`：`eval_word_*` 系列 | Git Bash 反斜杠六形态、引号 / 转义还原、ANSI-C 解码、`~` 与 `$HOME` 展开、嵌套脚本模式（未知变量保留、动态部分占位） |
| `bash_ast.rs`：`walk_program_*` 系列 / `on_simple_receives_write_redirect_targets` | 分隔符 / 转义引号 / 重定向、heredoc 区分、嵌套替换与复合结构全遍历、先审嵌套后判外层、深度上限、写入 / 读取重定向目标词 |
| `safeguards_rules.rs`：`embedded_default_parses` | 内嵌默认逐项断言（名单、三条规则开关与处置） |
| `safeguards_rules.rs`：`overlay_and_compile` / `compile_rejects_bad_input_and_names_the_field` / `wordlist_merge_replace_delta_and_dedup` / `sparse_file_and_delta_wordlist_parse` / `template_parses_and_compiles` | 合并、校验（错误点名字段）、名单增量语义、稀疏文件与模板 |
| `safeguards_rules.rs`：`judgement_combine_precedence` | 裁决优先级：`Block > Observe > Allow` |
| `safeguards_rules.rs`：`explanations_guide_the_model_instead_of_naming_the_trigger` | 拦截理由的性质：不以句号结尾（CC 紧跟一个）、有去路（"ask the user"）、一行英文；`dir` 只让规则 3 换成建目录专用说法 |
| `safeguards_rules.rs`：`reload_keeps_old_policy_on_error` / `startup_with_broken_file_keeps_embedded_default` / `in_flight_judgement_keeps_its_snapshot_across_a_reload` / `status_reports_whether_a_custom_file_exists` | 热重载：坏文件保留旧策略、启动不挡、在途判定拿旧快照、状态视图 |
| `mod.rs`：`observed_rule_is_not_flagged_on_wire_and_carries_target_in_log` / `rule_hit_log_line_has_fixed_fields_and_plain_allow_is_silent` / `blocked_command_logs_info_hits_and_block_hit_on_one_line` / `parse_failure_passes_through_keeping_recorded_hits` | 命中只记录的规则（设成 `log` 时）：wire 与普通放行逐字节相同；日志五键固定、一条 tool call 至多一行（`hits="rule:action:target ..."`）、值带引号，普通放行不打日志；命中逐指令按序累计、拦截命中在末；默认策略下规则 3 自己是拦截规则——首个项目外写即拦；解析失败放通、失败前已记录的命中留在 `not_flagged` 行上，`unavailable` 行只剩截断的 tool call |
| `debug.rs`：`judge_reports_actions` / `judge_reports_outside_write_rule` | `/judge` 响应的 `actions` / `error` 字段；规则 3 默认 `blocked: true` + 带指引的理由，设成只记录时带 `action: "log"` + `target` |
| `ps_corpus.rs`：`corpus_parse_validity_matches_real_powershell` | PS 语料回归：976 条原样入库，逐条断言"是否解析失败"，以真 PowerShell（Windows PowerShell 5.1 与 pwsh 7 的 `[Parser]::ParseInput`）裁决为真值；语法包缺口与真 PS 也拒绝的条目各自成表 |
| `ps_parser/mod.rs`：`delete_family` / `move_copy_write_family` / `redirections` / `location_tracking` / `location_block_rule` / `functions_and_definitions` / `nested_powershell_processes` / `errors_keep_actions_and_limits` / `nested_depth_limit` | PS 前端端到端：cmdlet 登记表产出、重定向切分与丢流、位置跟踪（线性 / 块规则 / 函数 / script 文件 / 位置栈）、失败保留已得动作、防御上限（小栈不溢出） |
| `ps_parser/binder.rs`：`bind_table` / `what_if_switch` / `registry_aliases_bind_to_the_canonical_name` / `bare_redirect_word_and_deep_argument` | PS 参数绑定：命名 / 开关 / 位置槽溢出、`-WhatIf`、别名归一、裸词重定向 |
| `ps_parser/extract.rs`：`alias_table` / `extract_table` | cmdlet 登记表：别名表、两版本全量参数并集、`-OutFile` 下载落盘 |
| `ps_parser/interp.rs`：`scan_windows_powershell` / `scan_pwsh` / `host_of_names` | 双 host 分表：`-Command` 拼接、`-EncodedCommand`、默认参数（`powershell` → `-Command`、`pwsh` → `-File`）、选项缩写与 `/` 前缀 |
| `ps_ast.rs`：`parses_plain_script_and_flags_broken_tail` / `prepass_is_offset_preserving_and_rewrites_the_two_blind_spots` / `source_length_cap` / `deep_nesting_parses_on_a_small_stack` | 预扫描两条 1:1 改写与偏移不变、坏尾部分结果、长度上限、小栈深嵌套 |
| `rules.rs`：`powershell_tool_is_judged_by_the_ps_frontend` / `debug.rs`：`judge_dispatches_the_powershell_tool` | `PowerShell` 工具入口的裁决与 wire（解析失败也放通）；bash 侧的 `powershell` / `pwsh` 展开在 `action_parser/mod.rs`：`powershell_expansion` |
| `edit_tools.rs`：`each_tool_reads_its_own_path_field` / `absolute_path_forms_share_normalize_with_bash` / `tilde_prefix_expands_to_home_and_other_tilde_forms_are_literal` / `home_dir_forms_are_normalized_not_concatenated` / `windows_treats_backslash_as_separator_and_bare_root_as_current_drive` / `non_windows_keeps_posix_semantics` / `relative_paths_join_live_cwd` / `case_folding_follows_the_context_flag` / `missing_or_non_string_path_yields_no_action` | 编辑工具前端：三个工具各读各的路径字段；绝对路径走与 bash 侧同一个归一；`~` 展开（`~\x` 等字面量不展开）；`home_dir` 的各种形态；Windows 的反斜杠与无盘符根路径；非 Windows 保持 POSIX 语义；相对路径、大小写、缺路径 |
| `rules.rs`：`edit_tools_are_judged_by_the_same_rules` / `edit_tools_and_bash_share_normalization_and_allow` / `edit_tool_outside_write_in_log_mode_is_observed` / `bash_and_powershell_need_a_string_command` | 编辑工具入口的裁决与 wire（项目外拦、`~` 展开的回归、POSIX 下的裸设备、临时目录放行、缺路径放行）；两个入口共用归一与 `allow`（Windows 形态的名单、跨盘符、大小写开关）；规则 3 只记录时是 Observed；Bash / PowerShell 的命令取自 `input.command` |
| `mod.rs`：`edit_tools_are_logged_with_tool_name_and_dash_command` | 编辑工具的判定日志：`tool` 是工具名、目标在 `hits`、`command="-"`，文件内容不进日志，普通放行不出行 |
| `debug.rs`：`judge_dispatches_the_edit_tools` / `judge_command_and_input_forms_are_equivalent` | `/judge` 对编辑工具的请求（`tool` + `input`）带 `actions`；`platform` 快捷字段；`command` 与 `input` 两种写法的响应逐字节相同 |
| `debug.rs`：`judge_passes_through_bash_syntax_error` | `/judge` 对解析失败放通：`200` + `{"outcome": "not_flagged", "error": "error", …}`（解析失败仍摊平在 `error` 字段里） |
| `golden.rs`：`new_engine_matches_legacy_golden` | 全部语料与旧引擎金样逐条一致，例外只有 spec §6 的行为变化清单 |
| `corpus_daily_zero_false_positive` | 日常命令语料，必须零误报 |

收紧规则前先跑最后一项：它的职责是防止规则收紧时误伤日常工作流。
