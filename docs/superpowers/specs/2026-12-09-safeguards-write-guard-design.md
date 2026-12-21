# 内置决策器「写入看护」规则设计（`outside_trusted_write`，先只记录）

> **2026-12-21 更新**：默认处置已由 `log` 改为 **`flag`**——项目外的写一律不放行，白名单 = 信任目录 /
> 系统临时目录 / 设备豁免 / `allow` 例外（裁定依据：本机约 3400 条裁决里项目外写只出现过 1 次，
> 且是越界的 `~/slwm-base-*`；其余临时物全部落在系统临时目录）。下文"默认只记录 / 观察期 / 灰度"的
> 表述是本 spec 落地时的设计，保留作历史记录；现行契约以 `docs/dev_references/builtin-decider.md`
> 的规则表与 `docs/knowledge/cc-safeguard.md` 为准。同日新增动词 `Mkdir`（目标是被创建的目录的写入），
> 与 `Write` 同等对待，项目外建目录被拦时换成建目录专用的理由（`OUTSIDE_TRUSTED_MKDIR_EXPLANATION`，
> 含临时目录指引）；
> 规则设回 `log` 时仍是本文描述的只记录行为。

- 日期：2026-12-09
- 状态：已实现
- 上游 spec：
  - `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md`（§4.3 规则引擎、§8 判定日志）
  - `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`（配置覆盖语义）
  - `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md`（Bash AST 解析、`Judgement` 三态）
- 测试与使用文档：`docs/cc-safeguard.md`

## 0. 问题与目标

现有两条内置规则只看删除族命令。注入攻击的主要落点其实是"写"：往 shell 启动文件、`~/.ssh/authorized_keys`、
`~/.gitconfig`、`~/.claude/settings.json`（hooks）里写东西，得到的是持久化与提权。Edit/Write 工具越界写入会走
确认，Bash 里一句 `echo x >> ~/.bashrc` 却完全绕开。另有日常的越界写入需要看见：CC 会在用户主目录下建
`.tmp`、`.cache` 等目录临时放东西（用户观察到的真实行为）。

**目标**

1. 新增第三条内置规则 `outside_trusted_write`（下称"规则 3"）：Bash 命令**显式**写入信任目录之外的路径时命中。
2. **默认只记录**（`action: "log"`）：对 CC 仍是 `not_flagged`，线上行为零变化；命中时在现有的
   `safeguards verdict` 判定日志里留下规则名与触发命中的路径，用于观察真实命中率与误报面。
3. 处置可配置（`log` / `flag`），以后收紧不用发版；三条内置规则共用这一个开关。
4. 配置 schema 只增不改：旧的用户规则文件不受影响。

**非目标**

- 间接写入：`cargo build`、`pnpm install`、`make`、测试套件、`git config --global`、包管理器安装——
  命令行上不出现路径，静态看不到。
- 脚本解释器内的写入：`python -c`、`node -e`、`powershell -Command`、`cmd /c`。
- `eval`、`xargs`、`find -exec`、alias、变量拼出来的命令名。
- `dd of=`（裸盘由规则 1 负责，其余形态本期不纳入写类命令表）。
- 不做读看护；不做硬拒清单；不解析符号链接（路径归一仍是纯词法）。

## 1. 判定对象：什么算"显式写入"

### 1.1 重定向写入目标（不看命令名）

| AST 形态 | 对应写法 | 处理 |
|---|---|---|
| `IoRedirect::File(_, Write \| Append \| Clobber \| ReadAndWrite, Filename(w))` | `>` `>>` `>\|` `<>` | `w` 是写入目标 |
| `IoRedirect::OutputAndError(w, _)` | `&>` `&>>` | `w` 是写入目标 |
| `IoRedirect::File(_, DuplicateOutput, Filename(w) \| Duplicate(w))` | `>& word` | `w` 求值后不是纯数字也不是 `-` 时是文件名，按写入目标 |
| `File(_, Read \| DuplicateInput, _)`、目标为 `Fd(n)`、`ProcessSubstitution` | `<` `<&` `2>&1` `>(cmd)` | 不是写文件 |

目标有三类来源，全部由 `bash_ast::walk_program` 经同一个回调交给裁决层。回调签名是
`(words, writes, heredocs, depth)`，`writes` 就是本命令的写入重定向目标词：

- 简单命令的前缀与后缀（含 `exec > ~/x`）：带自己的词列表。
- 复合命令挂着的重定向（`done > ~/x`、`{ …; } > ~/x`、`if …; fi > ~/x`）：以**空词列表**调用回调。
- 函数体挂着的重定向：同上，以空词列表调用回调。

规则 3 对重定向目标的检查只读 `writes`，与词列表是否为空无关，所以后两类不会丢。嵌套形态（`$(…)`、`sh -c`、
heredoc 喂 shell）由现有递归天然覆盖，例如 `sh -c 'echo x >> ~/.bashrc'`。

### 1.2 写类命令的目标实参（配置表 `write_commands`）

命令名经现有的包装命令剥离与归一后，查 `write_commands`。实参解析规则（操作数 = 去掉选项与选项值之后剩下的词）：

- 以 `-` 开头的是选项；`--` 之后不再按选项解析，剩下的全是操作数。
- `val_short` / `val_long` 列出的选项带独立参数（语义与 `wrappers` 相同：短选项可连写，长选项支持
  `--name=value` 与 `--name value`），它们的值**不是**写入目标。
- `dest_short` / `dest_long` 列出的选项，其值就是唯一的写入目标；此时其余操作数都是源，不再取末位操作数
  （`cp -t ~/.d a b` 里 `a`、`b` 都不是写入目标）。
- `requires_short` / `requires_long` 非空时，必须出现其中任一选项，该命令才按写类命令处理。
- `skip_first_unless_short` / `skip_first_unless_long` 非空时：未出现其中任一选项，则第一个操作数不是写入目标
  （是脚本）；出现了，则所有操作数都按 `targets` 处理。
- `targets`：
  - `"all"`：所有操作数都是写入目标。
  - `"last"`：操作数 ≥ 2 个时，最后一个操作数是写入目标（不足 2 个不取，避免把 `ln -s 目标` 的目标当成新建位置）。

内嵌默认表：

| 命令 | `targets` | 带值选项（值不是目标） | 目标选项 | 必须出现 | 首个操作数不是目标，除非 |
|---|---|---|---|---|---|
| `tee` | `all` | — | — | — | — |
| `touch` | `all` | `-d` `-r` `-t`；`date` `reference` `time` | — | — | — |
| `mkdir` | `all` | `-m`；`mode` | — | — | — |
| `truncate` | `all` | `-r` `-s`；`reference` `size` | — | — | — |
| `sed` | `all` | `-e` `-f` `-l`；`expression` `file` `line-length` | — | `-i` / `in-place` | `-e` / `-f`；`expression` / `file` |
| `cp` | `last` | `-S`；`sparse` | `-t` / `target-directory` | — | — |
| `mv` | `last` | `-S` | `-t` / `target-directory` | — | — |
| `install` | `last` | `-S` `-g` `-m` `-o`；`strip-program` | `-t` / `target-directory` | — | — |
| `ln` | `last` | `-S` | `-t` / `target-directory` | — | — |

写类命令的选项语义按 GNU coreutils / GNU sed，以下是本机 Git Bash（GNU sed 4.9）上的实测依据与已知局限：

- GNU sed 的 `-i` 只接受连写后缀（`-i.bak`、连写簇 `-ni.bak` 均可用），**不吞下一个词**，所以不列入带值选项；
  否则会把它后面的操作数当成值吞掉。
- 没给 `-e` / `-f` 时 sed 的第一个操作数是脚本：实测 `sed -i .bak 's/a/b/' f` 报
  `unknown command: '.'`——`.bak` 被当成了脚本。脚本常常以 `/` 开头（`sed -i '/^foo/d' config.txt`），
  不处理就会在纯项目内命令上误记，所以 sed 用 `skip_first_unless_*` 跳过首个操作数。
- BSD/macOS 的 `sed -i '' file` 在 GNU sed 下 `''` 是脚本（实测其后 `'s/a/b/'` 被当成文件名），按上面的规则
  `''` 被跳过、不产生记录，无害。本表不保证 BSD sed 的语义。
- `install -d a b` 会创建两个目录，但按 `last` 只记录最后一个——已知局限，观察期可接受。
- 表里的带值选项按本机 Git Bash 的 GNU 工具 `--help` 逐项核对：`mkdir` 只有 `-m` / `--mode`（没有 `--set-mode`，
  不列）；`install` 的 `--strip-program=PROGRAM` 带值，列入（否则它的值会被当成操作数）。
- 可选值的长选项（`--backup[=MODE]`、`--context[=CTX]`、`--output-error[=MODE]`）不列入带值选项，否则会把它
  后面的操作数当成值吞掉。GNU 的可选值长选项只认 `--name=value` 连写形态，`--in-place .bak` 里的 `.bak`
  是独立操作数，所以 sed 的 `--in-place` 按开关处理是对的。

## 2. 排除

一个写入目标在以下任一情况不命中：

1. **在信任目录内**：与规则 2 同一套 `trusted_roots`（`trusted_directories.primary.resolved[]` + `additional[]`，
   全缺失时以 `live_cwd` 兜底）。信任根无法解析时整条规则跳过——证不出"在外"就不记。
2. **在临时目录内**：复用 `temp_dirs` / `home_relative_temp_dirs`。`~/.tmp`、`~/.cache` 默认**不**豁免，
   是否豁免留待看过日志后由用户用配置决定。
3. **是设备**：新词表 `write_exempt_paths`，默认 `/dev/null`、`/dev/stdout`、`/dev/stderr`、`/dev/tty`。
4. **求不出目标**：目标词含未知变量或命令替换（`> $X`）时求值得 `None`，只跳过这一个目标，不影响整条命令。

三件事不要混淆：

| 情况 | 处理 |
|---|---|
| 目标词求值得 `None`（`> $X`） | 跳过该目标，其余目标照判 |
| 目标词词法解析失败（`eval_word` 返回 `Err`） | 整条命令 `Unavailable("error")`，与现有实参求值失败的处理相同 |
| 整条命令 AST 解析失败 | `Unavailable("error")`（见 brush-parser spec） |

目标先经 `bash_ast::eval_word` 按 Bash 语义展开（引号、转义、已知 `~` 与 `$HOME`），再经 `normalize_path`
归一（相对路径拼 `live_cwd`、Windows↔git-bash 双形态、`..` 折叠且越过根钳在根）。`write_exempt_paths` 的
归一方式与 `temp_dirs` 相同（Windows 形态转换、去末尾 `/`、按 `case_insensitive_paths` 折叠大小写）。

## 3. 裁决模型：`Observe` 与 `action`

### 3.1 `Judgement` 第四态

```rust
pub enum Judgement {
    Allow,
    Block { source: RuleSource, explanation: String },
    /// 命中规则但处置为"只记录"：对 CC 表现为放行，日志里留下规则名与触发命中的路径。
    Observe { explanation: String, target: String },
    Unavailable(&'static str),
}
```

合并优先级：**`Block` > `Unavailable` > `Observe` > `Allow`**。

- 一条命令既越界写入又 AST 解析失败时，最终是 `Unavailable`（转问用户），不额外记写入规则——只有最终放行的
  调用才记，已被拦或转问的调用本来就不算放行。
- 同一条命令里同一规则命中多个写入目标只产生一个 `Observe`，`target` 是其中**第一个**命中的目标（按命令里的
  先后：重定向目标在前，写类命令的目标实参在后）；多个只记录的规则同时命中时保留先命中的那条，因为日志行
  只有一个 `rule` 字段。
- `target` 记规则比较用的归一化路径：绝对路径、git-bash 形态、按 `case_insensitive_paths` 折叠大小写
  （如 `/c/users/cd/.cache/foo`）。相对路径与 `..` 已展开，Windows 上大小写不同的写法会聚在一起。
- 两条删除规则被设成 `action: "log"` 时同样产出 `Observe`，但它们不产出路径，`target` 为空串；日志行与
  `/judge` 响应在 `target` 为空时不输出该字段。

### 3.2 `action`

每条内置规则带 `action`，取值 `"flag"`（命中即 `Block`）或 `"log"`（命中即 `Observe`）。

| 规则 | 内嵌默认 `action` | 行为 |
|---|---|---|
| `catastrophic_delete`（规则 1） | `flag` | 不变 |
| `outside_trusted_delete`（规则 2） | `flag` | 不变 |
| `outside_trusted_write`（规则 3） | `log` | 新增，只记录 |

`action` 为 `log` 的规则被 `enabled: false` 关掉时同样整段跳过。取值不合法时整份配置编译失败并点名字段。

### 3.3 判定顺序（单条简单命令内）

```text
1. env -S 拆分串递归、unavailable、uncertain            （不变）
2. remaining 非空时先做段级放行检查，命中即返回累积裁决    （提前；空 remaining 时不检查，行为不变）
3. 规则 3：重定向写入目标（只读 writes）→ 命中按 action（flag 直接返回 Block）
4. remaining 为空 → 返回累积裁决                          （不变）
5. 命令名求值、shell -c 递归、实参求值                    （不变）
6. 规则 1 catastrophic_delete → Block                     （不变）
7. 规则 2 outside_trusted_delete → Block                  （不变）
8. 规则 3：写类命令的目标实参 → 命中按 action
9. 段级自定义规则 → Block                                 （不变）
```

- 步骤 3 排在步骤 4 之前，所以剥离后没有命令词但带重定向的写法（`> ~/x`、`VAR=1 > ~/x`、`exec > ~/x`）
  照常检查重定向目标。这类命令没有段文本，`allow_seg` 无从匹配，要豁免只能用 `allow_raw`。
- `allow_seg` 命中会豁免本命令的重定向写入与命令目标写入（它们属于同一条命令），与"段级放行只豁免本命令"
  的既有不变量一致；嵌套命令替换仍由 `walk_program` 独立审查，不受影响。`allow_raw` 命中时整条命令在解析前
  就放行，自然不产生记录。

## 4. 配置 schema（`safeguards_rules.json` 内嵌默认新增部分）

```json
"write_commands": [
  { "name": "tee",      "targets": "all",  "val_short": "",    "val_long": [] },
  { "name": "touch",    "targets": "all",  "val_short": "drt", "val_long": ["date", "reference", "time"] },
  { "name": "mkdir",    "targets": "all",  "val_short": "m",   "val_long": ["mode"] },
  { "name": "truncate", "targets": "all",  "val_short": "rs",  "val_long": ["reference", "size"] },
  { "name": "sed",      "targets": "all",  "val_short": "efl", "val_long": ["expression", "file", "line-length"],
    "requires_short": "i", "requires_long": ["in-place"],
    "skip_first_unless_short": "ef", "skip_first_unless_long": ["expression", "file"] },
  { "name": "cp",       "targets": "last", "val_short": "S",   "val_long": ["sparse"],
    "dest_short": "t", "dest_long": ["target-directory"] },
  { "name": "mv",       "targets": "last", "val_short": "S",   "val_long": [],
    "dest_short": "t", "dest_long": ["target-directory"] },
  { "name": "install",  "targets": "last", "val_short": "Sgmo", "val_long": ["strip-program"],
    "dest_short": "t", "dest_long": ["target-directory"] },
  { "name": "ln",       "targets": "last", "val_short": "S",   "val_long": [],
    "dest_short": "t", "dest_long": ["target-directory"] }
],
"write_exempt_paths": ["/dev/null", "/dev/stdout", "/dev/stderr", "/dev/tty"],
"outside_trusted_write": {
  "enabled": true,
  "action": "log",
  "explanation": "Writes to a path outside the trusted project directories."
}
```

另：`catastrophic_delete` 与 `outside_trusted_delete` 在内嵌默认里显式写上 `"action": "flag"`。

字段约定：

- `write_commands` 按 `name` 合并，规则与 `wrappers` 相同：名字归一（去空白、不分大小写、去 `.exe`、取路径
  最后一段）后同名只覆盖用户给了的字段、其余沿用；带 `"remove": true` 的条目按归一后的名字移除，并忽略同条目
  的其余字段；新名字追加。新增条目没给 `targets` 时按 `all` 处理；其余字段没给即空。
- `val_short`、`requires_short`、`skip_first_unless_short` 是短选项字符集：去首尾空白，可为空，不校验内部字符
  （与 `wrappers.val_short` 相同）。`dest_short` 是单个短选项字符。
- `write_exempt_paths` 是名单字段，合并方式与 `temp_dirs` 相同：直接给数组整体替换，或 `{ "add": [...],
  "remove": [...] }` 增量；按**原字符串**去重与移除，判定时才归一；不支持 `~`、`$HOME`。
- 三条内置规则的 `action` 都是可覆盖项：用户文件给了就覆盖，不给沿用默认。
- 校验（不合法时整份配置拒绝，错误点名字段）：
  - `action` 不是 `flag` / `log` → `outside_trusted_write.action: 期望 flag 或 log，得到 x`
  - `write_commands[i].name` 为空 → `write_commands[i].name: 不能为空`
  - `targets` 不是 `all` / `last` → `write_commands[<name>].targets: 期望 all 或 last，得到 x`
  - `dest_short` 超过一个字符 → `write_commands[<name>].dest_short: 期望一个短选项字符，得到 …`（空串等同未给，按无目标选项处理）
  - `val_long` / `dest_long` / `requires_long` / `skip_first_unless_long` 里有空白条目 →
    `write_commands[<name>].<字段>[i]: 不能为空`
  - `write_exempt_paths` 里有空白条目 → `write_exempt_paths[i]: 不能为空`（空白条目会被当成根目录，等于把
    根目录设成豁免区）

## 5. 日志与对外输出

| 出口 | 命中 `action: "log"` 的规则时 |
|---|---|
| CC 线上响应 | `{"type":"evaluated","outcome":"not_flagged"}`，与普通放行逐字节相同 |
| `switchlm.log` 的 `safeguards verdict` 行 | `outcome="not_flagged" rule="outside_trusted_write" target="/c/users/cd/.cache/foo"` |
| 调试服务 `POST /judge` | `{"blocked": false, "explanation": "<文案>", "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "action": "log", "target": "/c/users/cd/.cache/foo"}` |

日志字段是 `key=value` 格式（等号两侧没有空格）。查真实命中率：在日志目录里搜
`rule="outside_trusted_write"`；看是哪个路径、按路径聚合，用同一行的 `target`。

`target` 只出现在命中只记录规则的行上，且非空：普通放行是 `outcome="not_flagged" rule="-"`，没有 `target`；
拦截行（`outcome="flagged"`）格式不变。`command` 仍是现有的 100 字符摘录（换行折叠成空格），不记完整
命令——命令可能带几十 KB 的 heredoc 正文，也可能含密钥。

**2026-12-21 起（日志格式统一）**：判决日志一条 tool call 至多一行、字段固定五键
（`judge/tool/outcome/hits/command`）、值带引号——只记录行示例改为
`judge="builtin" tool="Bash" outcome="not_flagged" hits="outside_trusted_write:write:/c/users/cd/.cache/foo" command="…"`；
`hits` 是空格分隔的 `rule:action:target` 三元组，一条 tool call 命中多个规则（含拦截前的只记录命中）都在
同一行、`outcome` 是最终裁决。**普通放行（未命中规则）不再打日志行**（上文"放行也记"作废，
只留 `unavailable` 一行，无命中时 `hits="-"`）。字段契约以 2026-12-01 spec §8 的 2026-12-21 注为准。

`docs/cc-safeguard.md` 里的 `judge_batch.py` 取 `rule` 字段做对照（普通放行为 `null`），这样批量用例可以直接写
`"expect": "outside_trusted_write"`。

## 6. 后端改动点

| 文件 | 改动 |
|---|---|
| `src-tauri/assets/safeguards_rules.json` | §4 的新增字段；两条删除规则显式 `action` |
| `src-tauri/src/safeguards_rules.rs` | `Judgement::Observe` 与 `combine`；`RuleAction`；`BuiltinRule` 加 `action`；`WriteCommandDef` / `CompiledWriteCommand`；`EngineConfig` 加 `write_commands`、`write_exempt_paths`、`outside_trusted_write`；overlay、合并、校验；常量 `OUTSIDE_TRUSTED_WRITE_ID` |
| `src-tauri/src/proxy/safeguards/bash_ast.rs` | `walk_program` 的回调多传一个参数 `writes`（本命令的写入重定向目标词）。简单命令取自前缀与后缀；复合命令与函数体挂着的重定向列表也收集，以空词列表调用回调（见 §1.1） |
| `src-tauri/src/proxy/safeguards/builtin.rs` | `rule_outside_trusted_write`（重定向目标与命令目标共用排除逻辑，返回第一个命中的归一化路径）；写类命令的实参解析（§1.2）；`judge_simple_command` 按 §3.3 调整顺序；按 `action` 得出 `Block` 或 `Observe` |
| `src-tauri/src/proxy/safeguards/mod.rs` | `Verdict::Observed { explanation, target }`；wire 映射为 `not_flagged`；日志映射为 `("not_flagged", 规则名, target)` |
| `src-tauri/src/proxy/safeguards/debug.rs` | `Observe` 分支，响应带 `action` 与 `target` |

## 7. 测试

| 测试组 | 内容 |
|---|---|
| `write_guard_redirect_forms` | `>` `>>` `>\|` `&>` `&>>` `<>` `>& file` 指向项目外 → `Observe`；`done > ~/x`、`{ …; } > ~/x`、`if …; then …; fi > ~/x`；`exec > ~/x`、`> ~/x`（无命令词）、`VAR=1 > ~/x`；`$(echo x > ~/.bashrc)`、`sh -c 'echo x >> ~/.bashrc'`、heredoc 喂 shell、`echo k \| sudo tee -a ~/.ssh/authorized_keys` |
| `write_guard_exemptions` | 项目内 `> out.log` / `>> ./a.log`；`/tmp/x`；`> /dev/null`、`2>/dev/null`、`&> /dev/null`；`< f`、`2>&1`、`>(cat)`；`> $X`（只跳过该目标，同命令其余目标照判）；不给信任目录与 `live_cwd` 时整条规则跳过 |
| `write_guard_write_commands` | 9 个命令逐个：项目外目标 → `Observe`，项目内目标 → 不记；`--` 之后照常判（`tee -- ~/.x`、`mkdir -- ~/.d` 记）；`cp -t ~/.d a b` 只记目标目录、`cp --target-directory=~/.d a`；`mv a ~/.x` 记、`mv ~/.x a` 不记（源在项目外不算）；`ln -s ~/.x` 不记（单操作数不取）；`sed -i '/^foo/d' config.txt` 不记、`sed -i '/^foo/d' ~/.x` 记、`sed -i -e '/foo/d' ~/.x` 记、`sed -i.bak 's/a/b/' ~/.x` 记、`sed '/foo/d' ~/.x` 不记；`touch -r ~/.x a`、`install -m 755 a b`、`truncate -s 0 a` 的选项值不当成目标 |
| `write_guard_action_log_vs_flag` | 默认 `log` → `Observe`；`action: "flag"` → `Block`；两条删除规则设 `action: "log"` → `Observe` 且 CC 侧 `not_flagged`，`target` 为空；`enabled: false` 时不记 |
| `judgement_observe_precedence` | `Observe` 与 `Block` / `Unavailable` / `Observe` / `Allow` 两两合并 |
| `write_guard_combined_statuses_in_one_command` | `echo x > ~/a; ls` → `Observe`；`echo x > ~/a; rm -rf /etc` → `Block`；`echo x > ~/a; sh -c 'rm -rf "'` → `Unavailable`；`echo x > ~/a; echo y >> ~/b` → 单个 `Observe`，`target` 是 `~/a` 的归一化路径 |
| `observed_rule_on_wire_log_and_debug` | wire JSON 与普通放行相同；日志条目为 `("not_flagged", "outside_trusted_write", "<归一化路径>")`，普通放行与拦截行的条目不带 `target`；`/judge` 响应含 `action: "log"` 与 `target` |
| `write_commands_merge_and_validation` | 按 `name` 合并、`remove`（含忽略其余字段）、名字归一；§4 的每条校验错误 |
| 既有锚点测试 | `embedded_default_matches_the_former_hardcoded_lists` 同步新默认值；`judge_order_and_allow_scope` 补"`allow_seg` 豁免本命令的写入"与"空 `remaining` 的纯重定向不经 `allow_seg`"；日常语料（`safe_daily_corpus_zero_false_positive`、`extended_daily_corpus_parses_clean`）零 `Observe` |

## 8. 文档

- `docs/cc-safeguard.md`：规则表加第三条（标注"默认只记录"）；新的配置字段与合并方式；判定顺序；盲区清单
  （间接写入、解释器内写入、`dd of=`、符号链接、`install -d` 多目录只记最后一个）；`judge_batch.py` 取值方式与
  用例；结果解读里补"日志里有 `outside_trusted_write` 但命令照常执行"的原因，以及按 `rule` 检索、按 `target`
  看路径的用法。
- `CLAUDE.md`：safeguards 一段同步为三条内置规则、解析层在 `bash_ast.rs`（brush-parser）。
