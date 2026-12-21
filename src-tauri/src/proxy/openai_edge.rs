use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Response};

use crate::proxy::dispatch::{dispatch, ClientProtocol};
use crate::proxy::forward;
use crate::proxy::{AppState, ProxyError};

/// OpenAI edge (`POST /v1/chat/completions`): thin wrapper over the shared `dispatch`.
/// 客户端头经 `filter_client_headers` 剥离鉴权/逐跳/失实编码声明后随 dispatch
/// 端到端转发（spec 2026-12-21 §3）。
pub async fn chat_completions(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response<Body>, ProxyError> {
    dispatch(state, body, ClientProtocol::OpenAI, forward::filter_client_headers(&headers)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::*;
    use crate::proxy::server::build_router;
    use crate::proxy::AppStateInner;
    use crate::proxy::{HealthRegistry, SystemClock};
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn test_state(upstream_base: &str) -> AppState {
        let mut cfg = AppConfig::default();
        cfg.providers.push(Provider {
            id: "zhipu".into(),
            vendor: "zhipu".into(),
            display_name: "智谱".into(),
            openai_base_url: Some(upstream_base.into()),
            anthropic_base_url: None,
            usage_creds: None,
            quota_window_keeper: None,
            keeper_schedule: None,
        });
        cfg.models.push(Model {
            id: "m_glm46".into(),
            provider_id: "zhipu".into(),
            source: ModelSource::Manual,
            upstream_model_id: "glm-4.6".into(),
            cooldown_seconds: None,
            fallback_target_model_id: None,
            ..Default::default()
        });
        cfg.profiles.push(Profile {
            id: "p".into(),
            name: "glm-5.2".into(),
            aliases: vec![],
            backing_model_id: "m_glm46".into(),
            ..Default::default()
        });
        let secrets = SecretStoreHandle::new(Arc::new(MemoryStore::default()), BackendKind::Keyring);
        secrets.set_key("zhipu", "sk-test").unwrap();
        let state = AppStateInner {
            config: tokio::sync::RwLock::new(cfg),
            catalog: Default::default(),
            secrets,
            health: HealthRegistry::default(),
            clock: Arc::new(SystemClock),
            usage_cache: crate::usage::UsageCache::default(),
            bound_port: std::sync::Mutex::new(None),
            server_handle: std::sync::Mutex::new(None),
            bind_error: std::sync::Mutex::new(None),
            polling_handle: std::sync::Mutex::new(None),
            last_served_provider: std::sync::Mutex::new(None),
            recorder: std::sync::RwLock::new(None),
            statistics: None,
            safeguards_rules: crate::safeguards_rules::RuleStore::default(),
        };
        Arc::new(state)
    }

    #[tokio::test]
    async fn rewrites_model_forwards_and_passes_body() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"x","choices":[{"message":{"role":"assistant","content":"hi"}}]}),
            ))
            .mount(&mock)
            .await;

        let app = build_router(test_state(&mock.uri()).await);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"model":"glm-5.2","messages":[{"role":"user","content":"hi"}]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&bytes).contains("hi"));

        // Forwarded request had model rewritten to upstream id and an auth header.
        let received = &mock.received_requests().await.unwrap()[0];
        let raw_body = String::from_utf8_lossy(&received.body);
        let v: serde_json::Value = serde_json::from_str(&raw_body).unwrap();
        assert_eq!(v["model"], "glm-4.6");
        let auth = received
            .headers
            .get("authorization")
            .and_then(|h| h.to_str().ok())
            .unwrap_or("");
        assert_eq!(auth.to_lowercase(), "bearer sk-test");
    }

    #[tokio::test]
    async fn openai_edge_echoes_requested_model_nonstream() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"x","model":"glm-4.6","choices":[{"message":{"role":"assistant","content":"hi"}}]}),
            ))
            .mount(&mock)
            .await;

        let app = build_router(test_state(&mock.uri()).await);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"model":"glm-5.2","messages":[{"role":"user","content":"hi"}]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["model"], "glm-5.2"); // echoed, not glm-4.6
    }

    /// gzip 透传金丝雀(spec 2026-12-21 §3.3 / §7 风险表):reqwest 以
    /// `default-features = false` 构建,无自动解压——上游 `content-encoding: gzip`
    /// 的响应体必须字节级原样到达客户端。若日后给 reqwest 启用解压 feature,
    /// 本测试最先变红(客户端会收到解压后的 JSON 而非 gzip 字节)。
    /// 字面量是合法 gzip 流(85 字节,解压出 70 字节 OpenAI JSON),已离线探针验证。
    const GZIP_BODY_HEX: &str = "1f8b08000000000002ffab56ca4c51b252aa50d2514acec8cf4c4e2d56b28aae56ca4d2d2e4e4c4f55b2aa562acacf01d24a89c5c599c5258979252095f97925a94096955246a6526d6d6c2d00380cc86c46000000";

    fn gzip_body() -> Vec<u8> {
        (0..GZIP_BODY_HEX.len() / 2)
            .map(|i| u8::from_str_radix(&GZIP_BODY_HEX[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn gzip_content_encoding_body_passes_through_byte_identical() {
        let gzip = gzip_body();
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("content-encoding", "gzip")
                    .set_body_bytes(gzip.clone()),
            )
            .mount(&mock)
            .await;

        let app = build_router(test_state(&mock.uri()).await);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/chat/completions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"model":"glm-5.2","messages":[{"role":"user","content":"hi"}]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::OK);
        // 响应头原样转发(passthrough 非 JSON 不可解 → 字节回退)
        assert_eq!(resp.headers().get("content-encoding").unwrap(), "gzip");
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        // 字面量本身合法(gzip magic + §3.3 探针的 85 字节),字节级断言才有反向意义
        assert_eq!(bytes.len(), 85);
        assert_eq!(bytes[0], 0x1f);
        assert_eq!(bytes[1], 0x8b);
        assert_eq!(&bytes[..], gzip.as_slice()); // 字节级透传,解压即反
    }
}
