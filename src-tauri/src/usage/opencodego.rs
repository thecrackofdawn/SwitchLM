//! OpenCode Go 用量适配器
//!
//! `GET {host}/inference/go/v1/usage`（Bearer）→ rolling/weekly/monthly 三窗口
//! 映射 `five_hour`/`weekly_limit`/`monthly`（spec 2026-12-21 §4.2）。PAYG base_url
//! （不含 `/inference/go`）直接 NotConfigured——PAYG 无用量端点，盲拼必 403 误报。

use async_trait::async_trait;
use reqwest::StatusCode;
use serde_json::Value;

use super::tiers::{extract_reset_time, QuotaTier, TIER_FIVE_HOUR, TIER_MONTHLY, TIER_WEEKLY_LIMIT};
use super::{snapshot_from_tiers, UsageError, UsageProvider, UsageSnapshot};

pub struct OpencodegoUsageProvider;

#[async_trait]
impl UsageProvider for OpencodegoUsageProvider {
    async fn query(
        &self,
        api_key: Option<&str>,
        _usage_creds: Option<&crate::config::UsageCreds>,
        base_url: &str,
    ) -> Result<UsageSnapshot, UsageError> {
        let key = api_key.ok_or(UsageError::NotConfigured)?;
        let url = usage_url(base_url).ok_or(UsageError::NotConfigured)?;

        let resp = reqwest::Client::new()
            .get(&url)
            .bearer_auth(key)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|e| UsageError::Network(e.to_string()))?;

        let status = resp.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(UsageError::AuthFailed(format!("HTTP {status}")));
        }
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(UsageError::Network(format!("HTTP {status}: {}", body.trim())));
        }

        let v: Value = resp.json().await.map_err(|e| UsageError::Parse(format!("invalid JSON: {e}")))?;
        let usage = v.get("usage").ok_or_else(|| UsageError::Parse("response missing usage".into()))?;

        let mut tiers = Vec::new();
        for (key, name) in [
            ("rolling", TIER_FIVE_HOUR),
            ("weekly", TIER_WEEKLY_LIMIT),
            ("monthly", TIER_MONTHLY),
        ] {
            let m = usage
                .get(key)
                .ok_or_else(|| UsageError::Parse(format!("usage missing '{key}'")))?;
            let pct = m
                .get("percent")
                .and_then(|p| p.as_f64())
                .ok_or_else(|| UsageError::Parse(format!("'{key}' missing percent")))?;
            tiers.push(QuotaTier {
                name: name.into(),
                utilization: pct,
                resets_at: m.get("resetsAt").and_then(extract_reset_time),
                used_value_usd: None,
                max_value_usd: None,
            });
        }
        Ok(snapshot_from_tiers(&tiers, &None))
    }
}

/// base_url 必须指向 Go 端点；host 只取 scheme://host，拼 `/inference/go/v1/usage`。
fn usage_url(base_url: &str) -> Option<String> {
    if !base_url.contains("/inference/go") {
        return None;
    }
    let (scheme, rest) = base_url.split_once("://").unwrap_or(("https", base_url));
    let host = rest.split('/').next()?;
    Some(format!("{scheme}://{host}/inference/go/v1/usage"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn usage_url_requires_go_base_url() {
        assert_eq!(
            usage_url("https://opencode.ai/inference/go/openai/v1").as_deref(),
            Some("https://opencode.ai/inference/go/v1/usage"),
        );
        // PAYG base_url：直接判不适用（spec §4.2 PAYG 守卫）
        assert_eq!(usage_url("https://opencode.ai/inference/openai/v1"), None);
    }

    fn three_windows() -> serde_json::Value {
        serde_json::json!({"usage":{
            "rolling":{"status":"ok","percent":30,"resetsAt":"2026-12-21T15:00:00.000Z"},
            "weekly":{"status":"rate-limited","percent":100,"resetsAt":"2026-12-22T00:00:00.000Z"},
            "monthly":{"status":"ok","percent":50,"resetsAt":"2027-01-01T00:00:00.000Z"}
        }})
    }

    #[tokio::test]
    async fn parses_three_windows_into_tiers() {
        let mock = MockServer::start().await;
        Mock::given(method("GET")).and(path("/inference/go/v1/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(three_windows()))
            .mount(&mock).await;

        let snap = OpencodegoUsageProvider
            .query(Some("oc_sk_test"), None, &format!("{}/inference/go/openai/v1", mock.uri()))
            .await
            .unwrap();
        assert_eq!(snap.tiers.len(), 3);
        assert_eq!(snap.tiers[0].window, "five_hour");
        assert_eq!(snap.tiers[0].used_pct, Some(30.0));
        assert_eq!(snap.tiers[1].window, "weekly_limit");
        assert_eq!(snap.tiers[1].used_pct, Some(100.0));
        assert_eq!(snap.tiers[2].window, "monthly");
        assert_eq!(snap.billing_model, "plan");
        // 首层 five_hour 驱动主窗口：total=100 / remaining=70 / reset_at 已转 epoch
        assert_eq!(snap.total, Some(100.0));
        assert_eq!(snap.remaining, Some(70.0));
        assert!(snap.reset_at.is_some());
    }

    #[tokio::test]
    async fn missing_window_is_parse_error() {
        let mock = MockServer::start().await;
        Mock::given(method("GET")).and(path("/inference/go/v1/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"usage":{"rolling":{"percent":1}}})))
            .mount(&mock).await;
        let err = OpencodegoUsageProvider.query(Some("k"), None, &format!("{}/inference/go/openai/v1", mock.uri())).await.unwrap_err();
        assert!(matches!(err, UsageError::Parse(_)));
    }

    #[tokio::test]
    async fn payg_base_url_is_not_configured() {
        let err = OpencodegoUsageProvider.query(Some("k"), None, "https://opencode.ai/inference/openai/v1").await.unwrap_err();
        assert!(matches!(err, UsageError::NotConfigured));
    }

    #[tokio::test]
    async fn auth_failed_on_401_and_403() {
        for status in [401, 403] {
            let mock = MockServer::start().await;
            Mock::given(method("GET")).and(path("/inference/go/v1/usage"))
                .respond_with(ResponseTemplate::new(status).set_body_json(
                    serde_json::json!({"type":"error","error":{"type":"AuthError","message":"Unauthorized"}}),
                ))
                .mount(&mock).await;
            let err = OpencodegoUsageProvider.query(Some("bad"), None, &format!("{}/inference/go/openai/v1", mock.uri())).await.unwrap_err();
            assert!(matches!(err, UsageError::AuthFailed(_)), "status {status}");
        }
    }

    #[tokio::test]
    async fn missing_key_is_not_configured() {
        let err = OpencodegoUsageProvider.query(None, None, "https://opencode.ai/inference/go/openai/v1").await.unwrap_err();
        assert!(matches!(err, UsageError::NotConfigured));
    }

    #[tokio::test]
    async fn malformed_json_is_parse_error() {
        let mock = MockServer::start().await;
        Mock::given(method("GET")).and(path("/inference/go/v1/usage"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&mock).await;
        let err = OpencodegoUsageProvider.query(Some("k"), None, &format!("{}/inference/go/openai/v1", mock.uri())).await.unwrap_err();
        assert!(matches!(err, UsageError::Parse(_)));
    }
}
