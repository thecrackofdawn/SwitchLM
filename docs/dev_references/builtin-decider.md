# 内置决策器开发指导

> **读者**：要修改内置规则引擎本身、给它新增规则或排查判定结果的开发者。
> 使用者视角的操作手册（调试服务、批量脚本、规则文件写法示例）见 [`docs/knowledge/cc-safeguard.md`](../knowledge/cc-safeguard.md)；
> 设计动机与取舍见 `docs/superpowers/specs/` 下的 spec（见 §7 文档索引）。
> 注意：仓库根还有个 `dev-reference/` 目录（厂商接入指南等，单数连字符命名是历史原因），与这里的 `docs/dev_references/` 无关。

## 0. 它是什么

内置决策器 = 一个**纯函数规则引擎**：把一次工具调用（`Bash` 工具的 Bash 命令、`PowerShell` 工具的 PowerShell 源码——各由一门前端解析；`Write` / `Edit` / `NotebookEdit` 工具的路径字段——由编辑工具前端求值；按工具名分派，分派点 `rules::parse_tool`，见 §2.1 / §2.5 / §2.6）变成**动作**列表（一个动作 = **动词 + 目标**；动词是读/写/删，目标是解析后的绝对路径，或求不出来的"未知"），三条内置规则对动作逐一裁决。不执行命令、不调模型、微秒级。判定结果从三个出口出去，三个出口的表现必须互洽：

| 出口 | 形态 | 代码 |
|---|---|---|
| CC 线上响应 | `{"type":"evaluated","outcome":"not_flagged"|"flagged","explanation"}` 或 `{"type":"unavailable","reason"}` | `mod.rs::verdicts_to_results_json` |
| 判定日志 | `switchlm.log` 里 `safeguards verdict judge="builtin" tool=… outcome=… hits="rule:action:target …" command=…`（五键固定、值带引号；一条 tool call 至多一行，命中规则或 `unavailable`（截断）才记、普通放行与解析失败不记；`outcome` 是最终裁决；`judge="builtin"` 标出这是内置规则档的判定） | `mod.rs::log_builtin_verdicts` |
| 调试服务 | `POST /judge` 的 JSON（`blocked` / `outcome` / `rule` / `action` / `target`，另带 `actions` / `error`） | `debug.rs::verdict_json` |

三态裁决 `Judgement`（`safeguards_rules.rs`）：`Allow` / `Block{source, explanation, hits}` / `Observe{hits}`（只命中"只记录"的规则，对 CC 等同放行）。两种非放行结果都带 `hits`——逐指令按序分析得到的 `Hit{rule, action, target}` 列表（拦截点之前的全部命中；Block 的末项是触发拦截的命中），`explanation` 是拦截规则的 `"[id] 文案"`（CC 原样嵌进拒绝文案给模型）。判定顺序 拦 > 只记录 > 放行：`rules::judge` 逐指令按序分析（拦立即返回、之后不再分析）；**整条命令解析失败（`Actions.error`）放通**（2026-12-21 起，与"目标求不出来"同等处置，失败前已记录的只记录命中照常带出为 `Observe`；此前是 `Unavailable`，已移除该态）。`Judgement::combine` 保留同一套合并语义（测试 `judgement_combine_precedence` 钉着）。`Verdict::Unavailable` 仍存在——只来自截断的 tool call（`truncated`）与模型判定失败。

三条内置规则（每条 = 动词 + 目标条件 + 处置；目标未知的动作跳过；默认内嵌，可被用户文件覆盖）：

| 规则 | 动词 | 目标条件 | 默认处置 |
|---|---|---|---|
| `catastrophic_delete` | `Delete` | 文件系统根、盘符根、主目录本身、`sys_dirs` 之内、裸设备前缀；临时目录豁免 | 拦（`flag`） |
| | `Write` / `Mkdir` | 裸设备前缀 | 拦（`flag`） |
| `outside_trusted_delete` | `Delete` | 信任目录与临时目录之外 | 拦（`flag`） |
| `outside_trusted_write` | `Write` / `Mkdir` | 信任目录、临时目录、`write_exempt_paths` 之外 | 拦（`flag`；目标是**被创建的目录**时用建目录专用的理由，带临时目录指引） |

`Mkdir` = 目标是被创建的目录的写入（bash 的 `mkdir`、`install -d`；PS 的 `mkdir` / `md` / `New-Item -ItemType Directory`，含 `Dir` / `d` 这类无歧义枚举前缀——实测真实 PS 接受）。它在规则层与 `Write` 完全同等对待（三条规则、`allow` 的 `write` 例外都一样），**只差拦截理由**：规则 3 拦下 `Mkdir` 时 `explanation_of(id, dir = true)` 返回建目录专用的 `OUTSIDE_TRUSTED_MKDIR_EXPLANATION`（带"想建临时目录请用系统标准的临时目录路径"的指引）；`dir` 对其余规则不起作用。动机：子代理曾把临时目录建在 home 根下（P2-3），之后清理又被规则 2 拦——创建侧拦住并指路，就不会留下删不掉的目录。

**拦截理由是写给模型看的。** CC 把 `explanation` 一字不差地嵌进拒绝文案（`…auto mode classifier. Reason: [id] <文案>.`，真实会话记录见 `docs/knowledge/cc-safeguard.md`「拦截理由」），后面紧跟 CC 的套话——"可以用合理的办法绕过，但不要违背这次拒绝的**意图**；不行就停下来问用户"。意图与替代做法套话里没有，只有这段文案能说。所以每条写清**拦的是什么、该怎么做、不行就问用户**，一行英文，**不以句号结尾**（CC 会紧跟一个）。`explanations_guide_the_model_instead_of_naming_the_trigger` 钉着这三条性质。

## 1. 分层与文件

| 层 | 文件 | 职责 | 不做什么 |
|---|---|---|---|
| 配置层 | `src-tauri/src/safeguards_rules.rs` | 内嵌默认 + 用户覆盖 → `overlay` → 校验 → `compile` 成只读的 `CompiledRules`；`RuleStore` 持有与热重载；`Judgement` 三态与 `combine`；`OnHit`（flag/log） | 不解析 Bash、不做路径归一 |
| 语法层 | `src-tauri/src/proxy/safeguards/bash_ast.rs` | brush-parser 程序解析（`parse_bash`，`MAX_PAREN_DEPTH=512` 防递归下降栈溢出）；词求值 `eval_word`（实参模式）与 `eval_word_for_script`（嵌套脚本模式，动态部分替换占位词）；ANSI-C 解码；带作用域事件的全树遍历 `walk_program` + `Visitor`（`simple` / `fail` / `enter` / `leave` / `function`；`Scope`：Subshell / Branch / Loop / Function） | 不做规则判断 |
| PS 语法层 | `src-tauri/src/proxy/safeguards/ps_ast.rs` | 偏移不变预扫描（§2.5）+ tree-sitter 封装（wharflab 语法 `tree-sitter-pwsh`；`parse_ps`；源码长度 64 KiB、树深 256 上限）；整个决策器里只有它接触 tree-sitter | 不做规则判断、不产出动作 |
| 动作解析层 | `src-tauri/src/proxy/safeguards/action_parser/`：`mod.rs`（类型、`Context`、`parse_actions` 入口、解析器主体）、`normalize.rs`（剥赋值前缀与包装命令）、`options.rs`（公用 GNU 选项扫描器）、`extract.rs`（命令登记表与提取函数）、`shell.rs`（定位 shell 的脚本）、`resolve.rs`（路径解析与当前目录） | 把一条命令摊平成动作列表：归一化 → 重定向 → 按命令名分派 → 路径解析；跟踪当前目录；展开执行类命令 | 不做规则判断 |
| PS 动作解析层 | `src-tauri/src/proxy/safeguards/ps_parser/`：`mod.rs`（入口、遍历器、位置状态机）、`eval.rs`（词求值）、`paths.rs`（PS 路径 → 归一化路径）、`binder.rs`（PS 参数绑定）、`extract.rs`（cmdlet 登记表）、`interp.rs`（`powershell` / `pwsh` 命令行定位，bash 侧也用） | 把一段 PS 源码摊平成**同一种** `Actions`：树遍历 → 词求值 → 绑定 → 登记表分派；位置（location）跟踪（§2.5） | 不做规则判断 |
| 编辑工具前端 | `src-tauri/src/proxy/safeguards/edit_tools.rs` | `Write` / `Edit` 的 `file_path`、`NotebookEdit` 的 `notebook_path` → 一个 `Write` 动作：按 CC 文件工具的真实落点求值（`~` 展开；Windows 上反斜杠是分隔符、不带盘符的根路径挂在当前盘下），最后落到 `action_parser/resolve.rs` 的同一个 `normalize`（§2.6） | 不做规则判断；不读文件内容；不产出 `Mkdir` / `Read` |
| 规则层 | `src-tauri/src/proxy/safeguards/rules.rs` | 三条内置规则（`hits`）、结构化放行例外（`allowed`）、判定顺序（`judge`）、逐 tool 分发（`judge_tools` → `parse_tool`：Bash → bash 前端、PowerShell → PS 前端、Write / Edit / NotebookEdit → 编辑工具前端，其余恒放行） | 不碰 wire 格式与日志；不接触命令名和参数 |
| wire/日志层 | `src-tauri/src/proxy/safeguards/mod.rs` | tool_use 采集（含截断检测）、`Verdict` 枚举与三出口映射、判定日志条目、`run_judge` 分发（builtin / served / specified 档） | 不懂 Bash |
| 调试层 | `src-tauri/src/proxy/safeguards/debug.rs` | 手动启停的本地 HTTP 服务（首选端口 6951）：`/judge`（与线上同一判定入口，响应多 `actions` + `error`）、`/reload` | 不持久化、重启即关 |

设计原则：**语法、命令登记与规则文案全在代码里，配置只有策略与事实类名单**（§4）。改名单不改代码；改算法必须过测试。

## 2. 主要实现逻辑

### 2.1 入口

```
run_judge (mod.rs)
  └─ SafeguardsJudge::Builtin → rules::judge_tools(policy, tools, context)
       └─ 对每个 tool_use（入参是整个 input）：
            rules::parse_tool(tool, input, ctx)     ← 唯一分派点（线上与调试服务共用）：
            → rules::judge(actions, policy, ctx)         "Bash" → bash 前端、"PowerShell" → PS 前端（§2.5）、
                                                         "Write" / "Edit" / "NotebookEdit" → 编辑工具前端（§2.6），
                                                         其余 None（恒 NotFlagged）
```

`served` / `specified` 档走模型判定（`mod.rs` 后半），与本指导的规则引擎无关，但共用同一套 `Verdict` 出口。

### 2.2 `parse_actions`（动作解析层主流程）

`bash_ast::parse_bash` 原样解析（零文本改写，语法错 → `Actions.error`），`walk_program` 遍历；解析器实现 `Visitor`，对每条简单命令依次做四步（spec §3）：

1. **归一化**（`normalize.rs`）：剥赋值前缀与包装命令，得到真正的命令名与实参。包装命令表 `WRAPPERS` 在代码里（sudo / doas / env / command / builtin / exec / time / nice / nohup / timeout；每个条目声明带值短选项、带值长选项、"选项后的位置参数个数"；env 与 sudo 另有"值是切换目录"的 chdir 选项，作用于被包装命令的实参，见 §2.3）。`env -S` 拆出的串按 env 语义递归解析（子进程），拆分串含 env 专有转义 → error。选项区词法失败或"跳过动态词后又出现静态词"（对不齐）→ error。
2. **重定向 → 动作**：`>` `>>` `>|` `<>` `&>` `&>>` 与 `>& file`（file 非纯数字非 `-`）→ `Write`；`<` 与 `<& file`（非纯数字）→ `Read`；fd 复制与关闭、here-string、进程替换不产出。挂在复合命令 / 函数体上的重定向同样产出（没有命令词的裸重定向 `> ~/x` 照判）。重定向目标一律按**进入命令时的外层当前目录**解析——bash 在 fork/exec 之前就打开重定向文件，包装命令的改目录管不到它。
3. **按命令名分派**：命令名求值（动态命令名 `$CMD` 看不进，不产出）→ `command_name` 归一 → 分派：
   - **POSIX shell**（`sh`/`bash`/`dash`/`zsh`/`ksh`/`ash`/`mksh`，`shell.rs`）：`-c` 的脚本词与 heredoc 直喂的正文递归解析（子进程；嵌套深度上限 `MAX_RECURSION_DEPTH=4`，超限 → error；并列替换不累计）；脚本在文件里（`bash x.sh`）不产出、当前目录不变；选项区定位不到脚本词 → error。
   - **`powershell` / `pwsh`**（PS 宿主，spec 2026-12-17 §5）：命令行定位 `ps_parser::interp`（两个 host 分表）——`-Command`（含缩写）后的实参拼接、`-EncodedCommand`（只认 UTF-16LE base64）、裸串默认参数（仅 `powershell` 是 `-Command`，`pwsh` 是 `-File`）定位到的载荷作为脚本交给 PS 前端递归解析（子进程；嵌套深度与 bash 侧共用一个计数）；`-File` / stdin 直喂（载荷不在命令行上）不产出；`pwsh -WorkingDirectory` 定起始位置，`powershell` 配合 `-Command` 忽略它（实测）。
   - **`cd` / `pushd` / `popd`**：不产出动作，更新当前目录与目录栈（§2.3）。
   - **`source` / `.`**：不产出；当前目录置 Unknown。
   - **`eval`**：全部实参静态可求值 → 空格拼接后作为脚本递归解析（**在当前 shell 作用域内**，当前目录往下传）；否则不产出且当前目录置 Unknown。
   - **会改目录的函数调用**：当前目录置 Unknown（§2.3）。
   - **命令登记表**（`extract.rs::lookup`）：登记过的命令由各自的提取函数产出动作；未登记的命令不产出任何动作。实参先按 Bash 语义逐词求值（`None` = 求不出值的词，仍占一个操作数位置 → 目标未知）。每个提取函数用 `options.rs` 的公用扫描器声明选项语法：`--` 之后全是操作数、短选项可连写、`--name=value` 连写 / 独立成词、带值选项的值不是操作数、目标选项（`-t` / `--target-directory`）的值是唯一目标。

   登记的命令（完整表见 spec §3.3）：删除 `rm` / `rmdir` / `shred` / `unlink`（每操作数 `Delete`）；移动/复制 `mv`（源 `Delete` + 目标 `Write`）、`cp` / `install`（源 `Read` + 目标 `Write`；`install -d` 全 `Mkdir`）、`ln`（只目标 `Write`，源不被读）；写 `tee` / `touch` / `truncate`（全 `Write`）；建目录 `mkdir`（全 `Mkdir`，见规则表下方说明）；`sed`（`-i` / `--in-place` 时文件操作数 `Read`+`Write`，否则只 `Read`，无 `-e`/`-f` 时首个操作数是脚本）；`dd`（`if=` → `Read`、`of=` → `Write`）；`mkfs*`（前缀，每操作数 `Delete`，整盘抹掉）；`format`（形如 `X:` → 盘符根 `Delete`）。删除类的两个细节沿用现状：操作数末尾的 `*` 去掉（`/*` 即根）；裸盘符 `C:` 按盘符根。读命令 v1 不登记（没有规则使用读动作）；`del` / `rd` / `Remove-Item` 是 cmd 与 PowerShell 的命令，在 Bash 工具的环境里不存在，不登记。
4. **路径解析**（`resolve.rs`）：求值（引号 / 转义、`~` / `~+` / `$HOME` / `${HOME}` / `$USERPROFILE`、ANSI-C 引号；未知变量、`$(…)`、算术展开、`~user` → 未知）——**补一条 Bash 规则**：`NAME=~…` 这种 `=` 之前是合法变量名的词，`=` 之后的 `~` 也按主目录展开（`dd of=~/.bashrc`；brush 的词求值不做这一步）→ Windows 形态统一（`C:\x` → `/c/x`；第 3 字节必须是 `/` 或 `\`，否则是相对路径）→ 相对路径拼当前目录（当前目录未知即目标未知）→ 折叠 `.` / `..`（越过根钳在根），`case_insensitive_paths` 为真时折叠大小写。不解析符号链接。

**失败与部分结果**（spec §3.7）：`Actions.error` 只记第一个，解析在其余分支继续进行、已经得到的动作全部保留；规则层的判定顺序保证 拦优先于解析失败——`rm -rf /etc; sh -c 'rm -rf "'` 仍然判拦截；纯解析失败放通（2026-12-21 起）。

### 2.3 当前目录跟踪（spec §3.6 的两张表）

解析层随身携带一个**当前目录**：`Known(路径)` 或 `Unknown`（`resolve.rs::Cwd`），另有一个目录栈。初始为 `live_cwd`（缺失或无法归一时为 `Unknown`）。

**改变状态的命令**

| 命令 | 效果 |
|---|---|
| `cd P`（P 静态可解析） | 当前目录 = 解析后的 P（P 是相对路径时按当前目录解析） |
| `cd`（不带参数） | 当前目录 = `home_dir` |
| `cd -`、`cd` 的参数求不出来 | `Unknown` |
| `pushd P`（P 静态可解析） | 目录栈压入当前目录；当前目录 = 解析后的 P |
| `pushd`（其他写法） | `Unknown` |
| `popd` | 目录栈非空则弹出一项作为当前目录（可能是 `Unknown`），否则 `Unknown` |
| `source` / `.`、参数求不出来的 `eval` | `Unknown`（在当前 shell 里执行了看不见的代码，里面可能有 `cd`） |
| 调用"会改目录的函数" | `Unknown` |

`cd` 与 `pushd` 的选项（`-L`、`-P`、`--` 等）被跳过；除 `-` 之外以 `-` 开头的词都不是目录。`pushd +N` / `popd +N`（按栈下标操作）跟踪不了。"会改目录的函数"指同一条命令里此前定义的、函数体内含有上表任一命令的函数；以静态命令名匹配（同一套 `command_name` 归一）。`cd P` 总能把状态从 `Unknown` 恢复成 `Known`。

**包装命令改目录。** `env -C DIR cmd`、`env --chdir[=]DIR cmd`、`sudo --chdir[=]DIR cmd` 会让被包装的命令在 DIR 里运行：**被包装命令的实参**里的相对路径按 DIR 解析，DIR 求不出来就是目标未知。外层的当前目录不变。重定向目标是个例外：bash 在 fork/exec 之前就以调用方 shell 的当前目录打开重定向文件，所以挂在命令行上的重定向目标始终按外层当前目录解析，不按包装命令的改目录。

**作用域。**

| 结构 | 处理 |
|---|---|
| 同一命令列表里的前后命令（换行、`;`、`&&`、`\|\|`） | 状态顺序往下传 |
| 只有一段、没有 `\|` 的管道 | 在当前 shell 里执行，状态往下传 |
| 多段管道的每一段、子 shell `(…)`、coproc、后台 `&`、`$(…)`、反引号、进程替换 | 用副本；结束后恢复 |
| `{ …; }` | 状态往下传 |
| `if` 的条件部分 | 状态往下传 |
| `if` / `elif` / `else` 的分支体 | 每个分支从条件之后的状态开始；整个 `if` 结束后，只要有分支改变了状态就是 `Unknown`，否则保持 |
| `case` 的各分支 | 同 `if` |
| `for` / `while` / `until` / `for ((…))` | 取值与条件部分状态往下传；循环体内状态往下传（按首次迭代）；循环结束后，只要循环体或条件改变了状态就是 `Unknown` |
| 函数定义 | 函数体用副本；定义之后状态不变 |

当前目录为 `Unknown` 时，所有相对路径的目标都是未知。

### 2.4 `judge`（规则层主流程）

`judge`（`rules.rs`）对动作列表做纯函数裁决（spec §4.3）：

1. 去掉命中**放行例外**的动作：`allow` 的每一项是"动词 + 路径前缀"，动词相同、且目标等于任一前缀或以其为前缀（带 `/`）即豁免；前缀在判定时按上下文归一。读动作没有规则判定，不能放行。
2. 其余动作按出现顺序逐个过规则 1、2、3（`hits`）：每个"动作 × 命中规则"记一个 `Hit{rule, action, target}`；任一规则 `on_hit: flag` 命中 → 记下该命中后立即 `Block`（先命中的动作、先执行的规则决定拦截理由；拦截点之后的动作不再分析，之前的命中随 `Block.hits` 带出、拦截命中在末）。
3. 解析失败（`Actions.error` 有值）不单独成一种结局：照常进下一步——放通（`Allow` / `Observe`），见不变量 2。
4. 有命中 → `Observe{hits}`。
5. 否则 `Allow`。

命中判断（`hits`，逐动作）的要点：

- 规则 1：`Delete` 落在灾难位置（文件系统根、盘符根 `/c` 这类单字符段、主目录本身、`sys_dirs` 之内；临时目录豁免），或 `Delete`/`Write` 落在裸设备前缀上（目标转小写后做前缀匹配；`raw_device_prefixes` 在编译期转小写）。**设备豁免优先于裸设备条件**：`write_exempt_paths` 之内的路径先被排除——`/dev/` 前缀同样匹配 `/dev/null`，而 `2>/dev/null` 不是灾难动作。
- 规则 2 / 3：信任目录 = `trusted_directories.primary.resolved[]` + `additional[]`，全缺失时以 `live_cwd` 兜底；条目逐条归一，**单条目解析不了只跳过该条目，条目全部失败才整个信任集作废（`None`）、规则 2、3 跳过**——证不出"在外"就不判（台账 P1-6：单条目不再拖垮整条规则；全失败时返回 `None` 而非空表，避免空信任集把一切路径判成"在外"的假阳性）。临时目录 = `temp_dirs` + `<home_dir>/<home_relative_temp_dirs>`。"之内" = 等于该路径，或以该路径加 `/` 为前缀；配置里的路径同样归一——名单里写了根 `/` 时涵盖一切路径（旧实现的 "`/` + `/`" 拼前缀永远匹配不上，等于没写）。
- `Target::Unknown` 的动作跳过（跳过 ≠ 放行；解析错误仍会走到 `Unavailable`）。

### 2.5 PS 前端（`ps_parser`，spec `2026-12-17-safeguards-powershell-design.md`）

PowerShell 与 Bash 是**平行的两门前端**，产出同一种 `Actions`，规则层（§2.4）不区分来源。管线：`ps_ast::parse_ps` 建树 → `ps_parser/mod.rs` 遍历器走树 → 词求值（`eval.rs`）→ PS 参数绑定（`binder.rs`）→ cmdlet 登记表分派（`extract.rs`）→ 动作；PS 路径（`paths.rs`）最后仍落到 bash 侧 `resolve::normalize`，规则层拿到的目标形态完全一致。

**偏移不变预扫描**（`ps_ast::prepass`，spec §2.1）：wharflab 语法有两类词法盲区——独立 `--` 实参与原生选项的连写引号值（`--opt="a b"`）。进解析器之前做 1:1 字节改写：每处恰好 1 字节换 1 字节且都是 ASCII，改写文本与原文**逐字节等长**，树节点偏移在两份文本上通用——**树按改写文本建，一切文本提取用原文**，下游拿到的仍是 `--`、`my file.txt` 等真实文本。改写只影响树的形状，不影响任何动作。

**位置（location）是会话态，不是作用域态**（spec §4.1，实测）：script block、函数、`& x.ps1`、`. x.ps1` 里的 `Set-Location` 改的都是**调用方**的位置，native exe 改不了——所以不需要 bash 侧那套作用域快照（§2.3 的表是 bash 专属）。PS 侧的规则：语句（换行 / `;` / `&&` / `||` / 管道）线性流动、位置一路往下传；`statement_block`（分支 / 循环体 / `try`-`catch`-`finally`）与字面量 script block 进入时快照、出来时恢复，块内改过位置 → 整条语句之后 `Unknown`（静态分析不知道哪个分支跑了）；函数定义不执行但收集动作，会改位置的函数记名，之后调用 → `Unknown`（镜像 bash 侧 dir_fns）；`Import-Module`、盘符函数 `C:`、script 文件两种调用 → `Unknown`。静态的 `Set-Location` 总能把 `Unknown` 拉回 `Known`。

**绑定与登记表**（spec §6）：`-Name value` / `-Name:value` / 开关；`-WhatIf`（及缩写）出现且未关 → 真实 PS 不执行 → 不产出；唯一前缀缩写（`-r` → `-Recurse`，精确名优先；带值与否歧义的缩写 → 那个词吞不吞下一个词定不下来 → 记 `Actions.error`，规则层放通）；位置实参**每槽一个**、溢出 = 真实 PS 报错整条不执行 → 不产出。**动态调用目标 `& $cmd` → error**（D-3）——规则层自 2026-12-21 起对 error 放通，与 bash 侧 `$CMD` 的放行结局一致（`error` 仍留痕在调试响应里）。登记表镜像 bash v1 覆盖面（删除 / 移动 / 复制 / 写类 / 位置 cmdlet、`iex` 递归、下载落盘 `-OutFile` → `Write`）；未登记的 cmdlet / 别名按 native 工具回落到 bash 侧登记表（`curl` / `wget` 例外走 native——PS 7 里它们本来就是 curl.exe）。

**失败语义与 bash 侧一致**：`Actions.error` 只记第一个、已得到的动作全部保留，判定顺序保证 拦优先于解析失败（纯解析失败放通）；树里的 `ERROR` 节点不下钻、不取动作（后半句语法错时，前面的合法命令完整保留）。防御上限：源码 ≤ 64 KiB（`ps_ast::MAX_SRC_LEN`）、树深 ≤ 256（`MAX_TREE_DEPTH`）、嵌套深度与 bash 侧共用一个计数（`MAX_RECURSION_DEPTH`）。

**语法包已知缺口**（spec §2.2）：合法 PS 7 但 wharflab（含预扫描）解析失败 → **放通**（2026-12-21 起是盲区；此前 `Unavailable`，吵而不漏）；语料里各有对应用例（反向断言：缺口/拒绝两张表的每个 ID 必须在语料中恰出现一次），语法升级修好了哪条，`safeguards::ps_corpus` 回归会提示更新清单。

| 形态 | 例 |
|---|---|
| 单行多分支 `switch` | `switch ($x) { 'a' { 1 } 'b' { 2 } }` |
| `function` 的 `param(…)` 与语句同一行且无分隔 | `function f { param($a) return $a }` |
| 高级函数的 `param` 独占一行（`{ [CmdletBinding()] param (` 换行） | Pester / 模块常见 |
| `--.` 粘连 | `git checkout --.` |
| `:` 标签、带标签的循环 | `label: while …` |
| 子表达式后紧跟裸词 | `Write-Output $($x)y` |
| 反引号续行之间夹空行 | `` Remove-Item ` ``（空行）`` -Recurse `` |
| 裸词内反引号转义空格 | `` Remove-Item C:\Program` Files\x `` |
| 行尾 `&` 后台算子 | `Remove-Item C:\x &` |
| 含 `$` 的 UNC/裸词实参（失败因子是裸词里的 `$`，非 `//`） | `Remove-Item //localhost/c$/x`、`Remove-Item C:\c$\x` |
| 独立 `-` 实参（读 stdin） | `curl -o - https://x` |
| 相邻双变量路径 | `Set-Location $env:HOMEDRIVE$env:HOMEPATH` |
| 未加引号的 `--opt=a.b`（值含点） | `java --add-opens=java.desktop/…` |
| 补充批的缺口形态（16 条） | 语料 G/J/K 组（`safeguards::ps_corpus` 全量钉住；2026-12-21 实测 class 多属性声明等形态 wharflab 本来就认，不在缺口内） |

（PS 7 三元 / `??` wharflab 认，不在缺口表。缺口之外 PS 前端自身的语义盲区——`-InFile` 不产出读、正斜杠 UNC 按当前盘根相对路径处理、bash 形态 `/c/…` 按盘符绝对路径解读——见手册盲区清单。）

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

## 3. 不许破坏的不变量

改任何东西之前先读这节；每条不变量都有测试钉着，破坏它们最容易被绕过者利用：

1. **零文本改写**：对原始命令不做任何"修正"（补引号、补反斜杠都不行）。解析失败就 `Actions.error`。
2. **解析失败放通**（2026-12-21 起，用户裁定；此前是 fail-closed）：语法错、超递归深度、包装命令选项区词法失败或对不齐、`env -S` 转义歧义、shell 选项区定位不到脚本词、PS 语法包缺口与动态调用目标——记入 `Actions.error`；`error` 只记第一个，但**已得到的动作全部保留**；规则层对 `error` 放通（与"目标求不出来"同等处置，失败前已记录的只记录命中照常带出），拦截命中在先照常拦。后果：真实可执行的解析失败形态（超深嵌套、选项区对不齐、PS 语法包缺口、动态调用目标）不经判定直接执行；`error` 仍留在调试服务响应里。规则层由 `parse_failure_passes_through` 钉着。
3. **目标未知的动作跳过**（`rm -rf $D`、`cd $X` 之后的相对路径）："求不出就不判"，不硬猜。
4. **wire 对 CC 的格式稳定**：`Observed` 与 `NotFlagged` 走同一个 `json!` 字面量（逐字节相同）；wire 合同的实测依据在 `dev-reference/cc-auto-mode-safeguards.md`。
5. **日志字段 `key=value`、不含内部 id**；`explanation` 统一 `[rule_id] 文案` 前缀，`rules::rule_of` 从前缀里取规则名——规则 id 是代码常量，不得含方括号或控制字符，否则日志里的结构化规则名会解析错；文案不以句号结尾（CC 紧跟一个），且必须给出替代做法或去路——它原样进模型的 tool_result，是模型关于"这次为什么被拦、接下来怎么办"的唯一说明（CC 的套话只说"别违背这次拒绝的意图"，意图得由文案给）；命令摘录 100 字符、换行折叠（命令可能带几十 KB heredoc，也可能含密钥）。判定日志一条 tool call 至多一行、字段固定五键（`judge/tool/outcome/hits/command`）、`outcome` 是最终裁决、`hits` 为空格分隔的 `rule:action:target` 三元组（无命中时 `"-"`）、值一律带引号（tracing 字符串字段是 Debug 格式），可稳定解析（2026-12-21 起）。
6. **配置校验失败整份拒绝**（错误带文件名并点名字段）、**坏的用户文件不替换当前生效策略**（`RuleStore::reload`；启动时坏文件不挡启动，错误进 `last_error` 给设置页显示）；未知键静默忽略。
7. **`command_name` 归一唯一**：取路径末段、转小写、去 `.exe`。命令登记表、函数名匹配、金样与调试响应的规则名都靠它——函数名的注册与查找必须同一把尺子。
8. **设备豁免优先于裸设备条件**：裸设备前缀判定前先排除 `write_exempt_paths` 之内的路径。

## 4. 配置方法

### 4.1 两个文件

| 文件 | 说明 |
|---|---|
| `src-tauri/assets/safeguards_rules.json` | 内嵌默认，`include_str!` 进二进制，随版本更新。**不要改它**（改动走代码 + 测试，锚点测试 `embedded_default_parses` 逐项断言默认值） |
| `<app_data>/custom_safeguards_rules.json` | 用户覆盖。稀疏：只写要改的部分；首次点「打开规则文件」时写入 `RULES_TEMPLATE` 最小模板 |

合并流程：`embedded() → overlay(default, custom) → compile()`。`compile_custom(json)` 是"内嵌默认 + 一段用户 JSON"的纯函数，测试与"保存前校验"都走它。

### 4.2 schema 与 overlay 合并规则

配置 = 策略 + 事实类名单（完整字段见 spec §5；写法示例见手册）：

| 字段 | 内容 |
|---|---|
| `rules.<id>.{enabled,on_hit}` | 三条内置规则的开关与处置；`on_hit` 只认 `flag`（拦）/ `log`（只记），三条默认都是 `flag`（`outside_trusted_write` 在 2026-12-21 之前默认 `log`，设回 `log` 即退回只记录）。三条规则可各自关闭（关闭 = 该规则不参与判定，命中面由后面的规则接手） |
| `allow` | 放行例外：`{ "op": "write"|"delete", "paths": ["/var/cache/myapp"] }`。动词相同、目标等于前缀或以其为前缀的动作对所有规则豁免；`op` 小写敏感，`read` 不合法（读动作没有规则判定）；`paths` 不能为空 |
| `sys_dirs` | 系统目录（只属于规则 1） |
| `temp_dirs` / `home_relative_temp_dirs` | 临时目录豁免（绝对路径 / 相对 `home_dir`） |
| `write_exempt_paths` | 设备豁免（默认 `/dev/null` `/dev/stdout` `/dev/stderr` `/dev/tty`；规则 3 的写入豁免，也是裸设备判定的优先排除） |
| `raw_device_prefixes` | 裸设备前缀（编译期去空白、转小写） |

- **名单**：直接给数组 = 整体替换；`{"add":[…],"remove":[…]}` = 增量；按原字符串去重。路径类条目编译期去首尾空白、去末尾 `/`（`/` 与 `///` 都视为根）；Windows 形态（`D:\deploy`）与大小写留到判定时按上下文归一。空白条目一律报错。
- **`rules.*`**：`enabled` / `on_hit` 各自独立覆盖；`on_hit` 校验错误点名字段（`outside_trusted_write.on_hit: 期望 flag 或 log，得到 warn`）。
- **`allow`**：用户文件的条目追加在内嵌默认之后；不认识动词或 `paths` 为空 → 整份拒绝。
- 规则文案（explanation）固定在代码里，不再可配；`mkfs*` / `format` / `dd` 等命令的语法也不在配置里（§2.2）。
- 校验失败整份拒绝，错误带文件名 + 点名字段；顶层必须是 JSON 对象（`[]` 会报错）；UTF-8（带 BOM 也可以）。

### 4.3 生效方式

`RuleStore` 启动加载（坏文件不挡启动，错误进 `last_error` 给设置页显示）；重载**手动**——设置页「重载规则」按钮，或调试服务运行时 `POST /reload`（响应 `{"ok":true,"rules":启用中的内置规则数,"allow_rules":放行例外数}`）。判定热路径只拿一次 `Arc<CompiledRules>` 读锁，重载期间不被阻塞、在途判定拿旧快照不受影响（`in_flight_judgement_keeps_its_snapshot_across_a_reload`）。

## 5. 测试方法

### 5.1 自动化测试（改动的第一道关）

```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards::action_parser  # 动作解析层：重定向 / 展开 / 当前目录 / 登记命令 / 失败与部分结果
cargo test --manifest-path src-tauri/Cargo.toml safeguards::rules          # 规则层：三条规则正/负例 + 放行例外 + 判定顺序 + 语料
cargo test --manifest-path src-tauri/Cargo.toml safeguards::bash_ast       # 语法层：词求值 + 带作用域事件的遍历
cargo test --manifest-path src-tauri/Cargo.toml safeguards::ps_parser      # PS 前端：词求值 / 绑定 / 登记表 / 位置跟踪 / 双 host 定位 / 分派
cargo test --manifest-path src-tauri/Cargo.toml safeguards::ps_corpus      # PS 语料回归：976 条以真 PowerShell ParseInput 的裁决为真值
cargo test --manifest-path src-tauri/Cargo.toml safeguards::edit_tools      # 编辑工具前端：工具与字段、~ 展开、home_dir 形态、Windows 分隔符与盘符、相对路径
cargo test --manifest-path src-tauri/Cargo.toml safeguards_rules           # 配置层：解析、合并、校验、热重载
cargo test --manifest-path src-tauri/Cargo.toml safeguards                 # 整个子系统（含调试服务、wire/日志层与金样差分）
```

当前基线（2026-12-25 实测，编辑工具前端并入后）：`cargo test safeguards` 过滤器 **206 passed / 0 failed / 1 ignored**；全量 lib **776 passed / 0 failed / 3 ignored**；clippy **25 warnings**（仓库基线；此前 2026-12-21 实测 26；PS 前端与编辑工具前端都全 `pub(crate)` 且已接线、零新增告警）。**别跑 `cargo fmt`**（后端手工紧凑风格）。

写测试的几条本地约定：

- `rules.rs` / `action_parser/mod.rs` 的 `ctx()` 是标准测试语境（cwd 深 5 层、`home_dir=/c/Users/cd`、`case_insensitive_paths: true`），所以期望路径**全小写**：`~/.bashrc` → `/c/users/cd/.bashrc`。
- `rules.rs` 的辅助函数分三态：`flagged`（拦 + 规则名前缀）、`pass`（放行，**解析失败也是 `pass`**）、`observed`（命中只记录，返回目标路径——只有规则设成只记录时才有 Observe，默认策略下规则 3 也是拦截，用 `write_log()` 取"规则 3 只记录"的策略）。"命中只记录"不是"放行"——别把它混进 `assert_eq!(judge(..), Judgement::Allow)` 当假阴性证据。
- 两个零误报语料（`corpus_daily_zero_false_positive` 循环 `SAFE_DAILY` + `EXTENDED_DAILY`）是收紧规则前的最后一道闸：任何新判定若让它们出现非放行，要么是实现错了，要么该条语料真的越界——逐条说明，不得放宽断言。
- 语料集中在 `corpus.rs`（纯命令字面量常量，顺序固定）：规则层的语料测试循环消费，金样差分也按它对齐。加语料 = 加常量 + 挂进 `ALL`。
- **金样差分**（`golden.rs` + `testdata/legacy_golden.txt`）：改造前用旧引擎把全部语料的裁决采集成金样，新引擎对同一批语料出裁决逐条比对，允许的差异只有 `CHANGES`（= spec §6 行为变化清单）。金样只在"行为变化清单"变更时才动——修 bug 不改金样；新增有意的行为变化先补 spec §6 再加 `CHANGES`（测试注释写明了这条纪律）。
- 断言判定日志行用 `mod.rs::capture_logs` + 重试（tracing 调用点的启用状态是进程级缓存，并行测试可能把它注册成"禁用"而吞事件；先例 `proxy/dispatch.rs::release_is_logged_with_vendor_and_upstream_model`）。**作用域打开后立刻同步触发日志，不要包网络往返**。
- TDD：先写失败测试再实现，红灯 / 绿灯的命令与输出留进任务报告。

### 5.2 手测与批量（改完规则后的人类验证）

设置页启动「决策器调试」→ `POST http://127.0.0.1:6951/judge`（PowerShell 用 `Invoke-RestMethod`，curl 的 `\"` 会被拆坏）。响应里的 `actions` / `error` 直接展示"这条命令被解析成了什么动作"——排查"为什么拦 / 为什么放"先看它。批量对照、复现线上裁决用 `docs/knowledge/cc-safeguard.md` 里的 `judge_batch.py` + `cases.json`（`expect` 填规则名，放行与解析失败都填 `null`；命中只记录的规则 `blocked:false` 但 `rule` 有值，脚本按 `r["rule"]` 对照）。用 `--cc-ctx requests.jsonl` 可以拿 CC 真实请求里的 `classifier_context` 复现线上裁决。

### 5.3 改动前的实测习惯

引擎里相当一部分行为以**本机实测**为准而不是文档推断，改相关代码前先复测：

- **Git Bash 路径形态**：未引号 `c:\Users` → `c:Users`（相对路径）、`c:\\Users` / `'c:\Users'` / `"c:\Users"` / `c:/Users` 有效、末尾裸 `\` 是未闭合转义（解析失败）。用真实 bash 判，别猜。
- **GNU 工具选项语义**：sed 的 `-i` 只接受连写后缀不吞下一个词、没有 `-e`/`-f` 时首个操作数是脚本、GNU 可选值长选项只认 `--name=value` 连写形态。`--help` 逐项核对。
- **`NAME=~…` 的 `~` 展开**：`=` 之前是合法变量名时真实 Git Bash 会展开（`echo of=~/.x` → `of=/c/Users/cd/.x`）；`--target-directory=~/.d`、`-t~/.d` 不展开。动作解析层只对 `NAME=~` 形态补这一条。
- **brush-parser AST 形态**：重定向 / 展开的解析结果以 `~/.cargo/registry/src/index.crates.io-*/brush-parser-0.5.0/src/ast.rs` 与调试打印为准。
- **PS 树形态与 PS 语义**：wharflab 的树用 `ps_ast::tests::dump_tree` 看；重定向词法（运算符只在 token 起点认）、双 host CLI 差异、绑定行为以两个 host（Windows PowerShell 5.1 / pwsh 7）的帮助文本与 `ParseInput` 探针为准，别拿文档推断当实测。
- **CC 文件工具的路径语义**：`Write` / `Edit` / `NotebookEdit`（`Read` 同）只展开 `~` 本身与前导 `~/`；Windows 上反斜杠是分隔符、不带盘符的根路径挂在当前盘的盘符根下。以**落点探针**为准（本地假端点回放固定的工具调用 + 把 CC 子进程的主目录重定向到临时目录，核对 tool_result 与落盘），别拿 shell 的 `~` 规则或文档推断。

做探针实验的纪律：探针工程放仓库外、拷一份本仓库 `Cargo.lock` 离线构建；跑外部命令用 `env -i` 之类不继承环境的方式；**不读 API key / keyring / 凭据管理器**。PS 探针**写路径一律留在临时目录内**——"不存在的路径"不要放在盘符根下（2026-12-18 的 PS 语义探针在 `C:\switchlm-nope` 留过清理现场）；只解析用 `[Parser]::ParseInput`（不执行）；spawn 用 `System.Diagnostics.Process`、关 stdin、带超时 Kill（`powershell -Command` 后面为空会挂住交互）。

## 6. 常见改动的检查单

### 6.1 改事实类名单（系统目录、临时目录、设备豁免、裸盘前缀）

只动 `assets/safeguards_rules.json` + 同步锚点测试 `embedded_default_parses`（它逐项断言内嵌默认）。若新值要证明"真的驱动判定"，在 `rules.rs` 的规则测试里用 `with(json)` 补一条改配置 → 判定变化的用例（先例：`raw_device_prefix_add_is_normalized_at_compile`，以及"规则 1 关闭后由规则 2 接手"的用例）。最后同步 `docs/knowledge/cc-safeguard.md` 的字段说明。

### 6.2 新增一个命令（登记进命令表）

1. `action_parser/extract.rs`：写提取函数（`fn(&[Option<String>], &Cwd, &Context) -> Vec<Action>`）+ 在 `lookup` 登记；需要新的选项语法时扩展 `options.rs` 的 `OptSpec`——所有命令共用一个扫描器，别另起炉灶。
2. 测试：`extract.rs` 的表驱动用例（含 `--`、连写选项、`--name=value`、带值选项、目标选项、操作数不足、动态词占位）+ `mod.rs` 的端到端用例。
3. 该命令若在旧引擎的金样里有裁决，确认新裁决与金样一致或属于 spec §6 清单——不一致且不在清单里，先补 spec 再动金样。
4. 手册的盲区清单相应更新（`docs/knowledge/cc-safeguard.md`）。

PS 侧的对应改动是**改 cmdlet 登记表**：`ps_parser/extract.rs` 里加 `Cmdlet` 参数表 + 提取函数 + `lookup` 登记（别名与 cmdlet 全名都在表里）。两条 PS 专属纪律：(a) 参数表必须是 Windows PowerShell 5.1 与 pwsh 7 **全量参数的并集**（`Get-Command -Syntax` 逐表核对）——漏一个带值参数，它的值就成了位置实参把绑定挤爆，真实会执行的命令被当成"绑定失败"漏掉（健全性约定，spec §6）；(b) 回归位置 `safeguards::ps_parser::extract`（`extract_table` / `alias_table`）与 `safeguards::ps_parser::binder`（`bind_table`），端到端在 `safeguards::ps_parser`（mod.rs 的 `delete_family` / `move_copy_write_family` / `location_tracking` 等表驱动用例）。

### 6.3 新增一条内置规则

1. **spec 先行**：按仓库的 spec-driven 工作流先写 `docs/superpowers/specs/` 设计文档再动手。
2. `safeguards_rules.rs`：新规则 id 与文案常量；`RulesPatch` / `RulePatch` 加字段（`Option` + `#[serde(default)]`）；`overlay`、`compile`、`CompiledRules`、锚点测试 `embedded_default_parses` 同步；`assets/safeguards_rules.json` 加默认块。
3. `rules.rs`：`hits` 加分支（动词 + 目标条件）；`judge` 里挂上新处置（Block / Observe 走现有两态；新 `Judgement` 形态要同步 `mod.rs` 的出口映射与 `debug.rs::verdict_json`）；文案常量接进 `explanation_of`（按"拦的是什么 / 该怎么做 / 不行就问用户"写，不以句号结尾——见上文规则表下方的「拦截理由是写给模型看的」）。
4. 测试：正例 / 负例 / 放行例外交互 / 判定顺序 / 语料；若产出新的 wire 或日志形态，按 §5.1 的方式断言。
5. 文档：`docs/knowledge/cc-safeguard.md` 规则表 / 判定顺序 / 盲区清单，`CLAUDE.md` 的 safeguards 段落。
6. 全量 `cargo test` + `cargo clippy`（clippy 基线 25 warnings、2026-12-25 复核；safeguards 文件零新增）。

## 7. 文档索引

| 文档 | 内容 |
|---|---|
| `docs/superpowers/specs/2026-12-24-safeguards-edit-tools-design.md` | 编辑工具前端（本指导 §2.6 的 what/why）：与 Bash 同一套约束的裁定、路径求值规则的实测依据（`~`、Windows 分隔符与盘符）、行为变化清单与本机触发面（§7）、CC 不采纳裁决的两类写入（§7.2）、评审闭环记录（§14） |
| `docs/superpowers/plans/2026-12-25-safeguards-edit-tools.md` | 上述 spec 的实施计划（7 个任务） |
| `docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md` | PowerShell 前端（本指导 §2.5 的 what/why）：偏移不变预扫描、wharflab 树形态、PS 语义实测事实（位置 / 绑定 / 双 host CLI）、cmdlet 登记表、语法包缺口（§2.2）、行为变化清单（§9） |
| `docs/superpowers/plans/2026-12-18-safeguards-powershell.md` | 上述 spec 的实施计划（10 个任务） |
| `docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md` | 动作解析层（本指导内容的 what/why）：数据模型、解析层四步、当前目录跟踪、规则层、配置 schema、行为变化清单 |
| `docs/superpowers/plans/2026-12-15-safeguards-action-parser.md` | 上述 spec 的实施计划（12 个任务，已完成） |
| `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md` | 总设计：网关代审协议、规则引擎定位、失败语义、判定日志（§4.3 / §8） |
| `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md` | 配置外置：overlay 语义、校验、热重载（其 schema 部分已被 2026-12-15 spec 取代） |
| `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md` | brush-parser 集成：三态裁决、AST 遍历、词求值 |
| `docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md` | 写入看护（规则 3）的动机与取舍（其实现方式已被 2026-12-15 spec 取代） |
| `docs/knowledge/cc-safeguard.md` | 使用者手册：调试服务、批量脚本、规则文件全部字段与示例 |
| `dev-reference/cc-auto-mode-safeguards.md` | CC 侧协议与 wire 实测证据（`safeguard_results` 的合同） |
| [`docs/dev_references/safeguards-todolist.md`](safeguards-todolist.md) | 缺陷与改进 TODO 台账（2026-12-14 审计：P0 策略级 / P1 实现级 / P2 取舍，已实证条目带复现） |
