# 5h 配额窗口保活（quota window keeper）实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 后台任务每 60s 检查各账号用量快照，智谱 5h 窗口未激活时自动发一条最小请求激活新窗口（复刻 `zai_refresh/quota_refresher.py`）。

**Architecture:** 三层递进——`Provider.quota_window_keeper` 开关（None→vendor 默认）→ `UsageSnapshot.window_inactive` 检测信号（仅智谱适配器设置）→ `usage/keeper.rs` 独立后台任务（`agent_sync` 同构先例：启动即跑 + 每 60s 一轮，触发限速 300s）。触发请求直接 reqwest POST provider 的 coding base_url，不经 dispatch（不进统计/请求记录）。

**Tech Stack:** Rust (tokio + reqwest + wiremock + FakeClock + MemoryStore)、Vue 3 + Naive UI + TS 手维护镜像。

**Spec:** `docs/superpowers/specs/2026-11-30-quota-window-keeper-design.md`（本计划从 spec 立论，执行者需同时读两份）

## Global Constraints

- 前端包管理器是 **pnpm**（禁 npm/npx）；类型检查 `pnpm exec vue-tsc --noEmit`。
- 后端测试 `cargo test --manifest-path src-tauri/Cargo.toml`；**禁 cargo fmt**（后端手工紧凑风格）；`cargo clippy --manifest-path src-tauri/Cargo.toml` 基线 37 warning，不得新增。
- **提交信息不得含 Co-Authored-By / AI 署名 trailer**（repo 铁律，历史已清洗）。
- 日志必须带 vendor + 上游模型名（如 `zhipu glm-4.6`），**绝不带 opaque id**（`m_xxx`/`prov_xxx` 在日志里不可辨识）。
- `src/lib/types.ts` 是 Rust serde 结构的手维护镜像，**snake_case 保持**。
- 测试 co-located（`#[cfg(test)] mod tests`），HTTP 行为用 wiremock，确定性用 FakeClock + MemoryStore。
- 本功能常量（值照抄 spec）：轮询 60s；触发限速 300s；触发请求超时 15s；`max_tokens: 1`；`verify_delay` 生产 3s / 测试 0s。
- wiremock 0.6 **first-mounted-wins**：同 matcher 的顺序响应用 `up_to_n_times(n)` + 后挂兜底 mock（repo 既有模式，见 `dispatch.rs:2537` 注释）。

---

### Task 1: `Provider.quota_window_keeper` 配置字段

**Files:**
- Modify: `src-tauri/src/config/types.rs`（`Provider` struct，~137 行处）
- Modify: 全仓 `Provider {` 字面量补字段（编译器引导，见 Step 3）

**Interfaces:**
- Produces: `Provider.quota_window_keeper: Option<bool>`（serde：default + None 不落盘）；`Provider::keeper_enabled(&self) -> bool`。Task 3 的 keeper 循环调用 `keeper_enabled()`。

- [ ] **Step 1: 写失败测试**（追加到 `config/types.rs` 的 `mod tests`）

```rust
#[test]
fn keeper_enabled_resolves_vendor_default_and_explicit() {
    // spec §7.2：None → vendor 默认（zhipu=开，其余=关）；显式值优先。
    let mk = |vendor: &str, v: Option<bool>| Provider {
        id: "p".into(),
        vendor: vendor.into(),
        display_name: "x".into(),
        openai_base_url: None,
        anthropic_base_url: None,
        usage_creds: None,
        quota_window_keeper: v,
    };
    assert!(mk("zhipu", None).keeper_enabled());
    assert!(!mk("volcengine-coding", None).keeper_enabled());
    assert!(!mk("deepseek", None).keeper_enabled());
    assert!(!mk("zhipu", Some(false)).keeper_enabled());
    assert!(mk("deepseek", Some(true)).keeper_enabled());
}

#[test]
fn quota_window_keeper_serde_roundtrip_and_legacy_default() {
    // 旧配置无字段 → None（智谱账号自动默认开启，无迁移脚本，spec §7.2）。
    let legacy: Provider =
        serde_json::from_str(r#"{"id":"p","vendor":"zhipu","display_name":"智谱"}"#).unwrap();
    assert_eq!(legacy.quota_window_keeper, None);
    assert!(legacy.keeper_enabled());
    // Some 序列化往返；None 不落盘（skip_serializing_if）。
    let mut p = legacy.clone();
    p.quota_window_keeper = Some(false);
    let j = serde_json::to_string(&p).unwrap();
    assert!(j.contains("\"quota_window_keeper\":false"));
    let back: Provider = serde_json::from_str(&j).unwrap();
    assert_eq!(back.quota_window_keeper, Some(false));
    assert!(!serde_json::to_string(&legacy).unwrap().contains("quota_window_keeper"));
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml keeper`
Expected: 编译失败（`Provider` 无 `quota_window_keeper` 字段）。

- [ ] **Step 3: 实现**

`config/types.rs` 的 `Provider` struct 末尾（`usage_creds` 之后）加字段：

```rust
    #[serde(default)]
    pub usage_creds: Option<UsageCreds>,
    /// 5h 配额窗口保活开关（spec docs/superpowers/specs/2026-11-30-quota-window-keeper-design.md）。
    /// `None` = 用户未触碰（旧配置/新建默认）→ 按 vendor 解析默认（`keeper_enabled`）；
    /// `Some(true/false)` = 用户显式选择固化。序列化时 None 不落盘（vendor 默认将来可变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_window_keeper: Option<bool>,
}

impl Provider {
    /// 保活是否生效：显式值优先，否则 vendor 默认（当前仅 zhipu 开；接入新 vendor 时只改
    /// 这一处，spec §5 vendor 扩展点）。
    pub fn keeper_enabled(&self) -> bool {
        self.quota_window_keeper.unwrap_or(self.vendor == "zhipu")
    }
}
```

然后跑 `cargo check --manifest-path src-tauri/Cargo.toml`：新增字段会击穿全仓所有
`Provider {` 字面量（约 57 处、15 个文件：agent_sync.rs / commands.rs / config/store.rs /
config/types.rs / proxy/{anthropic_edge,dispatch,openai_edge,state}.rs / statistics/mod.rs /
tray.rs / usage/*.rs，绝大多数在 `#[cfg(test)]` 里）。逐处在字段列表末尾加一行
`quota_window_keeper: None,`（机械修改，编译器逐个指出；不改任何既有字段）。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml keeper`
Expected: 2 passed（两个新测试名都含 "keeper"）。
Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全套通过（字面量 sweep 无遗漏）。

- [ ] **Step 5: clippy + 提交**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "warning"` → 不得超过 37。

```bash
git add src-tauri/src/
git commit -m "feat(keeper): Provider.quota_window_keeper 开关字段与 vendor 默认解析"
```

---

### Task 2: `UsageSnapshot.window_inactive` 检测信号

**Files:**
- Modify: `src-tauri/src/usage/mod.rs`（`UsageSnapshot` struct，~52 行处；`snapshot_from_tiers`）
- Modify: `src-tauri/src/usage/zhipu.rs`（信号纯函数 + `query` 设置）
- Modify: 全仓 `UsageSnapshot {` 字面量补字段（编译器引导，见 Step 3）

**Interfaces:**
- Consumes: 无（独立字段）。
- Produces: `UsageSnapshot.window_inactive: Option<bool>`。Task 3 的 keeper 循环据此判定 `Some(true)` 触发、`Some(false)` 验证激活。前端 Task 4 镜像同名 snake_case 字段。

- [ ] **Step 1: 写失败测试**（追加到 `usage/zhipu.rs` 的 `mod tests`；并给既有测试补断言）

```rust
#[tokio::test]
async fn zhipu_inactive_window_signals_some_true() {
    // percentage=0 且无 nextResetTime → 5h 窗口未激活（quota_refresher.py 的判定同源，
    // spec §5）。keeper 据此触发激活。
    let mock = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api/monitor/usage/quota/limit"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"data":{"limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":0}]}}),
        ))
        .mount(&mock)
        .await;
    let snap = ZhipuUsageProvider.query(Some("sk"), None, &mock.uri()).await.unwrap();
    assert_eq!(snap.window_inactive, Some(true));
    assert_eq!(snap.tiers[0].used_pct, Some(0.0)); // tier 解析保持现状（spec §5）
    assert_eq!(snap.tiers[0].reset_at, None);
}

#[tokio::test]
async fn zhipu_just_activated_zero_pct_with_reset_is_active() {
    // 刚激活：统计延迟使 percentage 仍为 0，但 nextResetTime 已出现 → 激活中
    // （quota_refresher.py verify_window_activated 的判定，spec §5）。
    let mock = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api/monitor/usage/quota/limit"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"data":{"limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":0,"nextResetTime":"2026-11-30T12:00:00Z"}]}}),
        ))
        .mount(&mock)
        .await;
    let snap = ZhipuUsageProvider.query(Some("sk"), None, &mock.uri()).await.unwrap();
    assert_eq!(snap.window_inactive, Some(false));
}
```

既有测试补断言（同文件）：
- `zhipu_parses_tokens_limit`（percentage=42 + reset）末尾加
  `assert_eq!(snap.window_inactive, Some(false));`
- `zhipu_missing_tokens_limit_returns_raw`（无 TOKENS_LIMIT → raw fallback）末尾加
  `assert_eq!(snap.window_inactive, None);`

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml zhipu_`
Expected: 编译失败（`UsageSnapshot` 无 `window_inactive` 字段）。

- [ ] **Step 3: 实现**

`usage/mod.rs` 的 `UsageSnapshot` struct（`plan_info` 之后）加字段：

```rust
    /// 5h 滚动窗口是否未激活（上一个有效窗口已结束、新窗口未开始）。`Some(true)` 时窗口
    /// 保活任务（usage/keeper.rs）会触发激活；`Some(false)` = 激活中；`None` = 不适用/
    /// 未知（无此概念的 vendor / 查询失败 / 无法判定）。目前仅智谱适配器设置，其余
    /// vendor 恒 None —— 即 keeper 的 vendor 扩展点（spec §5）。
    #[serde(default)]
    pub window_inactive: Option<bool>,
```

跑 `cargo check --manifest-path src-tauri/Cargo.toml`：击穿全仓 `UsageSnapshot {` 字面量
（约 20 处、10 个文件：usage/{mod,zhipu,deepseek,qianwen,volcengine}.rs、
proxy/dispatch.rs、tray.rs、statistics/{mod,db}.rs、commands.rs——全部是构造点与测试
helper）。逐处加 `window_inactive: None,`（`usage/mod.rs` 的 `snapshot_from_tiers` 与
zhipu 的 raw-fallback 分支也是 None；真实值只在 zhipu query 里设置）。

`usage/zhipu.rs`：新增纯函数（放在 `parse_zhipu_token_tiers` 之后）：

```rust
/// 5h 档窗口是否未激活（spec 2026-11-30 §5）。锚定落入 five_hour 槽位的 TOKENS_LIMIT
/// 条目（`classify_zhipu_window` 显式 unit=3，或兜底启发式落入的条目）：
/// `percentage==0 且无 nextResetTime` → Some(true)（不在窗口期，quota_refresher.py
/// check_quota 的判定同源）；条目存在且激活中（percentage>0 或有 reset）→ Some(false)；
/// 无 five_hour 档条目 → None（保守不判定，keeper 跳过）。
fn five_hour_inactive(tiers: &[QuotaTier]) -> Option<bool> {
    tiers
        .iter()
        .find(|t| t.name == TIER_FIVE_HOUR)
        .map(|t| t.utilization <= 0.0 && t.resets_at.is_none())
}
```

`ZhipuUsageProvider::query` 的成功分支（`let mut snap = super::snapshot_from_tiers(&tiers, &level);` 之后、
`enrich_plan_info` 之前）加一行：

```rust
        snap.window_inactive = five_hour_inactive(&tiers);
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml zhipu_`
Expected: zhipu 套件全绿（含 2 个新测试 + 2 个补断言的既有测试）。
Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全套通过。

- [ ] **Step 5: clippy + 提交**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "warning"` → ≤ 37。

```bash
git add src-tauri/src/
git commit -m "feat(keeper): 用量快照 window_inactive 信号（智谱 5h 窗口未激活判定）"
```

---

### Task 3: `usage/keeper.rs` 保活任务核心 + 接线

**Files:**
- Create: `src-tauri/src/usage/keeper.rs`
- Modify: `src-tauri/src/usage/mod.rs`（`pub mod keeper;`）
- Modify: `src-tauri/src/lib.rs`（setup 里 spawn，~214 行 agent_sync 之后）

**Interfaces:**
- Consumes: Task 1 的 `Provider::keeper_enabled()`；Task 2 的 `UsageSnapshot.window_inactive`；
  `crate::commands::query_usage(&AppState, &str) -> Result<UsageSnapshot, UsageErrorInfo>`（pub(crate)，缓存友好，成功写缓存 + notify）；
  `state.usage_cache.invalidate(&str)`；`state.secrets.get_key(&str) -> Result<Option<String>, _>`；`state.clock.now_secs()`。
- Produces: `pub fn spawn_keeper_task(state: AppState)`（lib.rs 调）；`pub async fn keeper_round(state: &AppState, ks: &mut KeeperState, verify_delay: Duration)`（测试直调）；
  `pub struct KeeperState`（Default）。前端无依赖。

- [ ] **Step 1: 写失败测试**（`usage/keeper.rs` 底部的 `mod tests`）

创建 `src-tauri/src/usage/keeper.rs`，先只放测试模块（实现部分 Step 3 补；`cargo check`
会因缺 `KeeperState`/`keeper_round` 失败——这正是 Step 2 的失败信号）：

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::*;
    use crate::proxy::health::FakeClock;
    use crate::proxy::{AppState, AppStateInner, Clock};
    use std::sync::Arc;
    use std::time::Duration;

    /// 测试用 AppState：FakeClock + MemoryStore（keyring 假后端）+ 无统计。
    fn mk_state(clock: Arc<dyn Clock>, cfg: AppConfig) -> AppState {
        Arc::new(AppStateInner {
            config: tokio::sync::RwLock::new(cfg),
            catalog: Default::default(),
            secrets: SecretStoreHandle::new(Arc::new(MemoryStore::default()), BackendKind::Keyring),
            health: Default::default(),
            clock,
            usage_cache: Default::default(),
            bound_port: std::sync::Mutex::new(None),
            server_handle: std::sync::Mutex::new(None),
            bind_error: std::sync::Mutex::new(None),
            polling_handle: std::sync::Mutex::new(None),
            last_served_provider: std::sync::Mutex::new(None),
            recorder: std::sync::RwLock::new(None),
            statistics: None,
        })
    }

    fn zhipu_provider(id: &str, base: &str, keeper: Option<bool>) -> Provider {
        Provider {
            id: id.into(),
            vendor: "zhipu".into(),
            display_name: "智谱".into(),
            openai_base_url: Some(base.into()),
            anthropic_base_url: None,
            usage_creds: None,
            quota_window_keeper: keeper,
        }
    }

    /// 统计打到 /chat/completions 的请求数（激活请求计数）。
    async fn chat_hits(mock: &wiremock::MockServer) -> usize {
        mock.received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == "/chat/completions")
            .count()
    }

    /// 挂额度端点：`n` 条响应依次消耗（first-mounted-wins + up_to_n_times + 兜底，
    /// dispatch.rs:2537 同款模式）。responses 为 (percentage, nextResetTime) 数组。
    async fn mount_quota(mock: &wiremock::MockServer, responses: &[(f64, Option<&str>)]) {
        for (i, (pct, reset)) in responses.iter().enumerate() {
            let mut entry = serde_json::json!({
                "type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": pct
            });
            if let Some(r) = reset {
                entry["nextResetTime"] = serde_json::Value::String(r.to_string());
            }
            let mut m = wiremock::Mock::given(wiremock::matchers::method("GET"))
                .and(wiremock::matchers::path("/api/monitor/usage/quota/limit"))
                .respond_with(
                    wiremock::ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"data": {"limits": [entry]}})),
                );
            if i + 1 < responses.len() {
                m = m.up_to_n_times(1); // 非最后一个：只吃一条，落到下一个
            }
            m.mount(mock).await;
        }
    }

    #[tokio::test]
    async fn keeper_triggers_activation_when_inactive() {
        let mock = wiremock::MockServer::start().await;
        // 额度：第一次未激活（0% 无 reset）→ 激活后翻转（3% + reset）。
        mount_quota(&mock, &[(0.0, None), (3.0, Some("2026-11-30T12:00:00Z"))]).await;
        // 激活请求端点：断言 Bearer + 请求体（spec §6.3.2）。
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .and(wiremock::matchers::header("authorization", "Bearer sk-keeper"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "model": "glm-4.6",
                "messages": [{"role": "user", "content": "hi"}],
                "max_tokens": 1,
                "stream": false,
            })))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"x","choices":[{"message":{"role":"assistant","content":"!"}}]}),
            ))
            .expect(1)
            .mount(&mock)
            .await;

        let clock = Arc::new(FakeClock::new(1000));
        let mut cfg = AppConfig::default();
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), None)); // None → zhipu 默认开
        cfg.models.push(Model {
            id: "m1".into(),
            provider_id: "p1".into(),
            upstream_model_id: "glm-4.6".into(),
            ..Default::default()
        });
        let state = mk_state(clock, cfg);
        state.secrets.set_key("p1", "sk-keeper").unwrap();

        let mut ks = KeeperState::default();
        keeper_round(&state, &mut ks, Duration::ZERO).await;

        mock.verify().await; // POST 恰好一次，头与 body 匹配
        // 回查写回缓存：激活态快照（window_inactive 翻转，spec §6.4）。
        let snap = state.usage_cache.get("p1", 1000).unwrap();
        assert_eq!(snap.window_inactive, Some(false));
        assert_eq!(snap.tiers[0].used_pct, Some(3.0));
    }

    #[tokio::test]
    async fn keeper_respects_explicit_off() {
        let mock = wiremock::MockServer::start().await;
        mount_quota(&mock, &[(0.0, None)]).await; // 恒未激活
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200))
            .expect(0) // 显式关 → 永不触发
            .mount(&mock)
            .await;

        let clock = Arc::new(FakeClock::new(1000));
        let mut cfg = AppConfig::default();
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), Some(false)));
        cfg.models.push(Model {
            id: "m1".into(),
            provider_id: "p1".into(),
            upstream_model_id: "glm-4.6".into(),
            ..Default::default()
        });
        let state = mk_state(clock, cfg);
        state.secrets.set_key("p1", "sk").unwrap();

        let mut ks = KeeperState::default();
        keeper_round(&state, &mut ks, Duration::ZERO).await;
        mock.verify().await;
    }

    #[tokio::test]
    async fn keeper_rate_limits_after_failure() {
        let mock = wiremock::MockServer::start().await;
        mount_quota(&mock, &[(0.0, None)]).await; // 恒未激活
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .mount(&mock)
            .await;

        let clock = Arc::new(FakeClock::new(1000));
        let mut cfg = AppConfig::default();
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), None));
        cfg.models.push(Model {
            id: "m1".into(),
            provider_id: "p1".into(),
            upstream_model_id: "glm-4.6".into(),
            ..Default::default()
        });
        let state = mk_state(clock.clone(), cfg);
        state.secrets.set_key("p1", "sk").unwrap();

        let mut ks = KeeperState::default();
        keeper_round(&state, &mut ks, Duration::ZERO).await; // t=1000：触发（500 失败）
        assert_eq!(chat_hits(&mock).await, 1);
        clock.advance(60);
        keeper_round(&state, &mut ks, Duration::ZERO).await; // t=1060：限速中，不再触发
        assert_eq!(chat_hits(&mock).await, 1);
        clock.advance(240); // 合计 300s，限速到期
        keeper_round(&state, &mut ks, Duration::ZERO).await; // t=1360：允许重试
        assert_eq!(chat_hits(&mock).await, 2);
    }

    #[tokio::test]
    async fn keeper_cooldown_after_success_when_verify_stale() {
        // 成功但回查仍未反映（上游统计延迟，spec §8）：5 分钟内不重复触发。
        let mock = wiremock::MockServer::start().await;
        mount_quota(&mock, &[(0.0, None)]).await; // 恒未激活（回查永远 stale）
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"x","choices":[]}),
            ))
            .mount(&mock)
            .await;

        let clock = Arc::new(FakeClock::new(1000));
        let mut cfg = AppConfig::default();
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), None));
        cfg.models.push(Model {
            id: "m1".into(),
            provider_id: "p1".into(),
            upstream_model_id: "glm-4.6".into(),
            ..Default::default()
        });
        let state = mk_state(clock.clone(), cfg);
        state.secrets.set_key("p1", "sk").unwrap();

        let mut ks = KeeperState::default();
        keeper_round(&state, &mut ks, Duration::ZERO).await; // 触发成功，回查 stale
        assert_eq!(chat_hits(&mock).await, 1);
        clock.advance(60);
        keeper_round(&state, &mut ks, Duration::ZERO).await; // 限速挡住
        assert_eq!(chat_hits(&mock).await, 1);
    }

    #[tokio::test]
    async fn keeper_skips_provider_without_models() {
        let mock = wiremock::MockServer::start().await;
        mount_quota(&mock, &[(0.0, None)]).await;

        let clock = Arc::new(FakeClock::new(1000));
        let mut cfg = AppConfig::default();
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), None)); // 无任何模型
        let state = mk_state(clock, cfg);
        state.secrets.set_key("p1", "sk").unwrap();

        let mut ks = KeeperState::default();
        keeper_round(&state, &mut ks, Duration::ZERO).await;
        assert_eq!(chat_hits(&mock).await, 0); // 无模型可构造 → 跳过（spec §8）
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml keeper_`
Expected: 编译失败（`KeeperState` / `keeper_round` 未定义——文件里只有 tests）。

- [ ] **Step 3: 实现**

`usage/mod.rs` 模块声明区加 `pub mod keeper;`。`usage/keeper.rs` 顶部（tests 之前）写实现：

```rust
//! 5h 配额窗口保活（spec docs/superpowers/specs/2026-11-30-quota-window-keeper-design.md）。
//!
//! 后台任务每 60s 一轮：检查各账号用量快照，发现 5h 滚动窗口未激活（上一个有效窗口已
//! 结束、新窗口未开始，`UsageSnapshot::window_inactive == Some(true)`）且账号开关开启时，
//! 向 provider 的 coding 通道（`{openai_base_url}/chat/completions`）发一条最小请求激活
//! 新窗口，回查确认并刷新用量缓存。行为复刻 zai_refresh/quota_refresher.py。
//!
//! 与断路器正交（不碰 `HealthRegistry`，spec §6 边界语义）；与统计/请求记录正交（不经
//! dispatch，管理面动作与 usage 查询同级）。

use std::collections::HashMap;
use std::time::Duration;

use crate::config::Provider;
use crate::proxy::AppState;

/// 检查间隔（秒）。缓存友好——`query_usage` 走 60s TTL 缓存，托盘 15s 循环把缓存捂热时
/// 零额外查询，托盘循环停摆时 keeper 自己兜底查（spec §6.2）。
const ROUND_SECS: u64 = 60;
/// 触发限速（秒）：无论成败，每 provider 至多这么久一次触发尝试（spec §6.3）。防
/// 「上游挂掉 / 激活不反映」场景下每 60s 敲打上游。
const TRIGGER_COOLDOWN_SECS: i64 = 300;
/// 触发请求超时（与 usage 适配器一致）。
const REQUEST_TIMEOUT_SECS: u64 = 15;

/// 触发限速表（任务内存，不持久化；进程重启清零，spec §6 边界语义）。
#[derive(Default)]
pub struct KeeperState {
    /// provider_id -> 下次允许触发尝试的 epoch secs。
    next_allowed: HashMap<String, i64>,
}

/// 一轮检查 + 触发。`verify_delay`：触发成功后到回查之间的等待（生产 3s / 测试 0s，
/// spec §6.4——刚激活时 usage 统计可能有延迟，回查前留缓冲）。
pub async fn keeper_round(state: &AppState, ks: &mut KeeperState, verify_delay: Duration) {
    let providers = state.config.read().await.providers.clone();
    for p in providers {
        if !p.keeper_enabled() {
            continue; // 开关关（显式 false 或非默认 vendor，spec §6.1）
        }
        // 查询失败（网络/鉴权/解析/未订阅）→ 无快照 → 本轮不触发，下一轮自然重试（spec §8）。
        let Ok(snap) = crate::commands::query_usage(state, &p.id).await else { continue };
        if snap.window_inactive != Some(true) {
            continue; // 窗口激活中 / 信号不适用（非智谱 vendor 恒 None）
        }
        let now = state.clock.now_secs();
        if let Some(&next) = ks.next_allowed.get(&p.id) {
            if now < next {
                continue; // 限速中（spec §6.3.3）
            }
        }
        // 无论成败先记限速：失败路径与「回查未反映」都靠它挡住 5 分钟内的重试。
        ks.next_allowed.insert(p.id.clone(), now + TRIGGER_COOLDOWN_SECS);
        trigger_activation(state, &p, verify_delay).await;
    }
}

/// 发送激活请求 + 回查（quota_refresher.py `trigger_refresh` + `verify_window_activated`）。
/// 所有错误吞掉记日志，绝不传播（agent_sync 同款纪律，spec §8）。
async fn trigger_activation(state: &AppState, p: &Provider, verify_delay: Duration) {
    // 模型：该 provider 在 config 顺序中的第一个（保证账号可用，spec §4 偏离 1）。
    let Some(model) = state
        .config
        .read()
        .await
        .models
        .iter()
        .find(|m| m.provider_id == p.id)
        .cloned()
    else {
        tracing::warn!(
            target: "switchlm::keeper",
            "窗口保活: {} {} 无可用模型，跳过激活", p.vendor, p.display_name
        );
        return;
    };
    let Some(base) = p.openai_base_url.as_deref() else {
        tracing::warn!(
            target: "switchlm::keeper",
            "窗口保活: {} {} 无 openai_base_url，跳过激活", p.vendor, p.display_name
        );
        return;
    };
    let Some(key) = state.secrets.get_key(&p.id).ok().flatten() else {
        tracing::warn!(
            target: "switchlm::keeper",
            "窗口保活: {} {} 未配置推理密钥，跳过激活", p.vendor, p.display_name
        );
        return;
    };
    let tag = format!("{} {}", p.vendor, model.upstream_model_id); // 日志约定：vendor + 上游模型名
    let url = format!("{}/chat/completions", base.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": model.upstream_model_id,
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 1,
        "stream": false,
    });
    tracing::info!(target: "switchlm::keeper", "窗口保活: {tag} 5h 窗口未激活，发送激活请求");
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(target: "switchlm::keeper", "窗口保活: {tag} 构建客户端失败: {e}");
            return;
        }
    };
    let resp = match client.post(&url).bearer_auth(&key).json(&body).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(target: "switchlm::keeper", "窗口保活: {tag} 激活请求失败: {e}");
            return;
        }
    };
    let status = resp.status();
    if !status.is_success() {
        let detail = resp.text().await.unwrap_or_default();
        let preview: String = detail.chars().take(200).collect();
        tracing::warn!(target: "switchlm::keeper", "窗口保活: {tag} 激活请求失败(HTTP {status}): {preview}");
        return;
    }
    // HTTP 200 不代表走通了套餐通道：服务端可能以 200 返回错误结构（spec §1 上游事实）。
    let parsed: Option<serde_json::Value> = resp.json().await.ok();
    if let Some(v) = parsed.as_ref() {
        if v.get("error").map(|e| !e.is_null()).unwrap_or(false) {
            tracing::warn!(target: "switchlm::keeper", "窗口保活: {tag} 服务端返回错误: {}", v["error"]);
            return;
        }
    }
    // 验证（spec §6.4）：失效缓存 → 等待 → 强制新鲜回查（query_usage 写缓存 + notify →
    // 托盘/前端自动更新）。信号翻转 == 窗口已激活。
    state.usage_cache.invalidate(&p.id);
    tokio::time::sleep(verify_delay).await;
    match crate::commands::query_usage(state, &p.id).await {
        Ok(s) if s.window_inactive == Some(false) => {
            tracing::info!(target: "switchlm::keeper", "窗口保活: {tag} 窗口已激活");
        }
        Ok(_) => {
            tracing::warn!(target: "switchlm::keeper", "窗口保活: {tag} 已发送激活请求，但回查仍未反映窗口激活（统计延迟）");
        }
        Err(_) => {
            tracing::warn!(target: "switchlm::keeper", "窗口保活: {tag} 已发送激活请求，但无法回查额度确认结果");
        }
    }
}

/// 后台循环：启动即跑一轮 + 每 60s 一轮（agent_sync::spawn_sync_task 同构先例，spec §7.1）。
pub fn spawn_keeper_task(state: AppState) {
    tauri::async_runtime::spawn(async move {
        let mut ks = KeeperState::default();
        loop {
            keeper_round(&state, &mut ks, Duration::from_secs(3)).await;
            tokio::time::sleep(Duration::from_secs(ROUND_SECS)).await;
        }
    });
}
```

`lib.rs`：在 `crate::agent_sync::spawn_sync_task(state_for_sync, sync_status.clone());`（~214 行）之后加：

```rust
            // 5h 配额窗口保活（默认仅智谱）：启动即跑一轮 + 每 60s 一轮，检测到窗口
            // 未激活即触发（spec 2026-11-30）。
            let state_for_keeper = state.clone();
            crate::usage::keeper::spawn_keeper_task(state_for_keeper);
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml keeper_`
Expected: 5 passed。
Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全套通过（接线无回归）。

- [ ] **Step 5: clippy + 提交**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "warning"` → ≤ 37。

```bash
git add src-tauri/src/usage/keeper.rs src-tauri/src/usage/mod.rs src-tauri/src/lib.rs
git commit -m "feat(keeper): 5h 窗口保活后台任务（检测 + 激活 + 回查 + 限速）"
```

---

### Task 4: 前端镜像 + Provider 表单开关

**Files:**
- Modify: `src/lib/types.ts`（`Provider` + `UsageSnapshot` 镜像）
- Modify: `src/views/Provider.vue`（表单状态 + vendor 默认 + 模板开关）

**Interfaces:**
- Consumes: Task 1/2 的后端 serde 形状（`quota_window_keeper`、`window_inactive`，snake_case 手维护镜像）。
- Produces: 无（终端 UI；开关走现有 `upsert_provider` 持久化路径，无新 command）。

- [ ] **Step 1: types.ts 镜像**

`Provider` 接口（`usage_creds` 之后）：

```ts
export interface Provider {
  id: string;
  vendor?: string;
  display_name: string;
  openai_base_url?: string | null;
  anthropic_base_url?: string | null;
  usage_creds?: UsageCreds | null;
  /** 5h 配额窗口保活开关；null = 未触碰（后端按 vendor 解析默认，智谱=开）。 */
  quota_window_keeper?: boolean | null;
}
```

`UsageSnapshot` 接口（`plan_info` 之后）：

```ts
  /** 5h 窗口是否未激活（仅智谱设置）；null = 不适用/未知。 */
  window_inactive?: boolean | null;
```

- [ ] **Step 2: Provider.vue 表单逻辑**

`FormState` 接口与 `blank()` 各加一项：

```ts
interface FormState {
  id: string;
  vendor: string;
  displayName: string;
  openai_base_url: string;
  anthropic_base_url: string;
  apiKey: string;
  access_key_id: string;
  usageSk: string;
  quotaKeeper: boolean; // 5h 窗口保活（后端 quota_window_keeper；null → vendor 默认，智谱=开）
}
```

`blank()` 的返回对象加 `quotaKeeper: false,`。

`needsQianwenLogin`（~61 行）之后加 helper：

```ts
// 5h 窗口保活是否随 vendor 默认开启（与后端 Provider::keeper_enabled 的 vendor 默认对齐）。
function defaultKeeper(vendor: string): boolean {
  return vendor === "zhipu";
}
```

`onVendorChange` 两处补默认值（与 displayName 默认同款 `!editing` 守卫）：

```ts
function onVendorChange(vendor: string | number) {
  form.vendor = String(vendor);
  if (form.vendor === OTHER_VENDOR) {
    form.openai_base_url = "";
    form.anthropic_base_url = "";
    if (!editing.value) form.displayName = "";
    if (!editing.value) form.quotaKeeper = false; // 自定义 vendor 无保活概念
    return;
  }
  const d = vendorDefaults[form.vendor];
  if (d) {
    form.openai_base_url = d.openai_base_url;
    form.anthropic_base_url = d.anthropic_base_url;
  }
  if (!editing.value) {
    form.displayName = defaultDisplayName(form.vendor);
    form.quotaKeeper = defaultKeeper(form.vendor);
  }
}
```

`openEdit` 末尾（`form.usageSk = "";` 之后）加：

```ts
  form.quotaKeeper = p.quota_window_keeper ?? defaultKeeper(p.vendor);
```

`save()` 的 `provider` 字面量（`usage_creds,` 之后）加：

```ts
    quota_window_keeper: form.quotaKeeper,
```

- [ ] **Step 3: Provider.vue 模板开关**

naive-ui import 列表加 `NSwitch`。模板：`needsUsageCreds` 的 `<template v-if="needsUsageCreds">` 块（~401-412 行）**之后**加：

```vue
        <NFormItem v-if="form.vendor === 'zhipu'" label="5h 窗口保活">
          <NSpace vertical :size="8" style="width: 100%">
            <NSwitch v-model:value="form.quotaKeeper" />
            <span class="muted">检测到 5h 窗口未激活（上一个有效窗口已结束）时，自动发送一条最小请求开启新窗口，保证始终有活跃窗口；每账号至多 5 分钟一条，仅消耗极少量额度。</span>
          </NSpace>
        </NFormItem>
```

（`class="muted"` 是千问登录提示同款样式，~397 行。）

- [ ] **Step 4: 类型检查 + 构建**

Run: `pnpm exec vue-tsc --noEmit`
Expected: 无错误。
Run: `pnpm build`
Expected: 构建成功（内含 vue-tsc）。

- [ ] **Step 5: 提交**

```bash
git add src/lib/types.ts src/views/Provider.vue
git commit -m "feat(keeper): 服务商表单 5h 窗口保活开关（智谱默认开）"
```

---

## 验收对照（spec §9 测试清单 → 任务）

| spec 测试项 | 落点 |
|---|---|
| 信号 4 例（inactive/刚激活 0%+reset/active/raw fallback → None） | Task 2 |
| 千问/火山/DeepSeek 快照 → None | Task 2 编译器 sweep（构造点全部显式 None）+ 既有 adapter 测试不设置该字段 |
| 开关关（Some(false)）不发 POST | Task 3 `keeper_respects_explicit_off` |
| None+zhipu（默认开）+ inactive → POST 断言 | Task 3 `keeper_triggers_activation_when_inactive` |
| 激活 500 → 限速 + 300s 后重试 | Task 3 `keeper_rate_limits_after_failure` |
| 成功后 5 分钟内不重复触发 | Task 3 `keeper_cooldown_after_success_when_verify_stale` |
| 无模型 → 跳过 | Task 3 `keeper_skips_provider_without_models` |
| keeper_enabled 默认解析 4 例 | Task 1 |
| serde 旧配置无字段 → None / Some 往返 | Task 1 |
