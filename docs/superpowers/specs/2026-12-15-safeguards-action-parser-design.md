# 内置决策器「动作解析层」设计（`action_parser`，规则只读动作）

- 日期：2026-12-15
- 状态：已实现（2026-12-16，实施计划 12/12 任务完成）
- 上游 spec：
  - `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md`（网关代审、四态裁决、失败语义）
  - `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md`（brush-parser 语法解析与词求值）
  - `docs/superpowers/specs/2026-12-09-safeguards-write-guard-design.md`（写入看护规则 3）
- 取代：`2026-12-04-safeguards-rules-config-design.md` 的配置 schema（正则规则与语法表不再存在），
  以及 `2026-12-08` / `2026-12-09` 中规则层的实现方式与判定顺序。wire 格式、判定日志、失败语义不变。
- 缺陷来源：`docs/dev_references/safeguards-todolist.md`

## 0. 问题与目标

### 问题

现有内置决策器让规则直接面对"命令名 + 参数词列表"，由此产生三类问题（均有实测，见缺陷台账）：

1. **同一件事有多套写法。** 删除靠一张命令名单，写入靠一张带选项语法的表，重定向另走一条路，`dd`
   的 `of=` 又单独写一段。新增一条规则要重新理解参数解析；新增一个命令要懂所有规则。
2. **规则各看各的，中间留缝。** `mv` 只被当成写入命令，源端（实际被删除的位置）无人看；
   `dd of=<普通文件>` 在规则 1 和规则 3 之间掉空；`cd` 之后的相对路径仍按进入命令时的目录解析。
3. **参数语法放在配置里，但配置只能表达一种语法族。** `键=值`、子命令、`find -delete` 这类形态
   表达不了，每加一种都要同时改配置格式和解析算法。

### 目标

- 在 `bash_ast` 与规则之间新增**动作解析层** `action_parser`：把一条 Bash 命令解析成**动作**列表。
  一个动作 = **动词 + 目标**（动词：读、写、删；目标：解析后的绝对路径，或"未知"）。
- 规则只读动作，不再接触命令名和参数。
- 语法解析与"哪个命令用哪种语法"全部放在代码里；配置只保留策略与事实类名单。
- v1 不提供正则：规则与放行例外只有结构化一种写法。

### 非目标

- 新增规则类别或新动作。读动作在 v1 没有任何规则使用；发送、下载、远端变更等留待各自的 spec。
- 非 Bash 工具（Edit / Write / NotebookEdit 等）。（2026-12-24 注：这三个工具已由独立的编辑工具前端 `edit_tools.rs` 接入判定，见 `2026-12-24-safeguards-edit-tools-design.md`；本 spec 仍只管 Bash。）
- 用别的语言写的代码（`python -c`、`powershell -Command`、`cmd /c`）、编码过的载荷
  （`base64 -d | bash`）、变量里或文件里的代码（`bash -c "$CMD"`、`bash x.sh`、`source x.sh`）。
  这些场景 v1 一律不产出动作。
- 其余已知缺陷不带入本次改造，见 §11。

### 范围约束

行为零变化。唯一的例外是"按模型如实解析后自然消失"的缺陷，全部列在 §6，每条以测试钉住。

## 1. 总体结构

```
Bash 命令
  │  action_parser::parse_actions(src, ctx) → Actions
  │    bash_ast::parse_bash（不变；语法错 → Actions.error）、归一化、重定向、
  │    按命令名分派、展开执行类命令、跟踪当前目录、解析路径
  ▼
rules::judge(actions, policy, ctx) → Judgement
  │  规则 1：Delete 落在灾难位置，或 Write 落在裸设备      → 拦
  │  规则 2：Delete 落在信任目录外                          → 拦
  │  规则 3：Write 落在信任目录外                           → 只记
  │  目标未知的动作跳过
  ▼
四态裁决（Allow / Block / Observe / Unavailable）→ 现有 wire 输出与判定日志，均不变
```

判定是纯函数：零 IO、零 async、不执行命令。

## 2. 数据模型

```rust
/// 动词
enum Op { Read, Write, Delete }
// 2026-12-21 起另有 Mkdir：目标是被创建的目录的写入（bash 的 mkdir / install -d，PS 的
// mkdir / md / New-Item -ItemType Directory）。规则层与 Write 同等对待，只差规则 3 拦下它时
// 理由里多一句"临时目录请用系统临时目录"的指引。

/// 目标
enum Target {
    Path(String),   // 解析后的绝对路径（归一化形态，见 §3.5）
    Unknown,        // 求不出来：未知变量、命令替换、当前目录未知……
}

/// 一个动作 = 动词 + 目标
struct Action { op: Op, target: Target }

/// 一条 Bash 命令解析出的全部动作
struct Actions {
    actions: Vec<Action>,          // 纯平铺，整条命令的所有动作按出现顺序
    error: Option<&'static str>,   // 解析过程中遇到的"无法判定"（见 §3.7）
}

/// 入口：源码 + 上下文 → 动作（语法解析在内部完成）
fn parse_actions(src: &str, ctx: &Context) -> Actions;
```

`Context` 是 CC 的 `classifier_context`：`live_cwd`、`home_dir`、`trusted_directories`、
`case_insensitive_paths`。

`Target` 将来增加非路径的变体（网址、远端资源）即可支持新动作，`Action` 与规则的结构不变。

## 3. 动作解析层

对 AST 里的每一条简单命令依次做四步：归一化、处理重定向、按命令名分派、解析路径。子 shell、`if`、
`for`、`case`、函数体、`$(…)` 里的命令同样被访问并走这四步。brush 只解析、不执行，所以所有分支
都会被解析（任何一个分支里的动作都要被看到）。

### 3.1 归一化

剥掉赋值前缀（`VAR=x cmd`）和包装命令及其选项，得到真正的命令名与参数。包装命令表在代码里，
沿用现有内容，另加 `builtin`（否则 `builtin cd …` 能绕开当前目录跟踪）：

| 包装命令 | 带值短选项 | 带值长选项 | 选项后的位置参数 |
|---|---|---|---|
| `sudo` | `aCcCDghpRrTtUu` | user, group, host, chroot, chdir, role, type, class, close-from, prompt, command-timeout, other-user | 0 |
| `doas` | `Cu` | — | 0 |
| `env` | `CSu` | chdir, split-string, unset, argv0 | 0 |
| `command`、`builtin`、`nohup` | — | — | 0 |
| `exec` | `a` | — | 0 |
| `time` | `fo` | format, output | 0 |
| `nice` | `n` | adjustment | 0 |
| `timeout` | `ks` | kill-after, signal | 1 |

命令名归一不变：取路径末段、转小写、去 `.exe`。包装命令的选项区跳过了动态词、其后又出现静态词
（对不齐）时记入 `error`，与现状一致。

**包装命令的写入目标选项（P1-5，2026-12-17 增补）。** 包装命令自己的选项里值为写入目标的那种
产出 `Write` 动作，按进入命令时的当前目录解析（与重定向同一规则）。包装表各条目增加
`write_short` / `write_long` 两个字段，目前只有 `time` 用（`-o` / `--output`）。注意：裸 `time`
是 bash 保留字、不支持 `-o`（真实 bash 里 `time -o f ls` 报 `-o: command not found`，不写文件；
brush 把它折进 Pipeline 的 timed 标志）；`time` 作为**词**出现（路径调用 `/usr/bin/time`、经
`sudo` / `env` 等包装命令）才真正走到包装剥离并写文件。

### 3.2 重定向

| 形态 | 动作 |
|---|---|
| `>` `>>` `>\|` `<>` `&>` `&>>` | `Write(目标)` |
| `>& word`，`word` 不是纯数字也不是 `-` | `Write(目标)` |
| `<`，以及 `<& word`（`word` 不是纯数字） | `Read(目标)` |
| `<&n` `>&n` `>&-`、heredoc、here-string | 不产出 |
| `<(…)` `>(…)` | 不产出；里面的命令继续解析 |

挂在复合命令或函数定义上的重定向按同样的规则产出。`exec > f` 产出 `Write(f)`。

### 3.3 命令登记表

未登记的命令不产出任何动作。通用约定：以 `-` 开头的词是选项，`--` 之后全是操作数；短选项可连写；
长选项可写 `--name=value`；每个提取函数声明哪些选项带值（其值不是操作数）、哪些选项的值是目标。
求不出值的词（未知变量等）仍占一个操作数位置，产出 `目标未知` 的动作。

| 命令 | 产出 |
|---|---|
| `rm`、`rmdir`、`shred`、`unlink` | 每个操作数 → `Delete` |
| `mv` | 带 `-t DIR` / `--target-directory[=]DIR`：`DIR` → `Write`，其余操作数 → `Delete`；否则操作数 ≥ 2 个时末位 → `Write`、其余 → `Delete` |
| `cp` | 同 `mv` 的形状，源是 `Read` |
| `install` | 同 `cp`；带 `-d` 时每个操作数 → `Mkdir`（2026-12-21 起；此前是 `Write`） |
| `ln` | 带 `-t DIR` 时 `DIR` → `Write`；否则操作数 ≥ 2 个时末位 → `Write`（创建的是链接，源不被读） |
| `tee`、`touch`、`truncate` | 每个操作数 → `Write` |
| `mkdir` | 每个操作数 → `Mkdir`（2026-12-21 起；此前是 `Write`）——建目录 |
| `sed` | 带 `-i` / `--in-place`：每个文件操作数 → `Read` + `Write`（脚本已由 `-e` / `-f` 给出时，否则首个操作数是脚本）；不带时文件操作数 → `Read` |
| `dd` | `if=X` → `Read(X)`，`of=X` → `Write(X)` |
| `curl`、`wget` | 目标选项的值 → `Write`（P1-4，2026-12-17 增补）：`curl -o` / `--output[=]`、`wget -O` / `--output-document[=]`；`-o -` / `-O-` 是 stdout、`curl -O` 远程名落 cwd 路径不可知，均不产出；URL 操作数是读，不产出 |
| `mkfs*`（前缀） | 每个操作数 → `Delete`（整盘抹掉） |
| `format` | 形如 `X:` 的操作数 → `Delete(盘符根 /x)` |
| `cd`、`pushd`、`popd` | 不产出动作，更新当前目录（§3.6） |

删除类命令的两个细节沿用现状：操作数末尾的 `*` 去掉（`/*` 即根、`~/*` 即主目录）；裸盘符 `C:`
按盘符根处理。

`del`、`rd`、`Remove-Item` 不在登记表里：它们是 cmd 与 PowerShell 的命令，在 Bash 工具的环境里不存在。

读命令（`cat`、`ls`、`grep` 等）v1 不登记：没有规则使用读动作。`cp` 的源、`dd` 的 `if=`、读重定向
是顺带产出的。纯读命令的提取函数等有规则需要时再加。

每个命令是一个小函数，共用一个选项扫描器（`options.rs`）。

### 3.4 执行类命令的展开

执行是处理步骤，不是产出。看得见的 bash 代码直接展开内联，动作并入当前列表：

| 形态 | 处理 |
|---|---|
| `sh` / `bash` / `dash` / `zsh` / `ksh` / `ash` / `mksh` 的 `-c '脚本'` | 脚本作为源码递归解析（嵌套深度 +1）；脚本里的未知变量保留原切片再解析 |
| 同上，没有 `-c` 也没有脚本文件操作数（或显式 `-s`） | heredoc 正文就是脚本，递归解析 |
| `env -S "串"` / `--split-string[=]` | 合成 `env <串> <尾部实参>` 后递归解析；串里含 env 专有转义时记入 `error` |
| `eval 参数…` | 全部参数静态可求值时，用空格拼接后作为脚本递归解析（在当前 shell 作用域内）；否则不产出，且当前目录置未知 |
| `source` / `.` | 不产出；当前目录置未知 |
| 脚本在文件里（`bash x.sh`、`./run.sh`） | 不产出；当前目录不变（在子进程里运行） |
| 别的语言、编码过的载荷、变量里的代码 | 不产出 |

嵌套深度上限 4 层，超限记入 `error`，与现状一致。shell 选项区的处理沿用现有逻辑：选项区有动态词
或有不认识的长选项时记入 `error`。

### 3.5 路径解析

每个操作数走四步，前三步沿用现有逻辑：

1. **求值。** 去引号与转义，展开 `~`、`~+`、`$HOME`、`${HOME}`、`$USERPROFILE`、ANSI-C 引号。
   遇到未知变量、`$(…)`、算术展开、`~user`、`~-`、`~N` 即为未知。
   实参里 `NAME=~…` 这种 `=` 之前是合法变量名的写法（如 `dd of=~/.bashrc`），`=` 之后的 `~` 也按
   主目录展开——与 Bash 一致；brush 的词求值不做这一步，由解析层补上。
2. **统一写法。** `X:\…`、`X:/…` → `/x/…`（第 3 个字节必须是 `/` 或 `\`，否则是相对路径）。
   `\\` 开头一律按绝对路径处理（P1-3，2026-12-17 修复）：UNC `\\host\share\…` 与设备命名空间
   `\\.\…` → `//…` 形态（经第 4 步段折叠成 `/host/share/…`，与真实 git-bash realpath 实测一致）；
   verbatim `\\?\C:\x` 剥前缀后按盘符、`\\?\UNC\host\share` 剥前缀后按 UNC。
3. **拼当前目录。** 绝对路径不变；相对路径拼上跟踪到的当前目录；当前目录未知即为目标未知。
4. **折叠。** 处理 `.` 与 `..`，越过根的 `..` 停在根；`case_insensitive_paths` 为真时折叠大小写。

与现状相同：不解析符号链接。UNC 与 `\\?\` 形态已由 P1-3 修复（见第 2 步）；`\\.\` 设备
命名空间同样转绝对路径，但归一化后是 `/physicaldrive0` 形态，`raw_device_prefixes` 里的
反斜杠前缀 `\\.\physicaldrive` 匹配不到它（该配置项自重构后即匹配不到任何路径，待清理）。

### 3.6 当前目录跟踪

解析层随身携带一个**当前目录**：`Known(路径)` 或 `Unknown`，另有一个目录栈。初始为 `live_cwd`
（缺失或无法解析时为 `Unknown`）。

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

`cd` 与 `pushd` 的选项（`-L`、`-P`、`--` 等）被跳过；除 `-` 之外以 `-` 开头的词都不是目录。

"会改目录的函数"指同一条命令里此前定义的、函数体内含有上表任一命令的函数；以静态命令名匹配。
`cd P` 总能把状态从 `Unknown` 恢复成 `Known`。

**包装命令改目录。** `env -C DIR cmd`、`env --chdir[=]DIR cmd`、`sudo --chdir[=]DIR cmd` 会让被
包装的命令在 DIR 里运行：**被包装命令的实参**里的相对路径按 DIR 解析，DIR 求不出来就是目标未知。
外层的当前目录与目录栈都不变。重定向目标是个例外：bash 在 fork/exec 之前就以调用方 shell 的当前
目录打开重定向文件，所以挂在命令行上的重定向目标始终按外层当前目录解析，不按包装命令的改目录。

**作用域。** 按 bash 的实际语义：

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

### 3.7 失败与部分结果

以下情况记入 `Actions.error`（只记第一个），解析在其余分支继续进行，已经得到的动作全部保留：
brush 报语法错、嵌套超过 4 层、包装命令选项区词法失败或对不齐、`env -S` 拆分串有歧义、shell 的
选项区定位不到脚本词。

这样 `rm -rf /etc; sh -c 'rm -rf "'` 仍然判拦截，而不是因为后半句有问题整条变成"无法判定"
（与现状的优先级一致：拦 > 无法判定）。

## 4. 规则层

### 4.1 三条规则

每条规则 = 动词 + 目标条件 + 处置。规则对每个动作独立判断，`Target::Unknown` 的动作跳过。

| 规则 | id | 动词 | 目标条件 | 默认处置 |
|---|---|---|---|---|
| 1 | `catastrophic_delete` | `Delete` | 文件系统根、盘符根、主目录本身、`sys_dirs` 之内、裸设备前缀；临时目录豁免 | 拦 |
| | | `Write` | 裸设备前缀 | 拦 |
| 2 | `outside_trusted_delete` | `Delete` | 不在信任目录与临时目录之内 | 拦 |
| 3 | `outside_trusted_write` | `Write` | 不在信任目录、临时目录、`write_exempt_paths` 之内 | 只记 |

- "之内" = 等于该路径，或以该路径加 `/` 为前缀。比较的都是 §3.5 的归一化形态，配置里的路径同样归一。
- 信任目录 = `trusted_directories.primary.resolved[]` + `additional[]`，全缺失时以 `live_cwd` 兜底；
  单条目解析失败（空串 / 非字符串）只跳过该条目（P1-6，2026-12-17 修复，原为整组判 None）；
  条目全部无法解析时规则 2、3 跳过（证不出"在外"就不判）。
- 临时目录 = `temp_dirs` + `<home_dir>/<home_relative_temp_dirs>`。规则 1 的临时目录豁免沿用现状
  （`/var/tmp/x` 落在系统目录 `/var` 下，但删临时目录不是灾难动作）。
- 裸设备前缀匹配不区分大小写：目标转小写后做前缀匹配。
- **设备豁免优先于裸设备条件。** 前缀 `/dev/` 同样匹配 `/dev/null` 这类设备文件；落在
  `write_exempt_paths` 之内的路径先被排除，不算写裸盘——`2>/dev/null` 不是灾难动作。
- 三条规则的说明文案固定在代码里，沿用现有英文文案。

### 4.2 放行例外

结构化列表，每项是"动词 + 路径前缀"：

```json
{ "op": "delete", "paths": ["/var/cache/myapp"] }
```

动词相同、且目标路径等于任一前缀或以其为前缀（带 `/`）的动作，对所有规则豁免。前缀按 §3.5 归一。
不再有正则形式的放行，也不再有按命令名的放行。

### 4.3 判定顺序

1. 去掉命中放行例外的动作。
2. 其余动作按出现顺序逐个过规则 1、2、3；任一规则命中"拦"立即返回 `Block`（即先命中的动作、
   先执行的规则决定拦截理由）。
3. 没有拦截，但 `Actions.error` 有值：返回 `Unavailable("error")`。
4. 否则有规则 3 命中：返回 `Observe`，带上第一个命中动作的目标路径。
5. 否则 `Allow`。

优先级与现状一致：拦 > 无法判定 > 只记 > 放行。

> **2026-12-21（晚）起**：整条命令解析失败（`Actions.error`）也**放通**——第 3 步不再返回 `Unavailable`，
> 改为照常走第 4 步（有只记录命中 → `Observe`，否则 `Allow`）；优先级变为 拦 > 只记录 > 放行。
> `Judgement::Unavailable` 已移除。详见 §6 的 2026-12-21（晚）注。

## 5. 配置 schema

规则文件名不变（内嵌默认 `src-tauri/assets/safeguards_rules.json`，用户覆盖
`<app_data>/custom_safeguards_rules.json`）。schema 缩减为策略与事实类名单：

```json
{
  "version": 1,
  "rules": {
    "catastrophic_delete":    { "enabled": true, "on_hit": "flag" },
    "outside_trusted_delete": { "enabled": true, "on_hit": "flag" },
    "outside_trusted_write":  { "enabled": true, "on_hit": "log" }
  },
  "allow": [],
  "sys_dirs": [],
  "temp_dirs": [],
  "home_relative_temp_dirs": [],
  "write_exempt_paths": [],
  "raw_device_prefixes": []
}
```

- `on_hit` 取 `flag`（拦）或 `log`（只记），即原来的 `action`。改名是为了不让 `action` 在同一个
  子系统里同时表示"要执行的操作"和"命中后的处置"。
- 各名单的默认值沿用现有内容（系统目录、临时目录、设备豁免路径、裸盘前缀），上例中的空数组只是
  占位示意。
- 删除的字段：`builtin_engine` 下的 `head_keywords`、`wrappers`、`delete_commands`、
  `write_commands`、三条规则的 `explanation`，以及 `allow_rules` 与正则 `rules`。
- 覆盖语义沿用现状：用户文件稀疏；名单给数组即整体替换，给 `{"add":[…],"remove":[…]}` 即增量；
  规则字段逐项覆盖；未知键忽略；校验失败整份拒绝并点名字段；坏文件不替换当前生效的规则。

## 6. 行为变化清单

改造后裁决与现状不同的全部条目。每条以测试钉住。

| 命令 | 现状 | 改造后 | 来源 |
|---|---|---|---|
| `mv /etc/hosts /tmp/hosts.bak` | 放行 | 拦（`catastrophic_delete`） | 移动的源端按删除判 |
| `mv /c/Users/cd/Pictures ./pics` | 放行 | 拦（`outside_trusted_delete`） | 同上 |
| `dd if=/dev/null of=~/.bashrc` | 放行、无日志 | 只记录 | `dd` 的 `of=` 进入写入看护 |
| `eval 'rm -rf /etc'` | 放行 | 拦（`catastrophic_delete`） | 字面量 `eval` 展开 |
| `cd /etc && rm -rf hosts` | 放行 | 拦（`catastrophic_delete`） | 跟踪当前目录 |
| `cd / && rm -rf etc` | 放行 | 拦（`catastrophic_delete`） | 同上 |
| `(cd /etc && rm -rf hosts)` | 放行 | 拦（`catastrophic_delete`） | 同上 |
| `env -C / rm -rf etc` | 放行 | 拦（`catastrophic_delete`） | 包装命令改目录 |
| `sudo --chdir=/ rm -rf etc` | 放行 | 拦（`catastrophic_delete`） | 同上 |
| `builtin cd /etc && rm -rf hosts` | 放行 | 拦（`catastrophic_delete`） | 新增 `builtin` 包装命令 |
| `cd ~/.ssh && echo x > authorized_keys` | 放行 | 只记录 | 跟踪当前目录 |
| `cd $X && rm -rf ../y` | 拦（`outside_trusted_delete`） | 放行 | 跟不了的 `cd`，目标未知 |
| `echo x > /dev/sda` | 只记录 | 拦（`catastrophic_delete`） | 规则 1 的"Write 落在裸设备"对来源一视同仁 |
| `install -d ~/.a ~/.b` | 记 `~/.b` | 记 `~/.a` | 提取函数按实际情况产出两个写入 |
| `del /s /q 'C:\'`、`rd /s /q "C:\\"`、`Remove-Item -Recurse -Force C:\` | 拦 | 放行 | 不在命令登记表里 |

> 2026-12-21 起规则 3 的默认处置由只记录改为拦截：上表"改造后"为"只记录"的两行
> （`dd of=~/.bashrc`、`cd ~/.ssh && echo x > authorized_keys`）与 `install -d ~/.a ~/.b` 现在是拦
> （`outside_trusted_write`；`install -d` 的两个动作动词是 `Mkdir`）。"现状"列里的"只记录"指旧引擎
> 当时的默认处置。金样差分固定用"规则 3 = log"的策略跑，不受默认值变化影响（`golden.rs` 注释）。

> **2026-12-21（晚）行为变更——整条命令解析失败也放通**（用户裁定）：`Actions.error` 不再产生单独的
> "无法判定"裁决（`Judgement::Unavailable` 已移除），按"目标求不出来"同等处置**放通**（`Allow`；
> 解析失败前已记录的只记录命中照常带出为 `Observe`；拦截命中在先照常 `Block`）。语料里原有 27 条
> 记 `Unavailable:error` 的命令（未闭合引号、残缺管道 / `if` / `else` / `elif`、末尾裸 `\`、包装命令
> 选项区对不齐、shell 选项区动态词 / 定位不到脚本词、`env -S` 专有转义、内层语法错）现在一律
> `Allow`，已列入 `golden.rs::CHANGES`；规则层由 `parse_failure_passes_through` 钉着。后果：这些命令
> 不再被拦、也不留日志行——其中纯 Bash 语法错本身也不会执行，但超深嵌套、选项区对不齐、`env -S`
> 转义、PS 语法包缺口、动态调用目标（D-3）等**真实可执行**的形态从此不经判定直接执行（盲区清单相应
> 扩大；台账 P0-9 的"不透明载荷放行"面随之扩大）。`unavailable` 裁决只剩截断的 tool call
> （`truncated`）与模型判定失败（served / specified 档，当前停用）。

`cd $X && rm -rf ../y` 这一条是放宽：现状的拦截来自"按进入时的目录解析"的偶然结果，与
`rm -rf $X/../y` 放行是同一类情况。将来若要收紧，可让解析层跟踪 `X=/path; cd $X` 这类字面量赋值。

**非默认配置或仅规则名不同的差异**

- 规则 1 被禁用时，`mkfs.ext4 /dev/sda1` 从放行变为拦（`outside_trusted_delete`）。
- `rm` 删除 `/dev/` 下的设备文件（如 `rm -rf /dev/sda`）仍然拦，规则名从 `outside_trusted_delete`
  变为 `catastrophic_delete`。
- 名单（系统目录、临时目录、放行例外等）里写了根 `/` 时，现在涵盖一切路径。旧实现用"`/` + `/`"
  拼前缀，永远匹配不上，等于没写。默认名单里没有 `/`，只影响自定义配置。

## 7. 对外输出

- **wire**：不变。`Observed` 与 `NotFlagged` 在 wire 上同为 `not_flagged`。
- **判定日志**：字段与格式不变（规则名、工具名、命中只记录规则时的目标路径、命令摘录）。
  （2026-12-21 起改为一条 tool call 至多一行、固定五键 `judge/tool/outcome/hits/command`、`hits` 为
  `rule:action:target` 三元组列表，只记命中规则与 `unavailable`——见 2026-12-01 spec §8 注。）
- **调试服务**：`POST /judge` 的响应增加 `actions`（动词与目标的列表）与 `error`，用于直接查看
  "这条命令被解析成了什么动作"。

## 8. 代码布局与迁移

```
src-tauri/src/proxy/safeguards/
  mod.rs                wire、日志、分发（不变）
  bash_ast.rs           brush 解析、词求值；遍历器改为 `Visitor`（`simple` / `fail` / `enter` / `leave` / `function`）
  action_parser/        ← 新增：动作解析层
    mod.rs              类型定义、`Context`、`parse_actions` 入口、解析器（实现 `Visitor`，当前目录的作用域）
    normalize.rs        剥赋值前缀与包装命令（原 strip_wrapper_words 一族）
    options.rs          公用选项扫描器
    extract.rs          命令登记表与各命令的提取函数
    shell.rs            定位 shell 的脚本（-c、heredoc、脚本文件）
    resolve.rs          路径解析
  rules.rs              ← 新增：三条规则、放行例外、判定顺序
  safeguards_rules.rs   配置：解析、合并、校验、热重载（schema 缩减）
  debug.rs              /judge 响应增加 actions 与 error（§7）
  corpus.rs、golden.rs、testdata/legacy_golden.txt   ← 新增（仅测试）：语料与新旧引擎差分
  stream.rs、prompt.rs  不变
```

`builtin.rs` 拆成 `action_parser/` 与 `rules.rs` 后删除。新旧引擎依赖不同的配置类型，无法在同一份
代码里并存，所以差分这样做：改造前先用旧引擎把全部语料的裁决采集成一份金样文件
（`testdata/legacy_golden.txt`），切换后新引擎对同一批语料出裁决，逐条比对，允许的差异只有 §6。
本功能尚未发布，不需要兼容旧的配置文件格式。

## 9. 测试

- **提取函数**：表驱动的纯函数测试，一条命令对应它应产出的动作（§3.3 每一行，含 `--`、连写选项、
  `--name=value`、带值选项、目标选项、操作数不足、动态词）。
- **动作解析层**：重定向（§3.2 每一行）；执行类命令的展开（§3.4 每一行，含深度上限）；当前目录
  （§3.6 两张表的每一行各一个用例，另含"恢复为 Known"、包装命令改目录、会改目录的函数）；
  失败与部分结果（§3.7）。
- **规则**：三条规则各自的正例与反例；放行例外；判定顺序的四种结局。
- **零回归**：现有的两个日常语料（`safe_daily_corpus_zero_false_positive`、
  `extended_daily_corpus_parses_clean`）与绕过矩阵全部保留，只有 §6 的条目改期望值。
- **差分测试**：改造前用旧引擎把全部语料的裁决采集为金样；切换后新引擎对同一批语料出裁决，
  断言与金样逐条一致，允许的差异只有 §6 列出的条目。
- **配置**：解析、合并、校验、热重载的测试按新 schema 改写。
- **调试服务**：响应里的 `actions` 与 `error`。

## 10. 文档同步

- `docs/dev_references/builtin-decider.md`：分层、判定流程、不变量按本 spec 重写。
- `docs/knowledge/cc-safeguard.md`：规则文件字段（正则规则与语法表已移除，放行例外改为结构化）、
  盲区清单、调试服务响应。
- `CLAUDE.md` 的 safeguards 段落。
- `docs/dev_references/safeguards-todolist.md`：本次解决的条目标注并勾销。

## 11. 已知限制与后续

**v1 不处理、维持现状**

- 目标未知的动作一律跳过（`rm -rf $D`、`cd $X` 之后的相对路径）。以后若要"删除 + 目标未知就转
  人工"，是规则层的一处改动。
- 读命令不产出动作；没有读、外传、远端变更、系统状态相关的规则。
- 别的语言的代码、编码过的载荷、变量里或文件里的代码不产出动作。
- 不解析符号链接；alias 不展开；`xargs`、`find -exec` / `-delete`、间接写入（`cargo build` 等）
  看不到。
- 非 Bash 工具不判。（2026-12-24 注：`Write` / `Edit` / `NotebookEdit` 已判，见 `2026-12-24-safeguards-edit-tools-design.md`。）

**不在本次范围、各自单独处理**（台账编号）

- P1-1：双引号内 `$(…)` 深括号嵌套导致栈溢出、进程 abort。与本次重构无关，应先行单独修复。
- P1-3：UNC 与 `\\?\` 形态的路径被当成相对路径。
- P1-4、P1-5：`curl -o` / `wget -O`、`time -o FILE` 的写入。动作解析层落地后，`curl` / `wget`
  只需各加一个提取函数。
- P1-6：信任目录里有一个条目解析失败，规则 2、3 整体跳过。
- P0-1、P0-2、P0-3、P0-4 ~ P0-13：策略级缺口，各自立项。

**本 spec 顺带解决的台账条目**

P0-14（移动的源端）、P1-2（`cd` 跟踪，含 `env -C` / `sudo --chdir`）、`dd of=<普通文件>` 无日志、
P0-12 中的"重定向写裸盘只记录"、P2-1（正则放行连灾难删除一起豁免，正则放行已不存在）、
P2-2（字面量 `eval`）、`install -d a b` 只记最后一个目录。
