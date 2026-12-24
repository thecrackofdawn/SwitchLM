//! Anthropic MCP 块的请求体兼容改写(spec 2026-12-21 §3.5)。
//!
//! Claude Code 会把 MCP 工具调用以 `mcp_tool_use` / `mcp_tool_result` 块回放进 `messages` 历史
//! (智谱的 Anthropic 端点会产出并接受这两种块)。部分厂商的 Anthropic 兼容端点不认识它们,
//! 整个请求直接被拒【实测 2026-12-24,最小请求体】:
//!
//! | vendor | 结果 |
//! |---|---|
//! | `opencodego` | 8 个模型全 400:deepseek 系在网关翻译层拒(`requires a native Anthropic Messages target`),claude / qwen / minimax 系过了网关后被各自上游拒 |
//! | `deepseek` | 自家 `/anthropic` 端点 422:`unknown variant mcp_tool_use` |
//!
//! 两家把同样的块换成普通 `tool_use` / `tool_result` 后均 200——被拒的只是块类型。
//!
//! 处理:仅对上表厂商、且请求体确实含这两种块时,在**副本**上把每个块原位替换成一个 `text`
//! 块(调用写工具名 + 参数,结果写返回文本),其余内容、顺序、消息角色一律不动。选原位替换成
//! text 而不是改成 `tool_use` / `tool_result`:CC 回放的真实形状里 `mcp_tool_result` 与
//! `mcp_tool_use` 同处一条 assistant 消息、与 thinking 块交错,且工具往往已不在 `tools` 声明里,
//! 改成结构化工具块需要重排消息并触发配对 / 签名校验;text 在任何位置都合法。
//!
//! 入站原始请求(`dispatch` 的 `req`)永不被改写:回退链每一跳按该跳厂商各自决定,回落到智谱等
//! 支持厂商时发出去的仍是原始块。

use serde_json::{json, Value};

/// 改写结果:请求体副本 + 被替换的块数(只进日志)。
#[derive(Debug)]
pub(crate) struct Normalized {
    /// 改写后的请求体。只有 `messages[*].content[*]` 里的 MCP 块被换成 text,其余与入站一致。
    pub(crate) body: Value,
    /// 被替换的块数(`mcp_tool_use` + `mcp_tool_result`)。
    pub(crate) blocks: usize,
}

/// 实测会拒绝 MCP 块的厂商(证据见模块文档)。往这里加厂商前必须先用最小请求体实测:
/// 对支持这两种块的厂商改写,等于无故改动一个能正常工作的请求。
fn vendor_rejects_mcp_blocks(vendor: &str) -> bool {
    matches!(vendor, "opencodego" | "deepseek")
}

fn is_mcp_block(b: &Value) -> bool {
    matches!(b.get("type").and_then(Value::as_str), Some("mcp_tool_use" | "mcp_tool_result"))
}

/// 只看 `messages[*].content[*]` 这一层——CC 回放的真实形状就在这里。
fn contains_mcp_blocks(req: &Value) -> bool {
    req.get("messages")
        .and_then(Value::as_array)
        .is_some_and(|msgs| {
            msgs.iter()
                .filter_map(|m| m.get("content"))
                .filter_map(Value::as_array)
                .any(|blocks| blocks.iter().any(is_mcp_block))
        })
}

/// `[MCP tool call] server=<server_name> name=<name> id=<id>` + 换行 + `input=<参数 JSON>`。
/// 字段缺失就省掉对应那段,不编造。
fn flatten_tool_use(b: &Value) -> String {
    let mut head = String::from("[MCP tool call]");
    for (label, key) in [("server", "server_name"), ("name", "name"), ("id", "id")] {
        if let Some(v) = b.get(key).and_then(Value::as_str) {
            head.push_str(&format!(" {label}={v}"));
        }
    }
    match b.get("input") {
        Some(input) => format!("{head}\ninput={input}"),
        None => head,
    }
}

/// `[MCP tool result] id=<tool_use_id>[ is_error=true]` + 换行 + 返回内容。
/// content 是字符串则原样;是块数组则 text 块取文本、其余块整块序列化成一行,逐行拼接。
fn flatten_tool_result(b: &Value) -> String {
    let mut head = String::from("[MCP tool result]");
    if let Some(id) = b.get("tool_use_id").and_then(Value::as_str) {
        head.push_str(&format!(" id={id}"));
    }
    if b.get("is_error").and_then(Value::as_bool) == Some(true) {
        head.push_str(" is_error=true");
    }
    let content = match b.get("content").filter(|c| !c.is_null()) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|blk| match blk.get("text").and_then(Value::as_str) {
                Some(t) => t.to_string(),
                None => blk.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    if content.is_empty() { head } else { format!("{head}\n{content}") }
}

/// 仅当 `vendor` 实测拒绝 MCP 块、且请求体确实含这类块时,返回把每个块原位换成 text 的
/// 请求体副本;其余情况 `None`(调用方沿用入站原始请求)。入站 `req` 只读,不被改写。
pub(crate) fn normalize(vendor: &str, req: &Value) -> Option<Normalized> {
    if !vendor_rejects_mcp_blocks(vendor) || !contains_mcp_blocks(req) {
        return None;
    }
    let mut body = req.clone();
    let mut blocks = 0usize;
    for msg in body.get_mut("messages")?.as_array_mut()? {
        let Some(Value::Array(content)) = msg.get_mut("content") else { continue };
        for b in content {
            let flattened = match b.get("type").and_then(Value::as_str) {
                Some("mcp_tool_use") => flatten_tool_use(b),
                Some("mcp_tool_result") => flatten_tool_result(b),
                _ => continue,
            };
            *b = json!({ "type": "text", "text": flattened });
            blocks += 1;
        }
    }
    (blocks > 0).then_some(Normalized { body, blocks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 一段带 MCP 历史的 Anthropic 请求,形状照抄 CC 回放的真实请求(req 8da7,2026-12-24):
    /// `mcp_tool_use` 与 `mcp_tool_result` 成对出现在同一条 assistant 消息里,与 thinking /
    /// text / tool_use 交错,且 `webReader` 不在 `tools` 声明里。
    fn cc_history() -> Value {
        json!({
            "model": "glm-5.4", "max_tokens": 32000, "stream": true,
            "system": [{"type": "text", "text": "sys"}],
            "tools": [{"name": "Bash", "description": "d", "input_schema": {"type": "object"}}],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "look it up"}]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "plan", "signature": "sig"},
                    {"type": "text", "text": "fetching"},
                    {"type": "mcp_tool_use", "id": "call_d1f6", "name": "webReader",
                     "server_name": "web_reader", "input": {"url": "https://example.com"}},
                    {"type": "mcp_tool_result", "tool_use_id": "call_d1f6", "is_error": false,
                     "content": [{"type": "text", "text": "{\"title\":\"Example\"}"}]},
                    {"type": "text", "text": "done"},
                    {"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {"command": "ls"}}
                ]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "a.txt"}]}
            ]
        })
    }

    /// 回归保护:只有实测拒绝的厂商才改写。智谱会产出并接受这两种块,对它改写等于无故
    /// 改动一个能正常工作的请求(还会打掉提示词缓存前缀)。
    #[test]
    fn vendors_not_verified_to_reject_are_left_untouched() {
        for vendor in ["zhipu", "volcengine-coding", "qianwen-token", "opencode", ""] {
            assert!(normalize(vendor, &cc_history()).is_none(), "vendor {vendor:?} must not be rewritten");
        }
    }

    /// 命中厂商改写,未命中不改。
    #[test]
    fn verified_vendors_are_rewritten() {
        for vendor in ["opencodego", "deepseek"] {
            let n = normalize(vendor, &cc_history()).unwrap_or_else(|| panic!("vendor {vendor:?} must be rewritten"));
            assert_eq!(n.blocks, 2);
        }
    }

    /// 不含 MCP 块的请求走原路(返回 None,调用方沿用入站 req,不产生副本)。
    #[test]
    fn request_without_mcp_blocks_is_left_untouched() {
        let plain = json!({"messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "Bash", "input": {}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "ok"}]}
        ]});
        assert!(normalize("opencodego", &plain).is_none());
        assert!(normalize("opencodego", &json!({"model": "m"})).is_none());
    }

    /// 两个块各自原位变成 text;兄弟块、顺序、其余顶层字段、入站原件全部不动。
    #[test]
    fn flattens_both_blocks_in_place_and_keeps_everything_else() {
        let req = cc_history();
        let n = normalize("opencodego", &req).unwrap();
        let content = n.body["messages"][1]["content"].as_array().unwrap();

        let types: Vec<&str> = content.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(types, ["thinking", "text", "text", "text", "text", "tool_use"]);
        assert_eq!(content[2], json!({"type": "text", "text":
            "[MCP tool call] server=web_reader name=webReader id=call_d1f6\ninput={\"url\":\"https://example.com\"}"}));
        assert_eq!(content[3], json!({"type": "text", "text":
            "[MCP tool result] id=call_d1f6\n{\"title\":\"Example\"}"}));

        let orig = &req["messages"][1]["content"];
        for (i, o) in [(0, 0), (1, 1), (4, 4), (5, 5)] {
            assert_eq!(content[i], orig[o], "sibling block {i} must be untouched");
        }
        for key in ["model", "max_tokens", "stream", "system", "tools"] {
            assert_eq!(n.body[key], req[key], "top-level {key} must be untouched");
        }
        assert_eq!(n.body["messages"][0], req["messages"][0]);
        assert_eq!(n.body["messages"][2], req["messages"][2]);
        // 入站原件仍是原始块(回落到智谱那一跳要原样发出去)。
        assert_eq!(req["messages"][1]["content"][2]["type"], "mcp_tool_use");
        assert_eq!(req["messages"][1]["content"][3]["type"], "mcp_tool_result");
    }

    /// 结果块的三种 content 形状 + 出错标记。
    #[test]
    fn flattens_tool_result_from_string_array_and_error_variants() {
        let req = json!({"messages": [{"role": "user", "content": [
            {"type": "mcp_tool_result", "tool_use_id": "r1", "is_error": true, "content": "boom"},
            {"type": "mcp_tool_result", "content": [
                {"type": "text", "text": "A"},
                {"type": "image", "data": "AAA"},
                {"type": "text", "text": "B"}
            ]},
            {"type": "mcp_tool_result", "tool_use_id": "r3", "is_error": false, "content": "ok"}
        ]}]});
        let n = normalize("deepseek", &req).unwrap();
        let texts: Vec<String> = n.body["messages"][0]["content"]
            .as_array().unwrap().iter()
            .map(|b| b["text"].as_str().unwrap().to_string()).collect();
        assert_eq!(n.blocks, 3);
        assert_eq!(texts[0], "[MCP tool result] id=r1 is_error=true\nboom");
        assert_eq!(texts[2], "[MCP tool result] id=r3\nok");
        // 数组 content:text 块取文本,非 text 块整块序列化成一行 JSON(键序随 serde_json 特性,
        // 故按 JSON 值相等断言)。
        let lines: Vec<&str> = texts[1].lines().collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(&lines[..2], &["[MCP tool result]", "A"]);
        assert_eq!(lines[3], "B");
        assert_eq!(serde_json::from_str::<Value>(lines[2]).unwrap(), json!({"type": "image", "data": "AAA"}));
    }

    /// 字段缺失 / content 为 null / 非数组 content:不 panic,写出能读的文本或干脆不改。
    #[test]
    fn tolerates_missing_fields_and_non_block_content() {
        let req = json!({"messages": [{"role": "assistant", "content": [
            {"type": "mcp_tool_use"},
            {"type": "mcp_tool_use", "input": {"a": 1}},
            {"type": "mcp_tool_result"},
            {"type": "mcp_tool_result", "content": null}
        ]}]});
        let n = normalize("opencodego", &req).unwrap();
        let texts: Vec<&str> = n.body["messages"][0]["content"]
            .as_array().unwrap().iter()
            .map(|b| b["text"].as_str().unwrap()).collect();
        assert_eq!(n.blocks, 4);
        assert_eq!(texts, ["[MCP tool call]", "[MCP tool call]\ninput={\"a\":1}", "[MCP tool result]", "[MCP tool result]"]);

        // content 是纯字符串 / messages 不是数组:没有块可改。
        assert!(normalize("opencodego", &json!({"messages": [{"role": "user", "content": "hi"}]})).is_none());
        assert!(normalize("opencodego", &json!({"messages": "oops"})).is_none());
    }

    // ---- router 级:真实 dispatch + 回退链,上游用 wiremock,断言上游实际收到的请求体 ----

    use crate::config::*;
    use crate::proxy::health::FakeClock;
    use crate::proxy::server::build_router;
    use crate::proxy::{AppState, AppStateInner};
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const CALL_TEXT: &str = "[MCP tool call] server=web_reader name=webReader id=call_d1f6\ninput={\"url\":\"https://example.com\"}";
    const RESULT_TEXT: &str = "[MCP tool result] id=call_d1f6\n{\"title\":\"Example\"}";

    /// 回退链 m_a -> m_b:两个模型各在自己的 provider 上,profile "glm-5.2" -> m_a。
    struct Upstream {
        vendor: &'static str,
        openai: Option<String>,
        anthropic: Option<String>,
    }

    async fn chain_state(a: Upstream, b: Option<Upstream>) -> AppState {
        let mut cfg = AppConfig::default();
        let secrets = SecretStoreHandle::new(Arc::new(MemoryStore::default()), BackendKind::Keyring);
        let provider = |id: &str, u: &Upstream| Provider {
            id: id.into(), vendor: u.vendor.into(), display_name: u.vendor.into(),
            openai_base_url: u.openai.clone(), anthropic_base_url: u.anthropic.clone(),
            usage_creds: None, quota_window_keeper: None, keeper_schedule: None,
        };
        let model = |id: &str, provider_id: &str, fb: Option<&str>| Model {
            id: id.into(), provider_id: provider_id.into(), source: ModelSource::Manual,
            upstream_model_id: id.into(), cooldown_seconds: Some(300),
            fallback_target_model_id: fb.map(String::from), retry_count: 0, retry_delay_secs: 5,
            ..Default::default()
        };
        cfg.providers.push(provider("pa", &a));
        cfg.models.push(model("m_a", "pa", b.as_ref().map(|_| "m_b")));
        secrets.set_key("pa", "sk-test").unwrap();
        if let Some(b) = &b {
            cfg.providers.push(provider("pb", b));
            cfg.models.push(model("m_b", "pb", None));
            secrets.set_key("pb", "sk-test").unwrap();
        }
        cfg.profiles.push(Profile {
            id: "p".into(), name: "glm-5.2".into(), aliases: vec![],
            backing_model_id: "m_a".into(), ..Default::default()
        });
        Arc::new(AppStateInner {
            config: tokio::sync::RwLock::new(cfg),
            catalog: Default::default(),
            secrets,
            health: Default::default(),
            clock: Arc::new(FakeClock::new(1000)),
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

    /// 客户端(Claude Code)发来的带 MCP 历史的请求。
    fn anthropic_mcp_post(stream: bool) -> Request<Body> {
        let mut body = cc_history();
        body["model"] = json!("glm-5.2");
        body["stream"] = json!(stream);
        Request::builder()
            .method("POST")
            .uri("/v1/messages")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn drain(resp: axum::http::Response<Body>) {
        let _ = resp.into_body().collect().await.unwrap().to_bytes();
    }

    async fn upstream_body(mock: &MockServer, i: usize) -> Value {
        let reqs = mock.received_requests().await.unwrap();
        serde_json::from_slice(&reqs[i].body).unwrap()
    }

    /// 翻译后的 OpenAI 请求里那条 assistant 消息的 content(按角色找:前面还有一条 system)。
    fn openai_assistant_text(body: &Value) -> &str {
        body["messages"].as_array().unwrap()
            .iter().find(|m| m["role"] == "assistant").unwrap()["content"].as_str().unwrap()
    }

    fn anthropic_ok() -> Value {
        json!({
            "id": "m1", "content": [{"type": "text", "text": "OK"}],
            "usage": {"input_tokens": 1, "output_tokens": 1}
        })
    }

    async fn mount_anthropic_ok(mock: &MockServer, status: u16) {
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(ResponseTemplate::new(status).set_body_json(anthropic_ok()))
            .mount(mock)
            .await;
    }

    fn assert_flattened(body: &Value, ctx: &str) {
        assert!(!body.to_string().contains("mcp_tool"), "{ctx}: no mcp block may reach upstream");
        assert_eq!(body["messages"][1]["content"][2]["text"], CALL_TEXT, "{ctx}");
        assert_eq!(body["messages"][1]["content"][3]["text"], RESULT_TEXT, "{ctx}");
    }

    /// 实测拒绝的两家厂商:Anthropic 透传(非流式)上游收不到 mcp 块,收到的是压平文本。
    #[tokio::test]
    async fn passthrough_non_stream_flattens_mcp_blocks_for_verified_vendors() {
        for vendor in ["opencodego", "deepseek"] {
            let mock = MockServer::start().await;
            mount_anthropic_ok(&mock, 200).await;
            let state = chain_state(Upstream { vendor, openai: None, anthropic: Some(mock.uri()) }, None).await;
            let resp = build_router(state).oneshot(anthropic_mcp_post(false)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "vendor {vendor}");
            drain(resp).await;
            assert_flattened(&upstream_body(&mock, 0).await, vendor);
        }
    }

    /// 同上,流式透传走的是另一处构建点(`send_stream`)。
    #[tokio::test]
    async fn passthrough_stream_flattens_mcp_blocks() {
        let mock = MockServer::start().await;
        let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n\
                   event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"OK\"}}\n\n\
                   event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_bytes(sse.as_bytes().to_vec()))
            .mount(&mock).await;
        let state = chain_state(Upstream { vendor: "opencodego", openai: None, anthropic: Some(mock.uri()) }, None).await;
        let resp = build_router(state).oneshot(anthropic_mcp_post(true)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        drain(resp).await;
        assert_flattened(&upstream_body(&mock, 0).await, "stream");
    }

    /// 回归保护:智谱支持这两种块,发出去的必须是原始块,逐字段不变。
    #[tokio::test]
    async fn zhipu_passthrough_forwards_mcp_blocks_verbatim() {
        let mock = MockServer::start().await;
        mount_anthropic_ok(&mock, 200).await;
        let state = chain_state(Upstream { vendor: "zhipu", openai: None, anthropic: Some(mock.uri()) }, None).await;
        let resp = build_router(state).oneshot(anthropic_mcp_post(false)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        drain(resp).await;
        let body = upstream_body(&mock, 0).await;
        let content = &body["messages"][1]["content"];
        assert_eq!(content[2], json!({"type": "mcp_tool_use", "id": "call_d1f6", "name": "webReader",
            "server_name": "web_reader", "input": {"url": "https://example.com"}}));
        assert_eq!(content[3], json!({"type": "mcp_tool_result", "tool_use_id": "call_d1f6", "is_error": false,
            "content": [{"type": "text", "text": "{\"title\":\"Example\"}"}]}));
    }

    /// 同一条请求先落到 opencodego(上游收到压平文本),限流后回落到智谱——智谱收到的仍是
    /// 原始块:改写只发生在副本上,入站请求没有被"消耗"掉。
    #[tokio::test]
    async fn fallback_to_zhipu_after_opencodego_sends_original_blocks() {
        let mock_a = MockServer::start().await;
        let mock_b = MockServer::start().await;
        mount_anthropic_ok(&mock_a, 429).await;
        mount_anthropic_ok(&mock_b, 200).await;
        let state = chain_state(
            Upstream { vendor: "opencodego", openai: None, anthropic: Some(mock_a.uri()) },
            Some(Upstream { vendor: "zhipu", openai: None, anthropic: Some(mock_b.uri()) }),
        ).await;
        let resp = build_router(state).oneshot(anthropic_mcp_post(false)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        drain(resp).await;

        assert_flattened(&upstream_body(&mock_a, 0).await, "opencodego hop");
        assert_eq!(upstream_body(&mock_b, 0).await["messages"][1]["content"][2]["type"], "mcp_tool_use");
    }

    /// 翻译路径(厂商只配了 OpenAI 端点):压平文本要带进 OpenAI 请求,不再被静默丢弃。
    #[tokio::test]
    async fn translate_non_stream_carries_flattened_mcp_text() {
        for vendor in ["opencodego", "deepseek"] {
            let mock = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/chat/completions"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": "x", "choices": [{"message": {"role": "assistant", "content": "OK"}}],
                    "usage": {"prompt_tokens": 1, "completion_tokens": 1}
                })))
                .mount(&mock).await;
            let state = chain_state(Upstream { vendor, openai: Some(mock.uri()), anthropic: None }, None).await;
            let resp = build_router(state).oneshot(anthropic_mcp_post(false)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK, "vendor {vendor}");
            drain(resp).await;

            let body = upstream_body(&mock, 0).await;
            let assistant = openai_assistant_text(&body);
            assert!(assistant.contains(CALL_TEXT), "vendor {vendor}: {assistant}");
            assert!(assistant.contains(RESULT_TEXT), "vendor {vendor}: {assistant}");
        }
    }

    /// 翻译路径的流式构建点。
    #[tokio::test]
    async fn translate_stream_carries_flattened_mcp_text() {
        let mock = MockServer::start().await;
        let sse = "data: {\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"}}]}\n\n\
                   data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n\
                   data: [DONE]\n\n";
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_bytes(sse.as_bytes().to_vec()))
            .mount(&mock).await;
        let state = chain_state(Upstream { vendor: "deepseek", openai: Some(mock.uri()), anthropic: None }, None).await;
        let resp = build_router(state).oneshot(anthropic_mcp_post(true)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        drain(resp).await;

        let body = upstream_body(&mock, 0).await;
        let assistant = openai_assistant_text(&body);
        assert!(assistant.contains(CALL_TEXT), "{assistant}");
        assert!(assistant.contains(RESULT_TEXT), "{assistant}");
    }
}
