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

/// Task 2/3 接入 dispatch 前暂无调用方，dead_code 静默；接线后连同本 allow 一并移除。
#[allow(dead_code)]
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
/// Task 2/3 接入 dispatch 前暂无调用方，dead_code 静默；接线后连同本 allow 一并移除。
#[allow(dead_code)]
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
}
