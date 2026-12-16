# 内置决策器开发指导

> **读者**：要修改内置规则引擎本身、给它新增规则或排查判定结果的开发者。
> 使用者视角的操作手册（调试服务、批量脚本、规则文件写法示例）见 [`docs/knowledge/cc-safeguard.md`](../knowledge/cc-safeguard.md)；
> 设计动机与取舍见 `docs/superpowers/specs/` 下的 spec（见 §7 文档索引）。
> 注意：仓库根还有个 `dev-reference/` 目录（厂商接入指南等，单数连字符命名是历史原因），与这里的 `docs/dev_references/` 无关。

## 0. 它是什么

内置决策器 = 一个**纯函数规则引擎**：把一条 Bash 命令解析成**动作**列表（一个动作 = **动词 + 目标**；动词是读/写/删，目标是解析后的绝对路径，或求不出来的"未知"），三条内置规则对动作逐一裁决。不执行命令、不调模型、微秒级。判定结果从三个出口出去，三个出口的表现必须互洽：

| 出口 | 形态 | 代码 |
|---|---|---|
| CC 线上响应 | `{"type":"evaluated","outcome":"not_flagged"|"flagged","explanation"}` 或 `{"type":"unavailable","reason"}` | `mod.rs::verdicts_to_results_json` |
| 判定日志 | `switchlm.log` 里逐 tool 一行 `safeguards verdict judge="builtin" tool=… outcome=… rule=… [target=…] command=…`（`judge="builtin"` 标出这是内置规则档的判定） | `mod.rs::log_builtin_verdicts` |
| 调试服务 | `POST /judge` 的 JSON（`blocked` / `outcome` / `rule` / `action` / `target`，另带 `actions` / `error`） | `debug.rs::verdict_json` |

四态裁决 `Judgement`（`safeguards_rules.rs`）：`Allow` / `Block{source, explanation}` / `Observe{explanation, target}`（命中"只记录"的规则，对 CC 等同放行）/ `Unavailable(&'static str)`（解析失败或超递归深度——CC 交互主线程转问用户、子代理直接拒绝，**绝不静默放行**）。判定顺序 拦 > 无法判定 > 只记录 > 放行：`rules::judge` 直接按此序实现，`Judgement::combine` 保留同一套合并语义（测试 `judgement_combine_precedence` / `judgement_observe_precedence` 钉着）；同级保留先出现的（适用于只记录的目标路径）。

三条内置规则（每条 = 动词 + 目标条件 + 处置；目标未知的动作跳过；默认内嵌，可被用户文件覆盖）：

| 规则 | 动词 | 目标条件 | 默认处置 |
|---|---|---|---|
| `catastrophic_delete` | `Delete` | 文件系统根、盘符根、主目录本身、`sys_dirs` 之内、裸设备前缀；临时目录豁免 | 拦（`flag`） |
| | `Write` | 裸设备前缀 | 拦（`flag`） |
| `outside_trusted_delete` | `Delete` | 信任目录与临时目录之外 | 拦（`flag`） |
| `outside_trusted_write` | `Write` | 信任目录、临时目录、`write_exempt_paths` 之外 | 只记（`log`） |

## 1. 分层与文件

| 层 | 文件 | 职责 | 不做什么 |
|---|---|---|---|
| 配置层 | `src-tauri/src/safeguards_rules.rs` | 内嵌默认 + 用户覆盖 → `overlay` → 校验 → `compile` 成只读的 `CompiledRules`；`RuleStore` 持有与热重载；`Judgement` 四态与 `combine`；`OnHit`（flag/log） | 不解析 Bash、不做路径归一 |
| 语法层 | `src-tauri/src/proxy/safeguards/bash_ast.rs` | brush-parser 程序解析（`parse_bash`，`MAX_PAREN_DEPTH=512` 防递归下降栈溢出）；词求值 `eval_word`（实参模式）与 `eval_word_for_script`（嵌套脚本模式，动态部分替换占位词）；ANSI-C 解码；带作用域事件的全树遍历 `walk_program` + `Visitor`（`simple` / `fail` / `enter` / `leave` / `function`；`Scope`：Subshell / Branch / Loop / Function） | 不做规则判断 |
| 动作解析层 | `src-tauri/src/proxy/safeguards/action_parser/`：`mod.rs`（类型、`Context`、`parse_actions` 入口、解析器主体）、`normalize.rs`（剥赋值前缀与包装命令）、`options.rs`（公用 GNU 选项扫描器）、`extract.rs`（命令登记表与提取函数）、`shell.rs`（定位 shell 的脚本）、`resolve.rs`（路径解析与当前目录） | 把一条命令摊平成动作列表：归一化 → 重定向 → 按命令名分派 → 路径解析；跟踪当前目录；展开执行类命令 | 不做规则判断 |
| 规则层 | `src-tauri/src/proxy/safeguards/rules.rs` | 三条内置规则（`hits`）、结构化放行例外（`allowed`）、判定顺序（`judge`）、逐 tool 分发（`judge_tools`：非 Bash 工具恒放行） | 不碰 wire 格式与日志；不接触命令名和参数 |
| wire/日志层 | `src-tauri/src/proxy/safeguards/mod.rs` | tool_use 采集（含截断检测）、`Verdict` 枚举与三出口映射、判定日志条目、`run_judge` 分发（builtin / served / specified 档） | 不懂 Bash |
| 调试层 | `src-tauri/src/proxy/safeguards/debug.rs` | 手动启停的本地 HTTP 服务（首选端口 6951）：`/judge`（与线上同一判定入口，响应多 `actions` + `error`）、`/reload` | 不持久化、重启即关 |

设计原则：**语法、命令登记与规则文案全在代码里，配置只有策略与事实类名单**（§4）。改名单不改代码；改算法必须过测试。

## 2. 主要实现逻辑

### 2.1 入口

```
run_judge (mod.rs)
  └─ SafeguardsJudge::Builtin → rules::judge_tools(policy, tools, context)
       └─ 对每个 name=="Bash" 的 tool_use:
            parse_actions(command, ctx) → rules::judge(actions, policy, ctx)
            （非 Bash 工具恒 NotFlagged——PowerShell 工具检测是独立专题）
```

`served` / `specified` 档走模型判定（`mod.rs` 后半），与本指导的规则引擎无关，但共用同一套 `Verdict` 出口。

### 2.2 `parse_actions`（动作解析层主流程）

`bash_ast::parse_bash` 原样解析（零文本改写，语法错 → `Actions.error`），`walk_program` 遍历；解析器实现 `Visitor`，对每条简单命令依次做四步（spec §3）：

1. **归一化**（`normalize.rs`）：剥赋值前缀与包装命令，得到真正的命令名与实参。包装命令表 `WRAPPERS` 在代码里（sudo / doas / env / command / builtin / exec / time / nice / nohup / timeout；每个条目声明带值短选项、带值长选项、"选项后的位置参数个数"；env 与 sudo 另有"值是切换目录"的 chdir 选项，作用于被包装命令的实参，见 §2.3）。`env -S` 拆出的串按 env 语义递归解析（子进程），拆分串含 env 专有转义 → error。选项区词法失败或"跳过动态词后又出现静态词"（对不齐）→ error。
2. **重定向 → 动作**：`>` `>>` `>|` `<>` `&>` `&>>` 与 `>& file`（file 非纯数字非 `-`）→ `Write`；`<` 与 `<& file`（非纯数字）→ `Read`；fd 复制与关闭、here-string、进程替换不产出。挂在复合命令 / 函数体上的重定向同样产出（没有命令词的裸重定向 `> ~/x` 照判）。重定向目标一律按**进入命令时的外层当前目录**解析——bash 在 fork/exec 之前就打开重定向文件，包装命令的改目录管不到它。
3. **按命令名分派**：命令名求值（动态命令名 `$CMD` 看不进，不产出）→ `command_name` 归一 → 分派：
   - **POSIX shell**（`sh`/`bash`/`dash`/`zsh`/`ksh`/`ash`/`mksh`，`shell.rs`）：`-c` 的脚本词与 heredoc 直喂的正文递归解析（子进程；嵌套深度上限 `MAX_RECURSION_DEPTH=4`，超限 → error；并列替换不累计）；脚本在文件里（`bash x.sh`）不产出、当前目录不变；选项区定位不到脚本词 → error。
   - **`cd` / `pushd` / `popd`**：不产出动作，更新当前目录与目录栈（§2.3）。
   - **`source` / `.`**：不产出；当前目录置 Unknown。
   - **`eval`**：全部实参静态可求值 → 空格拼接后作为脚本递归解析（**在当前 shell 作用域内**，当前目录往下传）；否则不产出且当前目录置 Unknown。
   - **会改目录的函数调用**：当前目录置 Unknown（§2.3）。
   - **命令登记表**（`extract.rs::lookup`）：登记过的命令由各自的提取函数产出动作；未登记的命令不产出任何动作。实参先按 Bash 语义逐词求值（`None` = 求不出值的词，仍占一个操作数位置 → 目标未知）。每个提取函数用 `options.rs` 的公用扫描器声明选项语法：`--` 之后全是操作数、短选项可连写、`--name=value` 连写 / 独立成词、带值选项的值不是操作数、目标选项（`-t` / `--target-directory`）的值是唯一目标。

   登记的命令（完整表见 spec §3.3）：删除 `rm` / `rmdir` / `shred` / `unlink`（每操作数 `Delete`）；移动/复制 `mv`（源 `Delete` + 目标 `Write`）、`cp` / `install`（源 `Read` + 目标 `Write`；`install -d` 全 `Write`）、`ln`（只目标 `Write`，源不被读）；写 `tee` / `touch` / `mkdir` / `truncate`（全 `Write`）；`sed`（`-i` / `--in-place` 时文件操作数 `Read`+`Write`，否则只 `Read`，无 `-e`/`-f` 时首个操作数是脚本）；`dd`（`if=` → `Read`、`of=` → `Write`）；`mkfs*`（前缀，每操作数 `Delete`，整盘抹掉）；`format`（形如 `X:` → 盘符根 `Delete`）。删除类的两个细节沿用现状：操作数末尾的 `*` 去掉（`/*` 即根）；裸盘符 `C:` 按盘符根。读命令 v1 不登记（没有规则使用读动作）；`del` / `rd` / `Remove-Item` 是 cmd 与 PowerShell 的命令，在 Bash 工具的环境里不存在，不登记。
4. **路径解析**（`resolve.rs`）：求值（引号 / 转义、`~` / `~+` / `$HOME` / `${HOME}` / `$USERPROFILE`、ANSI-C 引号；未知变量、`$(…)`、算术展开、`~user` → 未知）——**补一条 Bash 规则**：`NAME=~…` 这种 `=` 之前是合法变量名的词，`=` 之后的 `~` 也按主目录展开（`dd of=~/.bashrc`；brush 的词求值不做这一步）→ Windows 形态统一（`C:\x` → `/c/x`；第 3 字节必须是 `/` 或 `\`，否则是相对路径）→ 相对路径拼当前目录（当前目录未知即目标未知）→ 折叠 `.` / `..`（越过根钳在根），`case_insensitive_paths` 为真时折叠大小写。不解析符号链接。

**失败与部分结果**（spec §3.7）：`Actions.error` 只记第一个，解析在其余分支继续进行、已经得到的动作全部保留；规则层的判定顺序保证 拦 > 无法判定——`rm -rf /etc; sh -c 'rm -rf "'` 仍然判拦截。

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
2. 其余动作按出现顺序逐个过规则 1、2、3（`hits`）：任一规则 `on_hit: flag` 命中 → 立即 `Block`（先命中的动作、先执行的规则决定拦截理由）；`on_hit: log` → 记一次 `Observe`（同一规则多个目标记第一个；删除规则不产出目标路径，规则 3 带归一化路径）。
3. 没有拦截，但 `Actions.error` 有值 → `Unavailable("error")`。
4. 否则有 `Observe` → `Observe`。
5. 否则 `Allow`。

命中判断（`hits`，逐动作）的要点：

- 规则 1：`Delete` 落在灾难位置（文件系统根、盘符根 `/c` 这类单字符段、主目录本身、`sys_dirs` 之内；临时目录豁免），或 `Delete`/`Write` 落在裸设备前缀上（目标转小写后做前缀匹配；`raw_device_prefixes` 在编译期转小写）。**设备豁免优先于裸设备条件**：`write_exempt_paths` 之内的路径先被排除——`/dev/` 前缀同样匹配 `/dev/null`，而 `2>/dev/null` 不是灾难动作。
- 规则 2 / 3：信任目录 = `trusted_directories.primary.resolved[]` + `additional[]`，全缺失时以 `live_cwd` 兜底；**信任集里任一条目解析不了 → 整个信任集作废（`None`），规则 2、3 整体跳过**——证不出"在外"就不判，fail-open 的幅度是整条规则而不是单条目（台账 P1-6 保持开放）。临时目录 = `temp_dirs` + `<home_dir>/<home_relative_temp_dirs>`。"之内" = 等于该路径，或以该路径加 `/` 为前缀；配置里的路径同样归一——名单里写了根 `/` 时涵盖一切路径（旧实现的 "`/` + `/`" 拼前缀永远匹配不上，等于没写）。
- `Target::Unknown` 的动作跳过（跳过 ≠ 放行；解析错误仍会走到 `Unavailable`）。

## 3. 不许破坏的不变量

改任何东西之前先读这节；每条不变量都有测试钉着，破坏它们最容易被绕过者利用：

1. **零文本改写**：对原始命令不做任何"修正"（补引号、补反斜杠都不行）。解析失败就 `Actions.error`。
2. **fail-closed**：语法错、超递归深度、包装命令选项区词法失败或对不齐、`env -S` 转义歧义、shell 选项区定位不到脚本词——记入 `Actions.error`；`error` 只记第一个，但**已得到的动作全部保留**，判定顺序保证 拦 > 无法判定 > 只记录 > 放行。
3. **目标未知的动作跳过**（`rm -rf $D`、`cd $X` 之后的相对路径）："求不出就不判"，不硬猜。
4. **wire 对 CC 的格式稳定**：`Observed` 与 `NotFlagged` 走同一个 `json!` 字面量（逐字节相同）；wire 合同的实测依据在 `dev-reference/cc-auto-mode-safeguards.md`。
5. **日志字段 `key=value`、不含内部 id**；`explanation` 统一 `[rule_id] 文案` 前缀，`rules::rule_of` 从前缀里取规则名——规则 id 是代码常量，不得含方括号或控制字符，否则日志里的结构化规则名会解析错；命令摘录 100 字符、换行折叠（命令可能带几十 KB heredoc，也可能含密钥）。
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
| `rules.<id>.{enabled,on_hit}` | 三条内置规则的开关与处置；`on_hit` 只认 `flag`（拦）/ `log`（只记），默认前两条 `flag`、`outside_trusted_write` 为 `log`。三条规则可各自关闭（关闭 = 该规则不参与判定，命中面由后面的规则接手） |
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
cargo test --manifest-path src-tauri/Cargo.toml safeguards_rules           # 配置层：解析、合并、校验、热重载
cargo test --manifest-path src-tauri/Cargo.toml safeguards                 # 整个子系统（含调试服务、wire/日志层与金样差分）
```

当前基线（2026-12-16 实测）：safeguards 过滤器 131 passed / 0 failed；全量 lib 627 passed / 0 failed / 2 ignored；clippy 24 warnings（仓库基线，历史值 25→27）且 safeguards 文件零新增。**别跑 `cargo fmt`**（后端手工紧凑风格）。

写测试的几条本地约定：

- `rules.rs` / `action_parser/mod.rs` 的 `ctx()` 是标准测试语境（cwd 深 5 层、`home_dir=/c/Users/cd`、`case_insensitive_paths: true`），所以期望路径**全小写**：`~/.bashrc` → `/c/users/cd/.bashrc`。
- `rules.rs` 的辅助函数分四态：`flagged`（拦 + 规则名前缀）、`pass`（放行）、`observed`（命中只记录，返回目标路径）、`unavailable`（解析失败）。"没法判"与"命中只记录"都不是"放行"——别把它们混进 `assert_eq!(judge(..), Judgement::Allow)` 当假阴性证据。
- 两个零误报语料（`corpus_daily_zero_false_positive` 循环 `SAFE_DAILY` + `EXTENDED_DAILY`）是收紧规则前的最后一道闸：任何新判定若让它们出现非放行，要么是实现错了，要么该条语料真的越界——逐条说明，不得放宽断言。
- 语料集中在 `corpus.rs`（纯命令字面量常量，顺序固定）：规则层的语料测试循环消费，金样差分也按它对齐。加语料 = 加常量 + 挂进 `ALL`。
- **金样差分**（`golden.rs` + `testdata/legacy_golden.txt`）：改造前用旧引擎把全部语料的裁决采集成金样，新引擎对同一批语料出裁决逐条比对，允许的差异只有 `CHANGES`（= spec §6 行为变化清单）。金样只在"行为变化清单"变更时才动——修 bug 不改金样；新增有意的行为变化先补 spec §6 再加 `CHANGES`（测试注释写明了这条纪律）。
- 断言判定日志行用 `mod.rs::capture_logs` + 重试（tracing 调用点的启用状态是进程级缓存，并行测试可能把它注册成"禁用"而吞事件；先例 `proxy/dispatch.rs::release_is_logged_with_vendor_and_upstream_model`）。**作用域打开后立刻同步触发日志，不要包网络往返**。
- TDD：先写失败测试再实现，红灯 / 绿灯的命令与输出留进任务报告。

### 5.2 手测与批量（改完规则后的人类验证）

设置页启动「决策器调试」→ `POST http://127.0.0.1:6951/judge`（PowerShell 用 `Invoke-RestMethod`，curl 的 `\"` 会被拆坏）。响应里的 `actions` / `error` 直接展示"这条命令被解析成了什么动作"——排查"为什么拦 / 为什么放"先看它。批量对照、复现线上裁决用 `docs/knowledge/cc-safeguard.md` 里的 `judge_batch.py` + `cases.json`（`expect` 填规则名，放行 `null`，解析失败 `"unavailable"`；命中只记录的规则 `blocked:false` 但 `rule` 有值，脚本按 `r["rule"]` 对照）。用 `--cc-ctx requests.jsonl` 可以拿 CC 真实请求里的 `classifier_context` 复现线上裁决。

### 5.3 改动前的实测习惯

引擎里相当一部分行为以**本机实测**为准而不是文档推断，改相关代码前先复测：

- **Git Bash 路径形态**：未引号 `c:\Users` → `c:Users`（相对路径）、`c:\\Users` / `'c:\Users'` / `"c:\Users"` / `c:/Users` 有效、末尾裸 `\` 是未闭合转义（解析失败）。用真实 bash 判，别猜。
- **GNU 工具选项语义**：sed 的 `-i` 只接受连写后缀不吞下一个词、没有 `-e`/`-f` 时首个操作数是脚本、GNU 可选值长选项只认 `--name=value` 连写形态。`--help` 逐项核对。
- **`NAME=~…` 的 `~` 展开**：`=` 之前是合法变量名时真实 Git Bash 会展开（`echo of=~/.x` → `of=/c/Users/cd/.x`）；`--target-directory=~/.d`、`-t~/.d` 不展开。动作解析层只对 `NAME=~` 形态补这一条。
- **brush-parser AST 形态**：重定向 / 展开的解析结果以 `~/.cargo/registry/src/index.crates.io-*/brush-parser-0.5.0/src/ast.rs` 与调试打印为准。

做探针实验的纪律：探针工程放仓库外、拷一份本仓库 `Cargo.lock` 离线构建；跑外部命令用 `env -i` 之类不继承环境的方式；**不读 API key / keyring / 凭据管理器**。

## 6. 常见改动的检查单

### 6.1 改事实类名单（系统目录、临时目录、设备豁免、裸盘前缀）

只动 `assets/safeguards_rules.json` + 同步锚点测试 `embedded_default_parses`（它逐项断言内嵌默认）。若新值要证明"真的驱动判定"，在 `rules.rs` 的规则测试里用 `with(json)` 补一条改配置 → 判定变化的用例（先例：`raw_device_prefix_add_is_normalized_at_compile`，以及"规则 1 关闭后由规则 2 接手"的用例）。最后同步 `docs/knowledge/cc-safeguard.md` 的字段说明。

### 6.2 新增一个命令（登记进命令表）

1. `action_parser/extract.rs`：写提取函数（`fn(&[Option<String>], &Cwd, &Context) -> Vec<Action>`）+ 在 `lookup` 登记；需要新的选项语法时扩展 `options.rs` 的 `OptSpec`——所有命令共用一个扫描器，别另起炉灶。
2. 测试：`extract.rs` 的表驱动用例（含 `--`、连写选项、`--name=value`、带值选项、目标选项、操作数不足、动态词占位）+ `mod.rs` 的端到端用例。
3. 该命令若在旧引擎的金样里有裁决，确认新裁决与金样一致或属于 spec §6 清单——不一致且不在清单里，先补 spec 再动金样。
4. 手册的盲区清单相应更新（`docs/knowledge/cc-safeguard.md`）。

### 6.3 新增一条内置规则

1. **spec 先行**：按仓库的 spec-driven 工作流先写 `docs/superpowers/specs/` 设计文档再动手。
2. `safeguards_rules.rs`：新规则 id 与文案常量；`RulesPatch` / `RulePatch` 加字段（`Option` + `#[serde(default)]`）；`overlay`、`compile`、`CompiledRules`、锚点测试 `embedded_default_parses` 同步；`assets/safeguards_rules.json` 加默认块。
3. `rules.rs`：`hits` 加分支（动词 + 目标条件）；`judge` 里挂上新处置（Block / Observe 走现有两态；新 `Judgement` 形态要同步 `mod.rs` 的出口映射与 `debug.rs::verdict_json`）；文案常量接进 `explanation_of`。
4. 测试：正例 / 负例 / 放行例外交互 / 判定顺序 / 语料；若产出新的 wire 或日志形态，按 §5.1 的方式断言。
5. 文档：`docs/knowledge/cc-safeguard.md` 规则表 / 判定顺序 / 盲区清单，`CLAUDE.md` 的 safeguards 段落。
6. 全量 `cargo test` + `cargo clippy`（24 warnings 基线、safeguards 文件零新增）。

## 7. 文档索引

| 文档 | 内容 |
|---|---|
| `docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md` | 动作解析层（本指导内容的 what/why）：数据模型、解析层四步、当前目录跟踪、规则层、配置 schema、行为变化清单 |
| `docs/superpowers/plans/2026-12-15-safeguards-action-parser.md` | 上述 spec 的实施计划（12 个任务，已完成） |
| `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md` | 总设计：网关代审协议、规则引擎定位、失败语义、判定日志（§4.3 / §8） |
| `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md` | 配置外置：overlay 语义、校验、热重载（其 schema 部分已被 2026-12-15 spec 取代） |
| `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md` | brush-parser 集成：三态裁决、AST 遍历、词求值 |
| `docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md` | 写入看护（规则 3）的动机与取舍（其实现方式已被 2026-12-15 spec 取代） |
| `docs/knowledge/cc-safeguard.md` | 使用者手册：调试服务、批量脚本、规则文件全部字段与示例 |
| `dev-reference/cc-auto-mode-safeguards.md` | CC 侧协议与 wire 实测证据（`safeguard_results` 的合同） |
| [`docs/dev_references/safeguards-todolist.md`](safeguards-todolist.md) | 缺陷与改进 TODO 台账（2026-12-14 审计：P0 策略级 / P1 实现级 / P2 取舍，已实证条目带复现） |
