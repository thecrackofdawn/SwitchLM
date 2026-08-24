# 套餐用量错误显示优化 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用量查询错误以结构化 `kind`+`detail` 传到前端,前端映射短中文文案+tooltip,`unsupported` 卡片隐藏。

**Architecture:** 后端给 `UsageError` 加 `kind()` 方法,`query_usage` 把错误映射为新的 `UsageErrorInfo` 结构(`kind` + `detail`),`UsageEntry.error` 从 `Option<String>` 变 `Option<UsageErrorInfo>`;前端 `Usage.vue` 按 kind 映射中文文案与 NTag 颜色,错误行单独一行并带 tooltip(detail),`unsupported` 整卡过滤。

**Tech Stack:** Rust (tauri commands, serde, thiserror) / Vue 3 `<script setup>` + Naive UI / pnpm + vue-tsc

**Spec:** `docs/superpowers/specs/2026-08-24-usage-error-display-design.md`

## Global Constraints

- 提交信息**禁止** `Co-Authored-By` 尾注(项目 CLAUDE.md 规定,AI 署名已在历史上清除,不得重新引入)。
- 日志/错误细节必须可识别 vendor + 上游模型名,不得出现不透明内部 `id`(本项目该路径不产日志,仅约束新代码)。
- `src/lib/types.ts` 是 Rust serde 结构的手工 TS 镜像,字段保持 snake_case;改后端形状必须同步它。
- 前端包管理器是 **pnpm**,禁止 `npm`/`npx`(用 `pnpm exec vue-tsc`)。
- 后端测试 co-located(`#[cfg(test)] mod tests`),运行:`cargo test --manifest-path src-tauri/Cargo.toml`。
- UI 文案为中文。
- 不改托盘(`gather_usage` 只消费 `Ok`,签名变更自动兼容);不改适配器内部错误文案;`zhipu.rs` 的 `ZhipuQuotaResult` 死代码不动。

---

### Task 1: `UsageError::kind()` 方法

**Files:**
- Modify: `src-tauri/src/usage/mod.rs`(enum 在 ~L180,tests 模块在 ~L267)
- Test: 同文件 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: 现有 `pub enum UsageError`(6 变体:`NotConfigured`、`UnsupportedByProvider`、`Network(String)`、`AuthFailed(String)`、`Parse(String)`、`CodingPlan(String)`)
- Produces: `impl UsageError { pub fn kind(&self) -> &'static str }` — Task 2 的 `query_usage` 调用 `e.kind()` 取 kind 字符串。映射:`AuthFailed(_)→"auth"`, `Network(_)→"network"`, `Parse(_)→"parse"`, `NotConfigured→"not_configured"`, `UnsupportedByProvider→"unsupported"`, `CodingPlan(_)→"other"`

- [ ] **Step 1: Write the failing test**

在 `src-tauri/src/usage/mod.rs` 的 `#[cfg(test)] mod tests` 内(现有 `cache_hit_within_ttl` 测试旁)追加:

```rust
    #[test]
    fn usage_error_kind_mapping() {
        assert_eq!(UsageError::NotConfigured.kind(), "not_configured");
        assert_eq!(UsageError::UnsupportedByProvider.kind(), "unsupported");
        assert_eq!(UsageError::Network("x".into()).kind(), "network");
        assert_eq!(UsageError::AuthFailed("x".into()).kind(), "auth");
        assert_eq!(UsageError::Parse("x".into()).kind(), "parse");
        assert_eq!(UsageError::CodingPlan("x".into()).kind(), "other");
    }
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test --manifest-path src-tauri/Cargo.toml usage_error_kind_mapping`
Expected: 编译错误 `no method named kind found for enum UsageError`

- [ ] **Step 3: Write minimal implementation**

在 `src-tauri/src/usage/mod.rs` 的 `UsageError` enum 定义(紧跟 `#[derive(Debug, Error)] pub enum UsageError {...}` 之后)加:

```rust
impl UsageError {
    /// 错误类别(前端按此映射中文文案与样式)。保持与 `UsageErrorInfo.kind`
    /// (commands.rs)及前端 `src/lib/types.ts` 的 kind 字面量一致。
    pub fn kind(&self) -> &'static str {
        match self {
            UsageError::NotConfigured => "not_configured",
            UsageError::UnsupportedByProvider => "unsupported",
            UsageError::Network(_) => "network",
            UsageError::AuthFailed(_) => "auth",
            UsageError::Parse(_) => "parse",
            UsageError::CodingPlan(_) => "other",
        }
    }
}
```

- [ ] **Step 4: Run test to verify it passes**

Run: `cargo test --manifest-path src-tauri/Cargo.toml usage_error_kind_mapping`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/usage/mod.rs
git commit -m "feat(usage): UsageError::kind() 错误分类方法(kind 字符串映射)"
```

---

### Task 2: `UsageErrorInfo` + `query_usage` 返回结构化错误

**Files:**
- Modify: `src-tauri/src/commands.rs`(L16 import;L483-488 `get_usage`;L501-507 `UsageEntry`;L510-527 `get_all_usage`;L1297-1322 `query_usage`;tests ~L2253)
- Test: 同文件 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: Task 1 的 `UsageError::kind()`;现有 `usage_provider_for`、`AppState`、`UsageSnapshot`
- Produces:
  - `#[derive(Clone, Debug, Serialize)] pub struct UsageErrorInfo { pub kind: String, pub detail: String }`
  - `pub(crate) async fn query_usage(state: &AppState, provider_id: &str) -> Result<UsageSnapshot, UsageErrorInfo>`(签名变更,调用方 `get_usage`/`get_all_usage`/tray.rs `gather_usage` 同任务内一并适配)
  - `UsageEntry { provider_id: String, snapshot: Option<UsageSnapshot>, error: Option<UsageErrorInfo> }`
  - `get_usage` 命令返回 `Result<UsageSnapshot, UsageErrorInfo>`

- [ ] **Step 1: Write the failing tests**

在 `src-tauri/src/commands.rs` tests 模块内追加(复用现有 helper `cfg_with_zhipu_provider`,见 ~L2362;`AppStateInner::load` 模式见 ~L2058;注意 zhipu provider 配了 `openai_base_url: Some("https://x/v1")` 但 keyring 无 key → `NotConfigured` 路径):

```rust
    // ---- query_usage 结构化错误(spec 2026-08-24)----

    #[tokio::test]
    async fn query_usage_missing_provider_is_other_kind() {
        let dir = tempfile::tempdir().unwrap();
        let state: AppState =
            Arc::new(AppStateInner::load(dir.path(), Arc::new(MemoryStore::default())).unwrap());
        let err = query_usage(&state, "nope").await.unwrap_err();
        assert_eq!(err.kind, "other");
        assert!(err.detail.contains("not found"));
    }

    #[tokio::test]
    async fn query_usage_unknown_vendor_is_unsupported_kind() {
        let dir = tempfile::tempdir().unwrap();
        let state: AppState =
            Arc::new(AppStateInner::load(dir.path(), Arc::new(MemoryStore::default())).unwrap());
        {
            let mut cfg = state.config.read().await.clone();
            cfg.providers.push(Provider {
                id: "p9".into(),
                vendor: "custom-vendor".into(),
                display_name: "自定义".into(),
                openai_base_url: Some("https://x/v1".into()),
                anthropic_base_url: None,
                usage_creds: None,
            });
            *state.config.write().await = cfg;
        }
        let err = query_usage(&state, "p9").await.unwrap_err();
        assert_eq!(err.kind, "unsupported");
        assert!(err.detail.contains("custom-vendor"));
    }

    #[tokio::test]
    async fn query_usage_missing_key_is_not_configured_kind() {
        let dir = tempfile::tempdir().unwrap();
        let state: AppState =
            Arc::new(AppStateInner::load(dir.path(), Arc::new(MemoryStore::default())).unwrap());
        cfg_with_zhipu_provider(&state).await; // id=p1, vendor=zhipu, keyring 无 key
        let err = query_usage(&state, "p1").await.unwrap_err();
        assert_eq!(err.kind, "not_configured");
    }
```

注:若 `Provider`/`MemoryStore` 等 use 不在 tests 模块作用域,参考同模块现有测试的 use 写法补 `use crate::config::{MemoryStore, Provider};`(部分测试已 inline use,保持一致)。

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --manifest-path src-tauri/Cargo.toml query_usage_missing query_usage_unknown_vendor`
Expected: 编译错误(query_usage 返回 `String`,`err.kind` 字段不存在)

- [ ] **Step 3: Write minimal implementation**

`src-tauri/src/commands.rs` 三处修改:

**(a)** L16 import 增加 `UsageError`:

```rust
use crate::usage::{usage_provider_for, UsageError, UsageSnapshot};
```

**(b)** `get_usage` 命令(L483-488)与 `UsageEntry`(L501-507)改造:

```rust
/// 用量查询失败的结构化错误:kind 驱动前端文案/样式映射,detail 是原始细节
/// (tooltip 展示)。kind 字面量与前端 `src/lib/types.ts` 保持一致。
#[derive(Clone, Debug, Serialize)]
pub struct UsageErrorInfo {
    pub kind: String,
    pub detail: String,
}
```

`get_usage` 返回类型改:

```rust
pub async fn get_usage(
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<UsageSnapshot, UsageErrorInfo> {
    query_usage(&state, &provider_id).await
}
```

`UsageEntry.error` 改类型:

```rust
pub struct UsageEntry {
    pub provider_id: String,
    pub snapshot: Option<UsageSnapshot>,
    pub error: Option<UsageErrorInfo>,
}
```

**(c)** `query_usage`(L1297)整体替换:

```rust
pub(crate) async fn query_usage(state: &AppState, provider_id: &str) -> Result<UsageSnapshot, UsageErrorInfo> {
    let now = state.clock.now_secs();
    if let Some(cached) = state.usage_cache.get(provider_id, now) {
        return Ok(cached);
    }
    let (base_url, vendor) = {
        let cfg = state.config.read().await;
        let p = cfg.providers
            .iter()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| UsageErrorInfo {
                kind: "other".into(),
                detail: format!("provider {provider_id} not found"),
            })?;
        (p.openai_base_url.clone().unwrap_or_default(), p.vendor.clone())
    };
    // AK from config + SK from keyring (the SK is never persisted in config).
    let usage_creds = state.usage_creds(provider_id).await;
    let provider = usage_provider_for(&vendor).ok_or_else(|| UsageErrorInfo {
        kind: "unsupported".into(),
        detail: format!("服务商 '{vendor}' 不支持用量查询"),
    })?;
    let api_key = state
        .secrets
        .get_key(provider_id)
        .map_err(|e| UsageErrorInfo { kind: "other".into(), detail: e.to_string() })?;
    let snap = provider
        .query(api_key.as_deref(), usage_creds.as_ref(), &base_url)
        .await
        .map_err(|e: UsageError| UsageErrorInfo { kind: e.kind().into(), detail: e.to_string() })?;
    state.usage_cache.set(provider_id, snap.clone(), now);
    state.notify_usage_snapshot(provider_id, &snap);
    Ok(snap)
}
```

**(d)** `get_all_usage`(L521-523)的 match 臂类型已由 `UsageEntry.error` 新类型覆盖,无需改文案,但确认编译通过;若 `error: Some(e)` 报类型不匹配则保持原样(它已是移动 `e`)。

**(e)** `tray.rs:232` `if let Ok(snap) = commands::query_usage(...)` — 错误类型变更不影响 `Ok` 匹配,无需改;若编译器要求,维持原代码不动(模式匹配对 Err 类型不敏感)。

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test --manifest-path src-tauri/Cargo.toml query_usage_`
Expected: 3 个新测试 PASS(含既有 `query_usage_notifies_statistics_reset`)

- [ ] **Step 5: Run the full backend test suite**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全部 PASS(确认 get_all_usage/tray 调用方无编译破坏)

- [ ] **Step 6: Commit**

```bash
git add src-tauri/src/commands.rs src-tauri/src/usage/mod.rs
git commit -m "feat(usage): query_usage 返回结构化 UsageErrorInfo(kind+detail),UsageEntry.error 换类型"
```

---

### Task 3: 前端类型镜像 + `Usage.vue` 错误渲染与过滤

**Files:**
- Modify: `src/lib/types.ts`(L104-108 `UsageEntry`)
- Modify: `src/lib/commands.ts`(L128 `getUsage` 签名)
- Modify: `src/views/Usage.vue`(script 映射表 + cards 过滤;template L269 错误标签)

**Interfaces:**
- Consumes: Task 2 的后端形状(`UsageEntry.error: Option<UsageErrorInfo>`,JSON 字段 `kind`/`detail`,camelCase↔snake_case 无关——两字段都是单词)
- Produces: 无下游依赖(叶子 UI 改动)

- [ ] **Step 1: Update `src/lib/types.ts`**

L98-108 一带,`UsageEntry` 改造 + 新增 `UsageErrorInfo`(注释风格与文件一致):

```ts
/** 用量查询失败的结构化错误(和 Rust commands::UsageErrorInfo 镜像)。
 *  kind: "auth" | "network" | "parse" | "not_configured" | "unsupported" | "other" */
export interface UsageErrorInfo {
  kind: string;
  detail: string;
}

export interface UsageEntry {
  provider_id: string;
  snapshot?: UsageSnapshot | null;
  error?: UsageErrorInfo | null;
}
```

- [ ] **Step 2: Update `src/lib/commands.ts` L128**

`getUsage` 的错误类型无法在 `invoke<T>` 泛型里表达(成功才是 T),签名保持不变——确认无需改动,跳过。(注:Tauri `invoke` 失败时 reject 的是后端序列化的 `UsageErrorInfo` 对象,该命令前端无调用方,不处理。)

- [ ] **Step 3: Update `Usage.vue` script — 映射表 + unsupported 过滤**

在 `const cards = computed<UsageCard[]>(...)`(L40-53)之前加映射表,并修改 cards computed 首行过滤:

```ts
/** kind → 错误行文案 + NTag 颜色(spec 2026-08-24)。未知 kind 回落 other。 */
const ERROR_KIND_META: Record<string, { text: string; type: "error" | "warning" }> = {
  auth: { text: "认证失败，请检查密钥", type: "error" },
  not_configured: { text: "未配置密钥", type: "error" },
  network: { text: "网络异常，稍后自动重试", type: "warning" },
  parse: { text: "响应解析失败", type: "warning" },
  unsupported: { text: "不支持用量查询", type: "error" },
  other: { text: "查询失败", type: "error" },
};
function errorMeta(kind?: string | null) {
  return (kind && ERROR_KIND_META[kind]) || ERROR_KIND_META.other;
}
```

`cards` computed 内(L41 `runtime.usage.map(...)` 前)加过滤,并排除 entry error 的卡片不再参与:

```ts
const cards = computed<UsageCard[]>(() =>
  runtime.usage
    // 不支持用量查询的厂商(如自定义 vendor)整卡隐藏——正常态,不是故障(spec)
    .filter((entry) => entry.error?.kind !== "unsupported")
    .map((entry) => {
```

(函数体其余不变,闭合括号对齐即可——`.map` 外层多套一层 `.filter` 链。)

- [ ] **Step 4: Update `Usage.vue` template — 错误行改单独一行 + tooltip**

删除 L269 标题行内的错误标签:

```vue
<NTag v-if="c.error" type="error" size="small">{{ c.error }}</NTag>
```

在标题行 `</NSpace>`(L270 之前的那个闭合)之后、`<!-- Consumption billing ... -->` 注释之前插入错误行:

```vue
<NTooltip v-if="c.error" placement="top">
  <template #trigger>
    <NTag :type="errorMeta(c.error.kind).type" size="small">{{ errorMeta(c.error.kind).text }}</NTag>
  </template>
  <div style="max-width: 360px; word-break: break-all">{{ c.error.detail }}</div>
</NTooltip>
```

注:外层是 `NSpace vertical :size="8"`,错误行天然独占一行;`max-width + word-break` 防 detail(可能含上游响应体)撑爆悬浮层。

- [ ] **Step 5: Type-check**

Run: `pnpm exec vue-tsc --noEmit`
Expected: 无错误(`c.error` 从 `string` 变 `UsageErrorInfo | null | undefined`,模板内 `.kind`/`.detail` 访问合法)

- [ ] **Step 6: Visual smoke test (dev)**

Run: `pnpm tauri dev`
手动验证(有真实 provider 配置时):断网或改错 key → 刷新 → 卡片显示中文短标签一行、悬浮见英文 detail;自定义 vendor 的卡片不出现。
无配置环境则跳过,依赖类型检查 + 后端测试。

- [ ] **Step 7: Commit**

```bash
git add src/lib/types.ts src/views/Usage.vue
git commit -m "feat(usage): 错误行按 kind 映射中文文案+tooltip,unsupported 卡片隐藏"
```

---

## Self-Review 结论

- **Spec 覆盖**:后端 kind() 映射(Task 1)、UsageErrorInfo/query_usage/get_usage/get_all_usage(Task 2)、types.ts 镜像/映射表/错误行布局/unsupported 过滤(Task 3)、测试要求(Task 1/2/3 各含)——全部落到任务。spec 非目标(托盘不改、跳转按钮、错误缓存)均未引入。
- **占位符扫描**:无 TBD/TODO;所有代码步骤含完整代码。
- **类型一致性**:`UsageErrorInfo{kind:String, detail:String}` 在 Task 2(Rust)/Task 3(TS 镜像)一致;`kind()` 返回的 6 个字面量与 Task 3 `ERROR_KIND_META` 键一致(`unsupported` 在前端表中有条目——虽然被过滤不渲染,但 errorMeta 防御性回落需要它存在,避免真出现时回落到 "查询失败" 引起误解)。
