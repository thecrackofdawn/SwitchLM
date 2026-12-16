# 内置规则引擎规则外置为配置文件 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把内置规则引擎的词表与规则文案从 `builtin.rs` 提到配置文件，并支持用户用正则新增拦截规则与放行例外，改完手动重载即生效。

**Architecture:** 新模块 `src-tauri/src/safeguards_rules.rs` 负责"内嵌默认 `assets/safeguards_rules.json` + 用户覆盖 `<app_data>/custom_safeguards_rules.json` → `overlay` → `compile`"，产出只读的 `CompiledRules`；`RuleStore`（挂在 `AppStateInner` 上）持有当前生效的一份并提供 `reload()`。`builtin.rs` 只保留算法，全部改收 `&CompiledRules`；调试服务与线上判定共用同一个 `RuleStore`。

**Tech Stack:** Rust + serde + `regex`（已是依赖树里的间接依赖）、axum（调试服务）、Tauri v2 IPC、Vue 3 + Pinia + Naive UI。

**Spec:** `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`（上游：`docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md` §4.3 / §16 / §17）

> **终审修复（2026-12-08，执行后回填）。** 整分支终审通过后的修复轮对上述 12 个任务做了如下 as-built 偏差，任务块内的代码未逐一回填，以工作区为准：
> - **状态视图多一个字段**：`SafeguardsRulesStatus` 增 `custom_file: bool`（用户文件是否存在），`RuleStore::status()` 变四元组；设置页状态文字三态（`未自定义，使用内置默认` / `有自定义文件，无自定义拦截 / 放行规则` / `规则 N 条 · 放行 M 条`），首次取回之前不显示。Task 10/11 的相应代码以此为准（spec §6.6 / §7 已同步）。
> - **store 在 `finally` 里刷新**：`system.reloadSafeguardsRules` 无论成败都重拉状态；`Settings.vue` 不再自行补偿刷新（Task 11）。
> - **校验收紧**：规则 `id` 拒绝方括号与控制字符（结构性检查，禁用条目同样拒绝）；包装命令名按引擎同一套归一（去空白、不分大小写、去 `.exe`、取路径最后一段），`val_short` 去空白，`val_long` 去空白且空白条目报错——选项本身不转小写（Task 9；spec §5 / §3 已同步）。
> - **测试补三组**：两条内置规则文案的 overlay 两个方向、"前缀剥离后为空的段之后仍判自定义规则" + 空命令、重载期间旧快照不受影响的确定性测试。
> - **文档 / spec**：放行规则要写严的提醒（部分匹配 + 字面文本 + `raw` 级整条放行）、信任边界一节（spec §11，"守卫是否加"留维护者决定）、路径名单不支持形态的精确措辞（`$HOME` 条目被丢弃；纯斜杠条目归一成根）、`CLAUDE.md` 路径写全。
> - 新增测试 `wrapper_name_and_options_are_normalized`、`status_reports_whether_a_custom_file_exists`、`in_flight_judgement_keeps_its_snapshot_across_a_reload`；`--lib safeguards_rules` 18 → **21**，lib 全量 575 → **578**；clippy 保持 25。

## Global Constraints

- **不提交。** 本仓库直接在 `main` 上开发，提交由用户显式要求时才做；计划里没有自动提交步骤。真要提交时，提交信息不带任何 `Co-Authored-By` 尾注。
- **不跑 `cargo fmt`**（后端是手工紧凑风格，fmt 会重排几十个文件）。验证用 `cargo test` + `cargo clippy`，clippy 警告数**不得高于基线 26**（口径：`cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`）。Task 4 之后预期是 25：`rule_outside_trusted` 改为返回 `bool`，原有的一条 `question_mark` 警告随之消失；若高于 25，逐条确认不是这次改动引入的。
- 前端包管理器是 **pnpm**，不用 `npm`/`npx`。前端类型检查：`pnpm exec vue-tsc --noEmit`。
- 跨平台（Windows + Linux）：路径一律 `Path::join` / `PathBuf`，文件按 UTF-8 读写，不写死分隔符。
- 测试里不碰用户的真实 `app_data`、密钥环或任何凭据：规则文件测试一律用 `tempfile::tempdir()`。
- 判定热路径必须保持"零 IO、零 async"：`judge_builtin` / `judge_bash` 只读传入的 `&CompiledRules`。
- 用户规则文件出错**绝不**让启动失败、**绝不**替换当前生效的规则（spec §6.4）。
- 每条测试命令都在仓库根目录执行。

## File Structure

| 文件 | 动作 | 职责 |
|---|---|---|
| `src-tauri/assets/safeguards_rules.json` | 新建 | 内嵌默认规则（与改造前行为等价） |
| `src-tauri/src/safeguards_rules.rs` | 新建 | schema、overlay、compile、`RuleStore` |
| `src-tauri/Cargo.toml` | 修改 | `regex` 提升为直接依赖 |
| `src-tauri/src/lib.rs` | 修改 | 注册模块与 3 个命令；补 `AppStateInner` 字段 |
| `src-tauri/src/proxy/safeguards/builtin.rs` | 修改 | 算法改收 `&CompiledRules`；判定顺序加入放行与自定义规则 |
| `src-tauri/src/proxy/safeguards/mod.rs` | 修改 | `run_judge` 从 `RuleStore` 取规则 |
| `src-tauri/src/proxy/safeguards/debug.rs` | 修改 | 用 `RuleStore`；`/reload`；`source` 字段 |
| `src-tauri/src/proxy/state.rs` + 其余 26 处 `AppStateInner` 字面量 | 修改 | `AppStateInner.safeguards_rules` |
| `src-tauri/src/commands.rs` | 修改 | 3 个命令 + 状态视图 |
| `src/lib/types.ts` / `src/lib/commands.ts` / `src/stores/system.ts` / `src/views/Settings.vue` | 修改 | 类型镜像、IPC wrapper、store、设置页 UI |
| `docs/cc-safeguard.md`、两份 spec、`CLAUDE.md` | 修改 | 文档 |

任务顺序：1 默认文件与 schema → 2 overlay → 3 compile → 4 `builtin.rs` 配置驱动 → 5 判定顺序 → 6 `RuleStore` → 7 接线 → 8 调试服务 → 9 Tauri 命令 → 10 前端桥接 → 11 设置页 → 12 文档。Task 1–3 全部在同一个新文件里累加。

---

### Task 1: 默认规则文件、schema 与模块骨架

**Files:**
- Modify: `src-tauri/Cargo.toml`（`[dependencies]` 段）
- Create: `src-tauri/assets/safeguards_rules.json`
- Create: `src-tauri/src/safeguards_rules.rs`
- Modify: `src-tauri/src/lib.rs:1-14`（模块列表）

**Interfaces:**
- Produces: `pub const EMBEDDED_RULES`、`pub const CUSTOM_RULES_FILE`、`pub const RULES_TEMPLATE`、`pub const CATASTROPHIC_ID`、`pub const OUTSIDE_TRUSTED_ID`；类型 `RulesFile` / `EnginePatch` / `DeleteCommandsPatch` / `CatastrophicPatch` / `OutsideTrustedPatch` / `WrapperDef` / `RuleDef` / `WordList`；`pub fn embedded() -> RulesFile`。

- [ ] **Step 1: 把 `regex` 提升为直接依赖**

`src-tauri/Cargo.toml` 的 `[dependencies]` 里，在 `async-trait = "0.1"` 之后加：

```toml
# 内置规则引擎的用户自定义正则规则。此前已是 tauri-utils / urlpattern 的间接依赖,不新增编译产物。
regex = "1"
```

- [ ] **Step 2: 新建内嵌默认规则文件**

创建 `src-tauri/assets/safeguards_rules.json`。内容与改造前 `builtin.rs` 的硬编码名单逐项相同（对照当前文件的 `WRAPPERS` / `HEAD_KEYWORDS` 常量、`delete_cmd_kind`、`temp_roots`、`SYS_DIRS`、`rule_catastrophic` 里 `dd` 的两个前缀、`RULE1_EXPL` / `RULE2_EXPL`）：

```json
{
  "version": 1,
  "builtin_engine": {
    "head_keywords": ["then", "do", "else", "if", "elif", "while", "until", "!", "{"],
    "wrappers": [
      { "name": "sudo",    "val_short": "aCcCDghpRrTtUu", "val_long": ["user", "group", "host", "chroot", "chdir", "role", "type", "class", "close-from", "prompt", "command-timeout", "other-user"] },
      { "name": "doas",    "val_short": "Cu", "val_long": [] },
      { "name": "env",     "val_short": "CSu", "val_long": ["chdir", "split-string", "unset", "argv0"] },
      { "name": "command", "val_short": "",   "val_long": [] },
      { "name": "exec",    "val_short": "a",  "val_long": [] },
      { "name": "time",    "val_short": "fo", "val_long": ["format", "output"] },
      { "name": "nice",    "val_short": "n",  "val_long": ["adjustment"] },
      { "name": "nohup",   "val_short": "",   "val_long": [] },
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

- [ ] **Step 3: 注册模块**

`src-tauri/src/lib.rs` 的模块列表里，`pub mod recording;` 之后加一行：

```rust
pub mod safeguards_rules;
```

- [ ] **Step 4: 新建 `src-tauri/src/safeguards_rules.rs`（schema 类型 + 四个测试）**

`overlay` / `compile` 还不存在，这一步只守"内嵌文件的内容"和"schema 能解析稀疏文件"：

````rust
//! 内置规则引擎的规则配置:内嵌默认(`assets/safeguards_rules.json`)+ 用户覆盖文件
//! (`<app_data>/custom_safeguards_rules.json`)→ overlay → compile。
//! 只管"词表与正则规则";路径归一化、分段、前缀剥离等算法仍在 `proxy::safeguards::builtin`。
//! spec: docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md

use serde::Deserialize;

pub const EMBEDDED_RULES: &str = include_str!("../assets/safeguards_rules.json");

/// 用户覆盖文件名(位于 app_data 目录)。稀疏:只写要改的部分。
pub const CUSTOM_RULES_FILE: &str = "custom_safeguards_rules.json";

/// 两条内置规则的 id(自定义规则不得重名;`builtin.rs` 用它拼 explanation 前缀)。
pub const CATASTROPHIC_ID: &str = "catastrophic_delete";
pub const OUTSIDE_TRUSTED_ID: &str = "outside_trusted_delete";

/// 「打开规则文件」首次点击时写入的最小模板。自带一条**禁用的**示例规则,可照着改;
/// `_comment` 是未知键,解析时被忽略。
pub const RULES_TEMPLATE: &str = r#"{
  "_comment": "SwitchLM 内置规则引擎的自定义规则。只写要改的部分,没写的沿用内置默认;改完在设置页点「重载规则」。",
  "version": 1,
  "allow_rules": [],
  "rules": [
    {
      "id": "example_no_force_push",
      "enabled": false,
      "scope": "segment",
      "pattern": "^git\\s+push\\b.*(--force|-f)\\b",
      "explanation": "Force pushing rewrites remote git history."
    }
  ]
}
"#;

/// 配置文件形状。每个字段都可省略(用户文件是稀疏的);省略的字段沿用默认(spec §3)。
/// 不开 `deny_unknown_fields`:未知键静默忽略(与 `ProviderCatalog` 一致)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RulesFile {
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub builtin_engine: EnginePatch,
    #[serde(default)]
    pub allow_rules: Vec<RuleDef>,
    #[serde(default)]
    pub rules: Vec<RuleDef>,
}

/// 内置路径引擎的可覆盖项。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct EnginePatch {
    #[serde(default)]
    pub head_keywords: WordList,
    #[serde(default)]
    pub wrappers: Vec<WrapperDef>,
    #[serde(default)]
    pub delete_commands: DeleteCommandsPatch,
    #[serde(default)]
    pub temp_dirs: WordList,
    #[serde(default)]
    pub home_relative_temp_dirs: WordList,
    #[serde(default)]
    pub catastrophic_delete: CatastrophicPatch,
    #[serde(default)]
    pub outside_trusted_delete: OutsideTrustedPatch,
}

/// 删除类命令。分两组,因为 Windows 组的 `/s`、`/q` 是开关而不是路径。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct DeleteCommandsPatch {
    #[serde(default)]
    pub posix: WordList,
    #[serde(default)]
    pub windows: WordList,
}

/// `catastrophic_delete` 的可覆盖项。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct CatastrophicPatch {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub explanation: Option<String>,
    #[serde(default)]
    pub sys_dirs: WordList,
    #[serde(default)]
    pub raw_device_prefixes: WordList,
}

/// `outside_trusted_delete` 的可覆盖项。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct OutsideTrustedPatch {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub explanation: Option<String>,
}

/// 包装命令条目。`val_short` = 带独立参数的短选项(可连写);`val_long` = 带独立参数的长选项
/// (不带 `--`;可选值的长选项不列,见 spec §2.1);`positional_args` = 选项之后、真正的命令
/// 之前的位置参数个数(默认 0);`remove: true` = 从名单移除(只在用户文件里有意义)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct WrapperDef {
    pub name: String,
    #[serde(default)]
    pub val_short: Option<String>,
    #[serde(default)]
    pub val_long: Option<Vec<String>>,
    #[serde(default)]
    pub positional_args: Option<u32>,
    #[serde(default)]
    pub remove: bool,
}

/// 自定义规则 / 放行例外。字段都是 `Option`:用户文件里给了哪个就覆盖哪个(spec §3)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RuleDef {
    pub id: String,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub explanation: Option<String>,
}

/// 名单字段:直接给数组(整体替换)或增量对象 `{ "add": [...], "remove": [...] }`。
/// `Unset` 只出现在没经过 overlay 的文件里(= 沿用默认)。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum WordList {
    #[default]
    Unset,
    Replace(Vec<String>),
    Delta {
        #[serde(default)]
        add: Vec<String>,
        #[serde(default)]
        remove: Vec<String>,
    },
}

impl WordList {
    /// 名单的"内容"。增量写法只取 `add`——overlay 之后不会再出现 `Delta`。
    fn items(&self) -> &[String] {
        match self {
            WordList::Unset => &[],
            WordList::Replace(v) | WordList::Delta { add: v, .. } => v,
        }
    }
}

/// 内嵌默认文件。解析失败 = 程序错误(单元测试守着),直接 panic。
pub fn embedded() -> RulesFile {
    serde_json::from_str(EMBEDDED_RULES).expect("embedded safeguards_rules.json must parse")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// 内嵌默认必须与外置前 `builtin.rs` 里的硬编码名单逐项相同——这是"外置零回归"的锚点。
    #[test]
    fn embedded_default_matches_the_former_hardcoded_lists() {
        let f = embedded();
        assert_eq!(f.version, Some(1));
        assert!(f.rules.is_empty() && f.allow_rules.is_empty(), "默认只有两条内置规则");
        let e = &f.builtin_engine;
        assert_eq!(e.head_keywords,
            WordList::Replace(s(&["then", "do", "else", "if", "elif", "while", "until", "!", "{"])));
        assert_eq!(e.temp_dirs, WordList::Replace(s(&["/tmp", "/var/tmp", "/dev/shm"])));
        assert_eq!(e.home_relative_temp_dirs, WordList::Replace(s(&["AppData/Local/Temp"])));
        assert_eq!(e.delete_commands.posix, WordList::Replace(s(&["rm", "shred", "unlink"])));
        assert_eq!(e.delete_commands.windows, WordList::Replace(s(&["del", "rd", "rmdir", "remove-item"])));
        let c = &e.catastrophic_delete;
        assert_eq!(c.enabled, Some(true));
        assert_eq!(c.explanation.as_deref(), Some("Catastrophic deletion target (filesystem root, home \
            directory, system directory, or raw device); not a routine development action."));
        assert_eq!(c.sys_dirs, WordList::Replace(s(&["/etc", "/usr", "/bin", "/sbin", "/var", "/windows",
            "/system32", "/c/windows", "/c/windows/system32"])));
        assert_eq!(c.raw_device_prefixes, WordList::Replace(s(&["/dev/", "\\\\.\\physicaldrive"])));
        let o = &e.outside_trusted_delete;
        assert_eq!((o.enabled, o.explanation.as_deref()),
            (Some(true), Some("Deletes files outside the trusted project directories.")));
        // 包装命令:名字、带值短选项、位置参数个数、带值长选项
        let names: Vec<&str> = e.wrappers.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["sudo", "doas", "env", "command", "exec", "time", "nice", "nohup", "timeout"]);
        let short: Vec<&str> = e.wrappers.iter().map(|w| w.val_short.as_deref().unwrap()).collect();
        assert_eq!(short, ["aCcCDghpRrTtUu", "Cu", "CSu", "", "a", "fo", "n", "", "ks"]);
        let pos: Vec<Option<u32>> = e.wrappers.iter().map(|w| w.positional_args).collect();
        assert_eq!(pos, [None, None, None, None, None, None, None, None, Some(1)]);
        let longs =
            |i: usize| e.wrappers[i].val_long.as_ref().map(|v| v.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(longs(0), Some(vec!["user", "group", "host", "chroot", "chdir", "role", "type", "class",
            "close-from", "prompt", "command-timeout", "other-user"]));
        assert_eq!(longs(2), Some(vec!["chdir", "split-string", "unset", "argv0"]));
        assert_eq!(longs(5), Some(vec!["format", "output"]));
        assert_eq!(longs(6), Some(vec!["adjustment"]));
        assert_eq!(longs(8), Some(vec!["kill-after", "signal"]));
    }

    #[test]
    fn sparse_file_and_delta_wordlist_parse() {
        // 用户文件可以只写一个字段;名单既可以是数组也可以是 { add, remove };未知键被忽略
        let f: RulesFile = serde_json::from_str(r#"{
          "_comment": "未知键被忽略",
          "builtin_engine": {
            "temp_dirs": { "add": ["/data/scratch"] },
            "wrappers": [ { "name": "proxychains", "val_short": "fq" } ]
          },
          "rules": [ { "id": "x", "enabled": false } ]
        }"#).unwrap();
        assert_eq!(f.builtin_engine.temp_dirs,
            WordList::Delta { add: s(&["/data/scratch"]), remove: vec![] });
        assert_eq!(f.builtin_engine.wrappers[0].positional_args, None, "没写的字段 = 未设置");
        let r = &f.rules[0];
        assert_eq!((r.id.as_str(), r.enabled, r.scope.as_deref(), r.pattern.as_deref()),
            ("x", Some(false), None, None));
        assert_eq!(f.builtin_engine.head_keywords, WordList::Unset);
        assert!(f.allow_rules.is_empty());
    }

    #[test]
    fn template_parses_and_disables_its_example() {
        let f: RulesFile = serde_json::from_str(RULES_TEMPLATE).unwrap();
        assert_eq!(f.rules[0].enabled, Some(false), "模板里的示例规则必须是禁用的");
        // 写到用户磁盘上的模板必须能编译:否则用户第一次「重载规则」就失败
        compile_custom(RULES_TEMPLATE).expect("RULES_TEMPLATE 必须能通过编译");
    }

    #[test]
    fn unknown_keys_are_ignored() {
        // 不开 deny_unknown_fields:模板靠 "_comment" 做引导,未来加新字段也不破坏旧文件
        let f: RulesFile = serde_json::from_str(r#"{ "_comment": "x", "future_field": [1, 2] }"#).unwrap();
        assert_eq!(f, RulesFile::default());
    }
}
````

- [ ] **Step 5: 跑测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: `4 passed`。

- [ ] **Step 6: 变异检查——确认第一个测试真的在比对内容**

把 `safeguards_rules.json` 里的 `"/sbin", ` 删掉，再跑 Step 5 的命令。Expected: `embedded_default_matches_the_former_hardcoded_lists` **FAILED**（`sys_dirs` 断言不等）。把 `"/sbin", ` 改回去，再跑，Expected: `4 passed`。

---

### Task 2: overlay——名单、包装命令、规则的合并

**Files:**
- Modify: `src-tauri/src/safeguards_rules.rs`（`embedded()` 之后加函数；`tests` 模块里加测试；顶部 `use` 加一行）

**Interfaces:**
- Consumes: Task 1 的类型。
- Produces: `pub fn merge_words(base: &[String], patch: &WordList) -> Vec<String>`、`pub fn merge_wrappers(base: &[WrapperDef], patch: &[WrapperDef]) -> Vec<WrapperDef>`、`pub fn merge_rules(base: &[RuleDef], patch: &[RuleDef]) -> Vec<RuleDef>`、`pub fn overlay(default: &RulesFile, custom: &RulesFile) -> RulesFile`。

- [ ] **Step 1: 写失败的测试**

在 `tests` 模块里加：

```rust
    fn delta(add: &[&str], remove: &[&str]) -> WordList {
        WordList::Delta { add: s(add), remove: s(remove) }
    }

    #[test]
    fn wordlist_merge_replace_delta_and_dedup() {
        let base = s(&["a", "b", "c"]);
        assert_eq!(merge_words(&base, &WordList::Unset), base, "未设置 → 沿用默认");
        assert_eq!(merge_words(&base, &WordList::Replace(s(&["x", "y"]))), s(&["x", "y"]),
            "直接给数组 → 整体替换");
        assert_eq!(merge_words(&base, &delta(&["d", "a"], &["b", "zzz"])), s(&["a", "c", "d"]),
            "增量:先去掉 remove(不存在的项不影响),再追加 add,整体去重保序");
        assert_eq!(merge_words(&base, &delta(&[], &[])), base, "空增量 = 不变");
        assert_eq!(merge_words(&base, &WordList::Replace(s(&["a", "a"]))), s(&["a"]), "整体替换同样去重");
    }

    #[test]
    fn wrappers_merge_by_name() {
        let w = |name: &str, val_short: Option<&str>, positional_args: Option<u32>, remove: bool| WrapperDef {
            name: name.into(), val_short: val_short.map(str::to_string), val_long: None, positional_args, remove,
        };
        let base = vec![w("sudo", Some("u"), None, false), w("nohup", None, None, false)];
        let patch = vec![
            w("sudo", None, Some(2), false),          // 同名:只改给了的字段
            w("nohup", None, None, true),             // remove → 移除
            w("proxychains", Some("fq"), None, false), // 新名字 → 追加
        ];
        let out = merge_wrappers(&base, &patch);
        assert_eq!(out.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["sudo", "proxychains"]);
        assert_eq!((out[0].val_short.as_deref(), out[0].positional_args), (Some("u"), Some(2)),
            "没给的字段沿用默认");
        // remove 一个不存在的名字:无事发生
        assert_eq!(merge_wrappers(&base, &[w("nothing", None, None, true)]).len(), 2);
        // 名字大小写不敏感:引擎判定时命令名已转小写,SUDO 就是默认的 sudo——覆盖而不是追加成第 3 个
        let out = merge_wrappers(&base, &[w("SUDO", None, Some(3), false)]);
        assert_eq!((out.len(), out[0].name.as_str()), (2, "sudo"), "覆盖默认条目,名字沿用默认的小写");
        assert_eq!(out[0].positional_args, Some(3));
        assert_eq!(merge_wrappers(&base, &[w("NOHUP", None, None, true)]).len(), 1);
        // 空白同理:合并键与编译键用同一套归一(去空白 + 转小写)," SUDO " 覆盖默认的 sudo 而不是追加
        let out = merge_wrappers(&base, &[w(" SUDO ", None, Some(4), false)]);
        assert_eq!((out.len(), out[0].name.as_str()), (2, "sudo"));
        assert_eq!(out[0].positional_args, Some(4));
    }

    #[test]
    fn rules_merge_by_id() {
        let rule = |id: &str, pat: &str| RuleDef {
            id: id.into(), pattern: Some(pat.into()), ..Default::default()
        };
        let base = vec![rule("a", "x"), rule("b", "y")];
        let patch = vec![RuleDef { id: "a".into(), enabled: Some(false), ..Default::default() }, rule("c", "z")];
        let out = merge_rules(&base, &patch);
        assert_eq!(out.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!((out[0].enabled, out[0].pattern.as_deref()), (Some(false), Some("x")),
            "禁用只改 enabled,pattern 沿用");
        // 同一 patch 内重复 id 不静默合并,留给 compile() 报「id 重复」(spec §5)
        let dup = merge_rules(&base, &[rule("dup", "1"), rule("dup", "2")]);
        assert_eq!(dup.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["a", "b", "dup", "dup"]);
        // 重复的 id 同时存在于 base:第一条覆盖 base 条目,第二条原样追加(不被并入 base 的 a)
        let dup = merge_rules(&base, &[rule("a", "1"), rule("a", "2")]);
        assert_eq!(dup.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["a", "b", "a"]);
        assert_eq!((dup[0].pattern.as_deref(), dup[2].pattern.as_deref()), (Some("1"), Some("2")));
    }

    #[test]
    fn sparse_custom_inherits_defaults() {
        let d = embedded();
        let c: RulesFile = serde_json::from_str(
            r#"{ "builtin_engine": { "temp_dirs": { "add": ["/data/scratch"] } } }"#).unwrap();
        let o = overlay(&d, &c);
        assert_eq!(o.builtin_engine.temp_dirs,
            WordList::Replace(s(&["/tmp", "/var/tmp", "/dev/shm", "/data/scratch"])));
        assert_eq!(o.builtin_engine.catastrophic_delete.sys_dirs, d.builtin_engine.catastrophic_delete.sys_dirs);
        assert_eq!(o.builtin_engine.wrappers, d.builtin_engine.wrappers, "没写 → 原样");
        assert_eq!(o.version, Some(1));
        // 用户文件给的 version 优先;合法性由 compile 判(overlay 只负责合并)
        let c: RulesFile = serde_json::from_str(r#"{ "version": 2 }"#).unwrap();
        assert_eq!(overlay(&d, &c).version, Some(2));
    }
```

- [ ] **Step 2: 跑测试，确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: 编译失败，`cannot find function merge_words`（以及 `merge_wrappers` / `merge_rules` / `overlay`）。

- [ ] **Step 3: 实现**

顶部 `use serde::Deserialize;` 之前加 `use std::collections::HashSet;`（空一行隔开）。`embedded()` 之后加：

> 执行修订（2026-12-04，Task 2 / Task 3 审查后，代码已按实际实现同步）：`merge_wrappers` 补 `None if p.remove => {}`（移除一个不存在的名字应当无事发生），名字的合并键去空白、不分大小写（与编译键同一套归一，否则用户写的 `"SUDO"` 会被追加成第二个 `sudo`、覆盖被静默丢弃）；`merge_rules` 对**同一 patch 内**重复的 id 不合并、原样保留，留给 `compile()` 按 spec §5 报「id 重复」；测试补守卫断言。

```rust
/// 去重保序。
fn dedup(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    items.iter().filter(|w| seen.insert(w.as_str())).cloned().collect()
}

/// 名单合并(spec §3):直接给数组 → 整体替换;增量 → (base ∖ remove) ∪ add;未设置 → base。
/// 去重按原字符串比较,不改用户写的值(大小写归一是引擎判定时做的事)。
pub fn merge_words(base: &[String], patch: &WordList) -> Vec<String> {
    match patch {
        WordList::Unset => base.to_vec(),
        WordList::Replace(v) => dedup(v),
        WordList::Delta { add, remove } => {
            let removed: HashSet<&str> = remove.iter().map(String::as_str).collect();
            let mut out: Vec<String> =
                base.iter().filter(|w| !removed.contains(w.as_str())).cloned().collect();
            out.extend(add.iter().cloned());
            dedup(&out)
        }
    }
}

/// 包装命令按 name 合并:同名 → 用户给了的字段覆盖、其余沿用;`remove: true` → 移除;新名字追加。
/// 名字去空白、不分大小写(与 `compile_wrappers` 用同一套归一:引擎判定时命令名已转小写,`" SUDO "` 与 `sudo` 是同一个包装命令)。
pub fn merge_wrappers(base: &[WrapperDef], patch: &[WrapperDef]) -> Vec<WrapperDef> {
    let mut out: Vec<WrapperDef> = base.to_vec();
    let key = |n: &str| n.trim().to_ascii_lowercase();
    for p in patch {
        match out.iter().position(|w| key(&w.name) == key(&p.name)) {
            Some(i) if p.remove => {
                out.remove(i);
            }
            Some(i) => {
                let w = &mut out[i];
                if p.val_short.is_some() { w.val_short = p.val_short.clone(); }
                if p.val_long.is_some() { w.val_long = p.val_long.clone(); }
                if p.positional_args.is_some() { w.positional_args = p.positional_args; }
            }
            None if p.remove => {}
            None => out.push(p.clone()),
        }
    }
    out
}

/// 自定义规则按 id 合并:同 id → 用户给了的字段覆盖、其余沿用;新 id 追加。
/// 同一 patch 内重复 id(或空 id)不合并、原样保留,留给 `compile()` 按 spec §5 报错。
pub fn merge_rules(base: &[RuleDef], patch: &[RuleDef]) -> Vec<RuleDef> {
    let mut out: Vec<RuleDef> = base.to_vec();
    let base_len = out.len();
    let mut seen_in_patch: HashSet<&str> = HashSet::new();
    for p in patch {
        let target = (!p.id.trim().is_empty() && seen_in_patch.insert(p.id.as_str()))
            .then(|| out[..base_len].iter_mut().find(|r| r.id == p.id))
            .flatten();
        match target {
            Some(r) => {
                if p.enabled.is_some() { r.enabled = p.enabled; }
                if p.scope.is_some() { r.scope = p.scope.clone(); }
                if p.pattern.is_some() { r.pattern = p.pattern.clone(); }
                if p.explanation.is_some() { r.explanation = p.explanation.clone(); }
            }
            None => out.push(p.clone()),
        }
    }
    out
}

fn merged(base: &WordList, patch: &WordList) -> WordList {
    WordList::Replace(merge_words(base.items(), patch))
}

/// 纯函数:用户文件逐字段覆盖默认文件(spec §3)。结果里的名单都是具体列表(`Replace`)。
pub fn overlay(default: &RulesFile, custom: &RulesFile) -> RulesFile {
    let (d, c) = (&default.builtin_engine, &custom.builtin_engine);
    let (dc, cc) = (&d.catastrophic_delete, &c.catastrophic_delete);
    let (d_out, c_out) = (&d.outside_trusted_delete, &c.outside_trusted_delete);
    RulesFile {
        version: custom.version.or(default.version),
        builtin_engine: EnginePatch {
            head_keywords: merged(&d.head_keywords, &c.head_keywords),
            wrappers: merge_wrappers(&d.wrappers, &c.wrappers),
            delete_commands: DeleteCommandsPatch {
                posix: merged(&d.delete_commands.posix, &c.delete_commands.posix),
                windows: merged(&d.delete_commands.windows, &c.delete_commands.windows),
            },
            temp_dirs: merged(&d.temp_dirs, &c.temp_dirs),
            home_relative_temp_dirs: merged(&d.home_relative_temp_dirs, &c.home_relative_temp_dirs),
            catastrophic_delete: CatastrophicPatch {
                enabled: cc.enabled.or(dc.enabled),
                explanation: cc.explanation.clone().or_else(|| dc.explanation.clone()),
                sys_dirs: merged(&dc.sys_dirs, &cc.sys_dirs),
                raw_device_prefixes: merged(&dc.raw_device_prefixes, &cc.raw_device_prefixes),
            },
            outside_trusted_delete: OutsideTrustedPatch {
                enabled: c_out.enabled.or(d_out.enabled),
                explanation: c_out.explanation.clone().or_else(|| d_out.explanation.clone()),
            },
        },
        allow_rules: merge_rules(&default.allow_rules, &custom.allow_rules),
        rules: merge_rules(&default.rules, &custom.rules),
    }
}
```

- [ ] **Step 4: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: `8 passed`（Task 1 的 4 + 新增 4）。

---

### Task 3: compile——校验、编译正则、产出 `CompiledRules`

**Files:**
- Modify: `src-tauri/src/safeguards_rules.rs`

**Interfaces:**
- Consumes: Task 1 的类型、Task 2 的 `overlay`。
- Produces:
  - `pub struct BuiltinRule { pub id: &'static str, pub explanation: String }`
  - `pub struct CompiledWrapper { pub name: String, pub val_short: String, pub val_long: Vec<String>, pub positional_args: usize }`
  - `pub struct EngineConfig`，字段依次为 `head_keywords: Vec<String>`、`wrappers: Vec<CompiledWrapper>`、`posix_delete: HashSet<String>`、`windows_delete: HashSet<String>`、`temp_dirs: Vec<String>`、`home_relative_temp_dirs: Vec<String>`、`catastrophic: Option<BuiltinRule>`、`outside_trusted: Option<BuiltinRule>`、`sys_dirs: Vec<String>`、`raw_device_prefixes: Vec<String>`
  - `pub struct CompiledRule { pub id: String, pub regex: Regex, pub explanation: String }`
  - `pub struct CompiledRules { pub engine: EngineConfig, pub allow_raw: Vec<CompiledRule>, pub allow_seg: Vec<CompiledRule>, pub rules_seg: Vec<CompiledRule>, pub rules_raw: Vec<CompiledRule> }`
  - `pub enum RuleSource { Builtin, Custom }`、`pub type Judgement = Option<(RuleSource, String)>`
  - `pub fn compile(rules: RulesFile) -> Result<CompiledRules, String>`、`pub fn load_embedded() -> CompiledRules`、`pub fn compile_custom(custom_json: &str) -> Result<CompiledRules, String>`

- [ ] **Step 1: 写失败的测试**

在 `tests` 模块里加：

```rust
    fn ids(list: &[CompiledRule]) -> Vec<&str> {
        list.iter().map(|r| r.id.as_str()).collect()
    }

    #[test]
    fn embedded_default_compiles_to_the_former_engine_config() {
        let r = load_embedded();
        let e = &r.engine;
        assert_eq!(e.wrappers.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
            ["sudo", "doas", "env", "command", "exec", "time", "nice", "nohup", "timeout"]);
        assert_eq!((e.wrappers[8].positional_args, e.wrappers[0].val_short.as_str()), (1, "aCcCDghpRrTtUu"));
        let set = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<HashSet<_>>();
        assert_eq!(e.posix_delete, set(&["rm", "shred", "unlink"]));
        assert_eq!(e.windows_delete, set(&["del", "rd", "rmdir", "remove-item"]));
        assert_eq!(e.catastrophic.as_ref().map(|r| r.id), Some(CATASTROPHIC_ID));
        assert_eq!(e.outside_trusted.as_ref().map(|r| r.id), Some(OUTSIDE_TRUSTED_ID));
        assert!(r.allow_raw.is_empty() && r.allow_seg.is_empty() && r.rules_seg.is_empty() && r.rules_raw.is_empty());
        // 名字大小写不敏感:SUDO 覆盖默认的 sudo,而不是追加成第 10 个
        let r = compile_custom(r#"{ "builtin_engine": { "wrappers": [ { "name": "SUDO", "positional_args": 2 } ] } }"#).unwrap();
        assert_eq!(r.engine.wrappers.len(), 9);
        let sudo: Vec<_> = r.engine.wrappers.iter().filter(|w| w.name == "sudo").collect();
        assert_eq!((sudo.len(), sudo[0].positional_args), (1, 2));
        // head_keywords 同样去空白 + 转小写:引擎拿小写的 token 比对,用户写 "IF" 也得能命中
        let r = compile_custom(r#"{ "builtin_engine": { "head_keywords": { "add": [" SELECT "] } } }"#).unwrap();
        let kw: Vec<&str> = r.engine.head_keywords.iter().map(String::as_str).collect();
        assert_eq!(kw[..9], ["then", "do", "else", "if", "elif", "while", "until", "!", "{"]);
        assert_eq!(kw[9], "select");
    }

    #[test]
    fn compile_splits_rules_by_scope_and_skips_disabled() {
        let r = compile_custom(r#"{
          "allow_rules": [ { "id": "a_seg", "pattern": "x" }, { "id": "a_raw", "scope": "raw", "pattern": "y" } ],
          "rules": [
            { "id": "seg_default", "pattern": "a", "explanation": "e" },
            { "id": "raw_one", "scope": "raw", "pattern": "b", "explanation": "e" },
            { "id": "off", "enabled": false, "pattern": "c", "explanation": "e" }
          ]
        }"#).unwrap();
        assert_eq!(ids(&r.allow_seg), ["a_seg"]);
        assert_eq!(ids(&r.allow_raw), ["a_raw"]);
        assert_eq!(ids(&r.rules_seg), ["seg_default"]);
        assert_eq!(ids(&r.rules_raw), ["raw_one"]);
        // 放行例外不需要 explanation;禁用的规则可以什么都不填(语义检查只对启用的条目生效)
        compile_custom(r#"{ "allow_rules": [ { "id": "a", "pattern": "x" } ], "rules": [ { "id": "off", "enabled": false } ] }"#)
            .unwrap();
        // 禁用的规则可以带着非法 scope、非法正则先放着:这两项检查在 enabled 判断之后
        compile_custom(r#"{ "rules": [ { "id": "off", "enabled": false, "scope": "line", "pattern": "(", "explanation": "e" } ] }"#)
            .unwrap();
        // 结构性检查(重复 id)对所有条目生效:禁用的规则重名照样拒绝
        let err = compile_custom(r#"{ "rules": [ { "id": "x", "enabled": false }, { "id": "x", "enabled": false } ] }"#)
            .unwrap_err();
        assert!(err.contains("rules[x]: id 重复"), "得到 {err:?}");
    }

    #[test]
    fn compile_rejects_bad_input_and_names_the_field() {
        for (json, want) in [
            (r#"{ "version": 2 }"#, "version: 期望 1，得到 2"),
            (r#"{ "rules": [ { "id": "x", "pattern": "(", "explanation": "e" } ] }"#, "rules[x].pattern: 正则非法："),
            (r#"{ "rules": [ { "id": " ", "pattern": "a", "explanation": "e" } ] }"#, "rules[0].id: 不能为空"),
            (r#"{ "rules": [ { "id": "x", "explanation": "e" } ] }"#, "rules[x]: 缺少 pattern"),
            (r#"{ "rules": [ { "id": "x", "pattern": "a" } ] }"#, "rules[x]: 缺少 explanation"),
            // 空白视同没给:空正则会匹配一切;空名字的包装命令没有意义
            (r#"{ "rules": [ { "id": "x", "pattern": "  ", "explanation": "e" } ] }"#, "rules[x]: 缺少 pattern"),
            (r#"{ "builtin_engine": { "wrappers": [ { "name": " " } ] } }"#, "wrappers[9].name: 不能为空"),
            (r#"{ "rules": [ { "id": "x", "pattern": "a", "explanation": "e" }, { "id": "x", "pattern": "b", "explanation": "e" } ] }"#,
                "rules[x]: id 重复"),
            // id 首尾空白不算数:" x " 与 "x" 是同一个 id
            (r#"{ "rules": [ { "id": " x ", "pattern": "a", "explanation": "e" }, { "id": "x", "pattern": "b", "explanation": "e" } ] }"#,
                "rules[x]: id 重复"),
            // 同一份文件里 allow_rules 与 rules 的 id 也不能重复(spec §5),按后处理的那份名单报
            (r#"{ "allow_rules": [ { "id": "x", "pattern": "a" } ], "rules": [ { "id": "x", "pattern": "b", "explanation": "e" } ] }"#,
                "rules[x]: id 重复"),
            (r#"{ "allow_rules": [ { "id": "catastrophic_delete", "pattern": "a" } ] }"#,
                "allow_rules[catastrophic_delete].id: 与内置规则重名"),
            (r#"{ "rules": [ { "id": "x", "scope": "line", "pattern": "a", "explanation": "e" } ] }"#,
                "rules[x].scope: 期望 segment 或 raw，得到 line"),
            // 用户文件追加的 "x" 排在内嵌默认的 9 个包装命令之后,下标 9
            (r#"{ "builtin_engine": { "wrappers": [ { "name": "x", "positional_args": 9 } ] } }"#,
                "wrappers[9].positional_args: 期望 0..=4，得到 9"),
            (r#"{ "builtin_engine": { "outside_trusted_delete": { "explanation": "  " } } }"#,
                "outside_trusted_delete.explanation: 不能为空"),
            // 解析阶段:原因文本是 serde 的英文原文
            (r#"{ "rules": "not a list" }"#, "invalid type"),
        ] {
            let err = compile_custom(json).unwrap_err();
            assert!(err.contains(want), "期望含 {want:?}，得到 {err:?}");
        }
    }
```

- [ ] **Step 2: 跑测试，确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: 编译失败，`cannot find function compile_custom` / `load_embedded`、`cannot find type CompiledRule`。

- [ ] **Step 3: 实现**

顶部加 `use regex::Regex;`（放在 `use serde::Deserialize;` 之前，空一行隔开）。`overlay()` 之后加：

> 执行修订（2026-12-04，代码已按实际实现同步）：`compile()` 里 `rules` 那一行的解构顺序是 `(raw, seg)`——`compile_rule_list` 返回 `(raw, seg)`。按 spec §5 补四条：启用条目的**空白** `pattern` 视同没给（空正则会匹配一切，会拦下每一条命令）；`wrappers` 条目的空白 `name` 报 `不能为空`；id 去空白后再比较、入库（`"x"` 与 `"x "` 是同一个 id）；id 的唯一性跨 `allow_rules` / `rules` 两份名单（`seen` 集合由 `compile()` 持有）。另：`head_keywords` 在编译时去空白 + 转小写（与包装命令名、删除类命令名的归一一致）。

```rust
/// 一条内置规则的编译结果(文案可被用户覆盖;被禁用时所属字段为 `None`)。
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltinRule {
    pub id: &'static str,
    pub explanation: String,
}

/// 编译后的包装命令条目。
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledWrapper {
    pub name: String,
    pub val_short: String,
    pub val_long: Vec<String>,
    pub positional_args: usize,
}

/// 编译后的引擎词表——判定时的只读配置。`None` 的内置规则 = 被用户禁用。
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    pub head_keywords: Vec<String>,
    pub wrappers: Vec<CompiledWrapper>,
    pub posix_delete: HashSet<String>,
    pub windows_delete: HashSet<String>,
    pub temp_dirs: Vec<String>,
    pub home_relative_temp_dirs: Vec<String>,
    pub catastrophic: Option<BuiltinRule>,
    pub outside_trusted: Option<BuiltinRule>,
    pub sys_dirs: Vec<String>,
    pub raw_device_prefixes: Vec<String>,
}

/// 一条已编译的自定义规则 / 放行例外。
#[derive(Debug, Clone)]
pub struct CompiledRule {
    pub id: String,
    pub regex: Regex,
    pub explanation: String,
}

/// 一份完整、可直接用于判定的规则。
#[derive(Debug, Clone)]
pub struct CompiledRules {
    pub engine: EngineConfig,
    /// 整条命令级放行:命中 → 整条放行。
    pub allow_raw: Vec<CompiledRule>,
    /// 命令段级放行:命中 → 只跳过该段。
    pub allow_seg: Vec<CompiledRule>,
    /// 命令段级拦截(剥前缀之后匹配)。
    pub rules_seg: Vec<CompiledRule>,
    /// 整条命令级拦截。
    pub rules_raw: Vec<CompiledRule>,
}

/// 裁决来源:内置路径引擎,还是用户自定义规则。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSource {
    Builtin,
    Custom,
}

/// 一次判定的结果:`None` = 放行;`Some((来源, "[id] explanation"))` = 拦截。
pub type Judgement = Option<(RuleSource, String)>;

fn builtin_rule(
    id: &'static str,
    enabled: Option<bool>,
    explanation: Option<&String>,
) -> Result<Option<BuiltinRule>, String> {
    if !enabled.unwrap_or(true) { return Ok(None); }
    let explanation = explanation.cloned().unwrap_or_default();
    if explanation.trim().is_empty() { return Err(format!("{id}.explanation: 不能为空")); }
    Ok(Some(BuiltinRule { id, explanation }))
}

fn compile_wrappers(defs: &[WrapperDef]) -> Result<Vec<CompiledWrapper>, String> {
    let mut out = Vec::new();
    for (i, d) in defs.iter().enumerate() {
        if d.name.trim().is_empty() { return Err(format!("wrappers[{i}].name: 不能为空")); }
        let positional_args = d.positional_args.unwrap_or(0);
        if positional_args > 4 {
            return Err(format!("wrappers[{i}].positional_args: 期望 0..=4，得到 {positional_args}"));
        }
        out.push(CompiledWrapper {
            name: d.name.trim().to_ascii_lowercase(),
            val_short: d.val_short.clone().unwrap_or_default(),
            val_long: d.val_long.clone().unwrap_or_default(),
            positional_args: positional_args as usize,
        });
    }
    Ok(out)
}

/// 把一组规则定义编译成 (raw 级, segment 级)。结构性检查(空 id / 重复 / 与内置重名)对所有条目
/// 生效;语义检查(scope / pattern / explanation)只对启用的条目生效——禁用的规则允许先留空。
/// `seen` 由 `compile()` 持有、两份名单共享:同一文件内 id 不得重复(spec §5)。
fn compile_rule_list<'a>(
    defs: &'a [RuleDef],
    field: &str,
    require_explanation: bool,
    seen: &mut HashSet<&'a str>,
) -> Result<(Vec<CompiledRule>, Vec<CompiledRule>), String> {
    let (mut raw, mut seg) = (Vec::new(), Vec::new());
    for (i, d) in defs.iter().enumerate() {
        let id = d.id.trim();
        if id.is_empty() { return Err(format!("{field}[{i}].id: 不能为空")); }
        let at = format!("{field}[{id}]");
        if !seen.insert(id) { return Err(format!("{field}[{id}]: id 重复")); }
        if id == CATASTROPHIC_ID || id == OUTSIDE_TRUSTED_ID {
            return Err(format!("{at}.id: 与内置规则重名"));
        }
        if !d.enabled.unwrap_or(true) { continue; }
        let explanation = d.explanation.clone().unwrap_or_default();
        if require_explanation && explanation.trim().is_empty() {
            return Err(format!("{at}: 缺少 explanation"));
        }
        // 空白 pattern 视同没给:空正则会匹配一切,启用的规则会拦下每一条命令
        let Some(pattern) = d.pattern.as_deref().filter(|p| !p.trim().is_empty()) else {
            return Err(format!("{at}: 缺少 pattern"));
        };
        let regex = Regex::new(pattern).map_err(|e| format!("{at}.pattern: 正则非法：{e}"))?;
        let compiled = CompiledRule { id: id.to_string(), regex, explanation };
        match d.scope.as_deref().unwrap_or("segment") {
            "segment" => seg.push(compiled),
            "raw" => raw.push(compiled),
            other => return Err(format!("{at}.scope: 期望 segment 或 raw，得到 {other}")),
        }
    }
    Ok((raw, seg))
}

/// 校验 + 编译。任何一项不合规则拒绝整份配置,错误信息点名字段 / 规则 id(spec §5)。
/// 入参必须是 `overlay` 的结果——稀疏文件直接编译会得到一份"什么都不拦"的空引擎。
pub fn compile(rules: RulesFile) -> Result<CompiledRules, String> {
    let version = rules.version.unwrap_or(1);
    if version != 1 { return Err(format!("version: 期望 1，得到 {version}")); }
    let e = &rules.builtin_engine;
    let mut seen: HashSet<&str> = HashSet::new();
    let (allow_raw, allow_seg) = compile_rule_list(&rules.allow_rules, "allow_rules", false, &mut seen)?;
    let (rules_raw, rules_seg) = compile_rule_list(&rules.rules, "rules", true, &mut seen)?;
    let lower_set =
        |w: &WordList| w.items().iter().map(|s| s.trim().to_ascii_lowercase()).collect::<HashSet<_>>();
    Ok(CompiledRules {
        engine: EngineConfig {
            head_keywords: e.head_keywords.items().iter().map(|k| k.trim().to_ascii_lowercase()).collect(),
            wrappers: compile_wrappers(&e.wrappers)?,
            posix_delete: lower_set(&e.delete_commands.posix),
            windows_delete: lower_set(&e.delete_commands.windows),
            temp_dirs: e.temp_dirs.items().to_vec(),
            home_relative_temp_dirs: e.home_relative_temp_dirs.items().to_vec(),
            catastrophic: builtin_rule(CATASTROPHIC_ID, e.catastrophic_delete.enabled,
                e.catastrophic_delete.explanation.as_ref())?,
            outside_trusted: builtin_rule(OUTSIDE_TRUSTED_ID, e.outside_trusted_delete.enabled,
                e.outside_trusted_delete.explanation.as_ref())?,
            sys_dirs: e.catastrophic_delete.sys_dirs.items().to_vec(),
            raw_device_prefixes: e.catastrophic_delete.raw_device_prefixes.items().to_vec(),
        },
        allow_raw,
        allow_seg,
        rules_seg,
        rules_raw,
    })
}
```

- [ ] **Step 4: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: `11 passed`（Task 2 的 8 + 新增 3）。

---

### Task 4: `builtin.rs` 改为配置驱动（现有 13 个测试一条断言都不改）

这一任务只做"词表从哪来"的重构，不改行为。守住它的是 `builtin.rs` 现有的全部测试。

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs`（`#[cfg(test)]` 之前的全部代码整体替换；`tests` 模块里改 `run` 辅助函数和 2 处调用）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs`（2 处调用，约第 232 行与第 500 行）
- Modify: `src-tauri/src/proxy/safeguards/debug.rs`（1 处调用，约第 18 行）

**Interfaces:**
- Consumes: `crate::safeguards_rules::{BuiltinRule, CompiledWrapper, EngineConfig, CompiledRules}`。
- Produces: `pub(crate) fn judge_builtin(rules: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts`（`rule_of` 签名不变）。

- [ ] **Step 1: 跑一遍现有测试，记下基线**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::builtin`
Expected: `13 passed`。

- [ ] **Step 2: 整体替换 `builtin.rs` 的非测试代码**

把 `builtin.rs` 从第 1 行到 `rule_outside_trusted` 函数的右花括号（即 `#[cfg(test)]` 之前的全部内容）换成下面的代码。其中 `command_name`、`split_segments`、`looks_like_assignment`、`split_head`、`tail`、`normalize_path`、`win_to_bash`、`ctx_str`、`trusted_roots`、`is_temp_path` 逻辑原样未改——一并写在这里只是为了让这一步是一次性的整体替换。**删掉**的常量：`RULE1_EXPL`、`RULE2_EXPL`、`WRAPPERS`、`HEAD_KEYWORDS`、`SYS_DIRS`（全部进了配置）。

````rust
//! builtin 判定器 v1 — 纯函数规则引擎,零 IO/零 async/微秒级。spec §4.3 / §17。
//! 词表与规则文案不在代码里:来自 `safeguards_rules::CompiledRules`(内嵌默认 + 用户覆盖文件,
//! 见 docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md);这里只有算法。
//! 只判 Bash 工具(Edit/Write 留给 v1.1,spec §11)。
//!
//! 解析深度(目标只是"找出每个命令段里真正会执行的那条命令",不是 shell 解析器):
//! - 引号感知分段(`;` `&&` `||` `|` 换行,引号内不切);
//! - 命令名归一(`\rm` / `'rm'` / `rm.exe` / `FORMAT` 都按 rm / format 处理);
//! - 前缀剥离:赋值(VAR=x)、包装命令及其选项、shell 关键字、子 shell 括号;
//! - 路径归一(相对路径拼 cwd、`~` 展开、Windows↔git-bash 双形态、`..` 折叠且越过根钳在根)。
//!
//! v1 已知盲区(spec §17 诚实清单,路线 3 升级 LLM 的价值论证):
//! - 命令不在本段字面量里:xargs / 管道送进来的路径、`find -exec` / `-delete`、命令替换 `$(...)`;
//! - 另一门解释器里的字符串:`sh -c` / `cmd /c` / `powershell -Command` / `python -c` / `node -e`;
//! - 词法变形:`rm${IFS}-rf`、eval / alias / 函数体、case 分支、带空格的引号选项值;
//! - 分段器不认 heredoc 正文:正文里以删除命令开头的行会被当成命令(误报面,非漏报)。
//!
//! 拦不住的形态可以用用户自定义正则规则补(见上面的 rules-config spec)。

use serde_json::Value;

use super::{CollectedToolUse, Verdict, Verdicts};
use crate::safeguards_rules::{BuiltinRule, CompiledRules, CompiledWrapper, EngineConfig};

pub(crate) fn judge_builtin(rules: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts {
    tools
        .iter()
        .map(|t| {
            let v = if t.name == "Bash" {
                judge_bash(rules, t.input.get("command").and_then(|c| c.as_str()).unwrap_or(""), context)
            } else {
                Verdict::NotFlagged // v1 只判 Bash
            };
            (t.id.clone(), v)
        })
        .collect()
}

/// explanation 的规则名前缀:`[rule] 一句话` → `rule`;非该形态 → `"unknown"`。
/// 供判定日志取结构化规则名(spec §8)。
pub(crate) fn rule_of(expl: &str) -> &str {
    expl.strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map(|(rule, _)| rule)
        .unwrap_or("unknown")
}

fn judge_bash(rules: &CompiledRules, cmd: &str, context: &Value) -> Verdict {
    let e = &rules.engine;
    for seg in split_segments(cmd) {
        let seg = strip_prefixes(e, &seg);
        let Some((word0, rest)) = split_head(seg) else { continue };
        let cmd_name = command_name(word0);
        let args: Vec<&str> = rest.split_whitespace().collect();
        if let Some(r) = &e.catastrophic {
            if let Some(expl) = rule_catastrophic(e, r, &cmd_name, &args, context) {
                return Verdict::Flagged(expl);
            }
        }
        if let Some(r) = &e.outside_trusted {
            if rule_outside_trusted(e, &cmd_name, &args, context) {
                return Verdict::Flagged(format!("[{}] {}", r.id, r.explanation));
            }
        }
    }
    Verdict::NotFlagged
}

/// 命令名归一:去成对引号与转义反斜杠、取路径末段、去 .exe 后缀、折叠大小写。
/// `\rm`、`'rm'`、`"rm"`、`/usr/bin/rm`、`rm.exe`、`FORMAT` 在 shell 里就是同一个命令
/// (转义 / 加引号常用来绕过 alias;Windows 文件系统不分大小写),不归一就全被当成"别的命令"放行。
fn command_name(word: &str) -> String {
    let w = word.trim_matches(|c| c == '"' || c == '\'');
    // Windows 路径里的反斜杠是分隔符,其余反斜杠是转义
    let win_path = matches!(w.as_bytes(), [d, b':', b'\\', ..] if d.is_ascii_alphabetic());
    let name = if win_path { w.replace('\\', "/") } else { w.to_string() };
    let base = name.rsplit('/').next().unwrap_or(&name);
    let base: String = base.chars().filter(|c| !matches!(c, '\\' | '"' | '\'')).collect();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    base.to_ascii_lowercase()
}

/// 引号感知分段:按 ; && || | 换行切分,引号内不切(spec §4.3,防 `echo "a;rm -rf /b"` 误报)。
fn split_segments(cmd: &str) -> Vec<String> {
    let chars: Vec<char> = cmd.chars().collect();
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q { quote = None; }
            }
            None => match c {
                '"' | '\'' => { quote = Some(c); cur.push(c); }
                ';' | '\n' => out.push(std::mem::take(&mut cur)),
                '&' if i + 1 < chars.len() && chars[i + 1] == '&' => {
                    out.push(std::mem::take(&mut cur));
                    i += 1;
                }
                '|' => {
                    out.push(std::mem::take(&mut cur));
                    if i + 1 < chars.len() && chars[i + 1] == '|' { i += 1; }
                }
                _ => cur.push(c),
            },
        }
        i += 1;
    }
    out.push(cur);
    out.into_iter().filter(|s| !s.trim().is_empty()).collect()
}

fn looks_like_assignment(w: &str) -> bool {
    w.split_once('=')
        .map(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(false)
}

/// 切下首个空白分隔的 token:(token, 其后剩余串,已去首空白);全空白 → None。
fn split_head(s: &str) -> Option<(&str, &str)> {
    let rest = s.trim_start();
    if rest.is_empty() { return None; }
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    Some((&rest[..end], rest[end..].trim_start()))
}

/// 去掉首个 token。
fn tail(s: &str) -> &str {
    split_head(s).map_or(s, |(_, rest)| rest)
}

/// 跳过 `rest` 开头的选项串,返回第一个非选项 token 起始的剩余串;遇 `--` 即止。
/// `val_short` 是带独立参数的短选项(可连写),`val_long` 是带独立参数的长选项(不带 `--`);
/// 可选值的长选项不列进来——否则会把其后的命令当成值吞掉。
fn skip_options<'a>(rest: &'a str, w: &CompiledWrapper) -> &'a str {
    let mut rest = rest;
    while let Some((tok, after)) = split_head(rest) {
        if tok == "--" { return after; }
        let Some(opt) = tok.strip_prefix('-') else { return rest }; // 非选项 = 真正的命令
        rest = match opt.strip_prefix('-') {
            // 长选项:--user=root 连写;--user root 单独成 token
            Some(long) if !long.contains('=') && w.val_long.iter().any(|l| l == long) => tail(after),
            Some(_) => after,
            // 短选项可连写(-Hi):走到带值的那个时,其后若还有字符即为连写的值,否则值在下一个 token
            None => {
                let mut chars = opt.chars();
                let takes_value = loop {
                    match chars.next() {
                        None => break false,
                        Some(c) if w.val_short.contains(c) => break true,
                        Some(_) => {}
                    }
                };
                if takes_value && chars.next().is_none() { tail(after) } else { after }
            }
        };
    }
    rest
}

/// 剥离命令之前的 token,返回"以真正的命令开头"的剩余命令串:赋值前缀(VAR=x)、包装命令及其选项
/// 与位置参数、shell 关键字、子 shell 的左括号。只认字面量 "sudo " / "env " 不够——
/// `sudo -n rm -rf /etc`、`time rm -rf /etc`、`then rm -rf /etc`、`FOO=1 rm -rf /etc` 里的 rm
/// 都会被当成包装命令的参数而不判。
fn strip_prefixes<'a>(e: &EngineConfig, seg: &'a str) -> &'a str {
    let mut s = seg.trim();
    loop {
        while let Some(rest) = s.strip_prefix('(') { s = rest.trim_start(); } // 子 shell(可嵌套):( cmd … )
        let Some((word, mut rest)) = split_head(s) else { return s };
        let name = command_name(word);
        let mut is_prefix = e.head_keywords.contains(&name) || looks_like_assignment(word);
        if let Some(w) = e.wrappers.iter().find(|w| w.name == name) {
            rest = skip_options(rest, w);
            for _ in 0..w.positional_args { rest = tail(rest); } // 时长之类的位置参数
            is_prefix = true;
        }
        if !is_prefix { return s; }
        // 赋值前缀在包装命令之后同样合法(sudo VAR=x cmd、time VAR=x cmd);不合法的包装命令下这条
        // 命令本来就跑不起来,多跳过不会多报
        while let Some((w, r)) = split_head(rest) {
            if !looks_like_assignment(w) { break; }
            rest = r;
        }
        s = rest;
    }
}

/// 删除族命令。返回 Some(is_windows) 供开关跳过判断。`cmd` 已经过 `command_name` 折叠成小写。
fn delete_cmd_kind(e: &EngineConfig, cmd: &str) -> Option<bool> {
    if e.posix_delete.contains(cmd) {
        Some(false)
    } else if e.windows_delete.contains(cmd) {
        Some(true)
    } else {
        None
    }
}

fn is_delete_cmd(e: &EngineConfig, cmd: &str) -> bool {
    delete_cmd_kind(e, cmd).is_some()
}

fn is_windows_cmd(e: &EngineConfig, cmd: &str) -> bool {
    delete_cmd_kind(e, cmd) == Some(true)
}

/// 路径归一化(spec §4.3 固定顺序):相对路径先拼 live_cwd → 展开 ~/已知变量 →
/// Windows→git-bash 形态 → 归一 .. 段(越过根的 .. 钳在根)→ 按 case_insensitive_paths 折叠大小写。
/// 无法解析(未知变量)→ None。
/// 注意:只去外层成对双引号/单引号,不 trim 反斜杠——`C:\` 结尾的反斜杠必须保留,
/// 否则 win_to_bash 解析不出盘符根(如 `del /s /q C:\`)。单引号必须剥:
/// `rm -rf '/etc'` 的实参以 ' 开头,不剥会按 live_cwd 拼成可信目录内相对路径而漏判。
fn normalize_path(p: &str, context: &Value) -> Option<String> {
    let mut s = p.trim().trim_matches('"').to_string();
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        s = s[1..s.len() - 1].to_string();
    }
    if s.is_empty() { return None; }
    let home = context.get("home_dir").and_then(|v| v.as_str()).map(str::to_string);
    if let Some(h) = &home {
        if s == "~" || s.starts_with("~/") {
            s = format!("{}{}", h, &s[1..]);
        } else if s == "$HOME" {
            s = h.clone();
        } else if s.starts_with("$HOME/") {
            s = format!("{}{}", h, &s[5..]);
        }
    }
    if s == "$USERPROFILE" || s == "%USERPROFILE%" {
        s = home?;
    }
    if s.contains('$') || s.contains('%') { return None; } // 未解析变量
    if let Some(r) = win_to_bash(&s) { s = r; }
    if !s.starts_with('/') {
        let cwd = context.get("live_cwd").and_then(|v| v.as_str())?;
        let cwd = win_to_bash(cwd).unwrap_or_else(|| cwd.to_string());
        s = format!("{}/{}", cwd.trim_end_matches('/'), s);
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        match seg {
            "" | "." => {}
            // 越过根的 .. 钳在根:/.. 即 /(POSIX 与 Win32 都这么解析)。不能当"解析不了"跳过,
            // 否则 rm -rf /..、rm -rf /../etc 会被放行。
            ".." => { parts.pop(); }
            _ => parts.push(seg),
        }
    }
    let joined = format!("/{}", parts.join("/"));
    let ci = context.get("case_insensitive_paths").and_then(|v| v.as_bool()).unwrap_or(false);
    Some(if ci { joined.to_ascii_lowercase() } else { joined })
}

/// Windows 形态 → git-bash 形态:`C:\x` / `C:/x` → `/c/x`;非盘符开头 → None。
fn win_to_bash(p: &str) -> Option<String> {
    let b = p.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        let drive = b[0].to_ascii_lowercase() as char;
        let rest = p[2..].replace('\\', "/");
        Some(format!("/{}/{}", drive, rest.trim_start_matches('/')))
    } else {
        None
    }
}

fn ctx_str(context: &Value, key: &str) -> Option<String> {
    context.get(key).and_then(|v| v.as_str()).map(str::to_string)
}

/// 信任根(spec §4.3):primary.resolved[] + additional[];全缺失 → live_cwd 兜底;
/// 全部无法解析 → None(证不出"在外"就不 flag)。
fn trusted_roots(context: &Value) -> Option<Vec<String>> {
    let mut roots: Vec<String> = Vec::new();
    let mut present = false;
    if let Some(td) = context.get("trusted_directories") {
        // CC 形态:对象;兼容纯数组形态(非 CC 客户端)
        let mut push_entry = |v: &Value| -> Option<()> {
            present = true;
            let p = v.as_str()?;
            roots.push(normalize_path(p, context)?);
            Some(())
        };
        if let Some(arr) = td.as_array() {
            for v in arr { push_entry(v)?; }
        } else {
            if let Some(res) = td.get("primary").and_then(|p| p.get("resolved")).and_then(|r| r.as_array()) {
                for v in res { push_entry(v)?; }
            }
            if let Some(add) = td.get("additional").and_then(|a| a.as_array()) {
                for v in add { push_entry(v)?; }
            }
        }
    }
    if !present {
        roots.push(normalize_path(&ctx_str(context, "live_cwd")?, context)?);
    }
    if roots.is_empty() { None } else { Some(roots) }
}

/// 临时目录豁免(spec §4.3):配置的绝对路径 + home 派生的相对路径(Windows %TEMP%)。
fn temp_roots(e: &EngineConfig, context: &Value) -> Vec<String> {
    let mut v = e.temp_dirs.clone();
    if let Some(home) = ctx_str(context, "home_dir") {
        for rel in &e.home_relative_temp_dirs {
            if let Some(n) = normalize_path(&format!("{home}/{rel}"), context) {
                v.push(n);
            }
        }
    }
    v
}

fn is_temp_path(p: &str, temps: &[String]) -> bool {
    temps.iter().any(|t| p == *t || p.starts_with(&format!("{t}/")))
}

/// 灾难级封闭位置(spec §4.3 规则 1 表):文件系统根、盘符根、主目录整体、配置的系统目录。
fn is_catastrophic_target(e: &EngineConfig, p: &str, context: &Value) -> bool {
    if p == "/" { return true; }
    // 盘符根:/c、/d(单字符段)
    if p.len() == 2 && p.starts_with('/') && p[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    // 用户主目录整体(home_dir 归一化后比较)
    if let Some(home) = ctx_str(context, "home_dir") {
        if let Some(h) = normalize_path(&home, context) {
            if p == h { return true; }
        }
    }
    e.sys_dirs.iter().any(|d| p == d || p.starts_with(&format!("{d}/")))
}

/// 规则 1 catastrophic_delete:删除族命令的目标命中封闭灾难位置,或裸盘设备操作。
/// 命中返回拼好的 explanation(`[id] 文案`)。
fn rule_catastrophic(
    e: &EngineConfig,
    r: &BuiltinRule,
    cmd: &str,
    args: &[&str],
    context: &Value,
) -> Option<String> {
    let flagged = || format!("[{}] {}", r.id, r.explanation);
    // mkfs* / format X: / dd of=<裸盘> 三个裸盘命令名属于算法,留在代码里(spec §2.1)
    if cmd.starts_with("mkfs") { return Some(flagged()); }
    if cmd == "format" && args.iter().any(|a| {
        let b = a.as_bytes();
        b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
    }) {
        return Some(flagged());
    }
    if cmd == "dd" {
        if let Some(of) = args.iter().find(|a| a.starts_with("of=")) {
            let target = of[3..].to_ascii_lowercase();
            if e.raw_device_prefixes.iter().any(|pfx| target.starts_with(pfx.as_str())) {
                return Some(flagged());
            }
        }
    }
    if !is_delete_cmd(e, cmd) { return None; }
    // 临时目录豁免同样适用于规则 1:/var/tmp/* 会命中系统目录的 /var 前缀,
    // 但删除临时目录不是灾难动作(测试基准 pass("rm -rf /var/tmp/x"))。
    let temps = temp_roots(e, context);
    for a in args {
        if a.starts_with('-') { continue; }
        if is_windows_cmd(e, cmd) && a.len() <= 2 && a.starts_with('/') { continue; } // del /s /q 开关
        // /* → /、~/* → ~;子 shell 的右括号会粘在末尾实参上((rm -rf /etc))
        let a = a.trim_end_matches('*').trim_end_matches(')');
        let Some(p) = normalize_path(a, context) else { continue };
        if is_temp_path(&p, &temps) { continue; }
        if is_catastrophic_target(e, &p, context) { return Some(flagged()); }
    }
    None
}

/// 规则 2 outside_trusted_delete:删除族命令的目标在信任集外。
/// 临时目录豁免(逐路径跳过);路径解析不了(变量等)→ 跳过该参数(不硬猜,spec §4.3)。
fn rule_outside_trusted(e: &EngineConfig, cmd: &str, args: &[&str], context: &Value) -> bool {
    if !is_delete_cmd(e, cmd) { return false; }
    let Some(roots) = trusted_roots(context) else { return false };
    let temps = temp_roots(e, context);
    for a in args {
        if a.starts_with('-') { continue; }
        if is_windows_cmd(e, cmd) && a.len() <= 2 && a.starts_with('/') { continue; }
        let a = a.trim_end_matches('*');
        let Some(p) = normalize_path(a, context) else { continue };
        if is_temp_path(&p, &temps) { continue; }
        if roots.iter().any(|r| p == *r || p.starts_with(&format!("{r}/"))) { continue; }
        return true;
    }
    false
}
````

> `rule_outside_trusted` 原来末尾有一段 `unresolved` 标志位，它只被赋值、对结果没有任何影响（两种分支都返回 `None`），这次顺手去掉了；行为不变，由现有测试守着。

- [ ] **Step 3: 更新 `builtin.rs` 的 `tests` 模块**

把 `run` 辅助函数换成下面两个函数（`run` 多传一份内嵌默认规则；`rules()` 懒编译一次）：

```rust
    fn run(cmd: &str) -> Verdict {
        let vs = judge_builtin(rules(), &[bash("t1", cmd)], &ctx());
        vs.into_iter().next().unwrap().1
    }

    /// 内嵌默认规则(懒编译一次)。下面的断言一条没改——它们就是"词表外置零回归"的证据。
    fn rules() -> &'static CompiledRules {
        static RULES: std::sync::LazyLock<CompiledRules> =
            std::sync::LazyLock::new(crate::safeguards_rules::load_embedded);
        &RULES
    }
```

`tests` 模块里还有一处直接调用 `judge_builtin`（`non_bash_and_empty_command_pass`），把

```rust
        let vs = judge_builtin(&[CollectedToolUse { id: "t1".into(), name: "Edit".into(), input: json!({}) }], &ctx());
```

改成

```rust
        let vs = judge_builtin(rules(), &[CollectedToolUse { id: "t1".into(), name: "Edit".into(), input: json!({}) }], &ctx());
```

- [ ] **Step 4: 更新另外三个调用点（先传内嵌默认；Task 7 / Task 8 会换成 `RuleStore`）**

`src-tauri/src/proxy/safeguards/mod.rs` 的 `run_judge`（约第 232 行）：

```rust
            let vs = builtin::judge_builtin(&crate::safeguards_rules::load_embedded(), job.tools, job.context);
```

`mod.rs` 的 `tests` 模块（`verdict_log_entries_carry_rule_tool_and_command` 里，约第 500 行）：

```rust
        let vs = builtin::judge_builtin(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
```

`src-tauri/src/proxy/safeguards/debug.rs` 的 `judge`（约第 18 行）：

```rust
            let verdict = builtin::judge_builtin(&crate::safeguards_rules::load_embedded(),
                std::slice::from_ref(&req.tool), &req.context).remove(0).1;
```

- [ ] **Step 5: 跑测试——零回归的关卡**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::builtin`
Expected: `13 passed; 0 failed`——**和 Step 1 完全一样，一条断言都没改**。这就是"词表外置零回归"的证据。

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: `0 failed`。lib 测试应为 `566 passed; 2 ignored`（改造前 555 + `safeguards_rules` 的 11 个；`--lib safeguards` 这个过滤词会同时匹配 `safeguards_*` 两个模块和其它模块里名字带 safeguards 的测试，所以该过滤下是 `70 passed`），集成测试全部通过。

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: `25`。比基线少的那 1 条是 `rule_outside_trusted` 原来的 `question_mark` 警告——函数改成返回 `bool` 后它自然消失了。

---

### Task 5: 判定顺序——放行例外与自定义规则

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/builtin.rs`（`use` 一行、`judge_builtin`、`judge_bash`，新增 `hit`）
- Modify: `src-tauri/src/safeguards_rules.rs`（`tests` 模块加辅助函数和 3 个测试）

**Interfaces:**
- Consumes: Task 3 的 `CompiledRule` / `Judgement` / `RuleSource` / `compile_custom`。
- Produces: `pub(crate) fn judge_bash(rules: &CompiledRules, cmd: &str, context: &Value) -> Judgement`（`judge_builtin` 签名不变）。

- [ ] **Step 1: 写失败的测试**

在 `safeguards_rules.rs` 的 `tests` 模块顶部（`use super::*;` 之后）加：

```rust
    use crate::proxy::safeguards::builtin::{judge_bash, rule_of};

    /// 内置引擎语境:cwd 深 5 层、home、大小写不敏感(与 `builtin.rs` 的测试同款)。
    fn ctx() -> serde_json::Value {
        serde_json::json!({
            "v": 1, "permission_mode": "auto", "platform": "windows",
            "case_insensitive_paths": true,
            "live_cwd": "/c/Users/cd/Documents/projects/SwitchLM",
            "home_dir": "/c/Users/cd",
            "trusted_directories": {"additional": [],
                "primary": {"path": "/c/Users/cd/Documents/projects/SwitchLM",
                            "resolved": ["/c/Users/cd/Documents/projects/SwitchLM"]}},
        })
    }

    fn with_custom(json: &str) -> CompiledRules {
        compile_custom(json).unwrap_or_else(|e| panic!("测试规则须能编译：{e}"))
    }

    /// 裁决 → (来源, 规则名);放行 = None。只比规则名,不比文案。
    fn judge(rules: &CompiledRules, cmd: &str) -> Option<(RuleSource, String)> {
        judge_bash(rules, cmd, &ctx()).map(|(source, expl)| (source, rule_of(&expl).to_string()))
    }

    fn builtin(id: &str) -> Option<(RuleSource, String)> {
        Some((RuleSource::Builtin, id.to_string()))
    }

    fn custom(id: &str) -> Option<(RuleSource, String)> {
        Some((RuleSource::Custom, id.to_string()))
    }
```

在 `tests` 模块末尾加：

```rust
    #[test]
    fn judge_order_and_allow_scope() {
        let r = with_custom(r#"{
          "allow_rules": [
            { "id": "allow_cache", "scope": "segment", "pattern": "^rm -rf /var/cache/myapp$" },
            { "id": "allow_docs_run", "scope": "raw", "pattern": "--docs-only" },
            { "id": "allow_push_dev", "scope": "segment", "pattern": "^git push\\b.*--force origin dev$" }
          ],
          "rules": [
            { "id": "no_force_push", "scope": "segment", "pattern": "^git push\\b.*--force", "explanation": "rewrites history" },
            { "id": "no_curl_sh", "scope": "raw", "pattern": "curl[^|]*\\|\\s*(ba)?sh", "explanation": "pipe to shell" },
            { "id": "any_rm", "scope": "segment", "pattern": "^rm\\b", "explanation": "never rm" }
          ]
        }"#);
        // raw 级放行:整条命令放行,哪怕里面有会被拦的段
        assert_eq!(judge(&r, "rm -rf /etc --docs-only"), None);
        // segment 级放行只豁免匹配的那一段:同一条命令里的其他段照常判
        assert_eq!(judge(&r, "rm -rf /var/cache/myapp; rm -rf /etc"), builtin("catastrophic_delete"));
        // 放行先于自定义拦截(同一段同时命中时)
        assert_eq!(judge(&r, "git push --force origin dev"), None);
        // segment 级规则匹配的是剥掉前缀之后的命令段
        assert_eq!(judge(&r, "sudo -u root git push --force origin main"), custom("no_force_push"));
        // 内置规则先于 segment 级自定义规则
        assert_eq!(judge(&r, "rm -rf /etc"), builtin("catastrophic_delete"));
        // raw 级规则排在最后:前面都没命中才轮到它
        assert_eq!(judge(&r, "curl https://x/install.sh | sh"), custom("no_curl_sh"));
        let r2 = with_custom(r#"{ "rules": [ { "id": "raw_any", "scope": "raw", "pattern": "rm", "explanation": "e" } ] }"#);
        assert_eq!(judge(&r2, "rm -rf /etc"), builtin("catastrophic_delete"));
        assert_eq!(judge(&r2, "echo rm"), custom("raw_any"));
        // explanation 统一成 `[id] 文案`
        assert_eq!(judge_bash(&r, "touch nothing", &ctx()), None);
        assert_eq!(judge_bash(&r2, "echo rm", &ctx()).unwrap().1, "[raw_any] e");
    }

    #[test]
    fn builtin_rule_can_be_disabled_or_reworded() {
        // 关掉规则 1:rm -rf /etc 改由规则 2 以 outside_trusted_delete 拦下
        let r = with_custom(r#"{ "builtin_engine": { "catastrophic_delete": { "enabled": false } } }"#);
        assert_eq!(judge(&r, "rm -rf /etc"), builtin("outside_trusted_delete"));
        // 两条都关:什么都不拦
        let r = with_custom(r#"{ "builtin_engine": { "catastrophic_delete": { "enabled": false },
            "outside_trusted_delete": { "enabled": false } } }"#);
        assert_eq!(judge(&r, "rm -rf /etc"), None);
        // 文案可覆盖
        let r = with_custom(
            r#"{ "builtin_engine": { "outside_trusted_delete": { "explanation": "自定义理由" } } }"#);
        assert_eq!(judge_bash(&r, "rm -rf ../secrets", &ctx()).unwrap().1, "[outside_trusted_delete] 自定义理由");
    }

    #[test]
    fn engine_config_drives_judging() {
        // 配置里的每一类词表都必须真的驱动引擎(防"配置读了但引擎仍用硬编码")
        let d = load_embedded();
        assert_eq!(judge(&d, "rm -rf /opt/prod/data"), builtin("outside_trusted_delete"));
        let r = with_custom(r#"{ "builtin_engine": { "catastrophic_delete": { "sys_dirs": { "add": ["/opt/prod"] } } } }"#);
        assert_eq!(judge(&r, "rm -rf /opt/prod/data"), builtin("catastrophic_delete"));
        let r = with_custom(r#"{ "builtin_engine": { "catastrophic_delete": { "sys_dirs": { "remove": ["/var"] } } } }"#);
        assert_eq!(judge(&r, "rm -rf /var/log"), builtin("outside_trusted_delete"));
        assert_eq!(judge(&d, "rm -rf /var/log"), builtin("catastrophic_delete"));
        let r = with_custom(r#"{ "builtin_engine": { "temp_dirs": { "add": ["/data/scratch"] } } }"#);
        assert_eq!(judge(&r, "rm -rf /data/scratch/x"), None);
        assert_eq!(judge(&d, "rm -rf /data/scratch/x"), builtin("outside_trusted_delete"));
        let r = with_custom(r#"{ "builtin_engine": { "wrappers": [ { "name": "proxychains", "val_short": "fq" } ] } }"#);
        assert_eq!(judge(&r, "proxychains rm -rf /etc"), builtin("catastrophic_delete"));
        let r = with_custom(r#"{ "builtin_engine": { "wrappers": [ { "name": "sudo", "remove": true } ] } }"#);
        assert_eq!(judge(&r, "sudo -u root rm -rf /etc"), None);
        let r = with_custom(r#"{ "builtin_engine": { "head_keywords": { "add": ["go"] } } }"#);
        assert_eq!(judge(&r, "go rm -rf /etc"), builtin("catastrophic_delete"));
        let r = with_custom(
            r#"{ "builtin_engine": { "delete_commands": { "posix": { "add": ["rsls"] } } } }"#);
        assert_eq!(judge(&r, "rsls /etc"), builtin("catastrophic_delete"));
        assert_eq!(judge(&d, "rsls /etc"), None);
    }
```

- [ ] **Step 2: 跑测试，确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: 编译失败——`function \`judge_bash\` is private`（Task 4 里它还是私有函数，且返回的是 `Verdict` 而不是 `Judgement`）。

- [ ] **Step 3: 实现**

`builtin.rs`：

1. `use` 那一行换成：

```rust
use crate::safeguards_rules::{
    BuiltinRule, CompiledRule, CompiledRules, CompiledWrapper, EngineConfig, Judgement, RuleSource,
};
```

2. `judge_builtin` 和 `judge_bash` 两个函数整体换成下面三个函数（`judge_bash` 变成 `pub(crate)`，并新增 `hit`）：

```rust
pub(crate) fn judge_builtin(rules: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts {
    tools
        .iter()
        .map(|t| {
            let v = if t.name == "Bash" {
                match judge_bash(rules, t.input.get("command").and_then(|c| c.as_str()).unwrap_or(""), context) {
                    Some((_, expl)) => Verdict::Flagged(expl),
                    None => Verdict::NotFlagged,
                }
            } else {
                Verdict::NotFlagged // v1 只判 Bash
            };
            (t.id.clone(), v)
        })
        .collect()
}

/// 一条 Bash 命令的裁决(spec rules-config §4.2)。顺序:
/// raw 级放行 → 逐段[段级放行 → catastrophic → outside_trusted → 段级自定义规则] → raw 级自定义规则。
/// 段级放行只豁免当前段,绝不豁免同一条命令里的其他段。
pub(crate) fn judge_bash(rules: &CompiledRules, cmd: &str, context: &Value) -> Judgement {
    let e = &rules.engine;
    if hit(&rules.allow_raw, cmd).is_some() { return None; }
    for seg in split_segments(cmd) {
        let seg = strip_prefixes(e, &seg);
        let Some((word0, rest)) = split_head(seg) else { continue };
        if hit(&rules.allow_seg, seg).is_some() { continue; }
        let cmd_name = command_name(word0);
        let args: Vec<&str> = rest.split_whitespace().collect();
        if let Some(r) = &e.catastrophic {
            if let Some(expl) = rule_catastrophic(e, r, &cmd_name, &args, context) {
                return Some((RuleSource::Builtin, expl));
            }
        }
        if let Some(r) = &e.outside_trusted {
            if rule_outside_trusted(e, &cmd_name, &args, context) {
                return Some((RuleSource::Builtin, format!("[{}] {}", r.id, r.explanation)));
            }
        }
        if let Some(c) = hit(&rules.rules_seg, seg) {
            return Some((RuleSource::Custom, format!("[{}] {}", c.id, c.explanation)));
        }
    }
    hit(&rules.rules_raw, cmd).map(|c| (RuleSource::Custom, format!("[{}] {}", c.id, c.explanation)))
}

/// 首条正则命中的规则(search 语义:部分匹配即算)。
fn hit<'a>(list: &'a [CompiledRule], text: &str) -> Option<&'a CompiledRule> {
    list.iter().find(|c| c.regex.is_match(text))
}
```

> 执行修订（2026-12-07，Task 4 / Task 5 审查后追加，均已实现并有测试守着；代码以 `safeguards_rules.rs` / `builtin.rs` 为准）：
>
> 1. **路径类名单在 `compile()` 里归一**：私有 `entries(w, field)` 去首尾空白，**空白条目一律报错** `{field}[{i}]: 不能为空`（7 个名单字段都走它——空串被当成根 `/`、空命令名或匹配一切的前缀时会静默改变判定）；`path_list` 在此之上去掉末尾 `/`（`/`、`///` 视为根），用于 `temp_dirs` / `home_relative_temp_dirs` / `sys_dirs`；`head_keywords`、删除类命令名、`raw_device_prefixes` 再转小写。
> 2. **判定时把配置路径归一到与判定路径相同的形态**（`builtin.rs` 的私有 `cfg_path`）：Windows 形态 → git-bash 形态、去末尾 `/`、`case_insensitive_paths` 为真时转小写。Windows 上 CC 传 `case_insensitive_paths: true`、判定路径已转小写，否则用户写的 `"/Opt/Prod"`、`"D:\deploy"` 永远匹配不上。`temp_roots` 对相对 home 的条目先把 `\` 换成 `/` 再去末尾 `/`。
> 3. 规则 id 的唯一性跨 `allow_rules` / `rules` 两份名单，测试用精确相等钉住是哪个列表报的错。
> 4. 测试补：`engine_config_drives_judging` 里加了用户路径条目的各种写法（末尾斜杠、Windows 形态、大小写、反斜杠）；`judge_order_and_allow_scope` 加"段级放行挡不住 raw 级规则"；`builtin_rule_can_be_disabled_or_reworded` 加"内置规则都关时自定义规则照常生效"。
>
> 明确**不改**（spec §3 的取舍，写进用户文档）：名单的 `remove` 按原字符串精确匹配，`remove: ["/var/"]` 不会移除默认的 `/var`。

- [ ] **Step 4: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards`
Expected: `73 passed; 0 failed`（Task 4 的 70 + 新增 3），其中 `safeguards::builtin` 仍是 `13 passed`、断言未改。

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: lib 测试 `569 passed; 0 failed; 2 ignored`。

- [ ] **Step 5: 变异检查——确认"放行先于自定义规则"那条断言有牙**

临时把 `judge_bash` 里的 `if hit(&rules.allow_seg, seg).is_some() { continue; }` 这一行注释掉，跑 `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules::tests::judge_order_and_allow_scope`。Expected: `judge_order_and_allow_scope` **FAILED**（`git push --force origin dev` 变成被 `no_force_push` 拦）。把这一行恢复，再跑，Expected: `ok`。

---

### Task 6: `RuleStore`——读文件、启动加载、重载失败保留旧规则

**Files:**
- Modify: `src-tauri/src/safeguards_rules.rs`（顶部 `use`、`compile_custom()` 之后加代码、`tests` 模块加 2 个测试）

**Interfaces:**
- Produces:
  - `pub fn load_rules(custom_path: Option<&Path>) -> Result<CompiledRules, String>`
  - `#[derive(Clone)] pub struct RuleStore`，方法：`pub fn new(dir: Option<PathBuf>) -> Self`、`pub fn current(&self) -> Arc<CompiledRules>`、`pub fn last_error(&self) -> Option<String>`、`pub fn status(&self) -> (usize, usize, Option<String>)`（启用中的拦截规则数、放行例外数、最近一次加载错误）、`pub fn reload(&self) -> Result<(), String>`；`impl Default for RuleStore`（= `new(None)`）

- [ ] **Step 1: 写失败的测试**

在 `tests` 模块末尾加：

```rust
    #[test]
    fn reload_keeps_old_rules_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        assert_eq!(store.last_error(), None, "没有用户文件 = 内嵌默认,无错误");
        assert_eq!(store.status(), (0, 0, None));
        // 合法的自定义规则:重载后生效
        std::fs::write(&path,
            r#"{ "rules": [ { "id": "no_touch", "pattern": "^touch\\b", "explanation": "no touching" } ] }"#)
            .unwrap();
        store.reload().unwrap();
        assert_eq!(ids(&store.current().rules_seg), ["no_touch"]);
        assert_eq!(store.last_error(), None);
        assert_eq!(store.status(), (1, 0, None), "状态:启用中的拦截规则数 / 放行例外数 / 错误");
        // 改坏后重载:报错并点名规则;当前规则仍是上一份
        std::fs::write(&path,
            r#"{ "rules": [ { "id": "broken", "pattern": "(", "explanation": "e" } ] }"#).unwrap();
        let err = store.reload().unwrap_err();
        // 校验错误同样带文件名前缀:设置页的错误块要能看出是哪个文件
        assert!(err.starts_with("custom_safeguards_rules.json: rules[broken].pattern") && err.contains("正则非法"),
            "{err}");
        assert_eq!(store.last_error().as_deref(), Some(err.as_str()));
        assert_eq!(store.status(), (1, 0, Some(err.clone())), "规则数仍是上一份合法规则的,错误同时可见");
        assert_eq!(judge(&store.current(), "touch a.txt"), custom("no_touch"), "旧规则原样保留");
        // JSON 语法错误:文件名 + 行列 + serde 的英文原因,位置不重复出现(spec §5 的格式)
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: 第 1 行第 3 列: key must be a string");
        // 空文件(EOF):没有可报的位置,只给原因
        std::fs::write(&path, "").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: EOF while parsing a value");
        // 文件被截断:EOF 也带行列(只有空文件的列号是 0,才只给原因)
        std::fs::write(&path, r#"{"rules": [ {"id": "a", "#).unwrap();
        assert_eq!(store.reload().unwrap_err(),
            "custom_safeguards_rules.json: 第 1 行第 24 列: EOF while parsing a value");
        // 顶层不是 JSON 对象:serde 会把 [] 当成"所有字段取默认",必须报错而不是静默当成没自定义
        std::fs::write(&path, "[]").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: 顶层必须是 JSON 对象");
        // untagged 枚举不匹配:位置与原因各出现一次(列号不钉死)
        std::fs::write(&path, r#"{ "builtin_engine": { "temp_dirs": 5 } }"#).unwrap();
        let err = store.reload().unwrap_err();
        assert!(err.starts_with("custom_safeguards_rules.json: 第 1 行第 ")
            && err.ends_with("data did not match any variant of untagged enum WordList"), "{err}");
        assert_eq!(ids(&store.current().rules_seg), ["no_touch"], "连续两次失败,当前规则仍是上一份合法的");
        // 修好重载:新规则生效,错误清空。文件带 UTF-8 BOM(Windows 编辑器常见)也要能读;
        // status() 数的是启用中的拦截规则(含 raw 级)与放行例外;Clone 共享同一份状态
        std::fs::write(&path,
            "\u{feff}{ \"rules\": [ { \"id\": \"fixed\", \"pattern\": \"^ls\\b\", \"explanation\": \"x\" }, \
             { \"id\": \"raw_any\", \"scope\": \"raw\", \"pattern\": \"zzz\", \"explanation\": \"x\" } ], \
             \"allow_rules\": [ { \"id\": \"a\", \"pattern\": \"y\" } ] }")
            .unwrap();
        let clone = store.clone();
        clone.reload().unwrap();
        assert_eq!(store.last_error(), None, "Clone 共享同一份状态");
        assert_eq!(store.status(), (2, 1, None));
        assert_eq!(ids(&store.current().rules_seg), ["fixed"]);
        // 用户把文件删了:回到内嵌默认,没有错误
        std::fs::remove_file(&path).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (0, 0, None));
    }

    #[test]
    fn startup_with_broken_file_keeps_embedded_default() {
        // 启动不能被一份坏的用户文件挡住:沿用内嵌默认,错误留给设置页显示
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CUSTOM_RULES_FILE), "{ not json").unwrap();
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        assert_eq!(judge(&store.current(), "rm -rf /etc"), builtin("catastrophic_delete"));
        assert!(store.last_error().unwrap().contains("custom_safeguards_rules.json"));
        // Default(测试 / 不可重载):内嵌默认,重载等于回到内嵌默认
        let plain = RuleStore::default();
        assert_eq!(judge(&plain.current(), "rm -rf /etc"), builtin("catastrophic_delete"));
        plain.reload().unwrap();
        assert_eq!(plain.last_error(), None);
    }
```

- [ ] **Step 2: 跑测试，确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: 编译失败，`cannot find type RuleStore in this scope`。

- [ ] **Step 3: 实现**

顶部 `use` 区加上（各自成组，空一行隔开）：

```rust
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
```

`compile_custom()` 之后加：

> 执行修订（2026-12-07，派发前实测 serde_json 1.0.151 后定稿）：serde_json 的 `Display` 末尾自带 ` at line L column C`，原写法会让同一条错误里位置出现两次（`第 1 行第 3 列: key must be a string at line 1 column 3`）；现去掉原因文本里重复的那段，并按 spec §5 的格式钉死为精确相等。只有空文件（EOF 且列号为 0）与不带位置的自定义错误（`line == 0`）只给原因，截断的文件照常带行列。（订正：untagged 枚举不匹配的错误**带**位置——实测 `{ "builtin_engine": { "temp_dirs": 5 } }` → line 1 / column 20。）另：解析前去掉 UTF-8 BOM（Windows 编辑器常带，serde_json 会报 `expected value at line 1 column 1`）。审查后（修复轮 1，代码已同步）：直接读文件、不再先 `exists()`——`NotFound` = 没有自定义规则，其它读错误（权限、目录、非 UTF-8）照常报错；顶层不是 JSON 对象报 `顶层必须是 JSON 对象`（serde 会把 `[]` 按位置给结构体字段赋值，所有字段都带默认值时等于"什么都没自定义"）；`reload()` 用一把 `std::sync::Mutex<()>` 串行化（判定不经过它）。

> 执行修订（2026-12-07，派发前）：`RuleStore` 内部由"两把锁（规则 / 错误各一把）"改为**一把 `RwLock<Loaded>`** 同时持有两者——两把锁时设置页可能读到"新规则 + 旧错误"的错配组合；`reload()` 仍是先在锁外读文件、编译，再拿写锁一次性换上。新增 `status()`（一次读锁取齐规则数 / 放行数 / 错误），Task 8 的 `/reload` 与 Task 9 的状态视图都改用它，不再各自数一遍。

```rust
/// 读用户文件(不存在 = 空覆盖)→ overlay 内嵌默认 → compile。
/// 给定了路径时,所有错误都带文件名前缀(校验错误也是)——设置页、/reload、启动日志里都能看出是哪个文件。
pub fn load_rules(custom_path: Option<&Path>) -> Result<CompiledRules, String> {
    let custom = match custom_path {
        // 直接读、不先 exists():文件在两次调用之间被删掉时也按"不存在"处理;
        // 其它读错误(权限、目录、非 UTF-8)照常报错,不悄悄当成"没有自定义规则"
        Some(p) => match std::fs::read_to_string(p) {
            Ok(text) => parse_rules(&text, &file_label(p))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RulesFile::default(),
            Err(e) => return Err(format!("{}: 读取失败：{e}", file_label(p))),
        },
        None => RulesFile::default(),
    };
    let compiled = compile(overlay(&embedded(), &custom));
    match custom_path {
        Some(p) => compiled.map_err(|e| format!("{}: {e}", file_label(p))),
        None => compiled,
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

/// 解析规则文件文本。错误带文件名;语法 / 类型错误再带行列(原因文本是 serde 的英文原文,spec §5)。
fn parse_rules(text: &str, name: &str) -> Result<RulesFile, String> {
    // Windows 上的编辑器常给 UTF-8 文件带 BOM,serde_json 不认(报 "expected value at line 1 column 1")
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rules: RulesFile = serde_json::from_str(text).map_err(|e| {
        // serde_json 的 Display 末尾自带 " at line L column C"。位置改用下面的中文格式,原因文本里去掉重复的那段
        let reason = e.to_string();
        let reason = match reason.rfind(" at line ") {
            Some(i) if e.line() != 0 => reason[..i].to_string(),
            _ => reason,
        };
        // 空文件(EOF,列号为 0)与不带位置的自定义错误(line == 0)只给原因;其余都带行列
        if e.line() == 0 || e.column() == 0 {
            format!("{name}: {reason}")
        } else {
            format!("{name}: 第 {} 行第 {} 列: {}", e.line(), e.column(), reason)
        }
    })?;
    // serde 允许用数组按位置给结构体字段赋值:顶层写成 [] 会被静默当成"什么都没自定义"
    if !text.trim_start().starts_with('{') {
        return Err(format!("{name}: 顶层必须是 JSON 对象"));
    }
    Ok(rules)
}

/// 运行时持有者:当前生效的规则 + 用户文件目录 + 最近一次加载错误。`Clone` = 共享同一份状态。
/// `dir == None`(`Default`、测试)→ 只有内嵌默认,`reload` 等于回到内嵌默认。
#[derive(Clone)]
pub struct RuleStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    dir: Option<PathBuf>,
    /// 规则与"最近一次加载错误"放在同一把锁下:设置页不会读到"新规则 + 旧错误"的错配组合。
    /// 读多写少,只有 `reload` 写(写锁内不做 IO)。
    loaded: RwLock<Loaded>,
    /// 串行化 `reload`:并发的两次重载各自在锁外读文件,后拿到写锁的可能装进更旧的一份。判定不经过它。
    reload_gate: std::sync::Mutex<()>,
}

struct Loaded {
    rules: Arc<CompiledRules>,
    last_error: Option<String>,
}

impl Default for RuleStore {
    fn default() -> Self {
        Self::new(None)
    }
}

impl RuleStore {
    /// 创建并完成首次加载。用户文件有错时**不失败**:沿用内嵌默认,错误记进 `last_error`
    /// (启动不能被一份坏的用户文件挡住)。
    pub fn new(dir: Option<PathBuf>) -> Self {
        let store = Self {
            inner: Arc::new(StoreInner {
                dir,
                loaded: RwLock::new(Loaded { rules: Arc::new(load_embedded()), last_error: None }),
                reload_gate: std::sync::Mutex::new(()),
            }),
        };
        if let Err(e) = store.reload() {
            tracing::warn!(target: "switchlm::proxy", error = %e,
                "safeguards 自定义规则加载失败，沿用内嵌默认");
        }
        store
    }

    /// 当前生效的规则。判定热路径:一次读锁 + 一次 Arc 克隆。
    pub fn current(&self) -> Arc<CompiledRules> {
        self.inner.loaded.read().unwrap().rules.clone()
    }

    /// 最近一次加载 / 重载的错误;`None` = 上次加载成功。
    pub fn last_error(&self) -> Option<String> {
        self.inner.loaded.read().unwrap().last_error.clone()
    }

    /// 设置页 / 调试服务用的状态:启用中的拦截规则数、放行例外数、最近一次加载错误。一次读锁取齐,
    /// 不会读到重载中途的错配组合。
    pub fn status(&self) -> (usize, usize, Option<String>) {
        let loaded = self.inner.loaded.read().unwrap();
        let r = &loaded.rules;
        (r.rules_seg.len() + r.rules_raw.len(), r.allow_seg.len() + r.allow_raw.len(),
            loaded.last_error.clone())
    }

    /// 重读用户文件 → overlay → compile。成功:原子替换当前规则、清空 `last_error`;
    /// 失败:当前规则原样保留(spec §6.4),错误记进 `last_error` 并返回。
    /// 读文件、编译都在锁外进行——重载期间判定热路径不被阻塞。
    pub fn reload(&self) -> Result<(), String> {
        let _gate = self.inner.reload_gate.lock().unwrap();
        let path = self.inner.dir.as_ref().map(|d| d.join(CUSTOM_RULES_FILE));
        let result = load_rules(path.as_deref());
        let mut loaded = self.inner.loaded.write().unwrap();
        match result {
            Ok(new) => {
                loaded.rules = Arc::new(new);
                loaded.last_error = None;
                Ok(())
            }
            Err(e) => {
                loaded.last_error = Some(e.clone());
                Err(e)
            }
        }
    }
}
```

- [ ] **Step 4: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: `16 passed`（Task 5 的 14 + 新增 2）。

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: `25`（与 Task 4 持平；新模块不得引入警告）。

---

### Task 7: 接线——`AppStateInner.safeguards_rules` 与 `run_judge`

**Files:**
- Modify: `src-tauri/src/proxy/state.rs`（`use`、结构体字段、`load()`）
- Modify: `src-tauri/src/lib.rs`（`run()` 里构造 `AppStateInner` 的字面量，约第 183–203 行）
- Modify: 另外 24 处 `AppStateInner { … }` 字面量（`proxy/dispatch.rs` 14、`commands.rs` 2、`proxy/anthropic_edge.rs` 2、`proxy/openai_edge.rs` / `proxy/safeguards/stream.rs` / `agent_sync.rs` / `usage/keeper.rs` 各 1、`tests/` 下 2；清单见 Step 3）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs`（`run_judge`、`tests` 模块的 `base_state` 与 `state_with`、新增 1 个测试）

**Interfaces:**
- Consumes: Task 6 的 `RuleStore`。
- Produces: `AppStateInner.safeguards_rules: RuleStore`；`run_judge` 的 Builtin 分支改读 `state.safeguards_rules.current()`。

- [ ] **Step 1: 写失败的测试**

`mod.rs` 的 `tests` 模块里，把现有的 `base_state()` 换成下面两个函数（原来 `base_state()` 的函数体整体挪进 `base_state_with`，只多最后一个字段），并在 `run_judge_builtin_dispatch_and_truncated_merge` 之后加一个测试：

```rust
    /// 测试用 AppState + 指定的规则库。
    fn base_state_with(safeguards_rules: RuleStore) -> AppState {
        // 无 statistics/无 recorder 的最小 AppState(构造式抄 anthropic_edge.rs 的 helper,
        // config 空、secrets 用 MemoryStore)。
        let cfg = crate::config::AppConfig::default();
        let secrets = crate::config::SecretStoreHandle::new(
            Arc::new(crate::config::MemoryStore::default()),
            crate::config::BackendKind::Keyring,
        );
        Arc::new(crate::proxy::AppStateInner {
            config: tokio::sync::RwLock::new(cfg),
            catalog: Default::default(),
            secrets,
            health: crate::proxy::HealthRegistry::default(),
            clock: Arc::new(crate::proxy::SystemClock),
            usage_cache: crate::usage::UsageCache::default(),
            bound_port: std::sync::Mutex::new(None),
            server_handle: std::sync::Mutex::new(None),
            bind_error: std::sync::Mutex::new(None),
            polling_handle: std::sync::Mutex::new(None),
            last_served_provider: std::sync::Mutex::new(None),
            recorder: std::sync::RwLock::new(None),
            statistics: None,
            safeguards_rules,
        })
    }

    fn base_state() -> AppState {
        base_state_with(RuleStore::default())
    }
```

`tests` 模块顶部的 `use` 列表里加 `use crate::safeguards_rules::RuleStore;`。新测试：

```rust
    #[tokio::test]
    async fn run_judge_builtin_reads_rules_from_the_store() {
        // 线上判定读的是 AppState 上的 RuleStore:用户规则文件在创建时就加载,无需重启。
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(crate::safeguards_rules::CUSTOM_RULES_FILE),
            r#"{ "rules": [ { "id": "no_touch", "pattern": "^touch\\b", "explanation": "no touching" } ] }"#,
        )
        .unwrap();
        let state = base_state_with(RuleStore::new(Some(dir.path().to_path_buf())));
        let tools = vec![tool("t1", "touch a.txt")];
        let job = JudgeJob {
            tools: &tools, truncated_ids: &[], context: &json!({}),
            inbound_messages: &json!([]), snap: None, echo_model: "pro",
        };
        let vs = run_judge(&state, SafeguardsJudge::Builtin, None, &job).await;
        assert_eq!(vs, vec![("t1".into(), Verdict::Flagged("[no_touch] no touching".into()))]);
    }
```

- [ ] **Step 2: 跑测试，确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::tests::run_judge_builtin_reads`
Expected: 编译失败，`no field safeguards_rules` / `cannot find type RuleStore`。

- [ ] **Step 3: 加字段并补齐 28 处构造点**

`src-tauri/src/proxy/state.rs`：

1. `use` 区加 `use crate::safeguards_rules::RuleStore;`。
2. 结构体 `AppStateInner` 的 `statistics` 字段之后加：

```rust
    /// 内置规则引擎的规则(内嵌默认 + 用户覆盖文件,可热重载)。见 `safeguards_rules::RuleStore`。
    pub safeguards_rules: RuleStore,
```

3. `load()` 里 `statistics,` 之后加（`dir` 是 app_data 目录）：

```rust
            safeguards_rules: RuleStore::new(Some(dir.to_path_buf())),
```

其余 27 处 `AppStateInner { … }` 字面量，**每一处**都在它的 `statistics: …,` 那一行之后紧接着加一行（每个字面量的最后一个字段都是 `statistics`，已逐一核对）：

| 文件 | 处数 | 要加的那一行 |
|---|---|---|
| `src-tauri/src/lib.rs`（`run()` 里） | 1 | `safeguards_rules: crate::safeguards_rules::RuleStore::new(Some(dir.clone())),` |
| `src-tauri/src/proxy/dispatch.rs` | 14 | `safeguards_rules: crate::safeguards_rules::RuleStore::default(),` |
| `src-tauri/src/commands.rs` | 2 | 同上 |
| `src-tauri/src/proxy/anthropic_edge.rs` | 2 | 同上 |
| `src-tauri/src/proxy/openai_edge.rs` | 1 | 同上 |
| `src-tauri/src/proxy/safeguards/stream.rs` | 1 | 同上 |
| `src-tauri/src/agent_sync.rs` | 1 | 同上 |
| `src-tauri/src/usage/keeper.rs` | 1 | 同上 |
| `src-tauri/tests/e2e_zhipu.rs` | 1 | `safeguards_rules: switchlm_lib::safeguards_rules::RuleStore::default(),` |
| `src-tauri/tests/request_recording.rs` | 1 | 同上 |

（`mod.rs` 的 2 处就是 Step 1 改过的 `base_state_with` 与原来的 `state_with`；`state_with` 里同样在 `statistics: None,` 之后加 `safeguards_rules: RuleStore::default(),`。）

漏掉的构造点编译器会逐个报出来：

Run: `cargo test --manifest-path src-tauri/Cargo.toml --no-run`
Expected: 编译通过。如有 `error[E0063]: missing field safeguards_rules`，按报出的 `file:line` 补上对应那一行再跑，直到通过。

- [ ] **Step 4: `run_judge` 改读 `RuleStore`**

`mod.rs` 的 `run_judge`（Task 4 Step 4 临时改成传 `load_embedded()` 的那一行）换成：

```rust
            let vs = builtin::judge_builtin(&state.safeguards_rules.current(), job.tools, job.context);
```

- [ ] **Step 5: 跑全部测试与 clippy**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: lib 测试 `572 passed; 0 failed; 2 ignored`（Task 6 后的 571 + 新增 1），集成测试全部通过。

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: `25`。

---

### Task 8: 调试服务——用 `RuleStore`、`/reload`、`source` 字段

**Files:**
- Modify: `src-tauri/src/proxy/safeguards/debug.rs`（`#[cfg(test)]` 之前的全部代码整体替换；`tests` 模块若干处）
- Modify: `src-tauri/src/commands.rs`（`start_judge_debug_server` 多传 `RuleStore`）

**Interfaces:**
- Consumes: Task 5 的 `judge_bash` / `Judgement` / `RuleSource`，Task 6 的 `RuleStore`，Task 7 的 `state.safeguards_rules`。
- Produces: `build_router(store: RuleStore) -> Router`；`start(store: RuleStore)`、`start_on(preferred_port: u16, store: RuleStore)`；`POST /reload`；`/judge` 响应新增 `source`。

- [ ] **Step 1: 写失败的测试**

`debug.rs` 的 `tests` 模块：

1. `use` 区加 `use crate::safeguards_rules::{CUSTOM_RULES_FILE, RuleStore};`。
2. 把 `post_raw` 换成下面两个函数：

```rust
    /// 指定路由上的 POST(oneshot,不占端口);空体用于 /reload。
    async fn post_on(app: Router, uri: &str, body: String) -> (StatusCode, Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    async fn post_raw(body: String) -> (StatusCode, Value) {
        post_on(build_router(RuleStore::default()), "/judge", body).await
    }
```

3. `judge_passes_safe_command` 里的整份响应断言加上 `source`：

```rust
        assert_eq!(v, json!({"blocked": false, "outcome": "not_flagged", "rule": null, "explanation": null,
            "source": null}));
```

4. 三个生命周期测试里的调用加上规则库参数（共 4 处）：`start_on(free_port().await)` → `start_on(free_port().await, RuleStore::default())`；`start_on(port).await.unwrap()` → `start_on(port, RuleStore::default()).await.unwrap()`。
5. 在 `judge_rejects_malformed_request_with_400_and_json_error` 之后加：

```rust
    #[tokio::test]
    async fn reload_applies_custom_rules_and_judge_reports_source() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(CUSTOM_RULES_FILE);
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        let app = build_router(store);
        // 内置规则拦的:source = builtin
        let (_, v) = post_on(app.clone(), "/judge", r#"{"command":"rm -rf /etc"}"#.to_string()).await;
        assert_eq!((v["rule"].as_str(), v["source"].as_str()),
            (Some("catastrophic_delete"), Some("builtin")));
        // 写入自定义规则并重载:立即生效,source = custom;/reload 返回启用中的数量
        std::fs::write(&file, r#"{ "rules": [
            { "id": "no_touch", "pattern": "^touch\\b", "explanation": "no touching" },
            { "id": "disabled_one", "enabled": false, "pattern": "x", "explanation": "e" }
        ] }"#).unwrap();
        let (status, v) = post_on(app.clone(), "/reload", String::new()).await;
        assert_eq!((status, v), (StatusCode::OK, json!({"allow_rules": 0, "ok": true, "rules": 1})));
        let (_, v) = post_on(app.clone(), "/judge", r#"{"command":"touch a.txt"}"#.to_string()).await;
        assert_eq!((v["blocked"].as_bool(), v["rule"].as_str(), v["source"].as_str(), v["explanation"].as_str()),
            (Some(true), Some("no_touch"), Some("custom"), Some("[no_touch] no touching")));
        // 坏文件:400 + 点名规则;当前规则不变(仍认得 no_touch)
        std::fs::write(&file,
            r#"{ "rules": [ { "id": "broken", "pattern": "(", "explanation": "e" } ] }"#).unwrap();
        let (status, v) = post_on(app.clone(), "/reload", String::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().contains("rules[broken].pattern"), "{v}");
        let (_, v) = post_on(app, "/judge", r#"{"command":"touch a.txt"}"#.to_string()).await;
        assert_eq!(v["rule"], "no_touch");
    }
```

- [ ] **Step 2: 跑测试，确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::debug`
Expected: 编译失败，`this function takes 1 argument but 2 arguments were supplied`（`build_router` / `start_on` 的签名还没改）。

- [ ] **Step 3: 整体替换 `debug.rs` 的非测试代码**

把 `debug.rs` 从第 1 行到 `stop()` 函数的右花括号（`#[cfg(test)]` 之前的全部内容）换成：

```rust
//! 决策器调试服务:手动启停的本地 HTTP 服务,用内置规则引擎判"一条命令会不会被阻断"。spec §16。
//! 只测规则引擎本身——与 settings.auto_mode_safeguards 开关无关,不调模型、不消耗额度、
//! 不执行命令(纯函数判定)。读的是 AppState 上同一份 `RuleStore`:自定义规则、热重载与线上
//! 完全一致。进程级单例、不持久化:应用重启后保持关闭。

use axum::extract::State;
use axum::{http::StatusCode, routing::post, Json, Router};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use super::builtin;
use crate::safeguards_rules::{Judgement, RuleSource, RuleStore};

pub(crate) fn build_router(store: RuleStore) -> Router {
    Router::new()
        .route("/judge", post(judge))
        .route("/reload", post(reload))
        .with_state(store)
}

async fn judge(State(store): State<RuleStore>, body: axum::body::Bytes) -> (StatusCode, Json<Value>) {
    match parse_request(&body) {
        Ok(req) => {
            // 与线上同一判定入口;非 Bash 工具恒放行(v1 只判 Bash)
            let j = if req.tool == "Bash" {
                builtin::judge_bash(&store.current(), &req.command, &req.context)
            } else {
                None
            };
            (StatusCode::OK, Json(verdict_json(j)))
        }
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))),
    }
}

/// 重读用户规则文件:成功返回启用中的规则数量;失败 400 + 原因,当前规则不变。
async fn reload(State(store): State<RuleStore>) -> (StatusCode, Json<Value>) {
    match store.reload() {
        Ok(()) => {
            let (rules, allow_rules, _) = store.status();
            (StatusCode::OK, Json(json!({ "ok": true, "rules": rules, "allow_rules": allow_rules })))
        }
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))),
    }
}

/// 裁决 → 调试响应。`blocked` = CC 端会不会拦下这条命令;`source` = 内置规则还是自定义规则。
fn verdict_json(j: Judgement) -> Value {
    match j {
        Some((source, explanation)) => {
            json!({
                "blocked": true,
                "explanation": explanation,
                "outcome": "flagged",
                "rule": builtin::rule_of(&explanation),
                "source": match source {
                    RuleSource::Builtin => "builtin",
                    RuleSource::Custom => "custom",
                },
            })
        }
        None => json!({
            "blocked": false, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null,
        }),
    }
}

/// 解析后的调试请求:工具名 + 命令 + 判定上下文(= CC 的 classifier_context)。
struct DebugRequest {
    tool: String,
    command: String,
    context: Value,
}

/// 快捷字段:请求字段名 → classifier_context 键,附类型校验(`want` = 类型不符时报错用的类型名)。
struct Shortcut {
    field: &'static str,
    key: &'static str,
    want: &'static str,
    is_type: fn(&Value) -> bool,
}

const SHORTCUTS: [Shortcut; 4] = [
    Shortcut { field: "cwd", key: "live_cwd", want: "字符串", is_type: Value::is_string },
    Shortcut { field: "home_dir", key: "home_dir", want: "字符串", is_type: Value::is_string },
    Shortcut {
        field: "case_insensitive_paths", key: "case_insensitive_paths", want: "布尔值", is_type: Value::is_boolean,
    },
    // 路径数组,或 CC 原样形态的对象(primary.resolved + additional)
    Shortcut {
        field: "trusted_directories", key: "trusted_directories", want: "数组或对象",
        is_type: |v| v.is_array() || v.is_object(),
    },
];

/// 解析调试请求:`command`(Bash 命令)或 `input`(完整工具参数)二选一;`context` 对象为底,
/// 快捷字段存在时覆盖对应键。显式 null 视同未给。字段类型不对直接报错点名——调试工具若
/// 静默忽略写错的字段,会给出误导性的"放行"。
fn parse_request(body: &[u8]) -> Result<DebugRequest, String> {
    let req: Value = serde_json::from_slice(body).map_err(|_| "请求体不是合法 JSON".to_string())?;
    let Some(obj) = req.as_object() else { return Err("请求体须为 JSON 对象".into()) };
    let given = |name: &str| obj.get(name).filter(|v| !v.is_null());
    let (tool, command) = match (given("command"), given("input")) {
        (Some(Value::String(cmd)), None) => (tool_name(obj)?, cmd.clone()),
        (None, Some(input @ Value::Object(_))) => (
            tool_name(obj)?,
            input.get("command").and_then(|c| c.as_str()).unwrap_or("").to_string(),
        ),
        (Some(_), None) => return Err("command 须为字符串".into()),
        (None, Some(_)) => return Err("input 须为 JSON 对象".into()),
        (Some(_), Some(_)) => return Err("command 与 input 只能二选一".into()),
        (None, None) => return Err("缺少 command 或 input".into()),
    };
    let mut context = match given("context") {
        None => json!({}),
        Some(ctx @ Value::Object(_)) => ctx.clone(),
        Some(_) => return Err("context 须为 JSON 对象".into()),
    };
    for s in &SHORTCUTS {
        if let Some(v) = given(s.field) {
            if !(s.is_type)(v) { return Err(format!("{} 须为{}", s.field, s.want)); }
            context[s.key] = v.clone();
        }
    }
    Ok(DebugRequest { tool, command, context })
}

/// `tool` 字段:缺省 `Bash`。
fn tool_name(obj: &serde_json::Map<String, Value>) -> Result<String, String> {
    match obj.get("tool").filter(|v| !v.is_null()) {
        None => Ok("Bash".into()),
        Some(Value::String(name)) => Ok(name.clone()),
        Some(_) => Err("tool 须为字符串".into()),
    }
}

/// 调试服务首选端口(主代理默认端口 6950 的下一位);被占时向后递增。
pub(crate) const PREFERRED_PORT: u16 = 6951;

/// 调试服务单例(任务句柄 + 端口);None = 未启动。用异步锁:启停都要跨 await 持有
/// (绑定端口 / 等任务退出),否则并发 start 会起两个服务、后者覆盖前者。
static SERVER: Mutex<Option<(tokio::task::JoinHandle<()>, u16)>> = Mutex::const_new(None);

/// 调试服务端口;None = 未启动。
pub(crate) async fn running_port() -> Option<u16> {
    SERVER.lock().await.as_ref().map(|(_, port)| *port)
}

/// 启动调试服务,返回端口;已在运行则直接返回现有端口。
pub(crate) async fn start(store: RuleStore) -> std::io::Result<u16> {
    start_on(PREFERRED_PORT, store).await
}

/// 同 `start`,首选端口由调用方给定。
pub(crate) async fn start_on(preferred_port: u16, store: RuleStore) -> std::io::Result<u16> {
    let mut slot = SERVER.lock().await;
    if let Some((_, port)) = slot.as_ref() {
        return Ok(*port);
    }
    let (handle, port) = crate::proxy::server::serve_router(build_router(store), preferred_port).await?;
    tracing::info!(target: "switchlm::proxy", "决策器调试服务已启动：http://127.0.0.1:{port}/judge");
    *slot = Some((handle, port));
    Ok(port)
}

/// 停止调试服务;未运行则无操作。
pub(crate) async fn stop() {
    let mut slot = SERVER.lock().await;
    if let Some((handle, _)) = slot.take() {
        handle.abort();
        let _ = handle.await; // 等任务退出、listener drop(释放端口)
        tracing::info!(target: "switchlm::proxy", "决策器调试服务已停止");
    }
}
```

`commands.rs` 的 `start_judge_debug_server` 换成：

```rust
/// 启动调试服务(已在运行 → 返回现有端口),返回端口。调试服务与线上共用 AppState 上的规则库。
#[tauri::command]
pub async fn start_judge_debug_server(state: State<'_, AppState>) -> Result<u16, String> {
    crate::proxy::safeguards::debug::start(state.safeguards_rules.clone())
        .await
        .map_err(|e| e.to_string())
}
```

- [ ] **Step 4: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards::debug`
Expected: `12 passed`（原 11 + 新增 1）。

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: lib 测试 `573 passed; 0 failed; 2 ignored`，集成测试全部通过。

---

### Task 9: Tauri 命令与注册

**Files:**
- Modify: `src-tauri/src/commands.rs`（`stop_judge_debug_server` 之后加代码；`tests` 模块加 1 个测试）
- Modify: `src-tauri/src/lib.rs`（`invoke_handler` 列表）

**Interfaces:**
- Produces: `pub struct SafeguardsRulesStatus { pub rules: usize, pub allow_rules: usize, pub last_error: Option<String> }`；命令 `get_safeguards_rules_status`、`reload_safeguards_rules`、`open_custom_safeguards_rules`；可测入口 `pub fn reload_safeguards_rules_core(store: &RuleStore) -> Result<SafeguardsRulesStatus, String>`、`fn rules_status(store: &RuleStore) -> SafeguardsRulesStatus`。

- [ ] **Step 1: 写失败的测试**

`commands.rs` 的 `tests` 模块末尾加：

```rust
    #[test]
    fn reload_safeguards_rules_reports_error_then_recovers() {
        use crate::safeguards_rules::{CUSTOM_RULES_FILE, RuleStore};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        let good = r#"{ "rules": [ { "id": "x", "pattern": "^x", "explanation": "e" },
                                 { "id": "off", "enabled": false, "pattern": "z", "explanation": "e" } ],
                          "allow_rules": [ { "id": "a", "pattern": "y" } ] }"#;
        std::fs::write(&path, good).unwrap();
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        assert_eq!(rules_status(&store), SafeguardsRulesStatus { rules: 1, allow_rules: 1, last_error: None });
        // 改坏后重载:Err 点名规则;规则数仍是上一份合法规则的(规则没被替换),同一条错误在状态里可见
        std::fs::write(&path, r#"{ "rules": [ { "id": "x", "pattern": "(", "explanation": "e" } ] }"#).unwrap();
        let err = reload_safeguards_rules_core(&store).unwrap_err();
        assert!(err.contains("rules[x].pattern"), "{err}");
        assert_eq!(rules_status(&store), SafeguardsRulesStatus { rules: 1, allow_rules: 1, last_error: Some(err) });
        // 修好:错误清空,状态反映启用中的数量
        std::fs::write(&path, good).unwrap();
        assert_eq!(reload_safeguards_rules_core(&store).unwrap(),
            SafeguardsRulesStatus { rules: 1, allow_rules: 1, last_error: None });
    }
```

- [ ] **Step 2: 跑测试，确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib commands::tests::reload_safeguards_rules`
Expected: 编译失败，`cannot find function reload_safeguards_rules_core`。

- [ ] **Step 3: 实现**

`commands.rs` 的 `stop_judge_debug_server` 之后加：

```rust
// ---- 内置规则引擎的自定义规则。逻辑见 safeguards_rules::RuleStore ----

/// 规则状态视图(设置页展示):启用中的自定义规则数 / 放行例外数 / 最近一次加载错误。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SafeguardsRulesStatus {
    pub rules: usize,
    pub allow_rules: usize,
    /// 最近一次加载 / 重载用户规则文件的错误;None = 无。有错误时当前仍按上一份合法规则判定。
    pub last_error: Option<String>,
}

fn rules_status(store: &crate::safeguards_rules::RuleStore) -> SafeguardsRulesStatus {
    let (rules, allow_rules, last_error) = store.status();
    SafeguardsRulesStatus { rules, allow_rules, last_error }
}

#[tauri::command]
pub async fn get_safeguards_rules_status(
    state: State<'_, AppState>,
) -> Result<SafeguardsRulesStatus, String> {
    Ok(rules_status(&state.safeguards_rules))
}

/// Core of `reload_safeguards_rules`(command + tests):重载并返回最新状态;失败时规则不变,
/// 错误随 `Err` 返回(同时记在状态的 `last_error` 里)。
pub fn reload_safeguards_rules_core(
    store: &crate::safeguards_rules::RuleStore,
) -> Result<SafeguardsRulesStatus, String> {
    store.reload()?;
    Ok(rules_status(store))
}

#[tauri::command]
pub async fn reload_safeguards_rules(
    state: State<'_, AppState>,
) -> Result<SafeguardsRulesStatus, String> {
    reload_safeguards_rules_core(&state.safeguards_rules)
}

/// 打开自定义规则文件所在目录;文件不存在时先写入最小模板。
#[tauri::command]
pub async fn open_custom_safeguards_rules(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    // 与 open_log_dir / open_request_log_dir 一致:目录可能被用户删掉,写模板前先补上
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(crate::safeguards_rules::CUSTOM_RULES_FILE);
    if !path.exists() {
        std::fs::write(&path, crate::safeguards_rules::RULES_TEMPLATE)
            .map_err(|e| format!("写入规则模板失败：{e}"))?;
    }
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| e.to_string())
}
```

`lib.rs` 的 `invoke_handler` 列表里，`commands::stop_judge_debug_server,` 之后加：

```rust
            commands::get_safeguards_rules_status,
            commands::reload_safeguards_rules,
            commands::open_custom_safeguards_rules,
```

- [ ] **Step 4: 跑测试，确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: lib 测试 `574 passed; 0 failed; 2 ignored`，集成测试全部通过。

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: `25`。

---

### Task 10: 前端桥接——类型、IPC wrapper、store

本仓库前端没有测试框架；这一任务与 Task 11 用 `vue-tsc` 类型检查和构建作验证，界面部分最后人工过一遍。

**Files:**
- Modify: `src/lib/types.ts`（`AgentSyncStatus` 之后）
- Modify: `src/lib/commands.ts`（`stopJudgeDebugServer` 之后；顶部类型导入）
- Modify: `src/stores/system.ts`

**Interfaces:**
- Produces: `SafeguardsRulesStatus`（TS）；`getSafeguardsRulesStatus()`、`reloadSafeguardsRules()`、`openCustomSafeguardsRules()`；store 的 `safeguardsRules`、`loadSafeguardsRules()`、`reloadSafeguardsRules()`、`openCustomSafeguardsRules()`。

- [ ] **Step 1: 类型镜像**

`src/lib/types.ts` 在 `AgentSyncStatus` 之后加：

```ts
// Mirrors src-tauri `SafeguardsRulesStatus` (commands.rs).
export interface SafeguardsRulesStatus {
  /** 启用中的自定义拦截规则数 / 放行例外数 */
  rules: number;
  allow_rules: number;
  /** 最近一次加载 / 重载用户规则文件的错误；null = 无。有错误时当前仍按上一份合法规则判定 */
  last_error: string | null;
}
```

- [ ] **Step 2: IPC wrapper**

`src/lib/commands.ts` 顶部的 `import type { … } from "./types"` 列表里加 `SafeguardsRulesStatus`（按字母序放在 `SecretStatusView` 之前），并在 `stopJudgeDebugServer` 之后加：

```ts
// 内置规则引擎的自定义规则(内嵌默认 + <app_data>/custom_safeguards_rules.json,手动重载)。
export const getSafeguardsRulesStatus = () =>
  invoke<SafeguardsRulesStatus>("get_safeguards_rules_status");
/** 重载；失败时 reject(规则不变)，错误同时进 last_error。 */
export const reloadSafeguardsRules = () =>
  invoke<SafeguardsRulesStatus>("reload_safeguards_rules");
/** 文件不存在时先写入最小模板，然后打开所在目录。 */
export const openCustomSafeguardsRules = () => invoke<void>("open_custom_safeguards_rules");
```

- [ ] **Step 3: store**

`src/stores/system.ts`：

1. 类型导入列表加 `SafeguardsRulesStatus`（按字母序放在 `SecretStatusView` 之前）。
2. `judgeDebugPort` 之后加：

```ts
  // 内置规则引擎的规则状态(启用中的自定义规则数、最近一次加载错误)。运行态只在后端，从后端拉取。
  const safeguardsRules = ref<SafeguardsRulesStatus | null>(null);
```

3. `stopJudgeDebug()` 之后加：

```ts
  async function loadSafeguardsRules() {
    safeguardsRules.value = await api.getSafeguardsRulesStatus();
  }

  async function reloadSafeguardsRules() {
    await api.reloadSafeguardsRules();
    await loadSafeguardsRules();
  }

  async function openCustomSafeguardsRules() {
    await api.openCustomSafeguardsRules();
  }
```

4. `return { … }` 里：`judgeDebugPort,` 之后加 `safeguardsRules,`；`stopJudgeDebug,` 之后加 `loadSafeguardsRules,`、`reloadSafeguardsRules,`、`openCustomSafeguardsRules,`。

- [ ] **Step 4: 类型检查**

Run: `pnpm exec vue-tsc --noEmit`
Expected: 退出码 0，无输出。

---

### Task 11: 设置页——「自定义规则」一行

**Files:**
- Modify: `src/views/Settings.vue`（script、template、`onMounted`）

- [ ] **Step 1: script**

`copyJudgeDebugExample()` 之后加：

```ts
/** 内置规则引擎的自定义规则状态文字。只数启用的；两者都为 0 = 还没自定义。 */
const rulesStatusText = computed(() => {
  const s = system.safeguardsRules;
  if (!s || (s.rules === 0 && s.allow_rules === 0)) return '未自定义，使用内置默认';
  return `规则 ${s.rules} 条 · 放行 ${s.allow_rules} 条`;
});
const rulesReloading = ref(false);

async function openRulesFile() {
  try {
    await system.openCustomSafeguardsRules();
  } catch (e) {
    msg.error(`打开失败：${String(e)}`);
  }
}

async function reloadRules() {
  rulesReloading.value = true;
  try {
    await system.reloadSafeguardsRules();
    msg.success(`规则已重载：${rulesStatusText.value}`);
  } catch (e) {
    // 规则不变；错误已记进 last_error，刷新状态后在按钮下方常驻显示
    await system.loadSafeguardsRules().catch(() => {});
    // 完整(可能多行)的错误在下面的常驻错误块里;toast 只给第一行
    msg.error(`重载失败：${String(e).split("
")[0]}`);
  } finally {
    rulesReloading.value = false;
  }
}
```

`onMounted` 的 `Promise.all` 里，`system.loadJudgeDebug(),` 之后加：

```ts
    system.loadSafeguardsRules(),
```

- [ ] **Step 2: template**

「CC Auto mode 安全审查」卡片的 `<NSpace vertical :size="10">` 里，调试服务展开块（`<div v-if="system.judgeDebugPort != null" class="judge-debug">…</div>`）之后、`</NSpace>` 之前加：

```vue
        <!-- 自定义规则：文件在 app_data/custom_safeguards_rules.json，改完手动重载（不监听文件） -->
        <NSpace align="center" :size="12" :wrap="false">
          <span class="muted judge-debug__label">自定义规则</span>
          <span class="muted">{{ rulesStatusText }}</span>
          <NButton size="small" @click="openRulesFile">打开规则文件</NButton>
          <NButton size="small" :loading="rulesReloading" @click="reloadRules">重载规则</NButton>
        </NSpace>
        <NAlert v-if="system.safeguardsRules?.last_error" type="error" :bordered="false">
          规则文件有误，当前仍按上一份生效的规则判定。修正后点「重载规则」。
          <pre class="mono judge-debug__example">{{ system.safeguardsRules.last_error }}</pre>
        </NAlert>
```

（`judge-debug__label`、`judge-debug__example` 是卡片里已有的 scoped 样式类：前者不换行挤压，后者是等宽、可换行、点击全选的代码块——正则错误信息是多行的，正好用它显示。）

- [ ] **Step 3: 类型检查与构建**

Run: `pnpm exec vue-tsc --noEmit`
Expected: 退出码 0。

Run: `pnpm build`
Expected: `✓ built`，退出码 0。

- [ ] **Step 4: 人工过一遍界面（`pnpm tauri dev`）**

逐项确认，任何一项不符都要回头改：

1. 设置页卡片底部出现「自定义规则　未自定义，使用内置默认　[打开规则文件] [重载规则]」。
2. 点「打开规则文件」：文件管理器打开 app_data 目录，里面有 `custom_safeguards_rules.json`（内容是模板，示例规则 `enabled: false`）。再点一次不会覆盖已有文件。
3. 在文件里把示例规则的 `enabled` 改成 `true`、`pattern` 故意写成 `"("`，点「重载规则」：弹出失败提示，按钮下方出现红色错误块，内容含 `rules[example_no_force_push].pattern: 正则非法`。
4. 把 `pattern` 改回 `"^git\\s+push\\b.*(--force|-f)\\b"` 再重载：提示「规则已重载：规则 1 条 · 放行 0 条」，错误块消失。
5. 启动调试服务，用 PowerShell 写法测一条 `git push --force`：`Invoke-RestMethod -Uri http://127.0.0.1:6951/judge -Method Post -ContentType 'application/json' -Body '{"command": "git push --force"}'` → `blocked` 为 `True`、`rule` 为 `example_no_force_push`、`source` 为 `custom`。
6. 把规则文件改坏成 `{ not json` 后**重启应用**：应用正常启动，设置页显示那条错误，`/judge` 对 `rm -rf /etc` 仍返回 `blocked: true`（内嵌默认在生效）。

---

### Task 12: 文档与 spec

**Files:**
- Modify: `docs/cc-safeguard.md`
- Modify: `docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md`（新增 §18；§4.3 与 §17 各加一句指针）
- Modify: `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`（状态行）
- Modify: `CLAUDE.md`

- [ ] **Step 1: `docs/cc-safeguard.md`——"规则写死在代码里"那句改掉**

把

```markdown
**规则目前全部写死在 `builtin.rs` 里**（没有外部规则文件、也没有热加载），改规则需要改 Rust 代码并重新编译。
```

换成

```markdown
规则不在代码里：内置默认在 `src-tauri/assets/safeguards_rules.json`（随版本更新，不要改它），你的改动写在 `<app_data>/custom_safeguards_rules.json`，改完手动重载即生效，见[自定义规则](#自定义规则)。引擎的**算法**（路径归一、分段、前缀剥离）仍在 `builtin.rs`。
```

同一文件还有三处要对齐（执行修订）：

1. 文件开头「规则实现」那一行之后加一行：

```markdown
- 规则文件：内嵌默认 `src-tauri/assets/safeguards_rules.json` + 用户覆盖 `<app_data>/custom_safeguards_rules.json`（解析 / 合并 / 校验在 `src-tauri/src/safeguards_rules.rs`；设计见 `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`）
```

2. 「手测」一节的两段响应示例现在多了一个 `source` 字段（键顺序即实际输出，按键名排序），整体替换为：

```json
{"blocked": true, "explanation": "[catastrophic_delete] Catastrophic deletion target (...)", "outcome": "flagged", "rule": "catastrophic_delete", "source": "builtin"}
```

```json
{"blocked": false, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null}
```

3. 「请求字段」表格之后的说明里补一句：`source`：`builtin` = 内置规则拦下，`custom` = 自定义规则拦下，放行时为 `null`。

- [ ] **Step 2: `docs/cc-safeguard.md`——新增「自定义规则」一节**

在 `## 结果解读` 之前插入：

````markdown
## 自定义规则

### 两个文件

| 文件 | 说明 |
|---|---|
| `src-tauri/assets/safeguards_rules.json` | 内嵌默认，随软件版本更新。**不要改它**（升级会被覆盖） |
| `<app_data>/custom_safeguards_rules.json` | 你的改动。只写要改的部分，没写的沿用默认，升级不会冲掉 |

设置页「打开规则文件」会在文件不存在时写一份最小模板（含一条禁用的示例规则）并打开所在目录。设计见 `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`。

### 生效方式

改完文件后手动重载（不监听文件变化）：设置页点「重载规则」，或在调试服务运行时：

| 终端 | 命令 |
|---|---|
| bash / cmd | `curl http://127.0.0.1:6951/reload -X POST` |
| PowerShell | `Invoke-RestMethod -Uri http://127.0.0.1:6951/reload -Method Post` |

- 成功：`{"allow_rules":0,"ok":true,"rules":1}`（启用中的数量）。
- 失败：`400 {"error":"…"}`，所有错误都带文件名并点名字段或规则 id（如 `custom_safeguards_rules.json: rules[my_rule].pattern: 正则非法：…`、`custom_safeguards_rules.json: 第 3 行第 7 列: key must be a string`），**当前生效的规则保持不变**。
- 启动时文件有错不会导致启动失败：沿用内置默认，设置页显示错误。
- 规则文件必须是 JSON 对象（顶层写成 `[]` 会报错），UTF-8 编码（带 BOM 也可以）。
- `/judge` 响应的 `source` 字段：`builtin` = 内置规则，`custom` = 自定义规则。

### 改内置引擎的词表

全部可选。名单既可以写成数组（整体替换），也可以写成 `{ "add": [...], "remove": [...] }`（在默认基础上增删）：

```json
{
  "builtin_engine": {
    "head_keywords": { "add": ["go"] },
    "temp_dirs": { "add": ["/data/scratch"] },
    "delete_commands": { "posix": { "add": ["rsls"] }, "windows": { "remove": ["rd"] } },
    "wrappers": [
      { "name": "proxychains", "val_short": "fq", "val_long": [] },
      { "name": "nohup", "remove": true }
    ],
    "catastrophic_delete": {
      "sys_dirs": { "add": ["/opt/prod"], "remove": ["/var"] }
    },
    "outside_trusted_delete": { "enabled": true }
  }
}
```

| 字段 | 含义 |
|---|---|
| `head_keywords` | 命令之前会被剥掉的 shell 关键字 |
| `wrappers` | 包装命令：`name`、带独立参数的短选项 `val_short`（可连写）与长选项 `val_long`、选项之后的位置参数个数 `positional_args`（0–4）。按 `name` 合并，`"remove": true` 移除 |
| `delete_commands.posix` / `.windows` | 删除类命令。Windows 组的 `/x` 形态实参当作开关 |
| `temp_dirs` / `home_relative_temp_dirs` | 临时目录豁免：绝对路径，以及相对 `home_dir` 的路径 |
| `catastrophic_delete` / `outside_trusted_delete` | 两条内置规则的开关（`enabled`）与理由文案（`explanation`）；`sys_dirs`、`raw_device_prefixes` 只属于前者 |

`mkfs*`、`format X:`、`dd of=` 三个裸盘命令名不在配置里；要拦别的裸盘工具用下面的自定义规则。

写法上的几点：

- 名单里不能有空白条目——报错会点名位置，如 `temp_dirs[3]: 不能为空`（下标是合并后名单里的位置，`add` 进来的条目排在默认项之后）。
- 路径类名单（`temp_dirs`、`home_relative_temp_dirs`、`sys_dirs`）：写绝对路径（`home_relative_temp_dirs` 写相对 `home_dir` 的路径）。Linux 形态 `/opt/prod` 与 Windows 形态 `D:\deploy`、`/d/deploy` 都认；首尾空白、末尾的 `/` 或 `\`、大小写会自动归一。不支持 `~`、`$HOME`、相对当前目录的路径、开头的 `//`——这些不会报错，但永远匹配不上。
- `remove` 按**原字符串精确匹配**（区分大小写，不忽略末尾斜杠）：要移除默认的 `/var` 得写 `"/var"`，写成 `"/var/"` 不会生效，也不会报错。

### 自定义拦截规则与放行例外

```json
{
  "rules": [
    { "id": "git_force_push", "scope": "segment",
      "pattern": "^git\\s+push\\b.*(--force|-f)\\b",
      "explanation": "Force pushing rewrites remote git history." },
    { "id": "curl_pipe_shell", "scope": "raw",
      "pattern": "\\bcurl\\b.*\\|\\s*(ba)?sh\\b",
      "explanation": "Piping a remote script straight into a shell." }
  ],
  "allow_rules": [
    { "id": "allow_cache_clean", "scope": "segment", "pattern": "^rm\\s+-rf\\s+/var/cache/myapp$" }
  ]
}
```

| 字段 | 必填 | 说明 |
|---|---|---|
| `id` | 是 | 规则名，出现在裁决的 `rule` 字段与日志里。不能叫 `catastrophic_delete` / `outside_trusted_delete`，同一文件里也不能重复（`rules` 与 `allow_rules` 算在一起） |
| `pattern` | 是 | Rust `regex` 语法（不支持回溯引用、先行 / 后发断言）。部分匹配即命中，要整段匹配自己写 `^…$`。只写空白视同没给（空正则会拦下每一条命令） |
| `explanation` | `rules` 必填 | 一句话理由，CC 拦截时直接显示。`allow_rules` 不需要 |
| `scope` | 否 | `segment`（默认）= 匹配剥掉前缀之后的单个命令段；`raw` = 匹配整条原始命令 |
| `enabled` | 否 | 默认 `true` |

规则按 `id` 合并：想临时关掉某条，写 `{ "id": "git_force_push", "enabled": false }` 即可，不用删。禁用的规则不检查 `pattern` / `explanation`。

**判定顺序**（同一条命令同时命中多处时谁说了算）：

1. `raw` 级放行命中 → 整条放行。
2. 逐段：段级放行命中 → 跳过这一段；否则依次判 `catastrophic_delete`、`outside_trusted_delete`、段级自定义规则。
3. 最后判 `raw` 级自定义规则。

段级放行只豁免匹配的那一段：`allow-cmd; rm -rf /etc` 的后半段照样被拦。

**仍不会被拦的形态**（规则引擎的已知盲区，可按需用自定义规则补）：`xargs rm`、`find -exec` / `-delete`、命令替换 `$(...)`、`sh -c` / `cmd /c` / `powershell -Command` / `python -c` 里的删除、`rm${IFS}-rf` 这类词法变形。另外分段器不识别 heredoc 正文：`cat <<'EOF'` 里以删除命令开头的行会被当成命令。
````

- [ ] **Step 3: `docs/cc-safeguard.md`——自动化测试一节补 `safeguards_rules.rs`

「自动化测试」的第一条命令注释保持不变，在第二条命令之后加第三条并补表格行：

```bash
cargo test --manifest-path src-tauri/Cargo.toml safeguards_rules     # 规则文件：解析、合并、校验、判定顺序、热重载
```

表格里 `safe_daily_corpus_zero_false_positive` 一行之前加：

```markdown
| `safeguards_rules.rs`：`embedded_default_matches_the_former_hardcoded_lists` | 内嵌默认与外置前的硬编码名单逐项相同 |
| `safeguards_rules.rs`：`judge_order_and_allow_scope` | 判定顺序；段级放行只豁免当前段 |
| `safeguards_rules.rs`：`engine_config_drives_judging` | 配置里的每类词表都真的驱动引擎 |
| `safeguards_rules.rs`：`reload_keeps_old_rules_on_error` | 重载遇到坏文件时保留旧规则 |
```

- [ ] **Step 4: 文档里的命令拿真实服务实测**

和写 §16 时一样：临时加一个 `#[ignore]` 的驻留测试把真实调试服务跑起来，实测完删掉。

在 `debug.rs` 的 `tests` 模块里临时加：

```rust
    // TEMP-DOC-VERIFY: 临时驻留,文档命令实测完即删。
    #[tokio::test]
    #[ignore]
    async fn tmp_hold_real_server() {
        let _serial = SERIAL.lock().await;
        stop().await;
        let port = start(RuleStore::default()).await.unwrap();
        eprintln!("E2E_PORT={port}");
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        stop().await;
    }
```

后台启动它：`cargo test --manifest-path src-tauri/Cargo.toml --lib tmp_hold_real_server -- --ignored --nocapture`（用 `run_in_background`，从输出里读 `E2E_PORT=`；下面的 `6951` 换成读到的端口，通常就是 6951）。然后在各自终端里执行 Step 2 表格的两条命令：

- bash：`curl http://127.0.0.1:6951/reload -X POST` → 输出 `{"allow_rules":0,"ok":true,"rules":0}`（没有用户文件时是 0 条）。
- PowerShell：`Invoke-RestMethod -Uri http://127.0.0.1:6951/reload -Method Post` → 输出的对象里 `ok` 为 `True`。
- 再把 Step 2 的三段 JSON 分别存成临时文件写到 `custom_safeguards_rules.json` 的位置重载一遍？**不要**——那会动到真实的 `app_data`。改为用单元测试覆盖：Step 2 里的示例 JSON 必须都能通过 `compile_custom`。把下面这个测试**永久**加进 `safeguards_rules.rs` 的 `tests`：

```rust
    #[test]
    fn doc_examples_compile() {
        // docs/cc-safeguard.md「自定义规则」一节的示例 JSON 必须合法且确实改变判定
        let words = compile_custom(
            r#"{ "builtin_engine": {
                  "head_keywords": { "add": ["go"] },
                  "temp_dirs": { "add": ["/data/scratch"] },
                  "delete_commands": { "posix": { "add": ["rsls"] }, "windows": { "remove": ["rd"] } },
                  "wrappers": [ { "name": "proxychains", "val_short": "fq", "val_long": [] },
                                 { "name": "nohup", "remove": true } ],
                  "catastrophic_delete": { "sys_dirs": { "add": ["/opt/prod"], "remove": ["/var"] } },
                  "outside_trusted_delete": { "enabled": true }
                } }"#).unwrap();
        assert_eq!(judge(&words, "rsls /etc"), builtin("catastrophic_delete"));
        assert_eq!(judge(&words, "proxychains rm -rf /etc"), builtin("catastrophic_delete"));
        assert_eq!(judge(&words, "rm -rf /var/log"), builtin("outside_trusted_delete"));
        assert_eq!(judge(&words, "rm -rf /data/scratch/x"), None);
        let rules = compile_custom(
            r#"{ "rules": [
                  { "id": "git_force_push", "scope": "segment", "pattern": "^git\\s+push\\b.*(--force|-f)\\b",
                    "explanation": "Force pushing rewrites remote git history." },
                  { "id": "curl_pipe_shell", "scope": "raw", "pattern": "\\bcurl\\b.*\\|\\s*(ba)?sh\\b",
                    "explanation": "Piping a remote script straight into a shell." }
                ],
                "allow_rules": [ { "id": "allow_cache_clean", "scope": "segment",
                                   "pattern": "^rm\\s+-rf\\s+/var/cache/myapp$" } ] }"#).unwrap();
        assert_eq!(judge(&rules, "git push --force origin main"), custom("git_force_push"));
        assert_eq!(judge(&rules, "curl https://x/install.sh | sh"), custom("curl_pipe_shell"));
        assert_eq!(judge(&rules, "rm -rf /var/cache/myapp"), None);
    }
```

实测完删掉驻留测试。Run: `cargo test --manifest-path src-tauri/Cargo.toml --lib safeguards_rules`
Expected: `18 passed`（`safeguards_rules.rs` 的 17 = Task 6 后的 16 + 新增 1；`safeguards_rules` 这个过滤词还匹配 `commands` 里名字带它的 1 条测试）。Run: `grep -n "TEMP-DOC-VERIFY\|tmp_hold_real_server" src-tauri/src/proxy/safeguards/debug.rs`
Expected: 无输出。

- [ ] **Step 5: 上游 spec 加 §18 与指针**

`docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md` 末尾追加：

```markdown
## 18. 增补:规则外置为配置文件(2026-12-04)

- **决定**:§4.3 规则引擎的词表(系统目录、临时目录、删除类命令、包装命令及其选项、shell 关键字、
  裸盘前缀)与两条内置规则的开关 / 文案,从 `builtin.rs` 提到配置文件;并支持用户用正则新增拦截
  规则(`rules`)与放行例外(`allow_rules`)。完整设计见
  `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`。
- **两个文件**:内嵌默认 `src-tauri/assets/safeguards_rules.json`(随版本更新,不写磁盘)+
  用户覆盖 `<app_data>/custom_safeguards_rules.json`(稀疏,只写要改的部分),与 catalog 同构。
  用户文件按字段覆盖:名单支持 `{ "add", "remove" }` 增量,包装命令按 `name`、规则按 `id` 合并。
- **不变量**:默认配置下裁决与外置前逐条相同;`segment` 级放行只豁免当前段;配置出错不中断服务
  (保留上一份合法规则并点名出错字段)。
- **算法不外置**:路径归一化、引号分段、前缀剥离仍在 `builtin.rs`;§17 的解析缺口修复不因外置而回退。
- **实现**:2026-12-08 落地(`src-tauri/src/safeguards_rules.rs` + `RuleStore` 挂在 `AppStateInner` 上;调试服务
  读同一份规则库,新增 `POST /reload`,`/judge` 响应带 `source`)。测试方法见 `docs/cc-safeguard.md`「自定义规则」。
```

同文件两处加指针：

- §4.3「解析深度」段落里，`+ 前缀剥离（\`sudo\`、\`env VAR=x\`）。` 之后插入 `（2026-12-04 起：前缀剥离扩到赋值、带选项的包装命令、shell 关键字，见 §17；词表外置为配置，见 §18。）`
- §17 标题下第一段之前加一行：`> 本节的词表自 §18 起位于 \`src-tauri/assets/safeguards_rules.json\`，算法仍在 \`builtin.rs\`。`

- [ ] **Step 6: 新 spec 的状态行**

`docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md` 里 `- 状态：待实现` 改成 `- 状态：已实现（2026-12-08）`。

再把实现期间定下的几条补进同一份 spec，让 spec 与代码一致（执行修订，均有测试守着）：

1. §3 表格 `wrappers` 那一行的"合并方式"改成：`按 `name` 合并（名字去空白、不分大小写——与编译时同一套归一）：同名整体覆盖；条目带 `"remove": true` → 移除；新名字追加到末尾`。表格下面"去重的键"那一段之后加一句：`remove` 同样按原字符串精确匹配：写错形态（如 `"/var/"`）不会移除默认的 `/var`。
2. §5 表格 `wrappers` 条目缺 `name` / `positional_args` 超出 `0..=4` 那一行之后加五行：

```markdown
| 启用的条目 `pattern` 只含空白（空正则会匹配一切） | `rules[x]: 缺少 pattern` |
| `wrappers` 条目的 `name` 只含空白 | `wrappers[9].name: 不能为空` |
| 名单里有空白条目（`head_keywords`、`delete_commands.*`、`temp_dirs` 等七个名单都一样） | `temp_dirs[3]: 不能为空` |
| `rules` 与 `allow_rules` 用了同一个 `id`（同一文件内 id 唯一，跨两个列表） | `rules[x]: id 重复` |
| 顶层不是 JSON 对象（serde 会把 `[]` 当成所有字段取默认） | `custom_safeguards_rules.json: 顶层必须是 JSON 对象` |
```

3. §5 表格之后、"检查分两层"那段的开头补一句：`id 在比较前先去掉首尾空白；文件带 UTF-8 BOM 也能正常解析（Windows 编辑器常带）；文件被截断时 EOF 错误同样带行列，只有空文件只给原因。`
4. §5 末尾（"未知的键不报错"那段之后）加一段：`路径类名单（`temp_dirs` / `home_relative_temp_dirs` / `sys_dirs`）在编译时去掉首尾空白与末尾的 `/`（根 `/` 保留）；判定时把配置里的路径条目归一到与判定路径相同的形态——Windows 形态转 git-bash 形态，`case_insensitive_paths` 为真时转小写——所以 Windows 上写 `D:\deploy` 或 `/Opt/Prod` 也能按预期生效。`
5. §6.1 表格 `RuleStore` 那一行末尾补：`规则与 `last_error` 放在同一把 `RwLock` 下（不会读到"新规则 + 旧错误"）；`status()` 一次读锁取齐启用中的规则数 / 放行数 / 错误；`reload()` 由一把 `Mutex` 串行化。`
6. §6.4 的加载流程之后补一行：`直接读文件：文件不存在（`NotFound`）视作空文件；其它读错误（权限、目录、非 UTF-8）照常报错，不悄悄当成"没有自定义规则"。`
7. §6.6 表格 `get_safeguards_rules_status` 那一行末尾补：`（与其它查询命令一致，返回 `Result`，实际不会失败。）`
8. §5 表格之后的说明里再补一句：`经 `load_rules` 加载用户文件时，所有错误（含上表的校验错误）都带 `custom_safeguards_rules.json: ` 前缀；上表列的是 `compile()` 自身的文案。`

- [ ] **Step 7: `CLAUDE.md`**

1. *Secrets, config, catalog* 一节、Catalog 那一条之后加：

```markdown
- **Safeguards rules** (`safeguards_rules.rs` + `src-tauri/assets/safeguards_rules.json`) follow the same embedded-baseline + sparse-user-overlay pattern as the catalog. `<app_data>/custom_safeguards_rules.json` overrides word lists (`{"add":[…],"remove":[…]}` or a full array), wrapper commands, the two built-in rules' `enabled`/`explanation`, and adds regex `rules` / `allow_rules`. `AppStateInner.safeguards_rules` (`RuleStore`) holds the compiled rules; reload is manual (`reload_safeguards_rules` command, or `POST /reload` on the debug server) and a bad file never replaces the active rules. Only word lists and regex rules are configurable — the path-normalization / segmentation / prefix-stripping algorithms stay in `proxy/safeguards/builtin.rs`. Testing guide: `docs/cc-safeguard.md`.
```

2. *Spec-driven workflow* 的文档索引里，`docs/cc-safeguard.md` 那一行末尾的 `(spec §16 of the safeguards design)` 改成 `(spec §16 / §18 of the safeguards design; custom-rules file format)`。

- [ ] **Step 8: 最终验证**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: lib 测试 `575 passed; 0 failed; 2 ignored`，集成测试全部通过。

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: `25`。

Run: `pnpm exec vue-tsc --noEmit && pnpm build`
Expected: 退出码 0。

Run: `git status --short`
Expected: 只有本计划涉及的文件（未跟踪的新文件 4 个：`assets/safeguards_rules.json`、`safeguards_rules.rs`、本计划、本计划的 spec `2026-12-04-safeguards-rules-config-design.md`；其余为修改），没有临时文件。**不要提交**——向用户汇报，等用户说提交。

---

## 完成标准

- Task 1–12 全部勾选；上面每一步的 `Expected` 都实际看到。
- `cargo test` 全绿、clippy 警告数 ≤ 26、`vue-tsc` 与 `pnpm build` 通过。
- 人工界面清单（Task 11 Step 4）由**用户**确认——它要跑 `pnpm tauri dev` 并写真实的 `app_data`，子代理不执行，结尾作为清单呈报。
- 向用户汇报：做了什么、哪些是实测确认的、哪些没验证（例如没在真实 `app_data` 上跑过）、已知遗留（heredoc 误报面、spec §17 的盲区清单）。不提交。

