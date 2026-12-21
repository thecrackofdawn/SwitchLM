//! 出站头的忠实转发（spec 2026-12-21 §3）：默认还原原始请求，只动必须动的。
//! 请求侧：过滤客户端头（剥鉴权/逐跳/失实编码声明，accept-encoding 交由构建器覆写
//! identity）；opencodego 跳缺会话头时补注入。响应侧：转发上游头（见
//! `response_forward_headers`，Task 2）。

use axum::http::HeaderMap;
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
    // RFC 7230 §6.1：Connection 值中列出的头名同样是逐跳头；多条 Connection 行均有效
    // （controller ruling 2026-12-21），get_all 合并全部值再拆分。
    let mut dynamic: Vec<String> = Vec::new();
    for conn in client.get_all("connection") {
        if let Ok(conn) = conn.to_str() {
            for part in conn.split(',') {
                let p = part.trim();
                if !p.is_empty() {
                    dynamic.push(p.to_ascii_lowercase());
                }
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
    let payload = serde_json::json!({
        "s": req.get("system").cloned().unwrap_or(serde_json::Value::Null),
        "m": req.get("messages").and_then(|m| m.get(0)).cloned().unwrap_or(serde_json::Value::Null),
    });
    let digest = Sha256::digest(serde_json::to_vec(&payload).unwrap_or_default());
    format!("switchlm-{digest:x}").chars().take(25).collect()
}

/// 共享上游客户端（controller ruling 2026-12-21）：每请求新建 `Client` 会丢连接池
/// 复用，代理热路径统一走本单例；不穿透签名，构建器内部取用。
pub(crate) fn upstream_client() -> &'static reqwest::Client {
    static C: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    C.get_or_init(reqwest::Client::new)
}

/// 出站请求构建器（§3.2）：过滤后的客户端头为基础 → 鉴权替换为 `Authorization: Bearer`
/// （客户端鉴权头已在 filter 阶段剥掉，这里只写一次）→ accept-encoding 覆写 identity →
/// content-type 缺失兜底 → opencodego 会话头注入。
///
/// 前提：`client` 必须是 [`filter_client_headers`] 的输出（或空 map）——本构建器对
/// authorization/accept-encoding 是追加而非替换，喂入未过滤的 map 会双写这两类头。
pub(crate) fn build_upstream_request(
    vendor: &str,
    url: &str,
    body: Vec<u8>,
    key: &str,
    client: &HeaderMap,
    req: &serde_json::Value,
) -> reqwest::RequestBuilder {
    let mut rb = upstream_client().post(url);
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
    for conn in upstream.get_all("connection") {
        if let Ok(conn) = conn.to_str() {
            for part in conn.split(',') {
                let p = part.trim();
                if !p.is_empty() {
                    dynamic.push(p.to_ascii_lowercase());
                }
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
        let (ha, hb, hc) = (conversation_hash(&a), conversation_hash(&b), conversation_hash(&c));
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
        // 不双写（brief 原稿用 get(..).len()，那是 HeaderValue 字节长度而非条目数）
        assert_eq!(r.headers.get_all("authorization").iter().count(), 1);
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

    // controller ruling 2026-12-21：Connection 允许多条行，所有值都要并入逐跳清单。
    #[test]
    fn response_headers_strip_connection_named_header_from_second_line() {
        let mut hm = reqwest::header::HeaderMap::new();
        hm.insert("connection", "close".parse().unwrap());
        hm.append("connection", "x-hop".parse().unwrap());
        hm.insert("x-hop", "drop-me".parse().unwrap());
        hm.insert("x-keep", "keep-me".parse().unwrap());
        let out = response_forward_headers(&hm);
        let names: Vec<_> = out.iter().map(|(n, _)| n.as_str().to_string()).collect();
        assert_eq!(names, vec!["x-keep"]);
    }
}
