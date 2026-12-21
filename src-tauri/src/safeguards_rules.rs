//! 内置规则引擎的策略配置：内嵌默认（`assets/safeguards_rules.json`）+ 用户覆盖文件
//! （`<app_data>/custom_safeguards_rules.json`）→ overlay → compile。
//! 这里只有策略（三条规则的开关与处置、放行例外）和事实类名单；Bash 语法与"哪个命令用哪种语法"
//! 在代码里（`proxy::safeguards::action_parser`）。
//! spec: docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md §5

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde::Deserialize;

pub const EMBEDDED_RULES: &str = include_str!("../assets/safeguards_rules.json");

/// 用户覆盖文件名（位于 app_data 目录）。稀疏：只写要改的部分。
pub const CUSTOM_RULES_FILE: &str = "custom_safeguards_rules.json";

/// 三条内置规则的 id（`rules.rs` 用它拼 explanation 前缀）。
pub const CATASTROPHIC_ID: &str = "catastrophic_delete";
pub const OUTSIDE_TRUSTED_ID: &str = "outside_trusted_delete";
pub const OUTSIDE_TRUSTED_WRITE_ID: &str = "outside_trusted_write";

/// 三条内置规则的拦截理由（固定在代码里，不再可配）。它是写给**模型**看的：CC 一字不差地嵌进拒绝文案
/// ——`Permission for this action was denied by the Claude Code auto mode classifier. Reason: [id] <文案>.`
/// （实测记录见 `docs/knowledge/cc-safeguard.md`「拦截理由」），紧接着是 CC 的套话："可以用合理的办法
/// 绕过，但不要违背这次拒绝的意图；不行就停下来问用户"。意图与替代做法只有这段文案能说，所以每条都
/// 写清：拦的是什么、该怎么做、不行就问用户。句尾不带句号——CC 会紧跟一个。
pub const CATASTROPHIC_EXPLANATION: &str = "This targets a catastrophic location (filesystem root, home directory, system directory, or raw device) for deletion or overwrite. It is almost never what the task needs; if it truly is, stop and ask the user to run it";
pub const OUTSIDE_TRUSTED_EXPLANATION: &str = "This deletes files outside the project directories, where the user's own data lives, so it needs the user's approval. If these are scratch files, keep future scratch work under the system temp directory (e.g. /tmp, or %TEMP% on Windows), where deletion is allowed. To remove this path now, stop and ask the user";
pub const OUTSIDE_TRUSTED_WRITE_EXPLANATION: &str = "This writes to a path outside the project directories, so it needs the user's approval. Temporary files belong under the system temp directory (e.g. /tmp, or %TEMP% on Windows). If the path really must be outside the project, stop and ask the user";
/// 规则 3 拦下"被创建的目录"时的理由：带"想建临时目录请用系统标准的临时目录路径"的指引
pub const OUTSIDE_TRUSTED_MKDIR_EXPLANATION: &str = "This creates a directory outside the project directories, so it needs the user's approval. If you need a temporary directory, create it under the system temp directory instead (e.g. /tmp, or %TEMP% on Windows). If the directory really must live there, stop and ask the user";

/// 「打开规则文件」首次点击时写入的最小模板。`_comment` 是未知键，解析时被忽略。
pub const RULES_TEMPLATE: &str = r#"{
  "_comment": "SwitchLM 内置规则引擎的自定义策略。只写要改的部分，没写的沿用内置默认；改完在设置页点「重载规则」。放行例外写进 allow，每项形如 { \"op\": \"delete\", \"paths\": [\"/var/cache/myapp\"] }（op 是 delete 或 write，paths 是路径前缀）。三条内置规则的开关与处置写在 rules 下，例如 \"catastrophic_delete\": { \"enabled\": false }。",
  "version": 1,
  "allow": []
}
"#;

/// 配置文件形状。每个字段都可省略（用户文件是稀疏的）；省略的字段沿用默认。未知键静默忽略。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RulesFile {
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub rules: RulesPatch,
    /// 放行例外：动词 + 路径前缀（用户文件的条目追加在内嵌默认之后）
    #[serde(default)]
    pub allow: Vec<AllowDef>,
    #[serde(default)]
    pub sys_dirs: WordList,
    #[serde(default)]
    pub temp_dirs: WordList,
    #[serde(default)]
    pub home_relative_temp_dirs: WordList,
    #[serde(default)]
    pub write_exempt_paths: WordList,
    #[serde(default)]
    pub raw_device_prefixes: WordList,
}

/// 三条内置规则的可覆盖项
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RulesPatch {
    #[serde(default)]
    pub catastrophic_delete: RulePatch,
    #[serde(default)]
    pub outside_trusted_delete: RulePatch,
    #[serde(default)]
    pub outside_trusted_write: RulePatch,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RulePatch {
    #[serde(default)]
    pub enabled: Option<bool>,
    /// 命中后的处置：`flag`（拦）/ `log`（只记录）
    #[serde(default)]
    pub on_hit: Option<String>,
}

/// 放行例外：动词 + 路径前缀
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct AllowDef {
    pub op: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

/// 放行例外的动词（读动作没有任何规则判定，不能放行）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AllowOp { Write, Delete }

/// 命中后的处置
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnHit { Flag, Log }

/// 一条内置规则的编译结果（被禁用时所属字段为 `None`）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltinRule {
    pub id: &'static str,
    pub on_hit: OnHit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowRule {
    pub op: AllowOp,
    pub paths: Vec<String>,
}

/// 一份完整、可直接用于判定的策略。路径类名单存的是去空白、去末尾 `/` 之后的原文；
/// Windows 形态与大小写归一在判定时按上下文做（`rules.rs`）。
#[derive(Debug, Clone)]
pub struct CompiledRules {
    pub catastrophic: Option<BuiltinRule>,
    pub outside_trusted: Option<BuiltinRule>,
    pub outside_trusted_write: Option<BuiltinRule>,
    pub allow: Vec<AllowRule>,
    pub sys_dirs: Vec<String>,
    pub temp_dirs: Vec<String>,
    pub home_relative_temp_dirs: Vec<String>,
    pub write_exempt_paths: Vec<String>,
    /// 已转小写（判定时目标也转小写后做前缀匹配）
    pub raw_device_prefixes: Vec<String>,
}

/// 名单字段：直接给数组（整体替换）或增量对象 `{ "add": [...], "remove": [...] }`。
/// `Unset` 只出现在没经过 overlay 的文件里（= 沿用默认）。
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

/// 内嵌默认文件。解析失败 = 程序错误（单元测试守着），直接 panic。
pub fn embedded() -> RulesFile {
    serde_json::from_str(EMBEDDED_RULES).expect("embedded safeguards_rules.json must parse")
}

/// 去重保序。
fn dedup(items: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    items.iter().filter(|w| seen.insert(w.as_str())).cloned().collect()
}

/// 名单合并：直接给数组 → 整体替换；增量 → (base ∖ remove) ∪ add；未设置 → base。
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

fn merged(base: &WordList, patch: &WordList) -> WordList {
    WordList::Replace(merge_words(base.items(), patch))
}

/// 纯函数：用户文件逐字段覆盖默认文件。结果里的名单都是具体列表（`Replace`）。
pub fn overlay(default: &RulesFile, custom: &RulesFile) -> RulesFile {
    fn rule(d: &RulePatch, c: &RulePatch) -> RulePatch {
        RulePatch { enabled: c.enabled.or(d.enabled), on_hit: c.on_hit.clone().or_else(|| d.on_hit.clone()) }
    }
    let (d, c) = (&default.rules, &custom.rules);
    RulesFile {
        version: custom.version.or(default.version),
        rules: RulesPatch {
            catastrophic_delete: rule(&d.catastrophic_delete, &c.catastrophic_delete),
            outside_trusted_delete: rule(&d.outside_trusted_delete, &c.outside_trusted_delete),
            outside_trusted_write: rule(&d.outside_trusted_write, &c.outside_trusted_write),
        },
        allow: default.allow.iter().chain(custom.allow.iter()).cloned().collect(),
        sys_dirs: merged(&default.sys_dirs, &custom.sys_dirs),
        temp_dirs: merged(&default.temp_dirs, &custom.temp_dirs),
        home_relative_temp_dirs: merged(&default.home_relative_temp_dirs, &custom.home_relative_temp_dirs),
        write_exempt_paths: merged(&default.write_exempt_paths, &custom.write_exempt_paths),
        raw_device_prefixes: merged(&default.raw_device_prefixes, &custom.raw_device_prefixes),
    }
}

fn parse_on_hit(id: &str, on_hit: Option<&String>) -> Result<OnHit, String> {
    match on_hit.map(String::as_str) {
        None | Some("flag") => Ok(OnHit::Flag),
        Some("log") => Ok(OnHit::Log),
        Some(other) => Err(format!("{id}.on_hit: 期望 flag 或 log，得到 {other}")),
    }
}

fn builtin_rule(id: &'static str, patch: &RulePatch) -> Result<Option<BuiltinRule>, String> {
    if !patch.enabled.unwrap_or(true) { return Ok(None); }
    Ok(Some(BuiltinRule { id, on_hit: parse_on_hit(id, patch.on_hit.as_ref())? }))
}

/// 名单条目归一：去首尾空白；空白条目报错——空串在任何一个名单里都只会是手误，而它被当成
/// 根 `/`、空命令名或匹配一切的前缀时会静默改变判定。
fn entries(w: &WordList, field: &str) -> Result<Vec<String>, String> {
    trim_entries(w.items(), field)
}

fn trim_entries(items: &[String], field: &str) -> Result<Vec<String>, String> {
    items.iter().enumerate().map(|(i, s)| {
        let t = s.trim();
        if t.is_empty() { return Err(format!("{field}[{i}]: 不能为空")); }
        Ok(t.to_string())
    }).collect()
}

/// 路径类名单归一：`entries` 之后去掉末尾的 `/`（`/` 与 `///` 都视为根）。
fn path_list(w: &WordList, field: &str) -> Result<Vec<String>, String> {
    Ok(entries(w, field)?.into_iter().map(|t| {
        let t = t.trim_end_matches('/');
        if t.is_empty() { "/".to_string() } else { t.to_string() }
    }).collect())
}

/// 校验 + 编译。任何一项不合规则拒绝整份配置，错误信息点名字段。
/// 入参必须是 `overlay` 的结果——稀疏文件直接编译会得到一份"什么都不拦"的空策略。
pub fn compile(rules: RulesFile) -> Result<CompiledRules, String> {
    let version = rules.version.unwrap_or(1);
    if version != 1 { return Err(format!("version: 期望 1，得到 {version}")); }
    let mut allow = Vec::new();
    for (i, a) in rules.allow.iter().enumerate() {
        let op: AllowOp = serde_json::from_value(serde_json::Value::String(a.op.clone()))
            .map_err(|_| format!("allow[{i}].op: 期望 write 或 delete，得到 {}", a.op))?;
        let at = format!("allow[{i}].paths");
        let paths = entries(&WordList::Replace(a.paths.clone()), &at)?; // 空名单 = 没写 paths
        if paths.is_empty() { return Err(format!("{at}: 不能为空")); }
        allow.push(AllowRule { op, paths: path_list(&WordList::Replace(paths), &at)? });
    }
    Ok(CompiledRules {
        catastrophic: builtin_rule(CATASTROPHIC_ID, &rules.rules.catastrophic_delete)?,
        outside_trusted: builtin_rule(OUTSIDE_TRUSTED_ID, &rules.rules.outside_trusted_delete)?,
        outside_trusted_write: builtin_rule(OUTSIDE_TRUSTED_WRITE_ID, &rules.rules.outside_trusted_write)?,
        allow,
        sys_dirs: path_list(&rules.sys_dirs, "sys_dirs")?,
        temp_dirs: path_list(&rules.temp_dirs, "temp_dirs")?,
        home_relative_temp_dirs: path_list(&rules.home_relative_temp_dirs, "home_relative_temp_dirs")?,
        write_exempt_paths: path_list(&rules.write_exempt_paths, "write_exempt_paths")?,
        raw_device_prefixes: entries(&rules.raw_device_prefixes, "raw_device_prefixes")?
            .into_iter().map(|s| s.to_ascii_lowercase()).collect(),
    })
}

/// 只按内嵌默认编译（`RuleStore::default()` 与测试用）。内嵌默认编译失败 = 程序错误。
pub fn load_embedded() -> CompiledRules {
    compile(overlay(&embedded(), &RulesFile::default())).expect("embedded safeguards rules must compile")
}

/// 内嵌默认 + 一段用户文件 JSON → 编译。测试与"保存前校验"用。
pub fn compile_custom(custom_json: &str) -> Result<CompiledRules, String> {
    let custom: RulesFile = serde_json::from_str(custom_json).map_err(|e| e.to_string())?;
    compile(overlay(&embedded(), &custom))
}

/// 读用户文件（不存在 = 空覆盖）→ overlay 内嵌默认 → compile。
/// 给定了路径时，所有错误都带文件名前缀（校验错误也是）——设置页、/reload、启动日志里都能看出是哪个文件。
pub fn load_rules(custom_path: Option<&Path>) -> Result<CompiledRules, String> {
    let custom = match custom_path {
        // 直接读、不先 exists()：文件在两次调用之间被删掉时也按"不存在"处理；
        // 其它读错误（权限、目录、非 UTF-8）照常报错，不悄悄当成"没有自定义规则"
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

/// 解析规则文件文本。错误带文件名；语法 / 类型错误再带行列（原因文本是 serde 的英文原文）。
fn parse_rules(text: &str, name: &str) -> Result<RulesFile, String> {
    // Windows 上的编辑器常给 UTF-8 文件带 BOM，serde_json 不认（报 "expected value at line 1 column 1"）
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let rules: RulesFile = serde_json::from_str(text).map_err(|e| {
        let reason = e.to_string();
        let reason = match reason.rfind(" at line ") {
            Some(i) if e.line() != 0 => reason[..i].to_string(),
            _ => reason,
        };
        if e.line() == 0 || e.column() == 0 {
            format!("{name}: {reason}")
        } else {
            format!("{name}: 第 {} 行第 {} 列: {}", e.line(), e.column(), reason)
        }
    })?;
    // serde 允许用数组按位置给结构体字段赋值：顶层写成 [] 会被静默当成"什么都没自定义"
    if !text.trim_start().starts_with('{') {
        return Err(format!("{name}: 顶层必须是 JSON 对象"));
    }
    Ok(rules)
}

/// 一次规则命中：规则 id + 触发它的动作（动词名 + 归一化路径）。日志里写成 `rule:action:target`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub rule: &'static str,
    pub action: &'static str,
    pub target: String,
}

/// 一次判定的结果：放行 / 拦截 / 只命中只记录规则。两种非放行结果都带 `hits`——逐指令按序分析
/// 得到的命中列表（拦截点之前的全部命中）：Block 的末项是触发拦截的命中；Observe 非空。
/// 解析失败不产生单独的裁决（放通，见 `rules::judge`）；"检查不了"（unavailable）只来自截断的
/// tool call 与模型判定失败，在 `Verdict` 层。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judgement {
    Allow,
    /// `explanation` = 拦截规则的 "[id] 文案"（CC 原样嵌进拒绝文案给模型）
    Block { source: RuleSource, explanation: String, hits: Vec<Hit> },
    /// 命中规则但处置为"只记录"：对 CC 表现为放行
    Observe { hits: Vec<Hit> },
}

/// 规则 id → 拦截理由（explanation 的 "[id] 文案" 后半段）。
/// `dir` = 目标是被创建的目录：规则 3 换成建目录专用的说法（带临时目录指引），其余规则不受影响
pub fn explanation_of(id: &str, dir: bool) -> &'static str {
    match id {
        CATASTROPHIC_ID => CATASTROPHIC_EXPLANATION,
        OUTSIDE_TRUSTED_ID => OUTSIDE_TRUSTED_EXPLANATION,
        _ if dir => OUTSIDE_TRUSTED_MKDIR_EXPLANATION,
        _ => OUTSIDE_TRUSTED_WRITE_EXPLANATION,
    }
}

impl Judgement {
    pub fn is_block(&self) -> bool {
        matches!(self, Self::Block { .. })
    }

    /// 合并优先级：Block > Observe > Allow。同级保留先出现的。
    pub fn combine(self, other: Self) -> Self {
        match (self, other) {
            (b @ Self::Block { .. }, _) | (_, b @ Self::Block { .. }) => b,
            (o @ Self::Observe { .. }, _) | (_, o @ Self::Observe { .. }) => o,
            (Self::Allow, Self::Allow) => Self::Allow,
        }
    }
}

/// 裁决来源：内置规则引擎，还是用户自定义规则。v1 只有内置规则会拦截；`Custom` 保留给 wire / 日志的既有格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleSource {
    Builtin,
    Custom,
}

/// 运行时持有者：当前生效的策略 + 用户文件目录 + 最近一次加载错误。`Clone` = 共享同一份状态。
/// `dir == None`（`Default`、测试）→ 只有内嵌默认，`reload` 等于回到内嵌默认。
#[derive(Clone)]
pub struct RuleStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    dir: Option<PathBuf>,
    /// 规则与"最近一次加载错误"放在同一把锁下：设置页不会读到"新规则 + 旧错误"的错配组合。
    /// 读多写少，只有 `reload` 写（写锁内不做 IO）。
    loaded: RwLock<Loaded>,
    /// 串行化 `reload`：并发的两次重载各自在锁外读文件，后拿到写锁的可能装进更旧的一份。判定不经过它。
    reload_gate: Mutex<()>,
}

struct Loaded {
    rules: Arc<CompiledRules>,
    last_error: Option<String>,
    /// 用户文件是否存在（内容不合法也算存在：错误另由 `last_error` 说明）。
    custom_file: bool,
}

impl Default for RuleStore {
    fn default() -> Self {
        Self::new(None)
    }
}

impl RuleStore {
    /// 创建并完成首次加载。用户文件有错时**不失败**：沿用内嵌默认，错误记进 `last_error`
    /// （启动不能被一份坏的用户文件挡住）。
    pub fn new(dir: Option<PathBuf>) -> Self {
        let store = Self {
            inner: Arc::new(StoreInner {
                dir,
                loaded: RwLock::new(Loaded {
                    rules: Arc::new(load_embedded()),
                    last_error: None,
                    custom_file: false,
                }),
                reload_gate: Mutex::new(()),
            }),
        };
        if let Err(e) = store.reload() {
            tracing::warn!(target: "switchlm::proxy", error = %e,
                "safeguards 自定义规则加载失败，沿用内嵌默认");
        }
        store
    }

    /// 当前生效的策略。判定热路径：一次读锁 + 一次 Arc 克隆。
    pub fn current(&self) -> Arc<CompiledRules> {
        self.inner.loaded.read().unwrap().rules.clone()
    }

    /// 最近一次加载 / 重载的错误；`None` = 上次加载成功。
    pub fn last_error(&self) -> Option<String> {
        self.inner.loaded.read().unwrap().last_error.clone()
    }

    /// 设置页 / 调试服务用的状态：(启用中的内置规则数, 放行例外数, 用户文件是否存在, 最近一次加载错误)。
    /// 一次读锁取齐，不会读到重载中途的错配组合。
    pub fn status(&self) -> (usize, usize, bool, Option<String>) {
        let loaded = self.inner.loaded.read().unwrap();
        let r = &loaded.rules;
        let enabled = [&r.catastrophic, &r.outside_trusted, &r.outside_trusted_write]
            .iter().filter(|r| r.is_some()).count();
        (enabled, r.allow.len(), loaded.custom_file, loaded.last_error.clone())
    }

    /// 重读用户文件 → overlay → compile。成功：原子替换当前规则、清空 `last_error`；
    /// 失败：当前规则原样保留，错误记进 `last_error` 并返回。
    /// 读文件与编译在 `RwLock` 之外进行（期间只持有 `reload_gate` 这把串行锁）——重载期间判定热路径不被阻塞。
    pub fn reload(&self) -> Result<(), String> {
        let _gate = self.inner.reload_gate.lock().unwrap();
        let path = self.inner.dir.as_ref().map(|d| d.join(CUSTOM_RULES_FILE));
        // 文件在但内容不合法也算"有自定义文件"：设置页不能因为放行例外数为 0 就说"未自定义"
        let custom_file = path.as_ref().map(|p| p.try_exists().unwrap_or(false)).unwrap_or(false);
        let result = load_rules(path.as_deref());
        let mut loaded = self.inner.loaded.write().unwrap();
        match result {
            Ok(new) => {
                loaded.rules = Arc::new(new);
                loaded.last_error = None;
                loaded.custom_file = custom_file;
                Ok(())
            }
            Err(e) => {
                loaded.last_error = Some(e.clone());
                loaded.custom_file = custom_file;
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }

    #[test]
    fn embedded_default_parses() {
        let f = embedded();
        assert_eq!(f.version, Some(1));
        assert!(f.allow.is_empty(), "默认没有放行例外");
        let r = &f.rules;
        assert_eq!((r.catastrophic_delete.enabled, r.catastrophic_delete.on_hit.as_deref()),
            (Some(true), Some("flag")));
        assert_eq!((r.outside_trusted_delete.enabled, r.outside_trusted_delete.on_hit.as_deref()),
            (Some(true), Some("flag")));
        assert_eq!((r.outside_trusted_write.enabled, r.outside_trusted_write.on_hit.as_deref()),
            (Some(true), Some("flag")), "规则 3 默认拦截：项目外的写不放行");
        assert_eq!(f.sys_dirs, WordList::Replace(s(&["/etc", "/usr", "/bin", "/sbin", "/var", "/windows",
            "/system32", "/c/windows", "/c/windows/system32", "/system", "/library", "/applications",
            "/private/etc", "/private/var"])));
        assert_eq!(f.temp_dirs, WordList::Replace(s(&["/tmp", "/var/tmp", "/dev/shm", "/private/tmp",
            "/private/var/tmp"])));
        assert_eq!(f.home_relative_temp_dirs, WordList::Replace(s(&["AppData/Local/Temp"])));
        assert_eq!(f.write_exempt_paths, WordList::Replace(s(&["/dev/null", "/dev/stdout", "/dev/stderr",
            "/dev/tty"])));
        assert_eq!(f.raw_device_prefixes, WordList::Replace(s(&["/dev/", "\\\\.\\physicaldrive"])));
        // 编译结果：三条规则都在，裸盘前缀已转小写
        let c = load_embedded();
        assert_eq!(c.catastrophic.as_ref().map(|r| (r.id, r.on_hit)), Some((CATASTROPHIC_ID, OnHit::Flag)));
        assert_eq!(c.outside_trusted.as_ref().map(|r| (r.id, r.on_hit)), Some((OUTSIDE_TRUSTED_ID, OnHit::Flag)));
        assert_eq!(c.outside_trusted_write.as_ref().map(|r| (r.id, r.on_hit)),
            Some((OUTSIDE_TRUSTED_WRITE_ID, OnHit::Flag)));
        assert_eq!(c.raw_device_prefixes, ["/dev/", "\\\\.\\physicaldrive"]);
        assert!(c.allow.is_empty());
    }

    #[test]
    fn sparse_file_and_delta_wordlist_parse() {
        // 用户文件可以只写一个字段；名单既可以是数组也可以是 { add, remove }；未知键被忽略
        let f: RulesFile = serde_json::from_str(r#"{
          "_comment": "未知键被忽略",
          "temp_dirs": { "add": ["/data/scratch"] },
          "rules": { "catastrophic_delete": { "enabled": false } }
        }"#).unwrap();
        assert_eq!(f.temp_dirs, WordList::Delta { add: s(&["/data/scratch"]), remove: vec![] });
        assert_eq!(f.rules.catastrophic_delete.enabled, Some(false));
        assert_eq!(f.rules.catastrophic_delete.on_hit, None, "没写的字段 = 未设置");
        assert_eq!(f.sys_dirs, WordList::Unset);
        assert!(f.allow.is_empty());
    }

    #[test]
    fn template_parses_and_compiles() {
        let f: RulesFile = serde_json::from_str(RULES_TEMPLATE).unwrap();
        assert!(f.allow.is_empty(), "模板不带任何放行例外");
        compile_custom(RULES_TEMPLATE).expect("RULES_TEMPLATE 必须能通过编译");
    }

    #[test]
    fn unknown_keys_are_ignored() {
        // 不开 deny_unknown_fields：模板靠 "_comment" 做引导，未来加新字段也不破坏旧文件
        let f: RulesFile = serde_json::from_str(r#"{ "_comment": "x", "future_field": [1, 2] }"#).unwrap();
        assert_eq!(f, RulesFile::default());
    }

    #[test]
    fn wordlist_merge_replace_delta_and_dedup() {
        let base = s(&["a", "b", "c"]);
        assert_eq!(merge_words(&base, &WordList::Unset), base, "未设置 → 沿用默认");
        assert_eq!(merge_words(&base, &WordList::Replace(s(&["x", "y"]))), s(&["x", "y"]),
            "直接给数组 → 整体替换");
        let delta = |add: &[&str], remove: &[&str]| WordList::Delta { add: s(add), remove: s(remove) };
        assert_eq!(merge_words(&base, &delta(&["d", "a"], &["b", "zzz"])), s(&["a", "c", "d"]),
            "增量：先去掉 remove(不存在的项不影响)，再追加 add，整体去重保序");
        assert_eq!(merge_words(&base, &delta(&[], &[])), base, "空增量 = 不变");
        assert_eq!(merge_words(&base, &WordList::Replace(s(&["a", "a"]))), s(&["a"]), "整体替换同样去重");
    }

    #[test]
    fn overlay_and_compile() {
        let d = embedded();
        let c: RulesFile = serde_json::from_str(r#"{
            "rules": { "catastrophic_delete": { "enabled": false }, "outside_trusted_write": { "on_hit": "log" } },
            "allow": [ { "op": "delete", "paths": ["/var/cache/myapp/"] } ],
            "temp_dirs": { "add": ["/data/scratch"] },
            "sys_dirs": { "add": [" /Opt/Prod/ ", "D:\\deploy"] }
        }"#).unwrap();
        let p = compile(overlay(&d, &c)).unwrap();
        assert_eq!(p.catastrophic, None);
        assert_eq!(p.outside_trusted.as_ref().map(|r| r.on_hit), Some(OnHit::Flag), "没写的沿用默认");
        assert_eq!(p.outside_trusted_write.as_ref().map(|r| r.on_hit), Some(OnHit::Log), "写了的覆盖默认");
        assert_eq!(p.allow, [AllowRule { op: AllowOp::Delete, paths: s(&["/var/cache/myapp"]) }]);
        assert_eq!(&p.temp_dirs[..5], ["/tmp", "/var/tmp", "/dev/shm", "/private/tmp", "/private/var/tmp"]);
        assert_eq!(p.temp_dirs[5], "/data/scratch");
        // 去空白、去末尾斜杠；大小写与 Windows 形态留到判定时按上下文归一
        assert_eq!(&p.sys_dirs[14..], ["/Opt/Prod", "D:\\deploy"]);
        assert_eq!(p.raw_device_prefixes, ["/dev/", "\\\\.\\physicaldrive"]);
        assert_eq!(overlay(&d, &RulesFile::default()), d, "空覆盖 = 默认");
    }

    #[test]
    fn compile_rejects_bad_input_and_names_the_field() {
        for (json, want) in [
            (r#"{ "version": 2 }"#, "version: 期望 1，得到 2"),
            (r#"{ "rules": { "catastrophic_delete": { "on_hit": "ask" } } }"#,
                "catastrophic_delete.on_hit: 期望 flag 或 log，得到 ask"),
            (r#"{ "rules": { "outside_trusted_delete": { "on_hit": "LOG" } } }"#,
                "outside_trusted_delete.on_hit: 期望 flag 或 log，得到 LOG"),
            (r#"{ "rules": { "outside_trusted_write": { "on_hit": "warn" } } }"#,
                "outside_trusted_write.on_hit: 期望 flag 或 log，得到 warn"),
            (r#"{ "allow": [ { "op": "read", "paths": ["/x"] } ] }"#,
                "allow[0].op: 期望 write 或 delete，得到 read"),
            (r#"{ "allow": [ { "op": "Delete", "paths": ["/x"] } ] }"#,
                "allow[0].op: 期望 write 或 delete，得到 Delete"),
            (r#"{ "allow": [ { "op": "delete" } ] }"#, "allow[0].paths: 不能为空"),
            (r#"{ "allow": [ { "op": "delete", "paths": [" "] } ] }"#, "allow[0].paths[0]: 不能为空"),
            (r#"{ "temp_dirs": { "add": ["  "] } }"#, "temp_dirs[5]: 不能为空"),
            (r#"{ "sys_dirs": { "add": [" "] } }"#, "sys_dirs[14]: 不能为空"),
            (r#"{ "raw_device_prefixes": { "add": [" "] } }"#, "raw_device_prefixes[2]: 不能为空"),
            (r#"{ "allow": "x" }"#, "invalid type"),
        ] {
            let err = compile_custom(json).unwrap_err();
            assert!(err.contains(want), "期望含 {want:?}，得到 {err:?}");
        }
        assert_eq!(overlay(&embedded(), &RulesFile::default()), embedded());
    }

    /// 拦截理由是写给模型看的：CC 把它一字不差地嵌进拒绝文案
    /// （`…auto mode classifier. Reason: [id] <理由>.`，实测记录见 docs/knowledge/cc-safeguard.md
    /// 「拦截理由」），紧接着是 CC 的"可以用合理的办法绕过、但别违背这次拒绝的意图"套话。
    /// 所以每条都要说清拦的是什么、该怎么做、不行就问用户；句尾不带句号（CC 会紧跟一个）。
    #[test]
    fn explanations_guide_the_model_instead_of_naming_the_trigger() {
        let all = [
            (CATASTROPHIC_ID, CATASTROPHIC_EXPLANATION),
            (OUTSIDE_TRUSTED_ID, OUTSIDE_TRUSTED_EXPLANATION),
            (OUTSIDE_TRUSTED_WRITE_ID, OUTSIDE_TRUSTED_WRITE_EXPLANATION),
            (OUTSIDE_TRUSTED_WRITE_ID, OUTSIDE_TRUSTED_MKDIR_EXPLANATION),
        ];
        for (id, text) in all {
            assert!(!text.ends_with('.'), "{id}: CC 在理由后面紧跟一个句号，句尾再带就是两个：{text:?}");
            assert!(text.contains("ask the user"), "{id}: 没给出去路：{text:?}");
            assert!(text.is_ascii() && !text.contains('\n'), "{id}: 一行英文：{text:?}");
        }
        // 临时物的去处：删 / 写 / 建目录三条都指向系统临时目录
        assert!(OUTSIDE_TRUSTED_EXPLANATION.contains("system temp directory"), "{OUTSIDE_TRUSTED_EXPLANATION}");
        assert!(OUTSIDE_TRUSTED_WRITE_EXPLANATION.contains("system temp directory"), "{OUTSIDE_TRUSTED_WRITE_EXPLANATION}");
        assert!(OUTSIDE_TRUSTED_MKDIR_EXPLANATION.contains("If you need a temporary directory"),
            "用户指定的指引：{OUTSIDE_TRUSTED_MKDIR_EXPLANATION}");
        // `dir` 只对规则 3 起作用：被创建的目录换成建目录专用的说法
        assert_eq!(explanation_of(OUTSIDE_TRUSTED_WRITE_ID, false), OUTSIDE_TRUSTED_WRITE_EXPLANATION);
        assert_eq!(explanation_of(OUTSIDE_TRUSTED_WRITE_ID, true), OUTSIDE_TRUSTED_MKDIR_EXPLANATION);
        assert_eq!(explanation_of(CATASTROPHIC_ID, true), CATASTROPHIC_EXPLANATION);
        assert_eq!(explanation_of(OUTSIDE_TRUSTED_ID, true), OUTSIDE_TRUSTED_EXPLANATION);
        assert_eq!(explanation_of("some_other_rule", false), OUTSIDE_TRUSTED_WRITE_EXPLANATION);
    }

    /// 合并优先级：Block > Observe > Allow（三态，同级保留先出现的）。
    #[test]
    fn judgement_combine_precedence() {
        let blk = |msg: &str| Judgement::Block {
            source: RuleSource::Builtin, explanation: msg.into(), hits: Vec::new() };
        let obs = |t: &str| Judgement::Observe {
            hits: vec![Hit { rule: "r", action: "write", target: t.to_string() }] };
        assert_eq!(Judgement::Allow.combine(Judgement::Allow), Judgement::Allow);
        assert_eq!(Judgement::Allow.combine(obs("a")), obs("a"));
        assert_eq!(obs("a").combine(Judgement::Allow), obs("a"));
        assert_eq!(obs("a").combine(obs("b")), obs("a"), "多个只记录的规则同时命中：保留先命中的");
        assert_eq!(obs("a").combine(blk("x")), blk("x"));
        assert_eq!(blk("x").combine(obs("a")), blk("x"));
        assert_eq!(blk("a").combine(blk("b")), blk("a"));
    }

    #[test]
    fn reload_keeps_old_policy_on_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        assert_eq!(store.last_error(), None, "没有用户文件 = 内嵌默认，无错误");
        assert_eq!(store.status(), (3, 0, false, None));
        // 合法的自定义：关掉规则 1 + 一条放行例外；重载后生效
        std::fs::write(&path, r#"{ "rules": { "catastrophic_delete": { "enabled": false } },
            "allow": [ { "op": "delete", "paths": ["/var/cache/myapp"] } ] }"#).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (2, 1, true, None),
            "状态：启用中的内置规则数 / 放行例外数 / 用户文件是否存在 / 错误");
        assert_eq!(store.current().catastrophic, None);
        // 改坏后重载：报错并点名字段；当前策略仍是上一份
        std::fs::write(&path,
            r#"{ "rules": { "outside_trusted_delete": { "on_hit": "warn" } } }"#).unwrap();
        let err = store.reload().unwrap_err();
        // 校验错误同样带文件名前缀：设置页的错误块要能看出是哪个文件
        assert!(err.starts_with("custom_safeguards_rules.json: outside_trusted_delete.on_hit")
            && err.contains("期望 flag 或 log"), "{err}");
        assert_eq!(store.last_error().as_deref(), Some(err.as_str()));
        assert_eq!(store.status(), (2, 1, true, Some(err.clone())), "计数仍是上一份合法策略的，错误同时可见");
        assert_eq!(store.current().catastrophic, None, "旧策略原样保留");
        // JSON 语法错误：文件名 + 行列 + serde 的英文原因（spec 的格式）
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: 第 1 行第 3 列: key must be a string");
        // 空文件（EOF）：没有可报的位置，只给原因
        std::fs::write(&path, "").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: EOF while parsing a value");
        // 文件被截断：EOF 也带行列（只有空文件的列号是 0，才只给原因）
        std::fs::write(&path, r#"{"rules": [ {"id": "a", "#).unwrap();
        assert_eq!(store.reload().unwrap_err(),
            "custom_safeguards_rules.json: 第 1 行第 24 列: EOF while parsing a value");
        // 顶层不是 JSON 对象：serde 会把 [] 当成"所有字段取默认"，必须报错而不是静默当成没自定义
        std::fs::write(&path, "[]").unwrap();
        assert_eq!(store.reload().unwrap_err(), "custom_safeguards_rules.json: 顶层必须是 JSON 对象");
        // untagged 枚举不匹配：位置与原因各出现一次（列号不钉死）
        std::fs::write(&path, r#"{ "temp_dirs": 5 }"#).unwrap();
        let err = store.reload().unwrap_err();
        assert!(err.starts_with("custom_safeguards_rules.json: 第 1 行第 ")
            && err.ends_with("data did not match any variant of untagged enum WordList"), "{err}");
        assert_eq!(store.current().allow.len(), 1, "连续多次失败，当前策略仍是上一份合法的");
        // 修好重载：新策略生效，错误清空。文件带 UTF-8 BOM（Windows 编辑器常见）也要能读；
        // Clone 共享同一份状态
        std::fs::write(&path, "\u{feff}{ \"allow\": [ { \"op\": \"write\", \"paths\": [\"/data/out\"] }, \
            { \"op\": \"delete\", \"paths\": [\"/var/cache\"] } ] }").unwrap();
        let clone = store.clone();
        clone.reload().unwrap();
        assert_eq!(store.last_error(), None, "Clone 共享同一份状态");
        assert_eq!(store.status(), (3, 2, true, None));
        // 用户把文件删了：回到内嵌默认，没有错误
        std::fs::remove_file(&path).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (3, 0, false, None));
    }

    /// 状态里的"用户文件是否存在"：只改名单、只关内置规则的用户文件同样算"有自定义文件"，
    /// 不能因为放行例外数为 0 就被说成"未自定义"。文件在但内容不合法时同样算存在（错误另行可见）。
    #[test]
    fn status_reports_whether_a_custom_file_exists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        assert_eq!(store.status(), (3, 0, false, None), "没有用户文件");
        std::fs::write(&path, r#"{ "temp_dirs": { "add": ["/data/scratch"] } }"#).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (3, 0, true, None), "只改名单：有自定义文件，但规则数与例外数不变");
        std::fs::write(&path, "{ not json").unwrap();
        let err = store.reload().unwrap_err();
        assert!(err.contains("custom_safeguards_rules.json"), "{err}");
        assert_eq!(store.status(), (3, 0, true, Some(err)), "文件在但不合法：仍算有自定义文件");
        std::fs::remove_file(&path).unwrap();
        store.reload().unwrap();
        assert_eq!(store.status(), (3, 0, false, None));
    }

    #[test]
    fn startup_with_broken_file_keeps_embedded_default() {
        // 启动不能被一份坏的用户文件挡住：沿用内嵌默认，错误留给设置页显示
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CUSTOM_RULES_FILE), "{ not json").unwrap();
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        let c = store.current();
        assert!(c.catastrophic.is_some() && c.outside_trusted.is_some() && c.outside_trusted_write.is_some());
        assert!(c.allow.is_empty());
        assert!(store.last_error().unwrap().contains("custom_safeguards_rules.json"));
        // Default（测试 / 不可重载）：内嵌默认，重载等于回到内嵌默认
        let plain = RuleStore::default();
        assert_eq!(plain.status(), (3, 0, false, None));
        plain.reload().unwrap();
        assert_eq!(plain.last_error(), None);
    }

    /// 在途判定拿着的是 reload 前的 Arc 快照：重载原子替换 `current()`，不影响已经取出去的那份。
    #[test]
    fn in_flight_judgement_keeps_its_snapshot_across_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CUSTOM_RULES_FILE);
        std::fs::write(&path,
            r#"{ "allow": [ { "op": "delete", "paths": ["/var/cache/myapp"] } ] }"#).unwrap();
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        let before = store.current();
        assert_eq!(before.allow.len(), 1);
        assert_eq!(before.catastrophic.as_ref().map(|r| r.on_hit), Some(OnHit::Flag));
        std::fs::write(&path,
            r#"{ "rules": { "catastrophic_delete": { "on_hit": "log" } },
                "allow": [ { "op": "delete", "paths": ["/var/cache/myapp", "/tmp/x"] } ] }"#).unwrap();
        store.reload().unwrap();
        assert_eq!(store.current().allow[0].paths.len(), 2);
        assert_eq!(store.current().catastrophic.as_ref().map(|r| r.on_hit), Some(OnHit::Log));
        // 手里的旧快照不受重载影响：仍是重载前的那份策略
        assert_eq!(before.allow[0].paths.len(), 1);
        assert_eq!(before.catastrophic.as_ref().map(|r| r.on_hit), Some(OnHit::Flag));
    }
}
