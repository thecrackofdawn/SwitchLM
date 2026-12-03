//! 5h 配额窗口保活（spec docs/superpowers/specs/2026-11-30-quota-window-keeper-design.md）。
//!
//! 后台任务每 60s 一轮：检查各账号用量快照，发现 5h 滚动窗口未激活（上一个有效窗口已
//! 结束、新窗口未开始，`UsageSnapshot::window_inactive == Some(true)`）且账号开关开启时，
//! 向 provider 的 coding 通道（`{openai_base_url}/chat/completions`）发一条最小请求激活
//! 新窗口，回查确认并刷新用量缓存。行为复刻 zai_refresh/quota_refresher.py。
//!
//! 与断路器正交（keeper 自身不碰 `HealthRegistry`，spec §6 边界语义）；与统计/请求记录正交
//! （不经 dispatch，管理面动作与 usage 查询同级）。其用量查询产生的新鲜快照会经统一钩子
//! `notify_usage_snapshot` 参与断路器的额度恢复对账（主设计 §4.5），与托盘/前端轮询同路。

use std::collections::HashMap;
use std::time::Duration;

use crate::config::{KeeperSchedule, Provider, SecretStore};
use crate::proxy::{AppState, LocalNow};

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

/// 时段判定（spec 2026-12-01 §4）：None → 全天；否则 now 落在 [start, end]
/// （跨午夜 start > end 时：now >= start || now <= end）。分钟粒度，两端含端点。
fn schedule_allows(now: &LocalNow, schedule: &Option<KeeperSchedule>) -> bool {
    let Some(s) = schedule else { return true; };
    let m = now.minute;
    if s.start_minute <= s.end_minute {
        s.start_minute <= m && m <= s.end_minute
    } else {
        m >= s.start_minute || m <= s.end_minute
    }
}

/// 一轮检查 + 触发。`verify_delay`：触发成功后到回查之间的等待（生产 3s / 测试 0s，
/// spec §6.4——刚激活时 usage 统计可能有延迟，回查前留缓冲）。
pub async fn keeper_round(state: &AppState, ks: &mut KeeperState, verify_delay: Duration) {
    let providers = state.config.read().await.providers.clone();
    for p in providers {
        if !p.keeper_enabled() {
            continue; // 开关关（显式 false 或非默认 vendor，spec §6.1）
        }
        // 时段门控（spec 2026-12-01 §4）：时段外完全静止——连检测用的用量查询都不发。
        // 托盘/前端的展示查询不经过这里，不受影响。
        if !schedule_allows(&state.clock.now_local(), &p.keeper_schedule) {
            continue;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::*;
    use crate::proxy::health::FakeClock;
    use crate::proxy::health::LocalNow;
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
            safeguards_rules: crate::safeguards_rules::RuleStore::default(),
        })
    }

    fn zhipu_provider(id: &str, base: &str, keeper: Option<bool>, schedule: Option<KeeperSchedule>) -> Provider {
        Provider {
            id: id.into(),
            vendor: "zhipu".into(),
            display_name: "智谱".into(),
            openai_base_url: Some(base.into()),
            anthropic_base_url: None,
            usage_creds: None,
            quota_window_keeper: keeper,
            keeper_schedule: schedule,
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

    /// 统计打到额度端点的请求数（keeper 检测/回查查询计数）。
    async fn quota_hits(mock: &wiremock::MockServer) -> usize {
        mock.received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path() == "/api/monitor/usage/quota/limit")
            .count()
    }

    /// 本地时间构造 helper（weekday 固定周一；时段判定只看 minute）。
    fn at(minute: u16) -> LocalNow {
        LocalNow { weekday: 1, minute }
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
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), None, None)); // None → zhipu 默认开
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
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), Some(false), None));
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
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), None, None));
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
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), None, None));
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
        cfg.providers.push(zhipu_provider("p1", &mock.uri(), None, None)); // 无任何模型
        let state = mk_state(clock, cfg);
        state.secrets.set_key("p1", "sk").unwrap();

        let mut ks = KeeperState::default();
        keeper_round(&state, &mut ks, Duration::ZERO).await;
        assert_eq!(chat_hits(&mock).await, 0); // 无模型可构造 → 跳过（spec §8）
    }

    #[test]
    fn keeper_schedule_allows_table() {
        // None → 全天（spec §4）。
        assert!(schedule_allows(&at(0), &None));
        assert!(schedule_allows(&at(720), &None));
        // 常规段 09:00-23:00 = (540, 1380)，两端含端点。
        let day = Some(KeeperSchedule { start_minute: 540, end_minute: 1380 });
        assert!(schedule_allows(&at(720), &day));
        assert!(schedule_allows(&at(540), &day));
        assert!(schedule_allows(&at(1380), &day));
        assert!(!schedule_allows(&at(0), &day));
        assert!(!schedule_allows(&at(539), &day));
        // 跨午夜 22:00-06:00 = (1320, 360)。
        let night = Some(KeeperSchedule { start_minute: 1320, end_minute: 360 });
        assert!(schedule_allows(&at(30), &night));   // 00:30 ✓
        assert!(schedule_allows(&at(1380), &night)); // 23:00 ✓
        assert!(schedule_allows(&at(360), &night));  // 06:00 端点 ✓
        assert!(!schedule_allows(&at(720), &night)); // 12:00 ✗
        // 边界：单点 (1439,1439)、全天 (0,1439)、单分钟 (720,720)。
        let pt = Some(KeeperSchedule { start_minute: 1439, end_minute: 1439 });
        assert!(schedule_allows(&at(1439), &pt));
        assert!(!schedule_allows(&at(1438), &pt));
        let all = Some(KeeperSchedule { start_minute: 0, end_minute: 1439 });
        assert!(schedule_allows(&at(0), &all));
        assert!(schedule_allows(&at(1439), &all));
        let noon = Some(KeeperSchedule { start_minute: 720, end_minute: 720 });
        assert!(schedule_allows(&at(720), &noon));
        assert!(!schedule_allows(&at(721), &noon));
    }

    #[tokio::test]
    async fn keeper_respects_schedule_window() {
        // 时段外（00:00，不在 09:00-23:00）完全静止：无检测查询、无激活请求
        // （spec 2026-12-01 §4——门控在 query_usage 之前）。进入时段后正常触发。
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/api/monitor/usage/quota/limit"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"data":{"limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":0}]}}),
            ))
            .mount(&mock)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"x","choices":[]}),
            ))
            .mount(&mock)
            .await;

        let clock = Arc::new(FakeClock::new(1000));
        clock.set_local(1, 0); // 周一 00:00 —— 时段外
        let mut cfg = AppConfig::default();
        cfg.providers.push(zhipu_provider(
            "p1", &mock.uri(), None,
            Some(KeeperSchedule { start_minute: 540, end_minute: 1380 }),
        ));
        cfg.models.push(Model { id: "m1".into(), provider_id: "p1".into(), upstream_model_id: "glm-4.6".into(), ..Default::default() });
        let state = mk_state(clock.clone(), cfg);
        state.secrets.set_key("p1", "sk").unwrap();

        let mut ks = KeeperState::default();
        keeper_round(&state, &mut ks, Duration::ZERO).await;
        assert_eq!(quota_hits(&mock).await, 0); // 连检测查询都没发
        assert_eq!(chat_hits(&mock).await, 0);

        clock.set_local(1, 720); // 12:00 —— 时段内 → 正常触发（回查仍 inactive 只影响日志分支）
        keeper_round(&state, &mut ks, Duration::ZERO).await;
        assert_eq!(chat_hits(&mock).await, 1);
        assert!(quota_hits(&mock).await >= 1);
    }
}
