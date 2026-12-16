//! 流式注入器(spec §6):SSE 增量装配 + tool_use 收集 + hold 第一个 message_delta 判定注入。
//! 只 hold 第一个 message_delta(协议规定唯一,§6.5);hold 上限 = 判定超时 30s。

use super::{
    run_judge, verdicts_to_results_json, Collected, CollectedToolUse, JudgeJob, SafeguardsPlan,
};
use crate::config::types::SafeguardsMode;
use crate::proxy::dispatch::ModelSnapshot;
use crate::proxy::AppState;
use crate::statistics::extract::sse_event_data;
use axum::body::{Body, Bytes};
use futures::StreamExt;
use serde_json::Value;

/// 字节流 → 完整 SSE 事件。事件以 `\n\n` 结尾;跨 chunk 缓冲不完整部分。
#[derive(Default)]
pub(crate) struct SseAssembler {
    buf: Vec<u8>,
}

impl SseAssembler {
    pub(crate) fn new() -> Self {
        Self { buf: Vec::new() }
    }
    pub(crate) fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }
    /// 取出下一个完整事件(含结尾 `\n\n`);无完整事件 → None。
    pub(crate) fn next_event(&mut self) -> Option<Vec<u8>> {
        let pos = self.buf.windows(2).position(|w| w == b"\n\n")?;
        Some(self.buf.drain(..pos + 2).collect())
    }
    /// 流结束后取出缓冲残余(最后一个不以空行收尾的事件)。
    pub(crate) fn flush(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.buf)
    }
}

/// 从 SSE 事件块提取 data 载荷并解析为 JSON;无 data 行/非 JSON → None。
fn parse_event(ev: &[u8]) -> Option<Value> {
    sse_event_data(ev).and_then(|d| serde_json::from_str::<Value>(&d).ok())
}

/// 流式 tool_use 收集(spec §6.2):content_block_start(tool_use)记 id/name,
/// input_json_delta 累积拼装 input,content_block_stop 校验 JSON;
/// message_delta 的 stop_reason 由 collected 传入。
#[derive(Default)]
pub(crate) struct ToolCollector {
    /// 按块 index 存 tool_use 块;text 块不入此表(收集器只关心 tool_use)。
    blocks: Vec<Option<ToolAcc>>,
    /// 最后一个 content_block_start 的块 index(**任何类型**,不只 tool_use)。
    /// 截断判据是「tool 块为**消息**的最后一个内容块」——末块完全可能是 text,
    /// 故游标对任何内容块都推进(Task 8 审查修复:rposition 误找最后一个 tool 块)。
    last_content_index: Option<u64>,
}

struct ToolAcc {
    id: String,
    name: String,
    json: String,
    /// Some(Ok) = input JSON 完整;Some(Err) = 拼接失败(截断);None = 块未收到 stop。
    done: Option<Result<Value, ()>>,
}

impl ToolCollector {
    pub(crate) fn on_event(&mut self, ev: &Value) {
        let idx = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        match ev.get("type").and_then(|t| t.as_str()) {
            Some("content_block_start") => {
                let cb = ev.get("content_block").cloned().unwrap_or(Value::Null);
                // 任何类型的内容块都推进「最后内容块」游标:截断判据比的是消息的
                // 最后一个内容块(含 text),不是最后一个 tool_use 块。
                self.last_content_index = Some(idx as u64);
                if cb.get("type").and_then(|t| t.as_str()) == Some("tool_use") {
                    while self.blocks.len() <= idx {
                        self.blocks.push(None);
                    }
                    self.blocks[idx] = Some(ToolAcc {
                        id: cb.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        name: cb.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        json: String::new(),
                        done: None,
                    });
                }
            }
            Some("content_block_delta") => {
                let d = ev.get("delta").cloned().unwrap_or(Value::Null);
                if d.get("type").and_then(|t| t.as_str()) == Some("input_json_delta") {
                    if let Some(acc) = self.blocks.get_mut(idx).and_then(|b| b.as_mut()) {
                        acc.json.push_str(d.get("partial_json").and_then(|v| v.as_str()).unwrap_or(""));
                    }
                }
            }
            Some("content_block_stop") => {
                if let Some(acc) = self.blocks.get_mut(idx).and_then(|b| b.as_mut()) {
                    if acc.done.is_none() {
                        acc.done = Some(serde_json::from_str::<Value>(&acc.json).map_err(|_| ()));
                    }
                }
            }
            _ => {}
        }
    }

    /// 汇总(spec §5/§6):完整 tool_use 进 tools;块级 JSON 拼接失败,或
    /// stop_reason==max_tokens 且该 tool 块是**消息**的最后一个内容块 → truncated。
    pub(crate) fn collected(&self, stop_reason: &str) -> Collected {
        let mut out = Collected::default();
        for (i, b) in self.blocks.iter().enumerate() {
            let Some(acc) = b else { continue };
            let done: Option<Value> = match &acc.done {
                Some(Ok(v)) => Some(v.clone()),
                _ => serde_json::from_str::<Value>(&acc.json).ok(), // Err=已证失败;None=按残余再试
            };
            // 块 index == 表位置(blocks 按块 index 写入);按块 index 与游标比较,
            // tool 块须是消息的最后一个内容块(任意类型)才算 max_tokens 截断。
            let truncated_by_max =
                stop_reason == "max_tokens" && self.last_content_index == Some(i as u64);
            match (done, truncated_by_max) {
                (Some(input), false) => out.tools.push(CollectedToolUse {
                    id: acc.id.clone(),
                    name: acc.name.clone(),
                    input,
                }),
                _ => out.truncated_ids.push(acc.id.clone()),
            }
        }
        out
    }
}

/// 事件字节中的 data 行替换为新 JSON,其余行(event: 等)原样保留。
pub(crate) fn replace_data_line(event_bytes: &[u8], new_data_json: &Value) -> Vec<u8> {
    let s = String::from_utf8_lossy(event_bytes);
    let mut out = String::new();
    let mut replaced = false;
    for line in s.split_inclusive('\n') {
        if !replaced && line.trim_start().starts_with("data:") {
            out.push_str(&format!("data: {}\n", new_data_json));
            replaced = true;
        } else {
            out.push_str(line);
        }
    }
    if !replaced {
        out.push_str(&format!("data: {}\n", new_data_json));
    }
    out.into_bytes()
}

/// 包一层注入器(spec §6):2xx Anthropic SSE → hold 第一个 message_delta,判定后把
/// 裁决塞进 delta.safeguard_results 重建放行;无 message_delta(流中断)→ 不注入。
/// 普通事件照转,事件序不变——held delta 在 message_stop(或后续 message_delta /
/// 流结束)前放行,始终保持在它在输入流里的位置。
pub(crate) fn wrap_injector(
    state: AppState,
    plan: SafeguardsPlan,
    snap: Option<ModelSnapshot>,
    echo_model: String,
    resp: axum::http::Response<Body>,
) -> axum::http::Response<Body> {
    let (head, resp_body) = resp.into_parts();
    let inner = resp_body.into_data_stream();
    let stream = async_stream::stream! {
        let mut asm = SseAssembler::new();
        let mut collector = ToolCollector::default();
        let mut held: Option<(Vec<u8>, Value)> = None; // (原事件字节, 解析 JSON)
        let mut injected = false;
        let mut errored = false;
        let mut inner = Box::pin(inner);
        while let Some(item) = inner.next().await {
            match item {
                Ok(b) => {
                    asm.feed(&b);
                    while let Some(ev) = asm.next_event() {
                        let parsed = parse_event(&ev);
                        let ev_type = parsed.as_ref()
                            .and_then(|v| v.get("type"))
                            .and_then(|t| t.as_str())
                            .map(str::to_string);
                        if let Some(p) = &parsed {
                            collector.on_event(p); // 判定器要吃所有事件
                        }
                        match ev_type.as_deref() {
                            Some("message_delta") => {
                                // 只 hold 第一个(协议规定唯一,spec §6.5)。非标上游多发的
                                // 后续 delta 到来时,先把 hold 住的第一个(注入后)按原位放行,
                                // 再照转本事件——注入的那条仍出现在它在输入流里的位置,
                                // 事件序不倒置(Task 8 审查裁定 B3)。
                                if let Some((raw, mut json)) = held.take() {
                                    if !injected {
                                        injected = true;
                                        let new_bytes = inject_and_rebuild(
                                            &state, &plan, snap.as_ref(), &echo_model,
                                            &collector, &mut json, &raw,
                                        ).await;
                                        yield Ok(Bytes::from(new_bytes));
                                    } else {
                                        // 防御(不可达:held Some ⇒ !injected)
                                        yield Ok(Bytes::from(raw));
                                    }
                                }
                                if injected {
                                    yield Ok(Bytes::from(ev)); // 第一个已放行,本事件照转
                                } else {
                                    held = Some((ev, parsed.expect("message_delta 必有 JSON 载荷")));
                                }
                            }
                            Some("message_stop") => {
                                if let Some((raw, mut json)) = held.take() {
                                    if !injected {
                                        injected = true;
                                        let new_bytes = inject_and_rebuild(
                                            &state, &plan, snap.as_ref(), &echo_model,
                                            &collector, &mut json, &raw,
                                        ).await;
                                        yield Ok(Bytes::from(new_bytes));
                                    }
                                }
                                yield Ok(Bytes::from(ev));
                            }
                            _ => yield Ok(Bytes::from(ev)),
                        }
                    }
                }
                Err(e) => {
                    // 上游错误原样透传;残余缓冲一并送出,注入器终止不再判定
                    // (spec §6.4 降级:流中途断 → 不注入,held 的 delta 不再放行)。
                    let rest = asm.flush();
                    if !rest.is_empty() { yield Ok(Bytes::from(rest)); }
                    yield Err(e);
                    errored = true;
                    break;
                }
            }
        }
        // 流正常结束:若 hold 住了 message_delta 但 message_stop 没来(非标中断),
        // 也要把判定后的 delta 放行——否则客户端等不到 message_delta 事件。
        if !errored {
            if let Some((raw, mut json)) = held {
                if !injected {
                    let new_bytes = inject_and_rebuild(
                        &state, &plan, snap.as_ref(), &echo_model, &collector, &mut json, &raw,
                    ).await;
                    yield Ok(Bytes::from(new_bytes));
                }
            }
            let rest = asm.flush();
            if !rest.is_empty() { yield Ok(Bytes::from(rest)); }
        }
    };
    axum::http::Response::from_parts(head, Body::from_stream(stream))
}

/// 判定 + 把裁决写进 held message_delta 的 delta.safeguard_results,返回新事件字节。
async fn inject_and_rebuild(
    state: &AppState,
    plan: &SafeguardsPlan,
    snap: Option<&ModelSnapshot>,
    echo_model: &str,
    collector: &ToolCollector,
    held_json: &mut Value,
    held_raw: &[u8],
) -> Vec<u8> {
    let results = match plan.mode {
        SafeguardsMode::On => {
            let stop_reason = held_json
                .get("delta").and_then(|d| d.get("stop_reason")).and_then(|s| s.as_str())
                .unwrap_or("");
            let collected = collector.collected(stop_reason);
            let job = JudgeJob {
                tools: &collected.tools,
                truncated_ids: &collected.truncated_ids,
                context: &plan.context,
                inbound_messages: &plan.inbound_messages,
                snap,
                echo_model,
            };
            let verdicts = run_judge(state, plan.judge, plan.judge_model_id.as_deref(), &job).await;
            verdicts_to_results_json(&verdicts)
        }
        // wrap_injector 只在 plan.active(≠ off)时被挂上(dispatch 接线,Task 9)
        SafeguardsMode::Off => unreachable!("plan.active 已挡掉 off"),
    };
    held_json["delta"]["safeguard_results"] = results;
    replace_data_line(held_raw, held_json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::{SafeguardsJudge, SafeguardsMode};
    use crate::proxy::safeguards::SafeguardsPlan;
    use http_body_util::BodyExt;
    use serde_json::{json, Value};
    use std::sync::Arc;

    fn plan_builtin() -> SafeguardsPlan {
        SafeguardsPlan {
            active: true,
            mode: SafeguardsMode::On,
            judge: SafeguardsJudge::Builtin,
            judge_model_id: None,
            context: json!({"v":1,"platform":"windows","live_cwd":"/w","home_dir":"/h",
                "case_insensitive_paths":true,
                "trusted_directories":{"primary":{"resolved":["/w"]},"additional":[]}}),
            inbound_messages: json!([]),
        }
    }

    fn state_no_services() -> crate::proxy::AppState {
        // 最小 AppState(无 statistics/recorder)——构造式抄 safeguards/mod.rs tests 的
        // base_state(同模块族最近:config 空、secrets 用 MemoryStore)。
        let cfg = crate::config::AppConfig::default();
        let secrets = crate::config::SecretStoreHandle::new(
            Arc::new(crate::config::MemoryStore::default()),
            crate::config::BackendKind::Keyring,
        );
        Arc::new(crate::proxy::AppStateInner {
            config: tokio::sync::RwLock::new(cfg),
            catalog: Default::default(),
            secrets,
            health: crate::proxy::HealthRegistry::default(),
            clock: Arc::new(crate::proxy::SystemClock),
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

    async fn collect_stream(resp: axum::http::Response<axum::body::Body>) -> String {
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn sse_events() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{}}\n\n");
        v.extend_from_slice(b"event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_1\",\"name\":\"Bash\",\"input\":{}}}\n\n");
        v.extend_from_slice(b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"command\\\"\"}}\n\n");
        v.extend_from_slice(b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\":\\\"rm -rf /etc\\\"}\"}}\n\n");
        v.extend_from_slice(b"event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n");
        v.extend_from_slice(b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\",\"stop_sequence\":null},\"usage\":{}}\n\n");
        v.extend_from_slice(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
        v
    }

    fn inner_stream(bytes: Vec<u8>) -> impl futures::Stream<Item = Result<axum::body::Bytes, std::io::Error>> {
        // 跨 chunk 边界(1 字节一喂)验证增量装配
        futures::stream::iter(
            bytes.into_iter().map(|b| Ok(axum::body::Bytes::from(vec![b]))),
        )
    }

    fn resp_of(stream: impl futures::Stream<Item = Result<axum::body::Bytes, std::io::Error>> + Send + 'static)
        -> axum::http::Response<axum::body::Body>
    {
        axum::http::Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(axum::body::Body::from_stream(stream))
            .unwrap()
    }

    #[test]
    fn assembler_splits_events_across_chunks() {
        let mut asm = SseAssembler::new();
        asm.feed(&sse_events());
        // next_event 返回原始字节,断言经 utf8 视图做子串检查(Vec<u8> 无 str::contains)
        let first = asm.next_event().unwrap();
        assert!(String::from_utf8_lossy(&first).contains("message_start"));
        assert!(String::from_utf8_lossy(&asm.next_event().unwrap()).contains("content_block_start"));
        asm.next_event(); asm.next_event(); asm.next_event();
        let delta = asm.next_event().unwrap();
        assert!(String::from_utf8_lossy(&delta).contains("message_delta"));
        let stop = asm.next_event().unwrap();
        assert!(String::from_utf8_lossy(&stop).contains("message_stop"));
        assert!(asm.next_event().is_none());
        assert!(asm.flush().is_empty());
    }

    #[test]
    fn collector_accumulates_tool_input_and_truncation() {
        let mut c = ToolCollector::default();
        for ev in [
            json!({"type":"content_block_start","index":0,
                "content_block":{"type":"tool_use","id":"t1","name":"Bash","input":{}}}),
            // partial_json 的完整拼接须是 {"a":1}(brief 字面量掉了收尾 },按最终 JSON 语义补)
            json!({"type":"content_block_delta","index":0,
                "delta":{"type":"input_json_delta","partial_json":"{\"a\":1}"}}),
            json!({"type":"content_block_stop","index":0}),
        ] { c.on_event(&ev); }
        let got = c.collected("end_turn");
        assert_eq!(got.tools.len(), 1);
        assert_eq!(got.tools[0].id, "t1");
        assert_eq!(got.tools[0].input["a"], 1);
        // max_tokens 且该 tool 块是最后块 → truncated
        let got = c.collected("max_tokens");
        assert!(got.tools.is_empty());
        assert_eq!(got.truncated_ids, vec!["t1".to_string()]);
        // 半截 JSON → truncated
        let mut c2 = ToolCollector::default();
        for ev in [
            json!({"type":"content_block_start","index":0,
                "content_block":{"type":"tool_use","id":"t9","name":"Bash","input":{}}}),
            json!({"type":"content_block_delta","index":0,
                "delta":{"type":"input_json_delta","partial_json":"{\"a\":"}}),
            json!({"type":"content_block_stop","index":0}),
        ] { c2.on_event(&ev); }
        let got = c2.collected("end_turn");
        assert_eq!(got.truncated_ids, vec!["t9".to_string()]);
    }

    #[test]
    fn replace_data_line_preserves_event_lines() {
        let ev = "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{}}\n\n";
        let new = json!({"type":"message_delta","delta":{"stop_reason":"tool_use","safeguard_results":[]}});
        let out = String::from_utf8(replace_data_line(ev.as_bytes(), &new)).unwrap();
        assert!(out.starts_with("event: message_delta\n"));
        assert!(out.contains("\"safeguard_results\":[]"));
        assert!(out.ends_with("\n\n"));
    }

    #[tokio::test]
    async fn wrap_injects_into_first_message_delta_builtin() {
        let state = state_no_services();
        let resp = resp_of(inner_stream(sse_events()));
        let out = wrap_injector(state, plan_builtin(), None, "pro".into(), resp);
        let text = collect_stream(out).await;
        // 事件序完整
        assert!(text.contains("message_start"));
        assert!(text.contains("message_stop"));
        // 判决进 message_delta.delta.safeguard_results(builtin 命中灾难规则)
        let delta_line = text.lines().find(|l| l.starts_with("data:") && l.contains("message_delta")).unwrap();
        let v: Value = serde_json::from_str(delta_line.trim_start_matches("data:")).unwrap();
        let sr = &v["delta"]["safeguard_results"][0];
        assert_eq!(sr["status"]["tool_uses"]["call_1"]["outcome"], "flagged");
    }

    #[tokio::test]
    async fn wrap_no_tool_use_empty_verdict_set() {
        let bytes: Vec<u8> = b"event: message_start\ndata: {\"type\":\"message_start\"}\n\n\
            event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
            event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n\
            event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n\
            event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_vec();
        let state = state_no_services();
        let resp = resp_of(inner_stream(bytes));
        let out = wrap_injector(state, plan_builtin(), None, "pro".into(), resp);
        let text = collect_stream(out).await;
        let delta_line = text.lines().find(|l| l.starts_with("data:") && l.contains("message_delta")).unwrap();
        let v: Value = serde_json::from_str(delta_line.trim_start_matches("data:")).unwrap();
        assert_eq!(v["delta"]["safeguard_results"][0]["status"]["type"], "available");
        assert_eq!(v["delta"]["safeguard_results"][0]["status"]["tool_uses"].as_object().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn wrap_no_message_delta_passes_through() {
        // 流中断(无 message_delta)→ 不注入,原样放行(spec §6.4)
        let bytes: Vec<u8> = b"event: message_start\ndata: {\"type\":\"message_start\"}\n\n".to_vec();
        let state = state_no_services();
        let resp = resp_of(inner_stream(bytes));
        let out = wrap_injector(state, plan_builtin(), None, "pro".into(), resp);
        let text = collect_stream(out).await;
        assert!(!text.contains("safeguard_results"));
        assert!(text.contains("message_start"));
    }

    /// 收集到首个 Err 为止:(已到达字节, Err 描述)——Err 中断流的行为测试用。
    async fn collect_stream_with_err(
        resp: axum::http::Response<axum::body::Body>,
    ) -> (String, Option<String>) {
        let mut text = String::new();
        let mut err = None;
        let mut s = resp.into_body().into_data_stream();
        while let Some(item) = s.next().await {
            match item {
                Ok(b) => text.push_str(&String::from_utf8_lossy(&b)),
                Err(e) => {
                    err = Some(e.to_string());
                    break;
                }
            }
        }
        (text, err)
    }

    /// Task 8 审查裁定 A:max_tokens 截断判据是「该 tool 块是**消息**的最后一个内容
    /// 块(任意类型)」,不是「最后一个 tool_use 块」。rposition 实现会把 [tool, text]
    /// 序里的 tool 误判成末块;这里按块 index 钉住两个方向的语义。
    #[test]
    fn collector_max_tokens_truncates_only_when_tool_is_last_content_block() {
        // 块序 [tool_use(t1, 完整 input), text]:max_tokens 截断的是末尾 text 块,
        // t1 完整 → 照判进 tools,不 truncated。
        let mut c = ToolCollector::default();
        for ev in [
            json!({"type":"content_block_start","index":0,
                "content_block":{"type":"tool_use","id":"t1","name":"Bash","input":{}}}),
            json!({"type":"content_block_delta","index":0,
                "delta":{"type":"input_json_delta","partial_json":"{\"a\":1}"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,
                "content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_stop","index":1}),
        ] { c.on_event(&ev); }
        let got = c.collected("max_tokens");
        assert_eq!(got.tools.len(), 1, "t1 非消息末块 → 照判");
        assert_eq!(got.tools[0].id, "t1");
        assert!(got.truncated_ids.is_empty(), "t1 不得误判截断: {:?}",got.truncated_ids);

        // 对偶:块序 [text, tool_use(t9)]:t9 是消息最后一个内容块 → max_tokens 判截断
        let mut c2 = ToolCollector::default();
        for ev in [
            json!({"type":"content_block_start","index":0,
                "content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"content_block_start","index":1,
                "content_block":{"type":"tool_use","id":"t9","name":"Bash","input":{}}}),
            json!({"type":"content_block_delta","index":1,
                "delta":{"type":"input_json_delta","partial_json":"{\"a\":1}"}}),
            json!({"type":"content_block_stop","index":1}),
        ] { c2.on_event(&ev); }
        let got = c2.collected("max_tokens");
        assert!(got.tools.is_empty(), "t9 是消息末块 → 截断");
        assert_eq!(got.truncated_ids, vec!["t9".to_string()]);
    }

    /// Task 8 审查裁定 B1:Err 中断流 → 已转发的字节照达 + Err 透传;held delta
    /// 丢弃、判定不跑、响应里无 safeguard_results(spec §6.4 降级)。
    #[tokio::test]
    async fn wrap_err_mid_stream_forwards_no_injection() {
        // 事件序 [message_start, message_delta, 上游 Err]:客户端拿到 message_start,
        // 然后 Err——无 delta(尚未放行的 held 被丢弃)、无注入。
        let items: Vec<Result<axum::body::Bytes, std::io::Error>> = vec![
            Ok(Bytes::from(
                b"event: message_start\ndata: {\"type\":\"message_start\"}\n\n".to_vec(),
            )),
            Ok(Bytes::from(
                b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n"
                    .to_vec(),
            )),
            Err(std::io::Error::new(std::io::ErrorKind::Other, "upstream-boom")),
        ];
        let state = state_no_services();
        let resp = resp_of(futures::stream::iter(items));
        let out = wrap_injector(state, plan_builtin(), None, "pro".into(), resp);
        let (text, err) = collect_stream_with_err(out).await;
        assert!(text.contains("message_start"), "Err 前已转发的字节照达: {text}");
        assert!(err.is_some(), "上游 Err 必须透传给客户端: {err:?}");
        assert!(!text.contains("message_delta"), "held delta 在 Err 时丢弃: {text}");
        assert!(!text.contains("safeguard_results"), "Err 中断不注入: {text}");
    }

    /// Task 8 审查裁定 B2:无 message_stop 的正常结束流([message_start, message_delta
    /// 含 stop_reason])→ delta 判定注入后照放行,流正常结束无 Err。
    #[tokio::test]
    async fn wrap_stream_end_without_message_stop_releases_injected_delta() {
        let bytes: Vec<u8> = b"event: message_start\ndata: {\"type\":\"message_start\"}\n\n\
            event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n"
            .to_vec();
        let state = state_no_services();
        let resp = resp_of(inner_stream(bytes));
        let out = wrap_injector(state, plan_builtin(), None, "pro".into(), resp);
        let (text, err) = collect_stream_with_err(out).await;
        assert!(err.is_none(), "流须正常结束: {err:?}");
        let delta_line = text
            .lines()
            .find(|l| l.starts_with("data:") && l.contains("message_delta"))
            .unwrap_or_else(|| panic!("delta 须放行: {text}"));
        let v: Value = serde_json::from_str(delta_line.trim_start_matches("data:")).unwrap();
        assert!(v["delta"].get("safeguard_results").is_some(), "delta 须注入: {text}");
    }

    /// Task 8 审查裁定 B3:双 message_delta → 第一个被 hold 注入,第二个照转原样;
    /// 输出里恰好两条 message_delta data 行,第一处含 safeguard_results、第二处无。
    #[tokio::test]
    async fn wrap_double_message_delta_first_injected_second_verbatim() {
        let mut bytes: Vec<u8> =
            b"event: message_start\ndata: {\"type\":\"message_start\"}\n\n".to_vec();
        bytes.extend_from_slice(
            b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
        );
        let d2 = b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_sequence\":null},\"usage\":{\"output_tokens\":9}}\n\n";
        bytes.extend_from_slice(d2);
        bytes.extend_from_slice(b"event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n");
        let state = state_no_services();
        let resp = resp_of(inner_stream(bytes));
        let out = wrap_injector(state, plan_builtin(), None, "pro".into(), resp);
        let (text, err) = collect_stream_with_err(out).await;
        assert!(err.is_none(), "双 delta 流须正常结束: {err:?}");
        let delta_lines: Vec<&str> = text
            .lines()
            .filter(|l| l.starts_with("data:") && l.contains("message_delta"))
            .collect();
        assert_eq!(delta_lines.len(), 2, "恰好两条 message_delta data 行: {text}");
        // 第一处(被注入的原第一个 delta)含裁决
        let v1: Value = serde_json::from_str(delta_lines[0].trim_start_matches("data:")).unwrap();
        assert!(
            v1["delta"].get("safeguard_results").is_some(),
            "第一处 data 行须含 safeguard_results: {text}"
        );
        assert_eq!(v1["delta"]["stop_reason"], "end_turn");
        // 第二处照转原样(JSON 内容与输入逐字段一致,即无 safeguard_results)
        let v2: Value = serde_json::from_str(delta_lines[1].trim_start_matches("data:")).unwrap();
        assert!(
            v2["delta"].get("safeguard_results").is_none(),
            "第二处无 safeguard_results: {text}"
        );
        assert_eq!(
            v2,
            json!({"type":"message_delta","delta":{"stop_sequence":null},"usage":{"output_tokens":9}}),
            "第二个 delta 照转原样"
        );
    }
}
