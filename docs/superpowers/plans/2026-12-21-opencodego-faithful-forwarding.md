# opencodego 厂商支持 + 忠实转发层 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 新增 opencodego（OpenCode Go 订阅）厂商完整支持，同时把转发层改为"忠实转发"（默认还原原始请求头，只动必须动的），满足 Go 端点对 `x-opencode-session` 的强制要求。

**Architecture:** 新建 `proxy/forward.rs` 承载全部头处理（过滤/出站构建/响应转发/会话注入）单一职责；`dispatch` 链路穿透 `HeaderMap`；四个出站调用点统一走构建器；opencodego 厂商按既有决策表接入（用量适配器 + catalog + error_adapter 分支 + 前端注册）。

**Tech Stack:** Rust（axum / reqwest(无解压 features) / wiremock / sha2 已有依赖）/ Vue 3 + pnpm。

**Spec:** `docs/superpowers/specs/2026-12-21-opencodego-support-design.md`（实施依据；调研证据在 `dev-reference/opencodego-cc-analysis.md`）

## Global Constraints

- **不逐任务提交**（本仓库工作流：用户发话才提交）。工作区现有无关 WIP（safeguards PowerShell 前端：`ps_ast.rs`、`ps_corpus.rs`、`ps_parser/`、两个 docs 文件、Cargo.toml/lock、`safeguards/mod.rs`）——**绝不动这些文件，绝不 `git add -A`**。本计划不动 `safeguards/mod.rs`。
- 前端一律 `pnpm` / `pnpm exec`，禁 npm。
- **不跑 `cargo fmt`**（手工紧凑风格）；验证用 `cargo clippy`（基线 26 warnings，不得超过）+ `cargo test`。
- 后端测试命令：`cargo test --manifest-path src-tauri/Cargo.toml`（单模块：`cargo test --manifest-path src-tauri/Cargo.toml <模块路径>`）。
- 测试注意事项：wiremock 的 `MockServer` 必须活到最后（提前 drop 释放端口会被并行测试复用）；wiremock 0.6 first-mounted-wins。
- 日志保持记 vendor + upstream 真实模型名（不改现有日志行为）。
- 混合进制：catalog 值为绝对 token 数，照字面存，不做换算。

---

### Task 1: `proxy/forward.rs` — 头过滤与会话头纯函数

**Files:**
- Create: `src-tauri/src/proxy/forward.rs`
- Modify: `src-tauri/src/proxy/mod.rs`（加 `pub(crate) mod forward;`）

**Interfaces:**
- Produces（Task 2/3 依赖，签名精确如下）:
  - `pub(crate) fn filter_client_headers(client: &HeaderMap) -> HeaderMap`
  - `pub(crate) fn session_header_for(vendor: &str, client: &HeaderMap, req: &serde_json::Value) -> Option<(&'static str, String)>`
  - `const SESSION_HEADERS: &[&str]`（`x-opencode-session` / `x-claude-code-session-id` / `x-session-id`）
- `HeaderMap` 用 `axum::http::HeaderMap`（与 `reqwest::header::HeaderMap` 同为 `http` crate 再导出，类型互通）。

- [ ] **Step 1: 写失败测试**（`forward.rs` 底部 `#[cfg(test)] mod tests`）

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    fn hm(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        m
    }

    #[test]
    fn strips_static_hop_by_hop_and_auth() {
        let f = filter_client_headers(&hm(&[
            ("authorization", "Bearer local"),
            ("x-api-key", "k"),
            ("host", "localhost:6950"),
            ("content-length", "12"),
            ("content-encoding", "gzip"),
            ("accept-encoding", "gzip, deflate"),
            ("connection", "keep-alive"),
            ("keep-alive", "timeout=5"),
            ("transfer-encoding", "chunked"),
            ("te", "trailers"),
            ("upgrade", "h2c"),
            ("expect", "100-continue"),
            ("proxy-authorization", "x"),
            ("anthropic-beta", "claude-code-20250219"),
            ("user-agent", "claude-cli/2.1.332"),
        ]));
        assert_eq!(f.len(), 2);
        assert_eq!(f.get("anthropic-beta").unwrap(), "claude-code-20250219");
        assert_eq!(f.get("user-agent").unwrap(), "claude-cli/2.1.332");
        assert!(f.get("authorization").is_none());
        assert!(f.get("accept-encoding").is_none()); // 覆写为 identity 由构建器做
    }

    #[test]
    fn preserves_multi_value_headers() {
        let mut m = hm(&[("x-dup", "a")]);
        m.append(axum::http::HeaderName::from_bytes(b"x-dup").unwrap(), "b".parse().unwrap());
        let f = filter_client_headers(&m);
        let vals: Vec<_> = f.get_all("x-dup").iter().map(|v| v.to_str().unwrap()).collect();
        assert_eq!(vals, vec!["a", "b"]);
    }

    #[test]
    fn strips_connection_named_headers_dynamically() {
        let f = filter_client_headers(&hm(&[
            ("connection", "foo, keep-alive"),
            ("foo", "drop-me"),
            ("bar", "keep-me"),
        ]));
        assert!(f.get("foo").is_none());
        assert_eq!(f.get("bar").unwrap(), "keep-me");
        assert!(f.get("connection").is_none());
    }

    #[test]
    fn session_hash_stable_and_distinct() {
        let a = serde_json::json!({"model":"m","system":"sys","messages":[{"role":"user","content":"hi"}]});
        let b = serde_json::json!({"model":"m","system":"sys","messages":[{"role":"user","content":"hi"}]});
        let c = serde_json::json!({"model":"m","system":"sys","messages":[{"role":"user","content":"other"}]});
        let (ha, hb, hc) = (hash_of(&a), hash_of(&b), hash_of(&c));
        assert_eq!(ha, hb);
        assert_ne!(ha, hc);
        assert!(ha.starts_with("switchlm-"));
        assert_eq!(ha.len(), "switchlm-".len() + 16);
    }

    #[test]
    fn session_header_none_for_other_vendors_or_present_headers() {
        let req = serde_json::json!({"messages":[{"role":"user","content":"hi"}]});
        // 非 opencodego：永不附加
        assert!(session_header_for("zhipu", &HeaderMap::new(), &req).is_none());
        // opencodego 但客户端已带任一识别头：不附加
        for h in ["x-opencode-session", "x-claude-code-session-id", "x-session-id"] {
            let c = hm(&[(h, "abc")]);
            assert!(session_header_for("opencodego", &c, &req).is_none(), "no inject when client sent {h}");
        }
        // opencodego 且缺失：注入
        let (name, value) = session_header_for("opencodego", &HeaderMap::new(), &req).unwrap();
        assert_eq!(name, "x-opencode-session");
        assert!(value.starts_with("switchlm-"));
    }

    #[test]
    fn session_header_anon_fallback_without_messages() {
        let req = serde_json::json!({"model":"m"});
        let (_, value) = session_header_for("opencodego", &HeaderMap::new(), &req).unwrap();
        assert_eq!(value, "switchlm-anon");
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml proxy::forward`
Expected: 编译失败（`filter_client_headers` / `hash_of` / `session_header_for` 未定义）

- [ ] **Step 3: 最小实现**

```rust
//! 出站头的忠实转发（spec 2026-12-21 §3）：默认还原原始请求，只动必须动的。
//! 请求侧：过滤客户端头（剥鉴权/逐跳/失实编码声明，accept-encoding 交由构建器覆写
//! identity）；opencodego 跳缺会话头时补注入。响应侧：转发上游头（见
//! `response_forward_headers`，Task 2）。

use axum::http::{HeaderMap, HeaderName};
use sha2::{Digest, Sha256};

/// 客户端头剥离清单（静态）。`accept-encoding` 在此剥离、由构建器覆写 identity
/// （§3.2：无头时上游可任选编码，而流式窥探/关键字扫描/translate 解析需要明文）。
const STRIP_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "host",
    "content-length",
    "content-encoding",
    "accept-encoding",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "expect",
    "proxy-authorization",
    "proxy-authenticate",
];

/// 被服务端认作会话来源的客户端头（§3.4 规则 1）。三种头单独携带均实测通过
/// opencodego 会话门（2026-12-21 探针）。
const SESSION_HEADERS: &[&str] =
    &["x-opencode-session", "x-claude-code-session-id", "x-session-id"];

pub(crate) fn filter_client_headers(client: &HeaderMap) -> HeaderMap {
    // RFC 7230 §6.1：Connection 值中列出的头名同样是逐跳头。
    let mut dynamic: Vec<String> = Vec::new();
    if let Some(conn) = client.get("connection").and_then(|v| v.to_str().ok()) {
        for part in conn.split(',') {
            let p = part.trim();
            if !p.is_empty() {
                dynamic.push(p.to_ascii_lowercase());
            }
        }
    }
    let mut out = HeaderMap::new();
    for (name, value) in client.iter() {
        let n = name.as_str();
        if STRIP_HEADERS.contains(&n) || dynamic.iter().any(|d| d == n) {
            continue;
        }
        out.append(name, value.clone());
    }
    out
}

/// opencodego 会话头（§3.4）：vendor 非命中、或客户端已带识别头 → None（原样转发即可）；
/// 否则注入 `x-opencode-session`（请求体哈希 → 常量兜底）。其他 vendor 永不附加。
pub(crate) fn session_header_for(
    vendor: &str,
    client: &HeaderMap,
    req: &serde_json::Value,
) -> Option<(&'static str, String)> {
    if vendor != "opencodego" {
        return None;
    }
    if SESSION_HEADERS.iter().any(|h| client.contains_key(*h)) {
        return None;
    }
    let has_content = req
        .get("messages")
        .and_then(|m| m.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false)
        || req.get("system").map(|s| !s.is_null()).unwrap_or(false);
    let value = if has_content {
        conversation_hash(req)
    } else {
        "switchlm-anon".to_string()
    };
    Some(("x-opencode-session", value))
}

/// SHA-256(序列化后的 {system, messages[0]}) 前 16 hex，前缀 `switchlm-`。
/// serde_json 默认 BTreeMap，序列化在本构建内确定；稳定性要求是同边同对话
/// （不要求跨协议边相等）。首条消息全量哈希亚毫秒级，不截断。
fn conversation_hash(req: &serde_json::Value) -> String {
    hash_of(req)
}

fn hash_of(req: &serde_json::Value) -> String {
    let payload = serde_json::json!({
        "s": req.get("system").cloned().unwrap_or(serde_json::Value::Null),
        "m": req.get("messages").and_then(|m| m.get(0)).cloned().unwrap_or(serde_json::Value::Null),
    });
    let digest = Sha256::digest(serde_json::to_vec(&payload).unwrap_or_default());
    format!("switchlm-{digest:x}").chars().take(25).collect()
}
```

并在 `src-tauri/src/proxy/mod.rs` 加：

```rust
pub(crate) mod forward;
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml proxy::forward`
Expected: 6 个测试 PASS（`hash_of` 经 `conversation_hash` 间接使用，测试模块直接引用 `hash_of` 需在 `mod tests` 里 `use super::*;` 已覆盖）

- [ ] **Step 5: clippy 不引入新告警**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning" || true`
Expected: 26（基线不变；`hash_of` 被 `conversation_hash` 包一层是为测试可见性，如 clippy 报 dead_code 则给 `hash_of` 加 `#[cfg(test)]` 可见性处理——即 `conversation_hash` 直接收测试调用，删掉 `hash_of` 中转，测试改调 `conversation_hash`）

---

### Task 2: `build_upstream_request` 出站构建器 + `response_forward_headers`

**Files:**
- Modify: `src-tauri/src/proxy/forward.rs`

**Interfaces:**
- Consumes: Task 1 的 `filter_client_headers` / `session_header_for`
- Produces（Task 3 依赖）:
  - `pub(crate) fn build_upstream_request(vendor: &str, url: &str, body: Vec<u8>, key: &str, client: &HeaderMap, req: &serde_json::Value) -> reqwest::RequestBuilder`
  - `pub(crate) fn response_forward_headers(upstream: &reqwest::header::HeaderMap) -> Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>`（**不含 content-type**——各站点保留既有 content-type 处理：passthrough 用上游的、translate 合成自己的，避免重复追加）

- [ ] **Step 1: 写失败测试**（追加到 `forward.rs` tests）

```rust
    #[tokio::test]
    async fn upstream_request_carries_client_headers_and_overrides() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok":true})))
            .mount(&mock)
            .await;

        let client = filter_client_headers(&hm(&[
            ("anthropic-beta", "claude-code-20250219"),
            ("authorization", "Bearer local"), // 应被替换
            ("accept-encoding", "gzip"),       // 应被覆写 identity
            ("content-type", "application/json"),
        ]));
        let req = serde_json::json!({"model":"m","messages":[{"role":"user","content":"hi"}]});
        let rb = build_upstream_request(
            "zhipu",
            &format!("{}/v1/messages", mock.uri()),
            br#"{"model":"m"}"#.to_vec(),
            "sk-upstream",
            &client,
            &req,
        );
        rb.send().await.unwrap();

        let r = &mock.received_requests().await.unwrap()[0];
        let get = |n: &str| r.headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or("");
        assert_eq!(get("anthropic-beta"), "claude-code-20250219");
        assert_eq!(get("authorization").to_lowercase(), "bearer sk-upstream");
        assert_eq!(get("accept-encoding"), "identity");
        assert_eq!(r.headers.get("authorization").unwrap().len(), 1); // 不双写
        assert_eq!(get("content-type"), "application/json");
    }

    #[tokio::test]
    async fn upstream_request_content_type_fallback_and_session_injection() {
        let mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok":true})))
            .mount(&mock)
            .await;
        let req = serde_json::json!({"model":"m","messages":[{"role":"user","content":"hi"}]});
        // opencodego：客户端无 content-type、无会话头 → 兜底 + 注入
        let rb = build_upstream_request(
            "opencodego", &mock.uri(), b"{}".to_vec(), "k", &HeaderMap::new(), &req,
        );
        rb.send().await.unwrap();
        let r = &mock.received_requests().await.unwrap()[0];
        assert_eq!(r.headers.get("content-type").unwrap(), "application/json");
        assert!(r.headers.get("x-opencode-session").is_some());
    }

    #[test]
    fn response_headers_forward_excludes_strip_and_content_type() {
        let mut hm = reqwest::header::HeaderMap::new();
        hm.insert("content-type", "application/json".parse().unwrap());
        hm.insert("content-length", "10".parse().unwrap());
        hm.insert("transfer-encoding", "chunked".parse().unwrap());
        hm.insert("x-request-id", "req_1".parse().unwrap());
        hm.insert("anthropic-ratelimit-requests-limit", "100".parse().unwrap());
        hm.insert("connection", "close".parse().unwrap());
        let out = response_forward_headers(&hm);
        let names: Vec<_> = out.iter().map(|(n, _)| n.as_str().to_string()).collect();
        assert_eq!(names, vec!["x-request-id", "anthropic-ratelimit-requests-limit"]);
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml proxy::forward`
Expected: 编译失败（`build_upstream_request` / `response_forward_headers` 未定义）

- [ ] **Step 3: 最小实现**（追加到 `forward.rs`）

```rust
/// 出站请求构建器（§3.2）：过滤后的客户端头为基础 → 鉴权替换为 `Authorization: Bearer`
/// （客户端鉴权头已在 filter 阶段剥掉，这里只写一次）→ accept-encoding 覆写 identity →
/// content-type 缺失兜底 → opencodego 会话头注入。
pub(crate) fn build_upstream_request(
    vendor: &str,
    url: &str,
    body: Vec<u8>,
    key: &str,
    client: &HeaderMap,
    req: &serde_json::Value,
) -> reqwest::RequestBuilder {
    let mut rb = reqwest::Client::new().post(url);
    for (name, value) in client.iter() {
        rb = rb.header(name, value.clone());
    }
    rb = rb.header("authorization", format!("Bearer {key}"));
    rb = rb.header("accept-encoding", "identity");
    if client.get("content-type").is_none() {
        rb = rb.header("content-type", "application/json");
    }
    if let Some((name, value)) = session_header_for(vendor, client, req) {
        rb = rb.header(name, value);
    }
    rb.body(body)
}

/// 响应侧剥离清单（§3.3）：逐跳头 + content-length。content-type 不在此转发——
/// 各响应构造点保留既有 content-type 逻辑（passthrough 取上游的、translate 合成的）。
const RESPONSE_STRIP: &[&str] = &[
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "content-length",
    "content-type",
];

pub(crate) fn response_forward_headers(
    upstream: &reqwest::header::HeaderMap,
) -> Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)> {
    let mut dynamic: Vec<String> = Vec::new();
    if let Some(conn) = upstream.get("connection").and_then(|v| v.to_str().ok()) {
        for part in conn.split(',') {
            let p = part.trim();
            if !p.is_empty() {
                dynamic.push(p.to_ascii_lowercase());
            }
        }
    }
    upstream
        .iter()
        .filter(|(n, _)| {
            let name = n.as_str();
            !RESPONSE_STRIP.contains(&name) && !dynamic.iter().any(|d| d == name)
        })
        .map(|(n, v)| (n.clone(), v.clone()))
        .collect()
}
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml proxy::forward`
Expected: 9 个测试 PASS

- [ ] **Step 5: clippy 基线**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning" || true`
Expected: 26

---

### Task 3: dispatch 链路穿透 + 四出站点接入构建器 + 响应头转发

**Files:**
- Modify: `src-tauri/src/proxy/dispatch.rs`（签名穿透 + 4 出站点 + 5 响应构造点）
- Modify: `src-tauri/src/proxy/anthropic_edge.rs:9-14`、`src-tauri/src/proxy/openai_edge.rs:9-14`（提取 `HeaderMap`）
- Modify: `src-tauri/src/proxy/safeguards/mod.rs:340`、`:345`（`anthropic_passthrough` / `translate_via_openai_capped` 调用点传空头）
- Test: `src-tauri/src/proxy/anthropic_edge.rs`（router 级端到端测试）

**Interfaces:**
- Consumes: Task 2 的 `build_upstream_request` / `response_forward_headers` / `filter_client_headers`
- Produces: `pub async fn dispatch(state: AppState, body: Bytes, protocol: ClientProtocol, client: HeaderMap) -> Result<Response<Body>, ProxyError>`（签名变更；内部穿透均为 `&HeaderMap` 参数）

穿透链（每层加参数 `client: &HeaderMap`，只透传不改内容）：
`dispatch` → `dispatch_non_stream` / `dispatch_stream` → `attempt_with_retry` → `select_and_call` / `stream_attempt` → `send_stream` / `openai_passthrough` / `anthropic_passthrough` / `translate_via_openai` / `translate_via_openai_capped` / `translate_openai`

- [ ] **Step 1: 写失败测试**（加到 `anthropic_edge.rs` 的 `mod tests`，fixture 复用本文件既有 `test_state` 模式——见 Task 3 Step 5 的 fixture 变体）

```rust
    // opencodego fixture：把 test_state 的 provider/vendor 换成 opencodego、双 base_url 指向 mock。
    async fn opengo_state(openai_base: &str, anthropic_base: &str) -> AppState {
        // 同 test_state，但：Provider { id: "oc", vendor: "opencodego",
        //   openai_base_url: Some(openai_base.into()), anthropic_base_url: Some(anthropic_base.into()) }
        // secrets.set_key("oc", "sk-oc")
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
        assert_eq!(get("anthropic-beta"), "claude-code-20250219");           // 原样转发
        assert_eq!(get("x-claude-code-session-id"), "conv-abc");            // 原样转发
        assert!(r.headers.get("x-opencode-session").is_none());             // 规则 1：不重复注入
        assert_eq!(get("accept-encoding"), "identity");                     // 覆写
        assert_eq!(get("authorization").to_lowercase(), "bearer sk-oc");    // 替换
        assert_eq!(r.headers.get("authorization").unwrap().len(), 1);
        assert!(r.headers.get("content-length").is_some());                 // reqwest 重生成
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
            match first { None => first = Some(sess), Some(p) => assert_eq!(p, sess) } // 同对话稳定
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
```

注：`wiremock` 的 `insert_header` 方法名为 `insert_header`（wiremock 0.6 `ResponseTemplate::insert_header`）。

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml proxy::anthropic_edge`
Expected: 编译失败（`opengo_state` 未定义、dispatch 签名尚无 `client` 参数——Step 3 先补 fixture 与签名）

- [ ] **Step 3: 实现穿透与替换**

3a. `anthropic_edge.rs` / `openai_edge.rs`（两文件同型）：

```rust
use axum::http::HeaderMap;
use crate::proxy::forward;

pub async fn messages(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response<Body>, ProxyError> {
    dispatch(state, body, ClientProtocol::Anthropic, forward::filter_client_headers(&headers)).await
}
```
（openai_edge 同型：`ClientProtocol::OpenAI`、`chat_completions`）

3b. `dispatch.rs` 签名与透传（每处只加参数、传引用）：
- `pub async fn dispatch(state, body, protocol, client: HeaderMap)`；`client: HeaderMap` → 内部以 `&client` 传给两个 walk。
- `dispatch_non_stream(..., client: &HeaderMap)`、`dispatch_stream(..., client: &HeaderMap)` → `attempt_with_retry(..., client)`。
- `attempt_with_retry(..., client: &HeaderMap)` → `select_and_call(snap, req, protocol, echo_model, key, client)` / `stream_attempt(snap, req, path, key, echo_model, req_id, &mut stream_sink, client)`。
- `select_and_call(..., client: &HeaderMap)` → 三个内部分支透传。
- `stream_attempt(..., client: &HeaderMap)` → `send_stream(snap, req, path, key, client)`；`translate_stream_commit` 新增参数 `fwd: Vec<(reqwest::header::HeaderName, reqwest::header::HeaderValue)>`。
- `send_stream(..., client: &HeaderMap)`：末尾构建改为

```rust
    Ok(crate::proxy::forward::build_upstream_request(
        &snap.vendor, &url, body, key, client, req,
    )
    .send()
    .await
    .map_err(|e| fmt_send_error(&e))?)
```

- `openai_passthrough(base_url, upstream_model_id, req, key, echo_model, vendor, client: &HeaderMap)`：构建段换成

```rust
    let resp = crate::proxy::forward::build_upstream_request(
        vendor, &url, serde_json::to_vec(&fwd).unwrap_or_default(), key, client, req,
    )
    .send()
    .await
    .map_err(|e| ProxyError::Upstream(fmt_send_error(&e)))?;
```

响应段（在 `let ct = resp.headers()...` 同处先捕获转发头，body 消费前）：

```rust
    let fwd_headers = crate::proxy::forward::response_forward_headers(resp.headers());
    let ct = resp.headers().get("content-type").cloned();
    ...
    let mut out = Response::builder().status(status);
    if let Some(ct) = ct { out = out.header("content-type", ct); }
    for (n, v) in fwd_headers { out = out.header(n, v); }
```

- `anthropic_passthrough(..., client: &HeaderMap)`：同上两段（构建段 + 响应段 `Response::builder().status(status).header("content-type","application/json")` 后加 `for (n, v) in fwd_headers { out = out.header(n, v); }`——需把 builder 先绑定 `let mut out = ...` 再 body）。
- `translate_openai(..., client: &HeaderMap)`：构建段同上；响应段同型（content-type 保持既有 `application/json` 固定写法）。
- `translate_via_openai` / `translate_via_openai_capped`：签名加 `client: &HeaderMap` 透传给 `translate_openai`。
- `stream_attempt`：在 `let upstream_status = resp.status();` 前捕获 `let fwd_headers = response_forward_headers(resp.headers());`；非 2xx 转发点（612-614）与 2xx passthrough 点（652-654）加 `for (n, v) in &fwd_headers { out = out.header(n, v.clone()); }`（两处都需先把 builder 绑成 `let mut out`）；Translate 分支调 `translate_stream_commit(resp.bytes_stream(), echo_model.to_string(), &vendor, sink, fwd_headers)`。
- `translate_stream_commit`：签名加 `fwd`，最终 200 响应（825-829）在 content-type 之后 `for (n, v) in fwd { ... }`；`empty_sse_response` 分支无上游头可带，不传。
- `dispatch.rs` 顶部 `use crate::proxy::forward::{build_upstream_request, response_forward_headers};`（或全路径，按文件既有风格）。

3c. `safeguards/mod.rs:340` 与 `:345`：调用末尾追加 `&HeaderMap::new()`（判定通道是内部合成请求，无客户端头可转发）。

3d. 既有测试机械更新：跑 `cargo test --manifest-path src-tauri/Cargo.toml` 看编译错误，逐个补 `HeaderMap::new()`（直接调 `dispatch` 的传 `axum::http::HeaderMap::new()`；直接调 passthrough/translate 的传 `&HeaderMap::new()`）。**例外**：断言上游收到"只有 bearer + content-type"的既有测试（如 openai_edge.rs 的 auth 断言）改为断言"包含 bearer"而非"仅含两头"。

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml proxy`
Expected: 全部 PASS（含 3 个新端到端测试 + 全部既有测试）

- [ ] **Step 5: clippy 基线**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning" || true`
Expected: 26

---

### Task 4: error_adapter opencodego 分支

**Files:**
- Modify: `src-tauri/src/proxy/error_adapter.rs:12-15`（status 分支）与 `:37-79`（`rate_limit_in_json` 的 vendor arm）

**Interfaces:**
- Consumes: 既有 `is_rate_limit_error(vendor, status, body)` 签名不变
- Produces: opencodego —— `402 → true`；body 任一信封 `error.type == "EntitlementError"` → true；`MissingSessionID` → false（透传不熔断）

- [ ] **Step 1: 写失败测试**（加到 error_adapter.rs tests）

```rust
    #[test]
    fn opencodego_402_balance_is_rate_limit() {
        assert!(is_rate_limit_error("opencodego", Some(402), r#"{"error":{"message":"Insufficient balance"}}"#));
    }

    #[test]
    fn opencodego_entitlement_error_is_rate_limit_both_envelopes() {
        // Console 原生信封（usage 端点形状）
        assert!(is_rate_limit_error(
            "opencodego", Some(403),
            r#"{"type":"error","error":{"type":"EntitlementError","message":"OpenCode Go subscription required."}}"#,
        ));
        // OpenAI 风格信封
        assert!(is_rate_limit_error(
            "opencodego", Some(403),
            r#"{"error":{"type":"EntitlementError","message":"Model not enabled"}}"#,
        ));
    }

    #[test]
    fn opencodego_missing_session_id_is_not_rate_limit() {
        // 我方注入缺陷不该熔断/兜底——透传直显（spec §4.3）
        assert!(!is_rate_limit_error(
            "opencodego", Some(400),
            r#"{"type":"error","error":{"type":"MissingSessionID","message":"Request is missing x-opencode-session and cannot be routed efficiently. Please see https://opencode.ai/docs/console/go/#where-can-i-use-it"}}"#,
        ));
    }

    #[test]
    fn opencodego_plain_auth_error_is_not_rate_limit() {
        assert!(!is_rate_limit_error(
            "opencodego", Some(401),
            r#"{"error":{"type":"authentication_error","message":"OpenCode Go requires an API key"}}"#,
        ));
    }
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml proxy::error_adapter`
Expected: 4 个新测试 FAIL

- [ ] **Step 3: 最小实现**

`is_rate_limit_error` 里（紧随 deepseek 402 分支）：

```rust
    // OpenCode Go PAYG 余额不足（同 DeepSeek 402 语义：余额耗尽该切走）。spec §4.3。
    if vendor == "opencodego" && status == Some(402) {
        return true;
    }
```

`rate_limit_in_json` 的 `match vendor` 加 arm（`_ => {}` 前）：

```rust
        "opencodego" => {
            // 403 EntitlementError：key 无 Go 订阅/模型未启用 —— 该 key 无法服务，切 fallback
            // 合理（spec §4.3）。两种信封都扫：Console 原生 {"type":"error","error":{…}} 与
            // OpenAI 风格 {"error":{…}} 的 error.type 路径相同。
            let et = v.get("error").and_then(|e| e.get("type")).and_then(|t| t.as_str());
            if et == Some("EntitlementError") {
                return true;
            }
            // MissingSessionID / authentication_error 等落回通用关键字扫描（均不命中）。
        }
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml proxy::error_adapter`
Expected: 全部 PASS

---

### Task 5: `usage/opencodego.rs` 用量适配器 + 注册

**Files:**
- Create: `src-tauri/src/usage/opencodego.rs`
- Modify: `src-tauri/src/usage/mod.rs`（`mod opencodego;` + `usage_provider_for` 注册 `"opencodego"`）
- Modify: `src/lib/selectLabel.ts:73`（`USAGE_SUPPORTED_VENDORS` 加 `"opencodego"`）

**Interfaces:**
- Consumes: `UsageProvider` trait（`query(api_key, usage_creds, base_url)`）、`QuotaTier`、`TIER_FIVE_HOUR/TIER_WEEKLY_LIMIT/TIER_MONTHLY`（tiers.rs）、`snapshot_from_tiers`、`extract_reset_time`
- Produces: `pub struct OpencodegoUsageProvider;` 注册进 `usage_provider_for`（`"opencodego" => Some(...)`）

- [ ] **Step 1: 写失败测试**

```rust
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
            .query(Some("oc_sk_test"), None, "https://opencode.ai/inference/go/openai/v1")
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
        let err = OpencodegoUsageProvider.query(Some("k"), None, "https://opencode.ai/inference/go/openai/v1").await.unwrap_err();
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
            let err = OpencodegoUsageProvider.query(Some("bad"), None, "https://opencode.ai/inference/go/openai/v1").await.unwrap_err();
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
        let err = OpencodegoUsageProvider.query(Some("k"), None, "https://opencode.ai/inference/go/openai/v1").await.unwrap_err();
        assert!(matches!(err, UsageError::Parse(_)));
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml usage::opencodego`
Expected: 编译失败（模块不存在）

- [ ] **Step 3: 最小实现**（`usage/opencodego.rs` 全文）

```rust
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
```

`usage/mod.rs`：模块声明区加 `pub mod opencodego;`（与既有 `pub mod deepseek;` 同型）；`usage_provider_for` 的 match 里 `"qianwen-token"` 前加：

```rust
        "opencodego" => Some(Box::new(opencodego::OpencodegoUsageProvider)),
```

`src/lib/selectLabel.ts:73`：

```ts
const USAGE_SUPPORTED_VENDORS = ["zhipu", "deepseek", "volcengine-agent", "volcengine-coding", "qianwen-token", "opencodego"];
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml usage` 与 `pnpm exec vue-tsc --noEmit`
Expected: 测试 PASS；vue-tsc 无错误

- [ ] **Step 5: 注册表守护断言**（usage/mod.rs tests 里既有 `usage_provider_for_matches_on_vendor` 加一行）

```rust
        assert!(usage_provider_for("opencodego").is_some());
```

Run: `cargo test --manifest-path src-tauri/Cargo.toml usage::tests::usage_provider_for_matches_on_vendor`
Expected: PASS

---

### Task 6: catalog 32 模型 + 守护断言 + types.rs 注释

**Files:**
- Modify: `src-tauri/assets/provider_desc.json`（providers 数组末尾加 opencodego 条目）
- Modify: `src-tauri/src/config/catalog.rs:321-333`（`lookup_finds_bundled_models` 加断言）
- Modify: `src-tauri/src/config/types.rs:174-179`（vendor 注释 Known 列表加 `opencodego`）

**Interfaces:**
- Consumes: `provider_desc.json` 既有结构（`provider_id` + `models[{upstream_model_id, context_size, output_size}]`）
- Produces: `cat.context_size("opencodego", "<model>")` 可查

- [ ] **Step 1: 写失败断言**（catalog.rs `lookup_finds_bundled_models` 末尾追加）

```rust
        // opencodego：混合进制照字面存（绝对 token 数）——1000 进制与 1024 进制并存。
        assert_eq!(cat.context_size("opencodego", "glm-5.3"), Some(1000000));
        assert_eq!(cat.context_size("opencodego", "kimi-k3"), Some(1048576));
        assert_eq!(cat.context_size("opencodego", "deepseek-v4.1-flash"), Some(1000000));
        assert_eq!(cat.context_size("opencodego", "subq-savant-1.4-free"), Some(4194304));
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml config::catalog`
Expected: FAIL（opencodego 未在 catalog）

- [ ] **Step 3: 写 catalog 数据**（provider_desc.json 的 `providers` 数组末尾追加；数据 2026-12-21 从 `GET /inference/go/v1/models` 实拉）

```json
    {
      "provider_id": "opencodego",
      "models": [
        { "upstream_model_id": "deepseek-v4.1-flash", "context_size": 1000000, "output_size": 384000 },
        { "upstream_model_id": "deepseek-v4.1-flash-fast", "context_size": 1000000, "output_size": 384000 },
        { "upstream_model_id": "deepseek-v4-pro", "context_size": 1000000, "output_size": 384000 },
        { "upstream_model_id": "glm-5.3", "context_size": 1000000, "output_size": 131072 },
        { "upstream_model_id": "glm-5.3-flash", "context_size": 1000000, "output_size": 131072 },
        { "upstream_model_id": "glm-5.3-fast", "context_size": 1000000, "output_size": 131072 },
        { "upstream_model_id": "glm-5.4", "context_size": 1000000, "output_size": 131072 },
        { "upstream_model_id": "grok-4.7", "context_size": 500000, "output_size": 500000 },
        { "upstream_model_id": "gpt-5.6-luna", "context_size": 1050000, "output_size": 128000 },
        { "upstream_model_id": "gpt-6-luna", "context_size": 1050000, "output_size": 128000 },
        { "upstream_model_id": "claude-haiku-5-5", "context_size": 1000000, "output_size": 128000 },
        { "upstream_model_id": "kimi-k3", "context_size": 1048576, "output_size": 1048576 },
        { "upstream_model_id": "mimo-v2.6-flash", "context_size": 1048576, "output_size": 131072 },
        { "upstream_model_id": "mimo-v2.6-pro", "context_size": 1048576, "output_size": 131072 },
        { "upstream_model_id": "kimi-k3.1-pro", "context_size": 1048576, "output_size": 1048576 },
        { "upstream_model_id": "kimi-k3.1-pro-fast", "context_size": 1048576, "output_size": 1048576 },
        { "upstream_model_id": "iceman-contributor-free", "context_size": 1048576, "output_size": 131072 },
        { "upstream_model_id": "gemini-4-argon", "context_size": 1048576, "output_size": 65536 },
        { "upstream_model_id": "hy4", "context_size": 1048576, "output_size": 65536 },
        { "upstream_model_id": "qwen4-max", "context_size": 1000000, "output_size": 262144 },
        { "upstream_model_id": "longcat-2.5", "context_size": 1000000, "output_size": 262144 },
        { "upstream_model_id": "step-5", "context_size": 1000000, "output_size": 65536 },
        { "upstream_model_id": "hy4-flash", "context_size": 1048576, "output_size": 65536 },
        { "upstream_model_id": "beam-contributor", "context_size": 1048576, "output_size": 131072 },
        { "upstream_model_id": "muse-ember-1.1", "context_size": 1048576, "output_size": 270000 },
        { "upstream_model_id": "subq-savant-1.4-free", "context_size": 4194304, "output_size": 4194304 },
        { "upstream_model_id": "minimax-m3", "context_size": 1000000, "output_size": 131072 },
        { "upstream_model_id": "minimax-m3.1-flash", "context_size": 1000000, "output_size": 524288 },
        { "upstream_model_id": "minimax-m4", "context_size": 1000000, "output_size": 262144 },
        { "upstream_model_id": "qwen3.8-max", "context_size": 1000000, "output_size": 131072 },
        { "upstream_model_id": "qwen3.8-flash", "context_size": 1000000, "output_size": 131072 },
        { "upstream_model_id": "qwen3.7-plus", "context_size": 1000000, "output_size": 65536 }
      ]
    }
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml config::catalog`
Expected: PASS

- [ ] **Step 5: types.rs 注释**（types.rs:176 Known 列表）

把 `/// Known: \`zhipu\`, \`deepseek\`, \`volcengine-agent\`, \`volcengine-coding\`, \`qianwen-token\`;`
改为 `/// Known: \`zhipu\`, \`deepseek\`, \`volcengine-agent\`, \`volcengine-coding\`, \`qianwen-token\`, \`opencodego\`;`

- [ ] **Step 6: JSON 有效性验证**

Run: `python -I -c "import json; d=json.load(open(r'src-tauri/assets/provider_desc.json', encoding='utf-8')); m=[p for p in d['providers'] if p['provider_id']=='opencodego'][0]['models']; print(len(m))"`
Expected: `32`

---

### Task 7: 前端注册（vendorOptions + vendorDefaults）

**Files:**
- Modify: `src/lib/selectLabel.ts:43-50`（`vendorOptions`）
- Modify: `src/views/Provider.vue:124-145`（`vendorDefaults`）

**Interfaces:**
- Consumes: vendor slug `opencodego`（Task 5/6 已注册后端）
- Produces: 下拉可选 `OpenCode`、选中后 base_url 自动回填

- [ ] **Step 1: selectLabel.ts**（`"其他"` 前）

```ts
  { label: "OpenCode", value: "opencodego" },
```

- [ ] **Step 2: Provider.vue vendorDefaults**（`"qianwen-token"` 条目后）

```ts
  opencodego: {
    openai_base_url: "https://opencode.ai/inference/go/openai/v1",
    anthropic_base_url: "https://opencode.ai/inference/go/anthropic",
  },
```

- [ ] **Step 3: 类型检查**

Run: `pnpm exec vue-tsc --noEmit`
Expected: 无错误

---

### Task 8: 全量验证

- [ ] **Step 1: 后端全量**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全部 PASS（基线 + 新增）

- [ ] **Step 2: clippy 基线**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning" || true`
Expected: ≤ 26

- [ ] **Step 3: 前端类型 + 构建**

Run: `pnpm exec vue-tsc --noEmit && pnpm build`
Expected: 通过

- [ ] **Step 4: 手动验证清单**（留给用户；`pnpm tauri dev`）
  - Provider 页新增 OpenCode 厂商 → base_url 自动回填 Go 双端点 → 填 `oc_sk_` key → 连接测试通过（`GET …/go/openai/v1/models` 免鉴权实测可用）
  - Models 页加 opencodego 模型（如 `glm-5.3`）→ 识别上下文显示 1000000
  - 用量页 opencodego 卡片显示三窗口（5h / 周 / 月）
  - CC 指向 SwitchLM → 请求成功；`request_log` 观测 `x-opencode-session`（客户端无会话头时）与响应侧 `anthropic-ratelimit-*` 透传
  - （开放问题，spec §8）拿真实 key 后校准 429 body / 额度耗尽状态码

---

## Self-Review 结论

- **Spec 覆盖**：§3.1/3.2（Task 1/2/3 请求侧）、§3.3（Task 2/3 响应侧）、§3.4（Task 1/2/3 会话头）、§4.1（Task 7 + Task 3 连接测试走通用路径零改动）、§4.2（Task 5）、§4.3（Task 4）、§4.4（Task 6）、§4.5（Task 5/7）、§5 示例（Task 3 端到端测试）、§6 测试矩阵（各任务 Step 1）、§7 风险锁定（Task 2 builder 测试 + 既有回归）——无缺口。
- **占位符**：`opengo_state` fixture 以注释给出与 `test_state` 的差异点（字段级精确），不属 TBD；其余全部带完整代码。
- **类型一致性**：`dispatch` 收 `HeaderMap`（值）、内层全 `&HeaderMap`；`build_upstream_request(vendor, url, body, key, client, req)` 与 Task 3 各调用点参数序一致；`session_header_for` 返回 `(&'static str, String)` 在 Task 1 定义、Task 2 消费一致。
