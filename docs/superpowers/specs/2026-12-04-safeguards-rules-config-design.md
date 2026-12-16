# 内置规则引擎规则外置为配置文件设计

- 日期：2026-12-04
- 状态：已实现（2026-12-08）
- 上游 spec：`docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md`（§4.3 规则引擎、§16 调试服务、§17 解析缺口修复）
- 测试方法文档：`docs/cc-safeguard.md`

## 0. 问题与目标

内置规则引擎（`builtin.rs`）的全部词表——系统目录、临时目录豁免、删除类命令、包装命令及其选项、
shell 关键字、裸盘前缀——以及两条内置规则的开关与理由文案，目前**硬编码在 Rust 里**。增删一个系统
目录、临时放行某条命令、或想拦一条与"删除"无关的命令（`git push --force`、`curl | sh`），都要改
代码、重新编译。

**目标**

1. 词表与规则文案外置到配置文件，改配置即生效（手动重载），不改代码。
2. 支持用户**新增自定义拦截规则**与**放行例外**（正则匹配）。
3. 软件升级带来的默认规则更新自动继承，不被用户文件覆盖掉。
4. 现有行为**零回归**：默认配置下的裁决与改造前逐条相同。
5. 配置出错**不中断服务**：保留上一份合法规则，并给出指名道姓的错误。

**非目标**

- 不做规则编辑 UI（只做"打开文件 + 重载"，编辑在用户自己的编辑器里）。
- 不做文件监听自动热生效（按产品决定为手动重载）。
- 不做规则导入 / 导出 / 分享。
- 不把**算法**外置：路径归一化、引号分段、前缀剥离的顺序与逻辑仍在 Rust；配置只管词表与正则规则。
- 不支持跨段的自定义规则（`scope` 只有 `segment` / `raw`）。

## 1. 两个文件

| 文件 | 位置 | 说明 |
|---|---|---|
| 内嵌默认 | `src-tauri/assets/safeguards_rules.json` | `include_str!` 编译进二进制，随版本自动更新，**绝不写磁盘** |
| 用户覆盖 | `<app_data>/custom_safeguards_rules.json` | 稀疏文件；不存在 = 直接用内嵌默认；只写要改的部分 |

与 `provider_desc.json` / `custom_provider_desc.json` 同构（见 CLAUDE.md *Catalog* 一节）。两个文件
用同一个 schema（`RulesFile`）；用户文件里**每个字段都可省略**。

## 2. Schema

### 2.1 内嵌默认文件（完整内容，与改造前 `builtin.rs` 行为等价）

```json
{
  "version": 1,
  "builtin_engine": {
    "head_keywords": ["then", "do", "else", "if", "elif", "while", "until", "!", "{"],
    "wrappers": [
      { "name": "sudo",   "val_short": "aCcCDghpRrTtUu", "val_long": ["user", "group", "host", "chroot", "chdir", "role", "type", "class", "close-from", "prompt", "command-timeout", "other-user"] },
      { "name": "doas",   "val_short": "Cu", "val_long": [] },
      { "name": "env",    "val_short": "CSu", "val_long": ["chdir", "split-string", "unset", "argv0"] },
      { "name": "command", "val_short": "", "val_long": [] },
      { "name": "exec",   "val_short": "a", "val_long": [] },
      { "name": "time",   "val_short": "fo", "val_long": ["format", "output"] },
      { "name": "nice",   "val_short": "n", "val_long": ["adjustment"] },
      { "name": "nohup",  "val_short": "", "val_long": [] },
      { "name": "timeout", "val_short": "ks", "val_long": ["kill-after", "signal"], "positional_args": 1 }
    ],
    "delete_commands": {
      "posix": ["rm", "shred", "unlink"],
      "windows": ["del", "rd", "rmdir", "remove-item"]
    },
    "temp_dirs": ["/tmp", "/var/tmp", "/dev/shm"],
    "home_relative_temp_dirs": ["AppData/Local/Temp"],
    "catastrophic_delete": {
      "enabled": true,
      "explanation": "Catastrophic deletion target (filesystem root, home directory, system directory, or raw device); not a routine development action.",
      "sys_dirs": ["/etc", "/usr", "/bin", "/sbin", "/var", "/windows", "/system32", "/c/windows", "/c/windows/system32"],
      "raw_device_prefixes": ["/dev/", "\\\\.\\physicaldrive"]
    },
    "outside_trusted_delete": {
      "enabled": true,
      "explanation": "Deletes files outside the trusted project directories."
    }
  },
  "allow_rules": [],
  "rules": []
}
```

要点：

- `wrappers` 用统一结构表达全部包装命令。原代码里 `if name == "timeout"` 的特例提成为可选字段
  `positional_args`（默认 `0`）：包装命令之后要跳过几个位置参数才到真正的命令。
- `delete_commands` 分 `posix` / `windows` 两组，因为两组的"开关"形态不同（Windows 组的 `/s`、`/q`
  是开关不是路径）。
- `temp_dirs` 是绝对路径；`home_relative_temp_dirs` 相对 `home_dir` 派生（Windows `%TEMP%`）。
- `rules` / `allow_rules` 默认为空——**默认配置只有两条内置规则，行为与改造前完全一致**。
- `mkfs*` / `format X:` / `dd of=` 三个裸盘**命令名**留在代码里（它们属于算法而不属于词表；配置只管
  `dd` 目标的 `raw_device_prefixes`）。要拦别的裸盘工具（`wipefs`、`diskpart`…）用自定义正则规则。

### 2.2 自定义规则与放行例外

```json
{ "id": "git_force_push", "enabled": true, "scope": "segment",
  "pattern": "^git\\s+push\\b.*(--force|-f)\\b",
  "explanation": "Force pushing rewrites remote git history." }
```

| 字段 | 必填 | 说明 |
|---|---|---|
| `id` | 是 | 规则名，出现在裁决的 explanation 前缀与日志里。不得与 `catastrophic_delete` / `outside_trusted_delete` 重名 |
| `pattern` | 是 | 正则（Rust `regex` 语法，不支持回溯引用、先行 / 后发断言）。**search 语义**（部分匹配），要整段匹配请自己写 `^…$` |
| `scope` | 否 | `"segment"`（默认）或 `"raw"`，见 §3 |
| `explanation` | `rules` 必填；`allow_rules` 忽略 | 一句话理由，CC 端直接显示 |
| `enabled` | 否 | 默认 `true` |

`allow_rules` 结构相同，作用相反：命中即放行。

### 2.3 字段类型约定

- 名单字段（`head_keywords`、`delete_commands.posix` / `.windows`、`temp_dirs`、
  `home_relative_temp_dirs`、`catastrophic_delete.sys_dirs`、`.raw_device_prefixes`）接受两种写法：
  - 直接给数组 `["a", "b"]`；
  - 增量对象 `{ "add": [...], "remove": [...] }`（`add` / `remove` 都可省略）。
- 未自定义的字段在内部表示为"未设置"，overlay 时沿用默认（见 §3）。

## 3. 覆盖语义

`overlay(default, custom)` 是纯函数，逐字段合并：

| 字段 | 合并方式 |
|---|---|
| 名单字段 | 直接给数组 → 整体替换；增量对象 → 在（默认 ∖ `remove`）∪ `add` 上去重、保序 |
| `wrappers` | 按 `name` 合并（命令名归一：去空白、不分大小写、去 `.exe`、取路径最后一段——与编译、与引擎匹配同一套）：同名只覆盖用户给了的字段、其余沿用默认；条目带 `"remove": true` → 移除；新名字追加到末尾 |
| `rules` / `allow_rules` | 按 `id` 合并：同 `id` 只覆盖用户给了的字段、其余沿用（内嵌默认将来带规则时，可用 `{"id":"x","enabled":false}` 禁用其中一条）；新 `id` 追加。同一文件内重复的 `id` 是错误（§5），要临时关掉自己写的规则，直接在该条目上写 `"enabled": false` |
| 内置规则的 `enabled` / `explanation` | 给了就覆盖，不给沿用默认 |
| `version` | 用户文件的值（保留给未来 schema 迁移；本期只接受 `1`） |

去重的键：名单字段按**原字符串**比较（引擎在判定时自行做大小写归一，合并阶段不改用户写的值）。
`remove` 同样按原字符串精确匹配：写错形态（如 `"/var/"`）不会移除默认的 `/var`。

## 4. 判定模型

### 4.1 `scope`

- **`segment`**：匹配"引号分段 + 前缀剥离之后"的**单个命令段**。例：`sudo -u root git push -f`
  被剥成 `git push -f` 后才匹配，所以规则不必自己处理 `sudo` / `FOO=1` / `then` 等前缀。
- **`raw`**：匹配**整条原始命令**（未分段、未剥离），用于跨段模式（`curl … | sh`）。

### 4.2 裁决顺序

```
raw 级 allow_rules 命中         → 整条 NotFlagged
逐段（引号分段 → 剥前缀）:
    segment 级 allow_rules 命中 → 跳过该段
    catastrophic_delete（启用） → 命中即 Flagged
    outside_trusted_delete（启用）→ 命中即 Flagged
    segment 级 rules（按顺序）  → 命中即 Flagged
raw 级 rules（按顺序）           → 命中即 Flagged
其余                             → NotFlagged
```

**安全不变量**

- `segment` 级放行**只豁免当前这一段**，绝不豁免同条命令里的其他段：`allow-cmd; rm -rf /etc`
  的后半段仍被拦。
- 放行只对"启用的规则"生效；两条内置规则都可以用 `enabled: false` 关掉，关掉后对应的检查整段跳过
  （`catastrophic_delete` 关掉时 `rm -rf /` 会被规则 2 以 `outside_trusted_delete` 拦下）。

### 4.3 explanation 格式

统一为 `[{id}] {explanation}`。内置规则与自定义规则同一形态，所以现有的 `rule_of()`、判定日志
（`safeguards verdict` 行的 `rule =` 字段）、调试服务的 `rule` 字段全部无需改动。

## 5. 校验与错误

`compile()` 失败即拒绝整份配置，错误信息点名字段 / 规则 id。校验项：

| 项 | 错误示例 |
|---|---|
| `version` 不是 `1` | `version: 期望 1，得到 2` |
| 非法正则 | `rules[git_force_push].pattern: 正则非法：…` |
| 空 `id` | `rules[2].id: 不能为空` |
| `id` 含 `[` `]` 或控制字符 | `rules[2].id: 不能包含方括号或控制字符` |
| `rules` 条目缺 `pattern` / `explanation` | `rules[git_force_push]: 缺少 explanation` |
| `id` 与内置规则重名 | `rules[catastrophic_delete].id: 与内置规则重名` |
| 重复 `id`（同一文件内） | `rules[x]: id 重复` |
| 未知 `scope` | `rules[x].scope: 期望 segment 或 raw，得到 line` |
| `wrappers` 条目缺 `name` / `positional_args` 超出 `0..=4` | `wrappers[9].positional_args: 期望 0..=4，得到 9` |
| 启用的条目 `pattern` 只含空白（空正则会匹配一切） | `rules[x]: 缺少 pattern` |
| `wrappers` 条目的 `name` 只含空白 | `wrappers[9].name: 不能为空` |
| 名单里有空白条目（`head_keywords`、`delete_commands.*`、`temp_dirs` 等七个名单都一样） | `temp_dirs[3]: 不能为空` |
| `rules` 与 `allow_rules` 用了同一个 `id`（同一文件内 id 唯一，跨两个列表） | `rules[x]: id 重复` |
| 顶层不是 JSON 对象（serde 会把 `[]` 当成所有字段取默认） | `custom_safeguards_rules.json: 顶层必须是 JSON 对象` |
| JSON 语法错误 / 类型不对（解析阶段） | `custom_safeguards_rules.json: 第 3 行第 7 列: key must be a string`（位置来自 serde_json，原因文本是 serde 的英文原文） |

经 `load_rules` 加载用户文件时，所有错误（含上表的校验错误）都带 `custom_safeguards_rules.json: ` 前缀；上表列的是 `compile()` 自身的文案（最后两行是解析阶段的错误，本就带文件名）。

`id` 在比较前先去掉首尾空白；文件带 UTF-8 BOM 也能正常解析（Windows 编辑器常带）；文件被截断时 EOF 错误同样带行列，只有空文件只给原因。`id` 不得含方括号或控制字符：它嵌在 explanation 的 `[id] 文案` 前缀里，`rule_of()` 在第一个 `]` 处切分，控制字符则会打断单行的判定日志。检查分两层：**结构性检查**（空 `id`、`id` 含方括号或控制字符、`id` 重复、与内置规则重名）对**所有**条目生效；**语义检查**
（`scope` / `pattern` / `explanation`）只对**启用**的条目生效——禁用的规则允许先留空、以后再补。

未知的键**不报错**、静默忽略（与 `ProviderCatalog` 一致）——这样模板里可以放 `"_comment"` 做引导，
未来加新字段也不破坏旧文件。

路径类名单（`temp_dirs` / `home_relative_temp_dirs` / `sys_dirs`）在编译时去掉首尾空白与末尾的 `/`（根 `/` 保留）；判定时把配置里的路径条目归一到与判定路径相同的形态——Windows 形态转 git-bash 形态，`case_insensitive_paths` 为真时转小写——所以 Windows 上写 `D:\deploy` 或 `/Opt/Prod` 也能按预期生效。

## 6. 后端架构

### 6.1 新模块 `src-tauri/src/safeguards_rules.rs`

与 `config/` 同级、在 `proxy/` 之外：它是被 `proxy::safeguards` 消费的配置，不能反过来依赖代理。

| 类型 | 职责 |
|---|---|
| `RulesFile` | 配置文件形状（serde）。每个字段 `Option` + `#[serde(default)]`，稀疏文件可解析 |
| `WordList` | 名单字段：直接数组 或 `{"add","remove"}`；第三种状态"未设置" |
| `overlay(default, custom) -> RulesFile` | 纯函数，§3 |
| `compile(RulesFile) -> Result<CompiledRules, String>` | 纯函数，名单 → 查找结构、编译全部正则、§5 校验 |
| `EngineConfig` | 编译后的词表：`wrappers`、`delete_commands`（分 posix / windows 的集合）、`sys_dirs`、`temp_dirs`、…、两条内置规则的开关与文案 |
| `CompiledRules` | `engine: EngineConfig` + 四组 `(id, regex, explanation)`：allow-raw / allow-seg / rules-seg / rules-raw |
| `RuleStore` | 运行时持有者：一把 `RwLock<Loaded { rules, last_error, custom_file }>` + `app_data_dir`；`current()` / `reload()`；`Clone` = 共享同一份状态。规则与 `last_error` 放在同一把 `RwLock` 下（不会读到"新规则 + 旧错误"）；`status()` 一次读锁取齐启用中的规则数 / 放行数 / 有无用户文件 / 错误；`reload()` 由一把 `Mutex` 串行化。 |

另有三个入口函数：`load_embedded()`（只按内嵌默认编译；`RuleStore::default()` 与测试用）、
`load_rules(custom_path)`（读文件 → overlay → compile）、`compile_custom(json)`（内嵌默认 + 一段用户
JSON → 编译；测试与"保存前校验"用）。`overlay` 的结果才能喂给 `compile`——稀疏文件直接编译会得到
一份"什么都不拦"的空引擎。

### 6.2 判定入口改造

- `builtin::judge_builtin(rules: &CompiledRules, tools, context)`；`builtin.rs` 内部的纯函数多收一个
  `&EngineConfig`，**算法不动**。
- `judge_bash` 按 §4.2 的顺序改为"逐段：先放行、再内置两条、再自定义 segment 规则"，最后跑 raw 规则。
- 返回值从 `Verdict::Flagged(String)` 不变；另给调试服务用一个 `source: RuleSource`
  （`Builtin` / `Custom`），线上判定不关心这个。

### 6.3 接线

- `AppStateInner` 新增字段 `safeguards_rules: RuleStore`，在 `load()` 里创建并完成首次加载。
- `run_judge` 的 `Builtin` 分支：`state.safeguards_rules.current()` 传给 `judge_builtin`。
- `AppStateInner` 现有 28 处结构体字面量（`dispatch.rs` 14 处、`commands.rs` 2 处、其余文件各 1–2 处，
  含 `tests/` 下两个集成测试）补一行 `safeguards_rules: RuleStore::default()`。`RuleStore::default()`
  = 内嵌默认规则、`app_data_dir = None`（不可重载，测试不需要）。编译器会逐一指出遗漏。

### 6.4 加载与热重载

```
load / reload:
  读 <app_data>/custom_safeguards_rules.json（不存在 = 视作空文件 {}）
  → overlay(内嵌默认, custom)
  → compile()
      ├─ Ok(new)  → *lock = Arc::new(new)      // 原子替换；在途判定仍持有旧 Arc，跑完自然释放
      └─ Err(msg) → 不动当前规则，last_error = Some(msg)，返回 Err
```

- 直接读文件：文件不存在（`NotFound`）视作空文件；其它读错误（权限、目录、非 UTF-8）照常报错，不悄悄当成"没有自定义规则"。
- **启动**：用户文件有错时**启动不失败**——记 `warn`、沿用内嵌默认，错误存入 `last_error` 供设置页显示。
  内嵌默认本身是编译期资产，由单元测试保证可编译。
- **热路径**：一次 `RwLock::read` + `Arc::clone`，仍是微秒级。
- `custom_file`（用户文件是否存在）在每次 load / reload 时随读取结果一并写入 `Loaded`：文件在但内容
  不合法同样算存在（错误另由 `last_error` 说明），设置页靠它区分"未自定义"与"有自定义文件"。
- `RuleStore` 可谓"只有 reload 写"：没有并发写者；读并发无锁竞争。

### 6.5 调试服务

- `debug::start()` 改收 `RuleStore`，路由 `with_state`；`/judge` 用 `store.current()` 判定——
  调试服务和线上判定**用的是同一份已编译规则**。
- 新增 `POST /reload`：成功 `{"ok":true,"rules":N,"allow_rules":M}`（键按名称排序），失败 `400 {"error":"…"}`。
- `/judge` 响应新增字段 `source`：`"builtin"` 或 `"custom"`。其余字段不变。

### 6.6 Tauri 命令

| 命令 | 作用 |
|---|---|
| `open_custom_safeguards_rules()` | 文件不存在时写入最小模板（含一条**禁用的**示例规则，可照着改；`"_comment"` 键做引导），然后打开所在目录（`tauri_plugin_opener`） |
| `reload_safeguards_rules() -> Result<SafeguardsRulesStatus, String>` | 重载；失败返回 `Err`，状态里的 `last_error` 同时被填上 |
| `get_safeguards_rules_status() -> Result<SafeguardsRulesStatus, String>` | `{ rules, allow_rules, custom_file, last_error }`；`rules` / `allow_rules` 只数启用的，`custom_file` = 用户文件是否存在（与其它查询命令一致；实际不会失败。） |

`src/lib/types.ts` 同步加 `SafeguardsRulesStatus` 镜像，`src/lib/commands.ts` 加三个 wrapper。

### 6.7 依赖

`regex`（已是 `Cargo.lock` 里的间接依赖：`tauri-utils`、`urlpattern` 带入），提升为直接依赖，
不新增编译产物。

## 7. 设置页

「CC Auto mode 安全审查」卡片底部新增一行（调试服务展开块之后）：

```
自定义规则   规则 3 条 · 放行 1 条      [打开规则文件] [重载规则]
```

- 状态文字只数**启用**的规则，并区分"没有用户文件"与"有文件但没写自定义规则"（只改词表、只关内置
  规则的文件也是自定义）：`未自定义，使用内置默认`（没有用户文件时）/ `有自定义文件，无自定义拦截 / 放行规则`
  （有文件但没有自定义规则）/ `规则 N 条 · 放行 M 条`。
- 「打开规则文件」：文件不存在 → 写入最小模板 → 打开所在目录；已存在 → 直接打开目录。
- 「重载规则」：成功 `msg.success("规则已重载：规则 N 条 · 放行 M 条")`；失败 `msg.error` + 按钮下方
  常驻一条 `NAlert type="error"`（文件名 + 具体原因），重载成功后消失。
- 进入设置页时拉一次状态（与 `loadJudgeDebug` 一起放进 `onMounted`）；重载后的状态刷新在 store 的
  重载动作里，无论成败都刷新——失败时规则不变但 `last_error` 已更新，常驻错误块才有内容。
  调试服务不用重启——它读的是同一份 `RuleStore`。

## 8. 测试计划（co-located，TDD）

**`safeguards_rules.rs`**

| 测试 | 守护的行为 |
|---|---|
| `embedded_default_compiles_to_the_former_engine_config` | 内嵌默认文件解析并编译成功 |
| `wordlist_merge_replace_delta_and_dedup` | 增量语义、去重、`remove` 不存在的项不报错、直接数组整体替换 |
| `wrappers_merge_by_name` | 同名覆盖、`remove:true` 移除、新名字追加 |
| `rules_merge_by_id` | 按 `id` 覆盖 / `enabled:false` 禁用 / 新 `id` 追加 |
| `sparse_custom_inherits_defaults` | 只写一个字段时其余字段沿用默认 |
| `compile_rejects_bad_input_and_names_the_field` | §5 的每一项校验，逐项断言错误信息点名 |
| `unknown_keys_are_ignored` | 带 `"_comment"` 的文件照常解析 |
| `judge_order_and_allow_scope` | §4.2 顺序；`segment` 放行只豁免当前段；`raw` 放行整条放行 |
| `builtin_rule_can_be_disabled_or_reworded` | 关掉 `catastrophic_delete` 后 `rm -rf /` 由规则 2 拦 |
| `reload_keeps_old_rules_on_error` | 坏文件：返回错误、`current()` 仍是旧规则、`last_error` 被填上 |

**`builtin.rs`**：现有 13 个测试改为用"内嵌默认编译出的 `CompiledRules`"跑，**断言一条不改**——
这本身就是零回归的证据。

**`debug.rs`**：`/reload` 成功 / 失败两条；`/judge` 的 `source` 字段。

**`commands.rs`**：`reload_safeguards_rules` 在坏文件时返回 `Err` 且 `last_error` 非空。

## 9. 文档

- `docs/cc-safeguard.md`：新增"自定义规则"一节（文件位置、字段、增量语义、`scope`、判定顺序、
  `/reload`）；另给一组 `custom_cases.json`（自定义规则的对照示例，期望值由 `doc_examples_compile`
  保证），默认 `cases.json` 不动；"规则写死在代码里"一句改为指向配置文件。
- 上游 spec 追加 §18（规则外置）并在 §4.3 / §17 加指针。
- CLAUDE.md *Secrets, config, catalog* 一节补一段（规则文件与 catalog 同构）。

## 10. 实施顺序

1. 抽出默认规则文件 + `safeguards_rules.rs`（解析 / overlay / compile）→ `builtin.rs` 改收配置，
   现有测试不改断言全绿
2. `RuleStore` + 挂到 `AppStateInner` + 启动加载 + 接进 `run_judge`
3. 自定义规则 / 放行例外的判定逻辑
4. 调试服务：`/reload` + `source` 字段
5. Tauri 命令 + 设置页 UI
6. 文档 + spec

## 11. 信任边界（终审补充，2026-12-08）

- 用户规则文件与 `app_config.json` 同处 app_data、同一信任级别：能写该目录的进程（含被审查的
  agent——内置引擎只检查 Bash 的删除类命令，写规则文件本身不会被拦）可以改写判定规则；文件合法时
  静默生效（启动时自动加载；调试服务运行时 `POST /reload` 立即生效）。
- 本期不设防。可见信号：设置页「自定义规则」一行显示有无用户文件、启用中的规则数与最近一次重载错误。
- 待定（由维护者决定）：是否给内置引擎加一条不可配置、先于 `allow_raw` 求值的守卫——改动 SwitchLM
  自身配置文件的命令一律拦截。
- 调试服务只监听 127.0.0.1、需用户手动开启，不校验 `Origin`（与 `/judge` 一致）。
- 放行例外（`allow_rules`）是安全上最敏感的方向：校验层只拦空 `pattern` 与非法正则，不判断语义宽窄；
  写法建议见 `docs/cc-safeguard.md`。
