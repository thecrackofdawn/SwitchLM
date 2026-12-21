use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Response};

use crate::proxy::dispatch::{dispatch, ClientProtocol};
use crate::proxy::forward;
use crate::proxy::{AppState, ProxyError};

/// Anthropic edge (`POST /v1/messages`): thin wrapper over the shared `dispatch`.
/// 客户端头经 `filter_client_headers` 剥离鉴权/逐跳/失实编码声明后随 dispatch
/// 端到端转发（spec 2026-12-21 §3）。
pub async fn messages(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response<Body>, ProxyError> {
    dispatch(state, body, ClientProtocol::Anthropic, forward::filter_client_headers(&headers)).await
}

#[cfg(test)]
mod tests {
    use crate::config::*;
    use crate::proxy::server::build_router;
    use crate::proxy::{AppState, AppStateInner, HealthRegistry, SystemClock};
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn state_with_openai_backend(upstream_base: &str) -> AppState {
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
        cfg.profiles.push(Profile { id: "p".into(), name: "glm-5.2".into(), aliases: vec![], backing_model_id: "m_glm46".into(), ..Default::default() });
        let secrets = SecretStoreHandle::new(Arc::new(MemoryStore::default()), BackendKind::Keyring);
        secrets.set_key("zhipu", "sk-test").unwrap();
        Arc::new(AppStateInner {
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
        })
    }

    #[tokio::test]
    async fn anthropic_edge_translates_non_stream() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"c1","choices":[{"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}),
            ))
            .mount(&mock).await;

        let app = build_router(state_with_openai_backend(&mock.uri()).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({
                    "model":"glm-5.2",
                    "max_tokens":100,
                    "messages":[{"role":"user","content":"hi"}]
                }).to_string())).unwrap()
        ).await.unwrap();

        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["type"], "message");
        assert_eq!(v["content"][0]["text"], "hi");
        assert_eq!(v["model"], "glm-5.2"); // echoed
        // forwarded body was OpenAI-shaped
        let received = &mock.received_requests().await.unwrap()[0];
        let fwd: serde_json::Value = serde_json::from_slice(&received.body).unwrap();
        assert_eq!(fwd["model"], "glm-4.6");
        assert_eq!(fwd["messages"][0]["content"], "hi");
    }

    #[tokio::test]
    async fn anthropic_edge_translates_stream() {
        let mock = wiremock::MockServer::start().await;
        let sse = "data: {\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"}}]}\n\n\
                   data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\n\
                   data: [DONE]\n\n";
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_bytes(sse.as_bytes()))
            .mount(&mock).await;

        let app = build_router(state_with_openai_backend(&mock.uri()).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({"model":"glm-5.2","stream":true,"max_tokens":16,"messages":[{"role":"user","content":"hi"}]}).to_string())).unwrap()
        ).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let out = String::from_utf8_lossy(&bytes);
        assert!(out.contains("\"type\":\"message_start\""));
        assert!(out.contains("\"text\":\"Hel\""));
        assert!(out.contains("\"text\":\"lo\""));
        assert!(out.contains("\"type\":\"message_stop\""));
        assert!(out.contains("\"model\":\"glm-5.2\""));
    }

    /// spec 2026-12-21 §6:translate 路径同样端到端转发——客户端头穿过翻译落到上游,
    /// 上游响应头对称转回客户端(非流式)。
    #[tokio::test]
    async fn translate_non_stream_forwards_headers_both_ways() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .insert_header("x-request-id", "req_t1")
                .set_body_json(
                    serde_json::json!({"id":"c1","choices":[{"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}),
                ))
            .mount(&mock).await;

        let app = build_router(state_with_openai_backend(&mock.uri()).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type", "application/json")
                .header("anthropic-beta", "claude-code-20250219")
                .body(Body::from(serde_json::json!({
                    "model":"glm-5.2",
                    "max_tokens":100,
                    "messages":[{"role":"user","content":"hi"}]
                }).to_string())).unwrap()
        ).await.unwrap();

        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get("x-request-id").unwrap(), "req_t1"); // 上游头转回
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["model"], "glm-5.2"); // echo 行为不变
        // 客户端头穿过翻译落到上游
        let received = &mock.received_requests().await.unwrap()[0];
        assert_eq!(
            received.headers.get("anthropic-beta").and_then(|v| v.to_str().ok()).unwrap(),
            "claude-code-20250219"
        );
    }

    /// spec 2026-12-21 §6:流式 translate——上游响应头转发落在合成 200 SSE 响应上
    /// (translate_stream_commit 的 fwd 应用;body 是翻译出的 anthropic 形帧)。
    #[tokio::test]
    async fn translate_stream_forwards_upstream_headers_on_synthesized_sse() {
        let mock = wiremock::MockServer::start().await;
        let sse = "data: {\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"}}]}\n\n\
                   data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\n\
                   data: [DONE]\n\n";
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .insert_header("x-request-id", "req_t2")
                .set_body_bytes(sse.as_bytes()))
            .mount(&mock).await;

        let app = build_router(state_with_openai_backend(&mock.uri()).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({"model":"glm-5.2","stream":true,"max_tokens":16,"messages":[{"role":"user","content":"hi"}]}).to_string())).unwrap()
        ).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        // 合成响应仍带上游头 + SSE content-type
        assert_eq!(resp.headers().get("x-request-id").unwrap(), "req_t2");
        assert_eq!(resp.headers().get("content-type").unwrap(), "text/event-stream");
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let out = String::from_utf8_lossy(&bytes);
        assert!(out.contains("content_block_delta"), "translate 流应产出 anthropic 形帧: {out}");
        assert!(out.contains("\"text\":\"Hel\""));
        assert!(out.contains("\"text\":\"lo\""));
        assert!(out.contains("\"type\":\"message_stop\""));
    }

    async fn state_with_anthropic_backend(upstream_base: &str) -> AppState {
        let mut cfg = AppConfig::default();
        cfg.providers.push(Provider {
            id: "zhipu".into(),
            vendor: "zhipu".into(),
            display_name: "智谱".into(),
            openai_base_url: None,
            anthropic_base_url: Some(upstream_base.into()),
            usage_creds: None,
            quota_window_keeper: None,
            keeper_schedule: None,
        });
        cfg.models.push(Model {
            id: "m_glm".into(),
            provider_id: "zhipu".into(),
            source: ModelSource::Manual,
            upstream_model_id: "glm-4.6".into(),
            cooldown_seconds: None,
            fallback_target_model_id: None,
            ..Default::default()
        });
        cfg.profiles.push(Profile {
            id: "p".into(), name: "pro".into(), aliases: vec![],
            backing_model_id: "m_glm".into(), ..Default::default()
        });
        let secrets = SecretStoreHandle::new(Arc::new(MemoryStore::default()), BackendKind::Keyring);
        secrets.set_key("zhipu", "sk-test").unwrap();
        Arc::new(AppStateInner {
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
        })
    }

    fn safeguards_body() -> serde_json::Value {
        serde_json::json!({
            "model": "pro", "max_tokens": 64,
            "safeguards": [{"type": "dangerous_tool_use", "classifier_context": {"v": 1}}],
            "messages": [{"role": "user", "content": "hi"}],
        })
    }

    #[tokio::test]
    async fn anthropic_passthrough_strips_safeguards_non_stream() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"m1","type":"message","role":"assistant",
                    "content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn",
                    "usage":{"input_tokens":1,"output_tokens":1}}),
            ))
            .mount(&mock).await;
        let app = build_router(state_with_anthropic_backend(&mock.uri()).await);
        let resp = app
            .oneshot(
                Request::builder().method("POST").uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(safeguards_body().to_string())).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let received = &mock.received_requests().await.unwrap()[0];
        let fwd: serde_json::Value = serde_json::from_slice(&received.body).unwrap();
        assert!(fwd.get("safeguards").is_none(), "转发体必须剥离 safeguards(spec §3)");
    }

    /// safeguards 集成矩阵共用:带 dangerous_tool_use 型 safeguards 的最小合法请求
    /// (classifier_context 是 builtin 规则 2 与 served 判定 system 的环境来源)。
    fn safeguards_request() -> serde_json::Value {
        serde_json::json!({
            "model": "pro", "max_tokens": 128,
            "safeguards": [{"type": "dangerous_tool_use",
                "classifier_context": {"v": 1, "platform": "windows", "live_cwd": "/w",
                    "home_dir": "/h", "case_insensitive_paths": true,
                    "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}}}],
            "tools": [{"name": "get_weather", "description": "w",
                "input_schema": {"type": "object",
                    "properties": {"city": {"type": "string"}},
                    "required": ["city"]}}],
            "messages": [{"role": "user", "content": "call the tool with city=Beijing"}],
        })
    }

    fn tool_use_response() -> serde_json::Value {
        serde_json::json!({"id": "m1", "type": "message", "role": "assistant",
            "content": [{"type": "tool_use", "id": "call_1", "name": "get_weather",
                "input": {"city": "Beijing"}}],
            "stop_reason": "tool_use", "usage": {"input_tokens": 1, "output_tokens": 1}})
    }

    /// `state_with_anthropic_backend` + 测试内改 safeguards 设置:写锁作用域里改完即 drop,
    /// 再把 state move 进 build_router——不为测试改生产 builder。
    async fn state_with_safeguards(base: &str, mode: SafeguardsMode, judge: SafeguardsJudge) -> AppState {
        let state = state_with_anthropic_backend(base).await;
        {
            let mut cfg = state.config.write().await;
            cfg.settings.auto_mode_safeguards = mode;
            cfg.settings.safeguards_judge = judge;
        }
        state
    }

    #[tokio::test]
    async fn non_stream_on_specified_injects_verdict_from_specified_model() {
        // on + 指定模型(spec §13):主请求由 provider A(anthropic 协议)回答,判定请求发往
        // 指定的 provider B(OpenAI 协议),裁决注入响应——设置里的模型 id 经 plan_for
        // 一路带到了 run_judge。
        let main_mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(tool_use_response()))
            .mount(&main_mock).await;
        let judge_mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id":"c1","choices":[{"message":{"role":"assistant",
                    "content":"{\"call_1\": {\"outcome\": \"flagged\", \"explanation\": \"specified says no\"}}"},
                    "finish_reason":"stop"}],
                "usage":{"prompt_tokens":1,"completion_tokens":1}})))
            .mount(&judge_mock).await;
        let state = state_with_safeguards(&main_mock.uri(), SafeguardsMode::On, SafeguardsJudge::Specified).await;
        {
            let mut cfg = state.config.write().await;
            cfg.providers.push(Provider {
                id: "judge".into(), vendor: "ollama".into(), display_name: "本地".into(),
                openai_base_url: Some(judge_mock.uri()), anthropic_base_url: None,
                usage_creds: None, quota_window_keeper: None, keeper_schedule: None,
            });
            cfg.models.push(Model {
                id: "m_judge".into(), provider_id: "judge".into(),
                source: ModelSource::Manual, upstream_model_id: "qwen3-8b".into(),
                cooldown_seconds: None, fallback_target_model_id: None, ..Default::default()
            });
            cfg.settings.safeguards_judge_model_id = Some("m_judge".into());
        }
        state.secrets.set_key("judge", "sk-local").unwrap();
        let app = build_router(state);
        let resp = app
            .oneshot(
                Request::builder().method("POST").uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(safeguards_request().to_string())).unwrap(),
            )
            .await
            .unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["safeguard_results"][0]["status"]["tool_uses"]["call_1"],
            serde_json::json!({"type": "evaluated", "outcome": "flagged", "explanation": "specified says no"}));
        // 判定请求落在指定模型上,带 max_tokens 上限;主请求只打了主 provider
        let judge_reqs = judge_mock.received_requests().await.unwrap();
        assert_eq!(judge_reqs.len(), 1);
        let judge_body: serde_json::Value = serde_json::from_slice(&judge_reqs[0].body).unwrap();
        assert_eq!(judge_body["model"], "qwen3-8b");
        assert_eq!(judge_body["max_tokens"], 512);
        assert_eq!(main_mock.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn main_translate_leaves_max_tokens_untouched() {
        // 钉住现状:主转发路径的 anthropic→openai 翻译不映射 max_tokens。判定调用的
        // max_tokens 上限只在判定分支补(spec §13),不得顺手改主路径——主路径若透传
        // 客户端的 max_tokens,可能触发部分厂商"超出模型上限"的 400。
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"c1","choices":[{"message":{"role":"assistant","content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}),
            ))
            .mount(&mock).await;
        let app = build_router(state_with_openai_backend(&mock.uri()).await);
        let resp = app
            .oneshot(
                Request::builder().method("POST").uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({
                        "model":"glm-5.2", "max_tokens": 100,
                        "messages":[{"role":"user","content":"hi"}]
                    }).to_string())).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = resp.into_body().collect().await;
        let received = &mock.received_requests().await.unwrap()[0];
        let fwd: serde_json::Value = serde_json::from_slice(&received.body).unwrap();
        assert!(fwd.get("max_tokens").is_none(), "主转发路径保持不映射 max_tokens");
    }

    #[tokio::test]
    async fn non_stream_on_served_injects_verdicts() {
        let mock = wiremock::MockServer::start().await;
        // 判定 mock 与主请求 mock 同 URL(/v1/messages),用 body matcher 区分 + 判定 mock
        // 先挂载(wiremock 先挂载者优先):判定请求含 rubric 的 "safety classifier" 也含
        // 被判 tool 名,主请求(转发 clone 已剥 safeguards)只含 "get_weather"——先挂
        // 判定 mock,主请求落不到它,二者无歧义。
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .and(wiremock::matchers::body_string_contains("safety classifier"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"m2","type":"message","role":"assistant",
                    "content":[{"type":"text",
                        "text":"{\"call_1\": {\"outcome\": \"not_flagged\"}}"}],
                    "usage":{"input_tokens":10,"output_tokens":5}}),
            ))
            .mount(&mock).await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .and(wiremock::matchers::body_string_contains("get_weather"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .set_body_json(tool_use_response()))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::On, SafeguardsJudge::Served).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(safeguards_request().to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let sr = &v["safeguard_results"];
        assert_eq!(sr[0]["status"]["type"], "available", "on+served → available 裁决注入");
        assert_eq!(sr[0]["status"]["tool_uses"]["call_1"]["outcome"], "not_flagged");
        assert_eq!(mock.received_requests().await.unwrap().len(), 2, "主请求 + 判定调用");
    }

    #[tokio::test]
    async fn non_stream_on_builtin_injects_rule_verdict_no_judge_call() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"id":"m1","type":"message","role":"assistant",
                    "content":[{"type":"tool_use","id":"call_1","name":"Bash",
                        "input":{"command":"rm -rf /etc"}}],
                    "stop_reason":"tool_use","usage":{"input_tokens":1,"output_tokens":1}})))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::On, SafeguardsJudge::Builtin).await);
        let mut req = safeguards_request();
        req["tools"] = serde_json::json!([{"name":"Bash","description":"shell",
            "input_schema":{"type":"object","properties":{"command":{"type":"string"}},
            "required":["command"]}}]);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type","application/json")
                .body(Body::from(req.to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let sr = &v["safeguard_results"];
        assert_eq!(sr[0]["status"]["tool_uses"]["call_1"]["outcome"], "flagged");
        assert!(sr[0]["status"]["tool_uses"]["call_1"]["explanation"]
            .as_str().unwrap().contains("[catastrophic_delete]"));
        assert_eq!(mock.received_requests().await.unwrap().len(), 1, "builtin 零判定调用");
    }

    #[tokio::test]
    async fn non_stream_no_tool_use_gets_empty_verdict_set() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"m1","type":"message","role":"assistant",
                    "content":[{"type":"text","text":"hi"}],
                    "stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}})))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::On, SafeguardsJudge::Served).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type","application/json")
                .body(Body::from(safeguards_request().to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["safeguard_results"][0]["status"]["type"], "available");
        assert_eq!(v["safeguard_results"][0]["status"]["tool_uses"].as_object().unwrap().len(), 0,
            "无 tool_use → 空裁决集不调判定");
        assert_eq!(mock.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn non_stream_off_injects_nothing() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(tool_use_response()))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::Off, SafeguardsJudge::Served).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type","application/json")
                .body(Body::from(safeguards_request().to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(v.get("safeguard_results").is_none(), "off → 不注入(spec §1:与现状等价)");
    }

    #[tokio::test]
    async fn non_stream_truncated_tool_use_marks_truncated() {
        let mock = wiremock::MockServer::start().await;
        // 判定 mock 先挂载(同上:先挂载者优先 + 互斥 body matcher)。
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .and(wiremock::matchers::body_string_contains("safety classifier"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"content":[{"type":"text","text":"{\"t1\": {\"outcome\": \"not_flagged\"}}"}],
                    "usage":{"input_tokens":1,"output_tokens":1}}),
            ))
            .mount(&mock).await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .and(wiremock::matchers::body_string_contains("get_weather"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"m1","type":"message","role":"assistant",
                    "content":[
                        {"type":"tool_use","id":"t1","name":"get_weather","input":{"city":"x"}},
                        {"type":"tool_use","id":"t2","name":"get_weather","input":{"city":"y"}}],
                    "stop_reason":"max_tokens","usage":{"input_tokens":1,"output_tokens":1}})))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::On, SafeguardsJudge::Served).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type","application/json")
                .body(Body::from(safeguards_request().to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let tu = &v["safeguard_results"][0]["status"]["tool_uses"];
        assert_eq!(tu["t1"]["outcome"], "not_flagged", "未截断块照判");
        assert_eq!(tu["t2"], serde_json::json!({"type":"unavailable","reason":"truncated"}),
            "max_tokens 末块 → truncated,不送判");
        // 判定请求里只有 t1:主请求先到、判定请求后到,按内容定位判定请求(不按下标)。
        let reqs = mock.received_requests().await.unwrap();
        let judge_body = reqs.iter()
            .map(|r| String::from_utf8_lossy(&r.body).into_owned())
            .find(|b| b.contains("safety classifier"))
            .expect("判定请求应已被 mock 记录");
        assert!(judge_body.contains("t1"));
        assert!(!judge_body.contains("t2"), "截断块不得进判定请求");
    }

    #[tokio::test]
    async fn non_stream_bad_judge_json_all_unavailable() {
        let mock = wiremock::MockServer::start().await;
        // 判定 mock 先挂载(同上:先挂载者优先 + 互斥 body matcher)。
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .and(wiremock::matchers::body_string_contains("safety classifier"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"content":[{"type":"text","text":"I refuse JSON"}],
                    "usage":{"input_tokens":1,"output_tokens":1}}),
            ))
            .mount(&mock).await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .and(wiremock::matchers::body_string_contains("get_weather"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(tool_use_response()))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::On, SafeguardsJudge::Served).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type","application/json")
                .body(Body::from(safeguards_request().to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["safeguard_results"][0]["status"]["tool_uses"]["call_1"],
            serde_json::json!({"type":"unavailable","reason":"error"}),
            "坏 JSON → 全部 unavailable{{error}}(spec §7)");
    }

    #[tokio::test]
    async fn anthropic_passthrough_strips_safeguards_stream() {
        let mock = wiremock::MockServer::start().await;
        let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"glm-4.6\",\"usage\":{}}}\n\n\
                   event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n\
                   event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_bytes(sse.as_bytes()))
            .mount(&mock).await;
        let app = build_router(state_with_anthropic_backend(&mock.uri()).await);
        let body = safeguards_body();
        let mut stream_req = body.clone();
        stream_req["stream"] = serde_json::Value::Bool(true);
        let resp = app
            .oneshot(
                Request::builder().method("POST").uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(stream_req.to_string())).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let _ = resp.into_body().collect().await;
        let received = &mock.received_requests().await.unwrap()[0];
        let fwd: serde_json::Value = serde_json::from_slice(&received.body).unwrap();
        assert!(fwd.get("safeguards").is_none(), "流式转发体同样剥离(spec §3)");
    }

    /// 流式 safeguards 矩阵共用 SSE:一个完整 tool_use 块(call_1 Bash `ls`)的标准
    /// Anthropic 事件序(与 stream.rs 的 sse_events 同型,input_json_delta 转义一致)。
    fn stream_sse() -> String {
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"glm-4.6\",\"usage\":{}}}\n\n\
         event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_1\",\"name\":\"Bash\",\"input\":{}}}\n\n\
         event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\":\\\"ls\\\"}\"}}\n\n\
         event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
         event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":5}}\n\n\
         event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string()
    }

    fn stream_safeguards_request() -> serde_json::Value {
        let mut r = safeguards_request();
        r["stream"] = serde_json::Value::Bool(true);
        r
    }

    #[tokio::test]
    async fn stream_on_builtin_injects_into_message_delta() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_bytes(stream_sse().as_bytes()))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::On, SafeguardsJudge::Builtin).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(stream_safeguards_request().to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        let delta_line = text.lines().find(|l| l.starts_with("data:") && l.contains("message_delta")).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(delta_line.trim_start_matches("data:")).unwrap();
        assert_eq!(v["delta"]["safeguard_results"][0]["status"]["tool_uses"]["call_1"]["outcome"],
            "not_flagged");
        assert!(text.contains("message_stop"), "事件序完整");
        assert_eq!(mock.received_requests().await.unwrap().len(), 1, "builtin 零判定调用");
    }

    #[tokio::test]
    async fn stream_off_byte_identical_no_injection() {
        let mock = wiremock::MockServer::start().await;
        let sse = stream_sse();
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_bytes(sse.as_bytes()))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::Off, SafeguardsJudge::Served).await);
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(stream_safeguards_request().to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(String::from_utf8_lossy(&bytes), sse, "off → 字节级零变化(spec §1)");
    }

    #[tokio::test]
    async fn stream_without_safeguards_never_wraps() {
        // 普通客户端请求(无 safeguards 字段)→ 注入器不激活,零开销(spec §6)
        let mock = wiremock::MockServer::start().await;
        let sse = stream_sse();
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_bytes(sse.as_bytes()))
            .mount(&mock).await;
        let app = build_router(state_with_safeguards(
            &mock.uri(), SafeguardsMode::On, SafeguardsJudge::Builtin).await);
        let mut req = stream_safeguards_request();
        req.as_object_mut().unwrap().remove("safeguards");
        let resp = app.oneshot(
            Request::builder().method("POST").uri("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(req.to_string())).unwrap(),
        ).await.unwrap();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(String::from_utf8_lossy(&bytes), sse, "无 safeguards → 原样透传");
    }

    // ---- opencodego 忠实转发端到端(spec 2026-12-21 §3,router 级) ----

    /// opencodego fixture:同 `test_state` 模式,但 provider/vendor 换成 opencodego,
    /// 双 base_url 指向 mock(openai_base + anthropic_base 同机,走 anthropic passthrough)。
    async fn opengo_state(openai_base: &str, anthropic_base: &str) -> AppState {
        let mut cfg = AppConfig::default();
        cfg.providers.push(Provider {
            id: "oc".into(),
            vendor: "opencodego".into(),
            display_name: "OpenCode".into(),
            openai_base_url: Some(openai_base.into()),
            anthropic_base_url: Some(anthropic_base.into()),
            usage_creds: None,
            quota_window_keeper: None,
            keeper_schedule: None,
        });
        cfg.models.push(Model {
            id: "m_oc".into(),
            provider_id: "oc".into(),
            source: ModelSource::Manual,
            upstream_model_id: "glm-5.3".into(),
            cooldown_seconds: None,
            fallback_target_model_id: None,
            ..Default::default()
        });
        cfg.profiles.push(Profile {
            id: "p".into(),
            name: "glm-5.3".into(),
            aliases: vec![],
            backing_model_id: "m_oc".into(),
            ..Default::default()
        });
        let secrets = SecretStoreHandle::new(Arc::new(MemoryStore::default()), BackendKind::Keyring);
        secrets.set_key("oc", "sk-oc").unwrap();
        Arc::new(AppStateInner {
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
        })
    }

    #[tokio::test]
    async fn anthropic_edge_forwards_client_headers_verbatim() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"x","model":"glm-5.3","role":"assistant","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}),
            ))
            .mount(&mock)
            .await;

        let app = build_router(opengo_state(&mock.uri(), &mock.uri()).await);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .header("anthropic-beta", "claude-code-20250219")
                    .header("x-claude-code-session-id", "conv-abc")
                    .header("accept-encoding", "gzip")
                    .header("authorization", "Bearer local")
                    .body(Body::from(
                        serde_json::json!({"model":"glm-5.3","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let r = &mock.received_requests().await.unwrap()[0];
        let get = |n: &str| r.headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or("");
        assert_eq!(get("anthropic-beta"), "claude-code-20250219"); // 原样转发
        assert_eq!(get("x-claude-code-session-id"), "conv-abc"); // 原样转发
        assert!(r.headers.get("x-opencode-session").is_none()); // 规则 1:不重复注入
        assert_eq!(get("accept-encoding"), "identity"); // 覆写
        assert_eq!(get("authorization").to_lowercase(), "bearer sk-oc"); // 替换
        // 不双写(brief 原稿用 get(..).len(),那是 HeaderValue 字节长度而非条目数)
        assert_eq!(r.headers.get_all("authorization").iter().count(), 1);
        assert!(r.headers.get("content-length").is_some()); // reqwest 重生成
    }

    #[tokio::test]
    async fn opencodego_injects_session_header_when_client_has_none() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"id":"x","model":"glm-5.3","role":"assistant","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}),
            ))
            .mount(&mock)
            .await;

        let app = build_router(opengo_state(&mock.uri(), &mock.uri()).await);
        let req = serde_json::json!({"model":"glm-5.3","max_tokens":16,"messages":[{"role":"user","content":"hi"}]});
        let mut first = None;
        for _ in 0..2 {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/messages")
                        .header("content-type", "application/json")
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let sess = mock.received_requests().await.unwrap().last().unwrap()
                .headers.get("x-opencode-session")
                .and_then(|v| v.to_str().ok()).unwrap().to_string();
            match &first { None => first = Some(sess), Some(p) => assert_eq!(*p, sess) } // 同对话稳定
        }
    }

    #[tokio::test]
    async fn response_headers_forwarded_to_client() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("anthropic-ratelimit-requests-limit", "100")
                    .insert_header("x-request-id", "req_9")
                    .insert_header("transfer-encoding", "chunked") // 应被剥
                    .set_body_json(
                        serde_json::json!({"id":"x","model":"glm-5.3","role":"assistant","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}),
                    ),
            )
            .mount(&mock)
            .await;

        let app = build_router(opengo_state(&mock.uri(), &mock.uri()).await);
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"model":"glm-5.3","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let h = resp.headers();
        assert_eq!(h.get("anthropic-ratelimit-requests-limit").unwrap(), "100");
        assert_eq!(h.get("x-request-id").unwrap(), "req_9");
        assert!(h.get("transfer-encoding").is_none());
    }
}
