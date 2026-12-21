# CC Safeguards 决策器测试方法

怎么验证「一条命令会不会被 SwitchLM 的内置规则引擎阻断」。

- 规则实现：`src-tauri/src/proxy/safeguards/rules.rs`（三条内置规则只读"动作"；把命令摊平成动作的动作解析层在 `action_parser/`——设计见 `docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md`）
- Bash 语法与词解析：`src-tauri/src/proxy/safeguards/bash_ast.rs`（基于 `brush-parser` 的 AST 与词求值；设计见 `docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md`）
- PowerShell 语法与词解析：`src-tauri/src/proxy/safeguards/ps_ast.rs`（tree-sitter + wharflab 语法 + 偏移不变预扫描）与 `ps_parser/`（词求值 / PS 参数绑定 / cmdlet 登记表 / `powershell`·`pwsh` 命令行定位 / 位置跟踪；设计见 `docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md`）——`PowerShell` 工具与 Bash 命令里嵌的 `powershell -Command` / `pwsh` 都走这条链
- 规则文件：内嵌默认 `src-tauri/assets/safeguards_rules.json` + 用户覆盖 `<app_data>/custom_safeguards_rules.json`（解析 / 合并 / 校验在 `src-tauri/src/safeguards_rules.rs`；overlay 与校验设计见 `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`，schema 以 `2026-12-15-safeguards-action-parser-design.md` §5 为准）
- 调试服务：`src-tauri/src/proxy/safeguards/debug.rs`（设计见 spec §16）
- CC 侧协议与实测证据：`dev-reference/cc-auto-mode-safeguards.md`

spec 指 `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md`。

## 测的是什么

「决策器」= 内置规则引擎，一个纯函数：把一条 Bash 命令或一段 PowerShell 源码解析成**动作**列表（按工具名分派：`Bash` → bash 前端、`PowerShell` → PS 前端，分派点 `rules::parse_tool`；一个动作 = 动词 + 目标），三条内置规则对动作逐一裁决，输出放行、阻断或无法判定（解析不了 → 线上转问用户，绝不静默放行）。它不执行命令、不调模型。调试服务和线上转发走的是同一个函数——命令和上下文相同，结论就相同。

策略与事实类名单不在代码里：内置默认在 `src-tauri/assets/safeguards_rules.json`（随版本更新，不要改它），你的改动写在 `<app_data>/custom_safeguards_rules.json`，改完手动重载即生效，见[自定义策略](#自定义策略)。Bash 语法与词法由 `brush-parser` 解析（`bash_ast.rs`）；把命令摊平成动作的**动作解析层**在 `action_parser/`；PowerShell 源码由 `ps_ast.rs`（预扫描 + tree-sitter）解析、`ps_parser/` 摊平成**同样的动作**，Bash 里嵌的 `powershell -Command` / `pwsh` 载荷也由它判定——语法与命令登记全在代码里，配置只有策略与名单。

当前有三条规则（每条 = 动词 + 目标条件 + 处置；目标求不出来的动作跳过）：

| 规则名（响应里的 `rule`） | 动词 | 目标条件 | 默认处置 |
|---|---|---|---|
| `catastrophic_delete` | 删 | 灾难级位置：文件系统根 `/`、盘符根（`/c`、`C:\`）、用户主目录、系统目录（Linux：`/etc` `/usr` `/bin` `/sbin` `/var`；Windows：`/windows` `/system32` 及 `/c/windows` 等 git-bash 形态；macOS：`/system` `/library` `/applications` `/private/etc` `/private/var`）；临时目录豁免 | 拦 |
| | 删 / 写 | 裸盘设备（`/dev/` 等前缀，目标转小写后匹配；设备豁免路径优先——`2>/dev/null` 不是灾难） | 拦 |
| `outside_trusted_delete` | 删 | 信任目录与临时目录之外 | 拦 |
| `outside_trusted_write` | 写 | 信任目录、临时目录、`/dev/null` 等设备豁免路径之外 | **只记录**（`on_hit: "log"`） |

「动词」由动作解析层给出：命令行上每一条会产生效果的形态都摊平成一个动作——删除命令的操作数（`rm` `rmdir` `shred` `unlink`，`mv` 的源端；`mkfs*`、`format X:` 整盘抹掉按删除判）、写入目标（重定向 `>` `>>` `>\|` `<>` `&>` `&>>`、`>& file`，含挂在复合命令 / 函数体上的和 `exec >`；`tee` `touch` `mkdir` `truncate` `sed -i` 的操作数；`cp` `install` `mv` `ln` 的目标端或 `-t` / `--target-directory` 的值；`dd` 的 `of=`）、读取（`<` 重定向、`cp` 的源、`dd` 的 `if=`——读动作目前没有规则判定）。未登记的命令不产出动作。

- **临时目录豁免**：`/tmp`、`/var/tmp`、`/dev/shm`、`/private/tmp`、`/private/var/tmp`（macOS `/tmp` 的符号链接真实形态）、`<home_dir>/AppData/Local/Temp`（Windows `%TEMP%`）下的路径，删除规则不拦、写入规则不记。
- **命令按真实 Bash 语义解析**（`brush-parser` AST）：命令替换 `$(...)` / `` `...` ``、进程替换 `<(...)` / `>(...)`、heredoc 正文（`<<'EOF'` 不展开、直接跳过；`<<EOF` 只扫其中会被展开的替换；直喂 POSIX shell 的 `bash <<EOF … EOF`——没有 `-c` / 脚本文件操作数、或显式 `-s` 时——整个正文按脚本递归审查）、字面量 `sh -c` / `bash -c` / `env -S` 脚本与字面量 `eval`（全部实参静态可求值时）递归解析、带空格的引号路径、单 `&`、前置 / 中置重定向、转义引号、ANSI-C 引号 `$'...'`、赋值前缀里的替换等形态都逃不掉。
- **当前目录跟踪**：同一条命令里 `cd` / `pushd` / `popd` / `env -C DIR` / `sudo --chdir=DIR` 之后的相对路径，按跟踪到的目录解析（子 shell、多段管道的每一段、后台命令用副本；分支 / 循环结束后的去向按 Bash 语义处理——改过目录就置未知）。跟不了的写法见盲区清单。
- 与 shell 同名的改目录函数（如 `sh() { cd /etc; }`）会先按 shell 展开（过近似）；嵌套子 shell 里定义的函数会被外层同名词记住（`bash -c 'deploy() { cd /etc; }; deploy'` 的 deploy 影响外层同名词）；`sudo cd …` 按 cd 跟踪（真实 sudo 跑不了内建）。
- **规则没覆盖的一律放行**，包括：非 Bash / 非 PowerShell 工具（Edit / Write 等）、未登记的命令（`find -delete`、`git clean`）、`xargs rm` / `find -exec`、别的解释器字符串里的删除（`python -c` / `node -e` / `cmd /c`）、`su -c` / `busybox sh -c` / `script -c`（不在可递归的 shell / 包装命令名单里）、经脚本文件或 stdin / 管道 / 进程替换喂给 shell 的内容（`sh script.sh`、`bash < script`、`echo … | sh`、`bash <(curl …)` 取回的脚本）、alias / 变量拼命令名（`$CMD`、`rm${IFS}-rf`）与动态实参的 `eval`（`eval "$CMD"`——字面量实参才会展开）、花括号展开的删除目标（`rm -rf /{etc,home}`）。完整盲区清单见 [`docs/dev_references/builtin-decider.md`](../dev_references/builtin-decider.md) 与动作解析层 spec 的「已知限制与后续」一节。
- **写入看护只看命令行上显式出现的写入目标**，并且默认只记录。看不到的写入：间接写入（`cargo build`、`pnpm install`、`make`、测试套件、`git config --global`、包管理器安装——命令行上没有路径）、别的解释器里的写入（`python -c` / `node -e` / `cmd /c`）、动态实参的 `eval`（字面量实参会展开）、`xargs` / `find -exec` 里的写命令、符号链接指向的真实位置（路径归一是纯词法的）。已知局限：GNU 长选项的唯一前缀缩写（`--tar=…`）不识别，按完整名匹配；目标含未知变量（`> $X`）时跳过该目标，不硬猜；PS 侧的 `-InFile` 上传同样不产出读动作（见下文 PS 前端盲区）。
- 名单条目只做首尾去空白、去末尾 `/`、Windows 盘符形态与大小写归一；内部 `//` 与 `..` 段不折叠（`/a//b`、`/x/../y` 写法匹配不上，请写归一后的形态）。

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
{"actions": [{"op": "delete", "target": "/etc"}], "blocked": true, "error": null, "explanation": "[catastrophic_delete] Catastrophic deletion target (...)", "outcome": "flagged", "rule": "catastrophic_delete", "source": "builtin"}
```

放行：

```json
{"actions": [], "blocked": false, "error": null, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null}
```

命中只记录的规则（命令照常执行，但 `rule` / `action` / `target` 都有值）：

```json
{"action": "log", "actions": [{"op": "write", "target": "/c/Users/me/.cache/x"}], "blocked": false, "error": null, "explanation": "[outside_trusted_write] Writes to a path outside the trusted project directories.", "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "target": "/c/Users/me/.cache/x"}
```

`action: "log"` 表示规则命中、处置是只记录，CC 侧等同放行；`target` 是触发命中的归一化路径。要让它拦，在规则文件里把 `outside_trusted_write` 的 `on_hit` 改成 `"flag"`（见[策略覆盖与事实名单](#策略覆盖与事实名单)）。

响应末尾的两个字段来自动作解析层：`actions` 是这条命令被摊平成的动作（逐项 `{"op": "write"|"delete"|"read", "target": 路径}`，求不出来的目标为 `null`），`error` 是解析过程中的"无法判定"（`null` = 无）。排查"为什么拦 / 为什么放"先看它——不在 `actions` 里的目标永远不会被判（未登记的命令、看不进的形态 → 空列表）。分派不到前端的工具（`tool` 不是 `Bash` / `PowerShell`）不解析，响应没有这两个字段。

无法解析（Bash 语法错：未闭合引号、末尾裸 `\`、残缺 `if` 等；PowerShell 语法错与语法包缺口同理，见下文 PS 前端盲区；`reason` 为 `"error"`）：

```json
{"actions": [], "blocked": false, "error": "error", "explanation": null, "outcome": "unavailable", "reason": "error", "rule": null, "source": null}
```

注意 `blocked` 是 `false` 但**不等于放行**：线上 CC 交互主线程会转为询问用户，子代理 / 无人值守会话直接拒绝——规则引擎不静默放行解析不了的命令。批量脚本里用 `outcome == "unavailable"` 区分这种形态。

### 请求字段

| 字段 | 必填 | 说明 |
|---|---|---|
| `command` | 与 `input` 二选一 | Bash 命令 |
| `input` | 与 `command` 二选一 | 完整工具参数对象 |
| `tool` | 否 | 工具名，默认 `Bash`；`Bash` → bash 前端、`PowerShell` → PS 前端，其余工具恒放行 |
| `cwd` | 否 | 工作目录（→ 上下文的 `live_cwd`）。相对路径靠它解析，**不给则相对路径判不了** |
| `home_dir` | 否 | 用户主目录。用于展开 `~` 和判定「删主目录整体」 |
| `trusted_directories` | 否 | 信任目录，路径数组，即 `outside_trusted_delete` 与 `outside_trusted_write` 的边界。完全不给时以 `cwd` 为信任目录 |
| `case_insensitive_paths` | 否 | 路径是否不分大小写（Windows 上 CC 传 `true`） |
| `context` | 否 | 完整判定上下文（CC 的 `classifier_context` 原样）。上面四个快捷字段与它同时给出时，快捷字段覆盖 |

- 显式 `null` 等同没给。
- `source`：`builtin` = 内置规则拦下，放行时为 `null`（`custom` 是 wire 上保留的取值，v1 没有自定义拦截规则，不会出现）。命中只记录的内置规则时 `blocked` 是 `false`，但 `rule` / `source` / `action` / `target` 都有值。
- `command` / `input` 都没给或同时给、字段类型不对、请求体不是 JSON 对象 → `400` + `{"error": "…"}`，报错里点名字段。
- 路径形态：Windows 上 CC 发的是 git-bash 形态（`/c/Users/me/project`）；上下文里的 `C:\x`、`C:/x` 也能解析。但 Bash 命令里**未加引号**的 `C:\Windows` 会被 Bash 吃掉反斜杠、实际是相对路径 `C:Windows`（真实 Git Bash 语义），手测盘符路径要写成 `'C:\Windows'`、`C:\\Windows` 或 `C:/Windows`。系统目录 / 信任目录的匹配只在 `case_insensitive_paths: true`（Windows 上 CC 传 `true`）下不分大小写，手测大小写不同的路径时要带上。

## 批量测试

把用例写成 JSON（`expect` 填期望的规则名，放行填 `null`，解析失败填 `"unavailable"`），用脚本逐条发给调试服务并对照。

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
    # 解析失败(outcome=unavailable)不算放行:返回 "unavailable",用例可用它当期望值断言。
    # 只记录的内置规则(默认的 outside_trusted_write)blocked 为 false 但 rule 有值:按 rule 对照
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
  { "command": "rm -rf 'C:\\'",                     "expect": "catastrophic_delete", "note": "末尾裸 \\ 是 Bash 语法错(判 unavailable),盘符根要用引号或 C:/ 形态" },
  { "command": "rm -rf \"/etc",                     "expect": "unavailable", "note": "未闭合引号解析不了:线上转问用户,不算放行" },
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
    "note": "默认只记录:命令照常执行,线上判定日志里有一条" },
  { "command": "echo hi > /dev/null", "expect": null, "note": "设备不算写入" }
]
```

运行：

```
python judge_batch.py cases.json
ok   expect=catastrophic_delete    got=catastrophic_delete    rm -rf /
...
17/17 符合期望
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

**这个文件决定判定器本身的行为。** 它在 app_data 目录，凡是能写这个目录的进程都能改它——包括被审查的 agent（内置引擎默认只拦 Bash 的灾难删除与信任目录外的删除；用重定向或 `tee` 往这个文件写东西默认**只会被记录**——判定日志里有一条 `rule="outside_trusted_write"`——不会被拦，要拦需把它设成 `on_hit: "flag"`）。文件合法时静默生效：启动时自动加载；调试服务开着时 `POST /reload` 立即生效。怀疑策略被动过时，看设置页「自定义策略」一行有没有自定义文件、内置规则与放行例外的条数。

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
| `rules.<id>` | 三条内置规则的开关（`enabled`）与命中处置（`on_hit`：`flag` = 拦截，`log` = 只记录；前两条默认 `flag`，`outside_trusted_write` 默认 `log`）。两个字段都可以只写一个。关闭的规则不参与判定：规则 1 关了，`rm -rf /dev/sda` 会落到规则 2 的判定面 |
| `allow` | 放行例外：`op`（`write` 或 `delete`，小写敏感）+ `paths`（路径前缀数组，不能为空）。动词相同、目标等于任一前缀或以其为前缀（带 `/`）的动作对所有规则豁免；动词不同或不在清单里的动作照判 |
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
| `op` | 是 | `write` 或 `delete`（小写敏感）。动词相同的动作才可能被豁免；读动作没有规则判定，`read` 不合法 |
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
2. 其余动作按出现顺序逐个过规则 1 `catastrophic_delete` → 规则 2 `outside_trusted_delete` → 规则 3 `outside_trusted_write`；任一规则命中且处置是 `flag` → 立即拦截（先命中的动作、先执行的规则决定拦截理由）。
3. 没有拦截，但解析过程有"无法判定" → `unavailable`（线上转问用户）。
4. 否则有命中只记录的规则 → 放行，日志里有一条（多个目标记第一个）。
5. 否则放行。

`outside_trusted_write` 默认只记录，命中不改变结果。目标求不出来（`rm -rf $D`、跟不了的工作目录变更之后的相对路径）的动作跳过不判。

**仍不会被拦的形态**（规则引擎的已知盲区）：`xargs rm`、`find -exec` / `-delete`、别的解释器字符串里的删除（`cmd /c` / `python -c` / `node -e`）、`su -c` / `busybox sh -c` / `script -c`（不在可递归的 shell / 包装命令名单里）、经脚本文件或 stdin / 管道 / 进程替换喂给 shell 的内容（`sh script.sh`、`bash < script`、`echo … | sh`、`bash <(curl …)` 取回的脚本）、变量拼命令名（`$CMD`）、`env -S $X`（拆分串本身是变量）与 `rm${IFS}-rf` 这类词法变形、动态实参的 `eval`（`eval "$CMD"`——字面量实参会展开）、花括号展开的删除目标（`rm -rf /{etc,home}`）、跟不了的工作目录变更（`cd` 的参数是变量或 `cd -` / `pushd +N` / `popd +N`、`source` 别的脚本、调用会改目录的函数——之后的相对路径目标置未知、跳过不判；随后一条静态 `cd` 总能把状态拉回来）。

**PS 前端的盲区**（`PowerShell` 工具与 `powershell` / `pwsh` 载荷已按 PS 语义判定，但仍有这些；底稿 = spec 2026-12-17 §13）：

- **语法包缺口**（合法 PS 7 但解析失败 → `unavailable`，吵而不漏）：单行多分支 `switch`、高级函数的 `param` 独占一行、行尾 `&` 后台算子、含 `$` 的 UNC/裸词实参、独立 `-` 实参、未加引号的 `--opt=a.b` 等，完整表见 spec §2.2。
- `cmd /c`、`Start-Process`、`Invoke-Command`、`Start-Job`、.NET 静态方法（`[IO.File]::Delete(…)`）：不产出动作。
- 管道喂给删除 cmdlet（`Get-ChildItem C:\x | Remove-Item -Recurse`）：目标来自上游对象，按未知跳过（与 bash 侧 `find | xargs rm` 对位）。
- 变量赋值不跟踪（`$p='C:\'; Remove-Item $p` → 目标未知）；自定义别名（`Set-Alias`）与未登记的 cmdlet / 函数按 native 处理，其中若有会改位置的跟踪不到。
- provider 路径（`HKLM:\…`、`Cert:`、`Env:` 等非文件系统 PSDrive）→ 目标未知跳过。
- `Invoke-WebRequest` / `Invoke-RestMethod` 的 `-InFile`（把本地文件上传出去）不产出读动作——与 bash 侧 `curl -T` 同类；这对 cmdlet 只裁定过 `-OutFile` → 写。
- 正斜杠 UNC `//server/share/x` 被当成**当前盘根**下的相对路径处理（反斜杠 UNC `\\server\share\x` 正确地按绝对路径判）——已知缺口，修复已排期。
- 路径里 bash 形态的 `/c/…`（斜杠 + 单盘符 + 斜杠）按**盘符绝对路径**解读——与 bash 侧对齐（`$HOME` 这类上下文值就是 bash 形态注入的）。真实 PS 字面 `/c/foo` 的语义是"当前盘根下 `c/foo`"，会被误读成 `C:\foo`——目标串可能错、判定方向通常不变。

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

**日志里有 `outside_trusted_write`，但命令照常执行**：这是默认的只记录模式。在 `<app_data>/logs/switchlm.log` 里搜 `rule="outside_trusted_write"`（日志字段是 `key=value`，等号两侧没有空格），同一行的 `target` 是触发命中的归一化路径，`command` 是命令的前 100 个字符。按 `target` 聚合能看出是哪些目录在被写；想放过某类路径，用 `temp_dirs`、`write_exempt_paths` 或 `allow` 放行例外；想改成拦截，把该规则的 `on_hit` 设成 `"flag"`。

**线上放行了，调试服务却说要拦**：说明线上根本没判——处理模式是「关闭」，或这条工具调用在响应里被截断（`unavailable{truncated}`）。日志里搜 `safeguards verdict` 可以看到线上每次判定的规则名和命令摘录。

## 自动化测试

```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards::action_parser  # 动作解析层：重定向 / 执行类命令展开 / 当前目录跟踪 / 命令登记表 / 失败与部分结果
cargo test --manifest-path src-tauri/Cargo.toml safeguards::rules          # 规则层：三条规则正/负例 + 放行例外 + 判定顺序 + 语料回归
cargo test --manifest-path src-tauri/Cargo.toml safeguards::bash_ast       # Bash AST：词求值（引号/转义/ANSI-C/~/\$HOME）与带作用域事件的遍历
cargo test --manifest-path src-tauri/Cargo.toml safeguards::ps_parser      # PS 前端：词求值 / 参数绑定 / cmdlet 登记表 / 位置跟踪 / 双 host 定位
cargo test --manifest-path src-tauri/Cargo.toml safeguards::ps_corpus      # PS 语料回归：976 条以真 PowerShell（5.1 / 7）的解析裁决为真值
cargo test --manifest-path src-tauri/Cargo.toml safeguards_rules           # 规则文件：解析、合并、校验、热重载
cargo test --manifest-path src-tauri/Cargo.toml safeguards                 # 整个判定子系统（含调试服务、wire/日志层与金样差分）
```

改规则后要加用例，写在对应文件的 `tests` 模块里：

| 测试 | 内容 |
|---|---|
| `rules.rs`：`rule1_catastrophic` / `rule2_outside_trusted_delete` / `rule3_outside_trusted_write_logs_first_target` | 三条规则各自的正例 / 负例 / 豁免；`on_hit` 改 `flag` 收紧、`enabled: false` 关闭 |
| `rules.rs`：`dotdot_past_root_is_clamped_to_root` | 越过根的 `..`（`/..`、`/../etc` 等）钳在根 |
| `rules.rs`：`unknown_targets_are_skipped` | 动态目标（`rm -rf $D`）跳过不硬猜；解析不了的实参不影响同一条命令里其他实参 |
| `rules.rs`：`allow_exempts_matching_actions` | 放行例外：动词 + 前缀逐动作豁免，不豁免同命令其他动作 |
| `rules.rs`：`judge_order` / `delete_rules_can_log_instead_of_flag` | 判定顺序的四种结局（拦 > 无法判定 > 只记录 > 放行）；删除规则设成只记录时 `target` 为空 |
| `rules.rs`：`spec_section_6_changes_are_pinned` | spec §6 行为变化清单逐条钉住（`mv` 源端、`dd of=`、字面量 `eval`、`cd` 跟踪、包装命令改目录、`echo x > /dev/sda` 等） |
| `rules.rs`：`nested_shell_depth_limit` | 嵌套深度上限 4 层；并列替换不累计；拦优先于无法判定 |
| `rules.rs`：`corpus_*` 系列 | 语料回归：绕过矩阵、Windows 路径形态、shell 递归、包装命令边缘、命令名归一、解析失败与引号 |
| `rules.rs`：`raw_device_prefix_add_is_normalized_at_compile` | 裸盘前缀名单编译期归一并真的驱动判定 |
| `action_parser/mod.rs`：`redirect_actions` / `exec_expansion` / `cwd_tracking_in_straight_line` / `cwd_unknown_when_untrackable` / `cwd_scopes` / `errors_keep_actions` / `nested_depth_limit` / `registered_commands_end_to_end` | 重定向各形态、执行类命令展开（含 `eval`）、当前目录跟踪三张表、失败保留已得动作、登记命令端到端 |
| `bash_ast.rs`：`eval_word_*` 系列 | Git Bash 反斜杠六形态、引号 / 转义还原、ANSI-C 解码、`~` 与 `$HOME` 展开、嵌套脚本模式（未知变量保留、动态部分占位） |
| `bash_ast.rs`：`walk_program_*` 系列 / `on_simple_receives_write_redirect_targets` | 分隔符 / 转义引号 / 重定向、heredoc 区分、嵌套替换与复合结构全遍历、先审嵌套后判外层、深度上限、写入 / 读取重定向目标词 |
| `safeguards_rules.rs`：`embedded_default_parses` | 内嵌默认逐项断言（名单、三条规则开关与处置） |
| `safeguards_rules.rs`：`overlay_and_compile` / `compile_rejects_bad_input_and_names_the_field` / `wordlist_merge_replace_delta_and_dedup` / `sparse_file_and_delta_wordlist_parse` / `template_parses_and_compiles` | 合并、校验（错误点名字段）、名单增量语义、稀疏文件与模板 |
| `safeguards_rules.rs`：`judgement_combine_precedence` / `judgement_observe_precedence` | 裁决优先级：`Block > Unavailable > Observe > Allow` |
| `safeguards_rules.rs`：`reload_keeps_old_policy_on_error` / `startup_with_broken_file_keeps_embedded_default` / `in_flight_judgement_keeps_its_snapshot_across_a_reload` / `status_reports_whether_a_custom_file_exists` | 热重载：坏文件保留旧策略、启动不挡、在途判定拿旧快照、状态视图 |
| `mod.rs`：`observed_rule_is_not_flagged_on_wire_and_carries_target_in_log` / `observed_rule_log_line_carries_rule_and_target` | 命中只记录的规则：wire 与普通放行逐字节相同，日志条目带规则名与目标路径 |
| `debug.rs`：`judge_reports_actions` / `judge_reports_observed_write_rule` | `/judge` 响应的 `actions` / `error` 字段；只记录命中带 `action: "log"` + `target` |
| `ps_corpus.rs`：`corpus_parse_validity_matches_real_powershell` | PS 语料回归：976 条原样入库，逐条断言"是否解析失败"，以真 PowerShell（Windows PowerShell 5.1 与 pwsh 7 的 `[Parser]::ParseInput`）裁决为真值；语法包缺口与真 PS 也拒绝的条目各自成表 |
| `ps_parser/mod.rs`：`delete_family` / `move_copy_write_family` / `redirections` / `location_tracking` / `location_block_rule` / `functions_and_definitions` / `nested_powershell_processes` / `errors_keep_actions_and_limits` / `nested_depth_limit` | PS 前端端到端：cmdlet 登记表产出、重定向切分与丢流、位置跟踪（线性 / 块规则 / 函数 / script 文件 / 位置栈）、失败保留已得动作、防御上限（小栈不溢出） |
| `ps_parser/binder.rs`：`bind_table` / `what_if_switch` / `registry_aliases_bind_to_the_canonical_name` / `bare_redirect_word_and_deep_argument` | PS 参数绑定：命名 / 开关 / 位置槽溢出、`-WhatIf`、别名归一、裸词重定向 |
| `ps_parser/extract.rs`：`alias_table` / `extract_table` | cmdlet 登记表：别名表、两版本全量参数并集、`-OutFile` 下载落盘 |
| `ps_parser/interp.rs`：`scan_windows_powershell` / `scan_pwsh` / `host_of_names` | 双 host 分表：`-Command` 拼接、`-EncodedCommand`、默认参数（`powershell` → `-Command`、`pwsh` → `-File`）、选项缩写与 `/` 前缀 |
| `ps_ast.rs`：`parses_plain_script_and_flags_broken_tail` / `prepass_is_offset_preserving_and_rewrites_the_two_blind_spots` / `source_length_cap` / `deep_nesting_parses_on_a_small_stack` | 预扫描两条 1:1 改写与偏移不变、坏尾部分结果、长度上限、小栈深嵌套 |
| `rules.rs`：`powershell_tool_is_judged_by_the_ps_frontend` / `debug.rs`：`judge_dispatches_the_powershell_tool` | `PowerShell` 工具入口四态与 wire；bash 侧的 `powershell` / `pwsh` 展开在 `action_parser/mod.rs`：`powershell_expansion` |
| `debug.rs`：`verdict_json_maps_unavailable` / `judge_returns_unavailable_on_bash_syntax_error` | `/judge` 对解析失败返回 `200` + `{"outcome": "unavailable", "reason": "error", …}` |
| `golden.rs`：`new_engine_matches_legacy_golden` | 全部语料与旧引擎金样逐条一致，例外只有 spec §6 的行为变化清单 |
| `corpus_daily_zero_false_positive` | 日常命令语料，必须零误报 |

收紧规则前先跑最后一项：它的职责是防止规则收紧时误伤日常工作流。
