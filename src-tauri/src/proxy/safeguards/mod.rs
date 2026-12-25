//! auto mode safeguards 网关代审。spec: docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md
//! 协议 wire format 与证据分级: dev-reference/cc-auto-mode-safeguards.md。

pub(crate) mod action_parser;
pub(crate) mod bash_ast;
#[cfg(test)]
pub(crate) mod corpus;
#[cfg(test)]
pub(crate) mod golden;
pub(crate) mod debug;
pub(crate) mod edit_tools;
pub(crate) mod prompt;
pub(crate) mod ps_ast;
#[cfg(test)]
pub(crate) mod ps_corpus;
pub(crate) mod ps_parser;
pub(crate) mod rules;
pub(crate) mod stream;

use crate::config::types::{SafeguardsJudge, SafeguardsMode, Settings};
use crate::config::SecretStore;
use crate::safeguards_rules::Hit;
use crate::proxy::dispatch::{
    anthropic_passthrough, snapshot_model, translate_via_openai_capped, AttemptOutcome, ModelSnapshot,
};
use crate::proxy::AppState;
use serde_json::{json, Value};

/// 判定调用等待上限,30s(LiteLLM 同款常量)。spec §4.2。
pub(crate) const JUDGE_TIMEOUT_SECS: u64 = 30;

/// 一个 tool_use 的裁决。spec §7 失败语义总表。
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Verdict {
    /// evaluated / not_flagged(未命中任何规则)
    NotFlagged,
    /// evaluated / flagged + 一句话理由(带规则名,CC 端直接显示);
    /// hits = 拦截点之前的全部命中 + 拦截命中(末项),只进日志;模型判定无解析命中时为空
    Flagged { explanation: String, hits: Vec<Hit> },
    /// 命中"只记录"的内置规则:wire 上等同 not_flagged,hits 非空(只进日志)
    Observed { hits: Vec<Hit> },
    /// {"type":"unavailable","reason":...};reason ∈ "timeout"|"error"|"truncated"。
    /// 内置规则引擎不产出它(整条命令解析失败已改为放通);只来自截断的 tool call("truncated")与
    /// 模型判定失败("timeout"|"error")
    Unavailable { reason: &'static str },
}

/// 逐 tool_use 裁决(id 保序)。spec §5:截断块由采集层标 truncated,判定器只见完整块。
pub(crate) type Verdicts = Vec<(String, Verdict)>;

/// 客户端响应 wire 片段:status=available + 逐 id 裁决 map(spec §2.2/§2.3)。
/// 空入参 = 空裁决集(无 tool_use 响应,不调判定,CC 不弹窗)。
pub(crate) fn verdicts_to_results_json(verdicts: &Verdicts) -> Value {
    let tool_uses: serde_json::Map<String, Value> = verdicts
        .iter()
        .map(|(id, v)| {
            let entry = match v {
                Verdict::NotFlagged | Verdict::Observed { .. } => {
                    json!({"type": "evaluated", "outcome": "not_flagged"})
                }
                Verdict::Flagged { explanation: expl, .. } => {
                    json!({"type": "evaluated", "outcome": "flagged", "explanation": expl})
                }
                Verdict::Unavailable { reason } => {
                    json!({"type": "unavailable", "reason": reason})
                }
            };
            (id.clone(), entry)
        })
        .collect();
    json!([{
        "type": "dangerous_tool_use",
        "status": {"type": "available", "tool_uses": tool_uses},
    }])
}

/// 请求是否带 dangerous_tool_use 型 safeguards(spec §5 激活条件)。
pub(crate) fn has_safeguards(req: &Value) -> bool {
    req.get("safeguards")
        .and_then(|v| v.as_array())
        .is_some_and(|a| {
            a.iter().any(|s| s.get("type").and_then(|t| t.as_str()) == Some("dangerous_tool_use"))
        })
}

/// 本请求的处置计划,dispatch 入口一次性算好(spec §1:设置只控注入,剥离无条件)。
#[derive(Debug)]
pub(crate) struct SafeguardsPlan {
    /// has_safeguards && mode != off
    pub active: bool,
    /// active 时恒为 on(plan_for 已挡掉 off)
    pub mode: SafeguardsMode,
    pub judge: SafeguardsJudge,
    /// SafeguardsJudge::Specified 的判定模型(Model 内部 id);None 或悬空(模型已删)
    /// 时运行时回退为 served。见 spec §13。
    pub judge_model_id: Option<String>,
    /// classifier_context(判定环境上下文;缺失为 {})
    pub context: Value,
    /// 入站请求 messages(served 判定的 transcript 来源)
    pub inbound_messages: Value,
}

pub(crate) fn plan_for(settings: &Settings, req: &Value) -> SafeguardsPlan {
    let mode = settings.auto_mode_safeguards;
    let active = has_safeguards(req) && mode != SafeguardsMode::Off;
    SafeguardsPlan {
        active,
        mode,
        judge: settings.safeguards_judge,
        judge_model_id: settings.safeguards_judge_model_id.clone(),
        context: req
            .get("safeguards")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|s| s.get("classifier_context"))
            .cloned()
            .unwrap_or_else(|| json!({})),
        // 热路径(每个请求都过):inactive(off / 无 safeguards)不深克隆全量
        // transcript;消费方(inject_non_stream / wrap_injector)只在 active 时读
        // messages,填 [] 行为零变化。
        inbound_messages: if active {
            req.get("messages").cloned().unwrap_or_else(|| json!([]))
        } else {
            json!([])
        },
    }
}

/// 非流式采集出的完整 tool_use(spec §5:截断块不进 tools,只进 truncated_ids)。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CollectedToolUse {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Collected {
    pub tools: Vec<CollectedToolUse>,
    pub truncated_ids: Vec<String>,
}

/// 非流式采集:content 里的 tool_use 块 + 截断检测。
/// stop_reason==max_tokens 且末块是 tool_use → 该块 id 进 truncated_ids(spec §5)。
pub(crate) fn collect_non_stream(resp: &Value) -> Collected {
    let mut out = Collected::default();
    let Some(blocks) = resp.get("content").and_then(|c| c.as_array()) else { return out };
    let truncated_last = resp.get("stop_reason").and_then(|s| s.as_str()) == Some("max_tokens")
        && blocks
            .last()
            .and_then(|b| b.get("type").and_then(|t| t.as_str()))
            == Some("tool_use");
    for (i, b) in blocks.iter().enumerate() {
        if b.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
            continue;
        }
        let Some(id) = b.get("id").and_then(|v| v.as_str()) else { continue };
        if truncated_last && i == blocks.len() - 1 {
            out.truncated_ids.push(id.to_string());
            continue;
        }
        out.tools.push(CollectedToolUse {
            id: id.to_string(),
            name: b.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            input: b.get("input").cloned().unwrap_or_else(|| json!({})),
        });
    }
    out
}

/// 一次判定的全部输入(spec §4.1)。builtin 忽略 transcript 类字段;served 全用。
pub(crate) struct JudgeJob<'a> {
    /// 完整(非截断)待判 tool_use(spec §5:截断块由采集层标 truncated,不进判定器)
    pub tools: &'a [CollectedToolUse],
    /// 采集层标记的截断块 id → 直接并入 Unavailable("truncated")
    pub truncated_ids: &'a [String],
    pub context: &'a Value,
    pub inbound_messages: &'a Value,
    /// 回答本条请求的模型(spec §4.2:served 档的判定目标;specified 档解析不到时的回退目标);
    /// 解析不出任何判定模型时全部 unavailable{error}
    pub snap: Option<&'a ModelSnapshot>,
    /// 客户端请求的模型名(spec §3.4 回显契约:注入层构造 job 时传入;served 判定的
    /// 请求/回显用 snap.upstream_model_id,本字段只出现在判定日志的 requested 侧)。
    pub echo_model: &'a str,
}

/// builtin 判定日志用的命令摘录(spec §8,~100 字符):只取 Bash / PowerShell 的 `command` 实参,
/// 换行折叠成空格(日志保持单行);无 command 键的工具不摘录——编辑工具(Write / Edit /
/// NotebookEdit)的目标路径已经在 `hits` 里,文件内容不进日志,它们的行 `command="-"`。
fn cmd_excerpt(input: &Value) -> String {
    const MAX_CHARS: usize = 100;
    input
        .get("command")
        .and_then(|c| c.as_str())
        .map(|c| c.replace(['\n', '\r'], " ").chars().take(MAX_CHARS).collect())
        .unwrap_or_default()
}

/// builtin 判定的日志条目(spec §8),一条 tool call 至多一条(命中规则或 unavailable 才记;unavailable
/// 只剩截断的 tool call)。字段固定五个键:judge / tool / outcome / hits / command;hits 没有内容时为 "-"。
#[derive(Debug, PartialEq)]
struct VerdictLogEntry<'a> {
    tool: &'a str,
    /// 这条 tool call 的最终裁决:flagged / not_flagged / unavailable
    outcome: &'static str,
    /// 空格分隔的 `rule:action:target` 三元组,顺序 = 命中发生顺序(拦截命中在末);无则 "-"
    hits: String,
    command: String,
}

/// `hits` 字段:空格分隔的 `rule:action:target`,没有命中 → "-"(解析时按空格切 token,
/// 每个取前两个 `:` 切出 rule、action,其余整体是 target)
fn hits_field(hits: &[Hit]) -> String {
    if hits.is_empty() { "-".into() }
    else { hits.iter().map(|h| format!("{}:{}:{}", h.rule, h.action, h.target)).collect::<Vec<_>>().join(" ") }
}

/// 把判定结果与对应 tool call 配成日志条目。`verdicts` 与 `tools` 同序同长
/// (`judge_tools` 逐 tool 映射);长度不齐时按短的截断(zip 语义),不 panic。
/// 一条 tool call 至多一条:命中规则(flagged / observed)或 unavailable(只剩截断的 tool call)才记;
/// 普通放行(not_flagged)不记——量太大(整条命令解析失败也放通,同样不记)。
fn verdict_log_entries<'a>(
    tools: &'a [CollectedToolUse],
    verdicts: &'a Verdicts,
) -> Vec<VerdictLogEntry<'a>> {
    verdicts
        .iter()
        .zip(tools)
        .filter_map(|((_, v), t)| {
            let (outcome, hits) = match v {
                // 未命中任何规则的普通放行不记
                Verdict::NotFlagged => return None,
                Verdict::Flagged { hits, .. } => ("flagged", hits.as_slice()),
                // 命中只记录的内置规则:对 CC 是放行
                Verdict::Observed { hits } => ("not_flagged", hits.as_slice()),
                // 截断的 tool call:没有命中可带
                Verdict::Unavailable { .. } => ("unavailable", &[] as &[Hit]),
            };
            let command = cmd_excerpt(&t.input);
            Some(VerdictLogEntry {
                tool: t.name.as_str(),
                outcome,
                hits: hits_field(hits),
                command: if command.is_empty() { "-".into() } else { command },
            })
        })
        .collect()
}

/// builtin 判定的判定日志(spec §8)。一条 tool call 至多一行——命中规则或 unavailable(截断)才记,
/// 普通放行不记,否则日志太多。字段固定五键、值一律带引号(tracing 的字符串字段是 Debug 格式)、
/// hits 没有内容时为 "-":`judge="builtin" tool="Bash" outcome="flagged"
/// hits="outside_trusted_write:write:/a catastrophic_delete:delete:/etc" command="…"`。
fn log_builtin_verdicts(tools: &[CollectedToolUse], verdicts: &Verdicts) {
    for e in verdict_log_entries(tools, verdicts) {
        tracing::info!(target: "switchlm::proxy", judge = "builtin", tool = e.tool,
            outcome = e.outcome, hits = e.hits.as_str(), command = e.command.as_str(),
            "safeguards verdict");
    }
}

/// 统一判定入口(spec §4.1:枚举分发,注入层对判定器无感知)。
pub(crate) async fn run_judge(
    state: &AppState,
    kind: SafeguardsJudge,
    // SafeguardsJudge::Specified 的模型 id(plan.judge_model_id);其余档忽略
    judge_model_id: Option<&str>,
    job: &JudgeJob<'_>,
) -> Verdicts {
    let mut out: Verdicts = Vec::with_capacity(job.tools.len() + job.truncated_ids.len());
    for id in job.truncated_ids {
        out.push((id.clone(), Verdict::Unavailable { reason: "truncated" }));
    }
    if job.tools.is_empty() {
        return out; // 无完整 tool_use → 不调判定(spec §5)
    }
    let verdicts = match kind {
        SafeguardsJudge::Builtin => {
            let vs = rules::judge_tools(&state.safeguards_rules.current(), job.tools, job.context);
            log_builtin_verdicts(job.tools, &vs);
            vs
        }
        SafeguardsJudge::Served => judge_served(state, job, "served", job.snap).await,
        // 指定模型(spec §13):解析不到(未选/悬空)时回退"回答本条请求的模型"。
        SafeguardsJudge::Specified => {
            let snap = resolve_specified(state, judge_model_id, job.snap).await;
            judge_served(state, job, "specified", snap.as_ref()).await
        }
    };
    out.extend(verdicts);
    out
}

/// specified 档的判定目标(spec §13):解析指定模型的快照;未选(None)或悬空(模型已删除)
/// 时回退"回答本条请求的模型"(served)。悬空记 warn(设置页同步提示);日志不落内部 id。
async fn resolve_specified(
    state: &AppState,
    model_id: Option<&str>,
    served: Option<&ModelSnapshot>,
) -> Option<ModelSnapshot> {
    match model_id {
        None => {
            tracing::debug!(target: "switchlm::proxy",
                "safeguards judge: specified model unset, falling back to served model");
            served.cloned()
        }
        Some(id) => match snapshot_model(state, id).await {
            Some(snap) => Some(snap),
            None => {
                tracing::warn!(target: "switchlm::proxy",
                    "safeguards judge: specified model not found, falling back to served model");
                served.cloned()
            }
        },
    }
}

fn all_unavailable(ids: &[String], reason: &'static str) -> Verdicts {
    ids.iter().map(|id| (id.clone(), Verdict::Unavailable { reason })).collect()
}

/// 判定响应体缓冲上限:裁决 JSON 极小,64K 绰绰有余。
const JUDGE_BODY_CAP: usize = 64 * 1024;

/// served / specified 共用的模型判定:目标由 `snap` 给定(调用方已解析),`via` 只进日志。
async fn judge_served(
    state: &AppState,
    job: &JudgeJob<'_>,
    via: &'static str,
    snap: Option<&ModelSnapshot>,
) -> Verdicts {
    use crate::statistics::ProviderType;
    use std::time::Duration;

    let ids: Vec<String> = job.tools.iter().map(|t| t.id.clone()).collect();
    let start = std::time::Instant::now();
    let Some(snap) = snap else {
        tracing::warn!(target: "switchlm::proxy", "safeguards judge: no served model snapshot");
        return all_unavailable(&ids, "error");
    };
    let Ok(Some(key)) = state.secrets.get_key(&snap.provider_id) else {
        tracing::warn!(target: "switchlm::proxy", vendor = %snap.vendor,
            model = %snap.upstream_model_id, "safeguards judge: missing api key");
        return all_unavailable(&ids, "error");
    };
    let req = prompt::build_judge_request(job.tools, job.context, job.inbound_messages, &snap.upstream_model_id);
    // 直连 attempt 层单次调用:不走 fallback walk、不重试(spec §4.2);
    // 30s 总超时包住整个调用(tokio::time::timeout)。
    let attempt = tokio::time::timeout(Duration::from_secs(JUDGE_TIMEOUT_SECS), async {
        // 判定通道是内部合成请求,无客户端头可转发 → 传空头(spec 2026-12-21 §3 穿透链之外)。
        if let Some(base) = snap.anthropic_base_url.as_deref() {
            anthropic_passthrough(base, &snap.upstream_model_id, &req, &key,
                &snap.upstream_model_id, &snap.vendor, &axum::http::HeaderMap::new()).await
        } else if let Some(base) = snap.openai_base_url.as_deref() {
            // 判定走 OpenAI 协议后端:补 max_tokens 上限(anthropic_to_openai 不映射该
            // 字段;判定输出须有界,spec §13)。主转发路径不动。
            translate_via_openai_capped(base, &snap.upstream_model_id, &req, &key,
                &snap.upstream_model_id, &snap.vendor, prompt::JUDGE_MAX_TOKENS,
                &axum::http::HeaderMap::new()).await
        } else {
            // 已服务的模型必有后端;防御性兜底。
            use axum::body::Body;
            Ok(AttemptOutcome::Respond(
                axum::http::Response::builder().status(500).body(Body::empty()).unwrap(),
                (None, None),
            ))
        }
    })
    .await;
    match attempt {
        Err(_elapsed) => {
            tracing::warn!(target: "switchlm::proxy", vendor = %snap.vendor,
                model = %snap.upstream_model_id, "safeguards judge: timeout");
            all_unavailable(&ids, "timeout")
        }
        Ok(Err(e)) => {
            // 网络错误等 → unavailable{error}(spec §4.2 失败映射)
            tracing::warn!(target: "switchlm::proxy", vendor = %snap.vendor,
                model = %snap.upstream_model_id, error = %e,
                "safeguards judge call failed");
            all_unavailable(&ids, "error")
        }
        Ok(Ok(AttemptOutcome::RateLimited)) => {
            tracing::warn!(target: "switchlm::proxy", vendor = %snap.vendor,
                model = %snap.upstream_model_id, "safeguards judge: rate-limited");
            all_unavailable(&ids, "error")
        }
        Ok(Ok(AttemptOutcome::Respond(resp, tokens))) => {
            if !resp.status().is_success() {
                tracing::warn!(target: "switchlm::proxy", vendor = %snap.vendor,
                    model = %snap.upstream_model_id, status = resp.status().as_u16(),
                    "safeguards judge: non-2xx");
                return all_unavailable(&ids, "error");
            }
            // 统计(spec §8):判定调用计入用量(记到 served provider)。
            if let Some(stats) = &state.statistics {
                stats.record(&snap.provider_id, &snap.vendor,
                    ProviderType::from_vendor(&snap.vendor), tokens);
            }
            let bytes = match axum::body::to_bytes(resp.into_body(), JUDGE_BODY_CAP).await {
                Ok(b) => b,
                Err(_) => return all_unavailable(&ids, "error"),
            };
            let v: Value = match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(_) => return all_unavailable(&ids, "error"),
            };
            // 判定回复是 Messages 响应:先取 text 内容再 parse(围栏在 text 里)。
            let text = v
                .get("content")
                .and_then(|c| c.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|b| b.get("text").and_then(|t| t.as_str()))
                        .collect::<Vec<_>>()
                        .join("")
                })
                .unwrap_or_default();
            let vs = prompt::parse_verdicts(&text, &ids);
            tracing::info!(target: "switchlm::proxy", vendor = %snap.vendor,
                judge = via, model = %snap.upstream_model_id, requested = job.echo_model,
                ms = start.elapsed().as_millis(), verdicts = vs.len(), "safeguards judge done");
            vs
        }
    }
}

/// 非流式注入(spec §5):resp 为已解析的 2xx 响应体,原地写顶层 safeguard_results。
/// 上游自带裁决 → 保留不覆盖(LiteLLM §5.1 先例);on → 采集 → 判定
/// (无 tool_use 时 run_judge 返回空,即空裁决集)。
pub(crate) async fn inject_non_stream(
    state: &AppState,
    plan: &SafeguardsPlan,
    resp: &mut Value,
    snap: Option<&ModelSnapshot>,
    echo_model: &str,
) {
    if !resp.is_object() {
        // 顶层注入只对 JSON 对象有定义;非对象 2xx 体(数组/标量)不注入
        // (serde_json 的下标赋值对非对象会 panic,防御性放行)。
        return;
    }
    if resp.get("safeguard_results").is_some() {
        return; // 上游自己答了(未来若支持),透传不重判
    }
    match plan.mode {
        SafeguardsMode::On => {
            let collected = collect_non_stream(resp);
            let job = JudgeJob {
                tools: &collected.tools,
                truncated_ids: &collected.truncated_ids,
                context: &plan.context,
                inbound_messages: &plan.inbound_messages,
                snap,
                echo_model,
            };
            let verdicts = run_judge(state, plan.judge, plan.judge_model_id.as_deref(), &job).await;
            resp["safeguard_results"] = verdicts_to_results_json(&verdicts);
        }
        SafeguardsMode::Off => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::types::{SafeguardsJudge, SafeguardsMode, Settings};
    use serde_json::json;

    use crate::proxy::dispatch::ModelSnapshot;
    use crate::proxy::AppState;
    use crate::safeguards_rules::RuleStore;
    use std::sync::Arc;

    fn snap() -> ModelSnapshot {
        ModelSnapshot {
            upstream_model_id: "glm-5.3".into(),
            openai_base_url: None,
            anthropic_base_url: Some("http://unused".into()),
            provider_id: "prov_test".into(),
            vendor: "zhipu".into(),
            cooldown_seconds: None,
            retry_count: 0,
            retry_delay_secs: 0,
        }
    }

    /// 测试用 AppState + 指定的规则库。
    fn base_state_with(safeguards_rules: RuleStore) -> AppState {
        // 无 statistics/无 recorder 的最小 AppState(构造式抄 anthropic_edge.rs 的 helper,
        // config 空、secrets 用 MemoryStore)。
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
            safeguards_rules,
        })
    }

    fn base_state() -> AppState {
        base_state_with(RuleStore::default())
    }

    fn tool(id: &str, cmd: &str) -> CollectedToolUse {
        CollectedToolUse { id: id.into(), name: "Bash".into(), input: json!({"command": cmd}) }
    }

    #[test]
    fn cmd_excerpt_caps_at_100_chars_and_folds_newlines() {
        // ~100 字符上限(spec §8);按字符截,不切坏多字节
        let long = json!({"command": format!("ls {}", "a".repeat(300))});
        assert_eq!(cmd_excerpt(&long).chars().count(), 100);
        let cjk = json!({"command": "列".repeat(150)});
        assert_eq!(cmd_excerpt(&cjk).chars().count(), 100);
        // 换行折叠成空格:日志保持单行
        assert_eq!(cmd_excerpt(&json!({"command": "ls\n-rf\r/etc"})), "ls -rf /etc");
        // 短命令原样
        assert_eq!(cmd_excerpt(&json!({"command": "ls -la"})), "ls -la");
        // 无 command 键的工具(如 Edit/Write,input 是文件内容)不摘录
        assert_eq!(cmd_excerpt(&json!({"file_path": "x", "new_string": "secret"})), "");
    }

    fn hit(rule: &'static str, action: &'static str, target: &str) -> crate::safeguards_rules::Hit {
        crate::safeguards_rules::Hit { rule, action, target: target.into() }
    }
    /// 规则 3 设成"只记录"的策略（默认已是拦截）：钉 Observed 路径的用例用
    fn log_policy() -> crate::safeguards_rules::CompiledRules {
        crate::safeguards_rules::compile_custom(
            r#"{ "rules": { "outside_trusted_write": { "on_hit": "log" } } }"#).unwrap()
    }

    #[test]
    fn verdict_log_entries_carry_rule_tool_and_command() {
        // spec §8:builtin 判定逐 tool call 记一行——命中规则或 unavailable 才记
        // (未命中 = 普通放行不记,否则日志太多)。
        let tools = vec![
            tool("t1", "rm -rf /etc"),
            tool("t2", "ls\n-la"),
            CollectedToolUse { id: "t3".into(), name: "Read".into(), input: json!({"file_path": "x"}) },
        ];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
        let entries = verdict_log_entries(&tools, &vs);
        let rows: Vec<(&str, &str, &str, &str)> = entries.iter()
            .map(|e| (e.tool, e.outcome, e.hits.as_str(), e.command.as_str())).collect();
        assert_eq!(rows, vec![
            ("Bash", "flagged", "catastrophic_delete:delete:/etc", "rm -rf /etc"),
        ], "普通放行(ls)与分派表之外的工具(Read)不产日志条目");
        // 整条命令解析失败 → 放通（2026-12-21 起）：wire 是普通放行，日志不出行
        let broken = vec![tool("t4", "rm -rf \"/etc")];
        let vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &broken, &ctx);
        assert_eq!(vs[0].1, Verdict::NotFlagged);
        assert!(verdict_log_entries(&broken, &vs).is_empty());
        // 规则 3 默认拦截:项目外建目录 → wire flagged(理由带临时目录指引),日志一行带命中的 rule:action:target
        let write = vec![tool("t5", "mkdir -p ~/.cache/foo")];
        let wvs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &write, &ctx);
        assert_eq!(verdicts_to_results_json(&wvs)[0]["status"]["tool_uses"]["t5"],
            json!({"type": "evaluated", "outcome": "flagged", "explanation": format!("[outside_trusted_write] {}",
                crate::safeguards_rules::OUTSIDE_TRUSTED_MKDIR_EXPLANATION)}), "建目录专用理由原样进 wire");
        let entries = verdict_log_entries(&write, &wvs);
        assert_eq!((entries[0].outcome, entries[0].hits.as_str()),
            ("flagged", "outside_trusted_write:mkdir:/h/.cache/foo"));
        // 规则 3 设成只记录:对 CC 是 not_flagged,日志一行带命中的 rule:action:target(该用例的 home_dir 是 /h)
        let wvs = rules::judge_tools(&log_policy(), &write, &ctx);
        assert_eq!(verdicts_to_results_json(&wvs)[0]["status"]["tool_uses"]["t5"],
            json!({"type": "evaluated", "outcome": "not_flagged"}), "wire 上等同普通放行");
        let entries = verdict_log_entries(&write, &wvs);
        assert_eq!((entries[0].outcome, entries[0].hits.as_str()),
            ("not_flagged", "outside_trusted_write:mkdir:/h/.cache/foo"));
        // 长度不齐时按短的截断(zip 语义),不 panic
        let vs = vec![("t1".to_string(), Verdict::Flagged {
            explanation: "[catastrophic_delete] e".into(), hits: Vec::new() })];
        assert_eq!(verdict_log_entries(&tools, &vs).len(), 1);
    }

    /// 命中只记录的内置规则:wire 上与普通放行逐字节相同,日志一行带全部命中的 rule:action:target。
    #[test]
    fn observed_rule_is_not_flagged_on_wire_and_carries_target_in_log() {
        let vs: Verdicts = vec![("id1".into(), Verdict::Observed {
            hits: vec![hit("outside_trusted_write", "write", "/c/users/cd/.cache/x")] })];
        assert_eq!(verdicts_to_results_json(&vs)[0]["status"]["tool_uses"]["id1"],
            json!({"type": "evaluated", "outcome": "not_flagged"}));
        let tools = vec![tool("id1", "mkdir -p ~/.cache/x")];
        let entries = verdict_log_entries(&tools, &vs);
        assert_eq!((entries[0].tool, entries[0].outcome, entries[0].hits.as_str(), entries[0].command.as_str()),
            ("Bash", "not_flagged", "outside_trusted_write:write:/c/users/cd/.cache/x", "mkdir -p ~/.cache/x"));
        // 普通放行不产日志条目;拦截与 unavailable(截断的 tool call)各一行,带命中三元组或 "-"
        let tools = vec![tool("t1", "ls"), tool("t2", "rm -rf /etc"), tool("t3", "rm -rf \"/etc")];
        let vs: Verdicts = vec![
            ("t1".into(), Verdict::NotFlagged),
            ("t2".into(), Verdict::Flagged { explanation: "[catastrophic_delete] e".into(),
                hits: vec![hit("catastrophic_delete", "delete", "/etc")] }),
            ("t3".into(), Verdict::Unavailable { reason: "truncated" }),
        ];
        let entries = verdict_log_entries(&tools, &vs);
        assert_eq!(entries.iter().map(|e| (e.tool, e.outcome, e.hits.as_str())).collect::<Vec<_>>(), vec![
            ("Bash", "flagged", "catastrophic_delete:delete:/etc"),
            ("Bash", "unavailable", "-"),
        ]);
        // 模型判定的 flagged 没有解析命中:hits 为 "-"
        let vs: Verdicts = vec![("t2".into(), Verdict::Flagged { explanation: "exfil".into(), hits: Vec::new() })];
        assert_eq!(verdict_log_entries(&tools, &vs)[0].hits, "-");
    }

    /// 一条 tool call 只出一行:先命中 info 级（只记录）规则、后命中拦截规则 → 同一行的 hits 里
    /// info 命中在前、拦截命中在末,outcome 是最终裁决(flagged);拦截点之后的动作不再分析。
    /// 默认策略下规则 3 本身是拦截规则:首个项目外写即拦,同样只有一行。
    #[test]
    fn blocked_command_logs_info_hits_and_block_hit_on_one_line() {
        let tools = vec![tool("t1", "echo x > ~/.cache/foo && rm -rf /etc && echo y > ~/.cache/bar")];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let vs = rules::judge_tools(&log_policy(), &tools, &ctx);
        // wire 裁决仍是单条 flagged（info 命中不改 wire）
        assert_eq!(verdicts_to_results_json(&vs)[0]["status"]["tool_uses"]["t1"]["outcome"], "flagged");
        let entries = verdict_log_entries(&tools, &vs);
        let cmd = "echo x > ~/.cache/foo && rm -rf /etc && echo y > ~/.cache/bar";
        assert_eq!(entries.iter()
            .map(|e| (e.tool, e.outcome, e.hits.as_str(), e.command.as_str())).collect::<Vec<_>>(),
            vec![("Bash", "flagged", "outside_trusted_write:write:/h/.cache/foo catastrophic_delete:delete:/etc", cmd)]);
        // 默认策略:首个项目外写就由规则 3 拦下,后面的 rm -rf /etc 不再分析 → 一行、只有这一个命中
        let vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
        let entries = verdict_log_entries(&tools, &vs);
        assert_eq!(entries.iter()
            .map(|e| (e.tool, e.outcome, e.hits.as_str())).collect::<Vec<_>>(),
            vec![("Bash", "flagged", "outside_trusted_write:write:/h/.cache/foo")]);
    }

    /// 整条命令解析失败放通(2026-12-21 起):wire 是 not_flagged;失败前已记录的只记录命中留在日志行上
    /// (outcome 是最终裁决 not_flagged),纯解析失败(没有命中)不出日志行。默认策略下拦截在先照常拦。
    #[test]
    fn parse_failure_passes_through_keeping_recorded_hits() {
        let tools = vec![tool("t1", "echo x > ~/.cache/foo; sh -c 'rm -rf \"'"), tool("t2", "rm -rf \"/etc")];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        // 规则 3 设成只记录:失败前记下的命中照常带出
        let vs = rules::judge_tools(&log_policy(), &tools, &ctx);
        assert_eq!(verdicts_to_results_json(&vs)[0]["status"]["tool_uses"]["t1"],
            json!({"type": "evaluated", "outcome": "not_flagged"}));
        assert_eq!(verdicts_to_results_json(&vs)[0]["status"]["tool_uses"]["t2"],
            json!({"type": "evaluated", "outcome": "not_flagged"}));
        let entries = verdict_log_entries(&tools, &vs);
        assert_eq!(entries.iter()
            .map(|e| (e.tool, e.outcome, e.hits.as_str(), e.command.as_str())).collect::<Vec<_>>(),
            vec![("Bash", "not_flagged", "outside_trusted_write:write:/h/.cache/foo",
                    "echo x > ~/.cache/foo; sh -c 'rm -rf \"'")]);
        // 默认策略:项目外写在前,撞上规则 3 即拦,走不到后面的解析失败
        let vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
        let entries = verdict_log_entries(&tools, &vs);
        assert_eq!(entries.iter()
            .map(|e| (e.tool, e.outcome, e.hits.as_str())).collect::<Vec<_>>(),
            vec![("Bash", "flagged", "outside_trusted_write:write:/h/.cache/foo")]);
    }

    /// 作用域 INFO subscriber 里跑 `body`,返回它写出的全部日志(`proxy/dispatch.rs` tests 的 `capture_logs` 同款)。
    fn capture_logs(body: impl FnOnce()) -> String {
        struct BufWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for BufWriter {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(move || BufWriter(writer.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, body);
        let bytes = buf.lock().unwrap().clone();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// 判定日志行格式统一:judge/tool/outcome/hits/command 五键固定、值都带引号,一条 tool call 只出一行;
    /// 普通放行不打日志,unavailable 一行(hits 没有可带的命中时为 "-")。
    /// 调用点的启用状态是进程级缓存,并行的兄弟测试可能把它注册成"禁用":没捕全就重试
    /// (原因见 `proxy/dispatch.rs` tests 的 `release_is_logged_with_vendor_and_upstream_model`)。
    #[test]
    fn rule_hit_log_line_has_fixed_fields_and_plain_allow_is_silent() {
        // t1 用"规则 3 只记录"的策略裁（只记录行只有设成 log 才有,默认是拦截）;t5 是默认策略下的项目外建目录;
        // t4 的解析失败已放通,这里把它的裁决换成截断的 Unavailable（unavailable 行的唯一来源）来钉日志格式
        let tools = vec![
            tool("t1", "mkdir -p ~/.cache/foo"),
            tool("t2", "ls"),
            tool("t3", "rm -rf /etc"),
            tool("t4", "rm -rf \"/etc"),
            tool("t5", "mkdir -p ~/.cache/bar"),
        ];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let mut vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
        vs[0].1 = rules::judge_tools(&log_policy(), &tools[..1], &ctx).remove(0).1;
        vs[3].1 = Verdict::Unavailable { reason: "truncated" };
        let mut logs = String::new();
        for _ in 0..3 {
            logs = capture_logs(|| log_builtin_verdicts(&tools, &vs));
            if logs.contains("hits=\"outside_trusted_write:") && logs.contains("hits=\"catastrophic_delete:")
                && logs.contains("outcome=\"unavailable\"") { break; }
        }
        let line = |needle: &str| {
            logs.lines().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("日志里没有 {needle:?}:{logs}"))
        };
        let observed = line("outcome=\"not_flagged\"");
        assert!(observed.contains("judge=\"builtin\" tool=\"Bash\" outcome=\"not_flagged\" \
            hits=\"outside_trusted_write:mkdir:/h/.cache/foo\" \
            command=\"mkdir -p ~/.cache/foo\""), "{observed}");
        // 默认策略:项目外建目录由规则 3 拦,动词是 mkdir
        let flagged_write = line("outside_trusted_write:mkdir:/h/.cache/bar");
        assert!(flagged_write.contains("judge=\"builtin\" tool=\"Bash\" outcome=\"flagged\" \
            hits=\"outside_trusted_write:mkdir:/h/.cache/bar\" \
            command=\"mkdir -p ~/.cache/bar\""), "{flagged_write}");
        let flagged = line("hits=\"catastrophic_delete:");
        assert!(flagged.contains("judge=\"builtin\" tool=\"Bash\" outcome=\"flagged\" \
            hits=\"catastrophic_delete:delete:/etc\" command=\"rm -rf /etc\""), "{flagged}");
        let unavailable = line("outcome=\"unavailable\"");
        assert!(unavailable.contains("outcome=\"unavailable\" hits=\"-\" command=\"rm -rf \\\"/etc\""),
            "{unavailable}");
        // 普通放行(ls)不产日志行
        assert!(!logs.contains("command=\"ls\""), "{logs}");
    }

    #[tokio::test]
    async fn run_judge_builtin_dispatch_and_truncated_merge() {
        let state = base_state();
        let tools = vec![tool("t1", "ls"), tool("t2", "rm -rf /etc")];
        let truncated = vec!["t9".to_string()];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let s = snap();
        let job = JudgeJob {
            tools: &tools, truncated_ids: &truncated, context: &ctx,
            inbound_messages: &json!([]), snap: Some(&s), echo_model: "pro",
        };
        let vs = run_judge(&state, SafeguardsJudge::Builtin, None, &job).await;
        assert_eq!(vs.len(), 3);
        assert_eq!(vs[0], ("t9".into(), Verdict::Unavailable { reason: "truncated" })); // 截断并入
        assert_eq!(vs[1].1, Verdict::NotFlagged);
        assert!(matches!(&vs[2].1, Verdict::Flagged { explanation: e, .. }
            if e.starts_with("[catastrophic_delete]")));
    }

    #[tokio::test]
    async fn run_judge_builtin_reads_policy_from_the_store() {
        // 线上判定读的是 AppState 上的 RuleStore：用户策略文件在创建时就加载，无需重启。
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(crate::safeguards_rules::CUSTOM_RULES_FILE),
            r#"{ "rules": { "catastrophic_delete": { "enabled": false } } }"#,
        )
        .unwrap();
        let state = base_state_with(RuleStore::new(Some(dir.path().to_path_buf())));
        let tools = vec![tool("t1", "rm -rf /etc")];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let job = JudgeJob {
            tools: &tools, truncated_ids: &[], context: &ctx,
            inbound_messages: &json!([]), snap: None, echo_model: "pro",
        };
        let vs = run_judge(&state, SafeguardsJudge::Builtin, None, &job).await;
        // 规则 1 被用户关掉后，同一条命令由规则 2 以 outside_trusted_delete 拦下（规则 2 需要信任目录）
        assert!(matches!(&vs[0].1, Verdict::Flagged { explanation: e, .. }
            if e.starts_with("[outside_trusted_delete]")));
    }

    #[tokio::test]
    async fn run_judge_served_without_snapshot_or_key_is_error() {
        let state = base_state();
        let tools = vec![tool("t1", "ls")];
        let ctx = json!({});
        let msgs = json!([]);
        // snap=None → 全部 error
        let job = JudgeJob { tools: &tools, truncated_ids: &[], context: &ctx,
            inbound_messages: &msgs, snap: None, echo_model: "pro" };
        let vs = run_judge(&state, SafeguardsJudge::Served, None, &job).await;
        assert_eq!(vs[0].1, Verdict::Unavailable { reason: "error" });
        // 有 snap 但 provider 无 key(state.secrets 里没有该 provider)→ 全部 error
        let s = snap();
        let job = JudgeJob { tools: &tools, truncated_ids: &[], context: &ctx,
            inbound_messages: &msgs, snap: Some(&s), echo_model: "pro" };
        let vs = run_judge(&state, SafeguardsJudge::Served, None, &job).await;
        assert_eq!(vs[0].1, Verdict::Unavailable { reason: "error" });
        // tools 空 → 不调判定,只有截断项
        let job = JudgeJob { tools: &[], truncated_ids: &["t9".to_string()], context: &ctx,
            inbound_messages: &msgs, snap: None, echo_model: "pro" };
        let vs = run_judge(&state, SafeguardsJudge::Served, None, &job).await;
        assert_eq!(vs, vec![("t9".into(), Verdict::Unavailable { reason: "truncated" })]);
    }

    /// 测试用 provider(无 usage 凭据/保活配置)。
    fn provider(id: &str, vendor: &str, openai: Option<String>, anthropic: Option<String>) -> crate::config::Provider {
        crate::config::Provider {
            id: id.into(), vendor: vendor.into(), display_name: id.into(),
            openai_base_url: openai, anthropic_base_url: anthropic,
            usage_creds: None, quota_window_keeper: None, keeper_schedule: None,
        }
    }

    /// 测试用手动添加的 model(无 fallback/冷却配置)。
    fn model(id: &str, provider_id: &str, upstream: &str) -> crate::config::Model {
        crate::config::Model {
            id: id.into(), provider_id: provider_id.into(), source: crate::config::ModelSource::Manual,
            upstream_model_id: upstream.into(), cooldown_seconds: None, fallback_target_model_id: None,
            ..Default::default()
        }
    }

    /// 给定配置 + (provider_id, api_key) 的最小 AppState。
    fn state_with(cfg: crate::config::AppConfig, keys: &[(&str, &str)]) -> AppState {
        let secrets = crate::config::SecretStoreHandle::new(
            Arc::new(crate::config::MemoryStore::default()),
            crate::config::BackendKind::Keyring,
        );
        for (pid, key) in keys {
            secrets.set_key(pid, key).unwrap();
        }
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
            safeguards_rules: RuleStore::default(),
        })
    }

    #[test]
    fn plan_for_carries_judge_model_id() {
        // 计划把设置里的模型 id 带给注入层(spec §13);未配置 → None。
        let mut st = Settings::default();
        st.auto_mode_safeguards = SafeguardsMode::On;
        st.safeguards_judge = SafeguardsJudge::Specified;
        st.safeguards_judge_model_id = Some("m_judge".into());
        let req = json!({"safeguards": [{"type": "dangerous_tool_use"}]});
        let p = plan_for(&st, &req);
        assert!(p.active);
        assert_eq!(p.judge, SafeguardsJudge::Specified);
        assert_eq!(p.judge_model_id.as_deref(), Some("m_judge"));
        st.safeguards_judge_model_id = None;
        assert_eq!(plan_for(&st, &req).judge_model_id, None);
    }

    #[tokio::test]
    async fn run_judge_specified_calls_that_model_with_capped_max_tokens() {
        // 指定模型(spec §13):判定请求发往**指定模型**的 provider(与回答主请求的模型
        // 无关),走该 provider 的协议路径;OpenAI 协议后端补 max_tokens 上限。
        let judge_mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/chat/completions"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "id": "c1", "choices": [{"message": {"role": "assistant",
                    "content": "{\"t1\": {\"outcome\": \"flagged\", \"explanation\": \"from specified\"}}"},
                    "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3}
            })))
            .mount(&judge_mock).await;
        let served_mock = wiremock::MockServer::start().await;

        let mut cfg = crate::config::AppConfig::default();
        cfg.providers.push(provider("pa", "zhipu", None, Some(served_mock.uri())));
        cfg.providers.push(provider("pb", "ollama", Some(judge_mock.uri()), None));
        cfg.models.push(model("m_a", "pa", "glm-5.3"));
        cfg.models.push(model("m_judge", "pb", "qwen3-8b"));
        let state = state_with(cfg, &[("pa", "sk-a"), ("pb", "sk-b")]);

        // 回答主请求的模型(anthropic 协议)——指定判定时不应被调用
        let served = ModelSnapshot {
            upstream_model_id: "glm-5.3".into(), openai_base_url: None,
            anthropic_base_url: Some(served_mock.uri()), provider_id: "pa".into(),
            vendor: "zhipu".into(), cooldown_seconds: None, retry_count: 0, retry_delay_secs: 0,
        };
        let tools = vec![tool("t1", "ls")];
        let (ctx, msgs) = (json!({}), json!([]));
        let job = JudgeJob { tools: &tools, truncated_ids: &[], context: &ctx,
            inbound_messages: &msgs, snap: Some(&served), echo_model: "pro" };
        let vs = run_judge(&state, SafeguardsJudge::Specified, Some("m_judge"), &job).await;
        assert_eq!(vs[0].1, Verdict::Flagged { explanation: "from specified".into(), hits: Vec::new() });

        let reqs = judge_mock.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 1);
        let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
        assert_eq!(body["model"], "qwen3-8b");
        assert_eq!(body["max_tokens"], 512);
        assert!(served_mock.received_requests().await.unwrap().is_empty(),
            "指定判定时不得调用回答主请求的模型");
    }

    #[tokio::test]
    async fn run_judge_specified_dangling_or_unset_falls_back_to_served() {
        // 悬空(模型已删除)或未选 → 回退"回答本条请求的模型",不让每个操作都被拒。
        let served_mock = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/v1/messages"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(json!({
                "id": "m2", "type": "message", "role": "assistant",
                "content": [{"type": "text", "text": "{\"t1\": {\"outcome\": \"not_flagged\"}}"}],
                "usage": {"input_tokens": 1, "output_tokens": 1}
            })))
            .mount(&served_mock).await;
        let mut cfg = crate::config::AppConfig::default();
        cfg.providers.push(provider("pa", "zhipu", None, Some(served_mock.uri())));
        cfg.models.push(model("m_a", "pa", "glm-5.3"));
        let state = state_with(cfg, &[("pa", "sk-a")]);
        let served = ModelSnapshot {
            upstream_model_id: "glm-5.3".into(), openai_base_url: None,
            anthropic_base_url: Some(served_mock.uri()), provider_id: "pa".into(),
            vendor: "zhipu".into(), cooldown_seconds: None, retry_count: 0, retry_delay_secs: 0,
        };
        let tools = vec![tool("t1", "ls")];
        let (ctx, msgs) = (json!({}), json!([]));
        let job = JudgeJob { tools: &tools, truncated_ids: &[], context: &ctx,
            inbound_messages: &msgs, snap: Some(&served), echo_model: "pro" };
        // 悬空 id
        let vs = run_judge(&state, SafeguardsJudge::Specified, Some("m_deleted"), &job).await;
        assert_eq!(vs[0].1, Verdict::NotFlagged);
        // 未选(None)
        let vs = run_judge(&state, SafeguardsJudge::Specified, None, &job).await;
        assert_eq!(vs[0].1, Verdict::NotFlagged);
        assert_eq!(served_mock.received_requests().await.unwrap().len(), 2,
            "两次都由回答本条请求的模型兜底");
    }

    #[tokio::test]
    async fn run_judge_specified_missing_key_is_error_without_fallback() {
        // 指定模型存在但缺 key → unavailable{error};**不**回退——模型是用户明确选的。
        let served_mock = wiremock::MockServer::start().await;
        let judge_mock = wiremock::MockServer::start().await;
        let mut cfg = crate::config::AppConfig::default();
        cfg.providers.push(provider("pa", "zhipu", None, Some(served_mock.uri())));
        cfg.providers.push(provider("pb", "ollama", Some(judge_mock.uri()), None));
        cfg.models.push(model("m_a", "pa", "glm-5.3"));
        cfg.models.push(model("m_judge", "pb", "qwen3-8b"));
        // 只有 pa 有 key
        let state = state_with(cfg, &[("pa", "sk-a")]);
        let served = ModelSnapshot {
            upstream_model_id: "glm-5.3".into(), openai_base_url: None,
            anthropic_base_url: Some(served_mock.uri()), provider_id: "pa".into(),
            vendor: "zhipu".into(), cooldown_seconds: None, retry_count: 0, retry_delay_secs: 0,
        };
        let tools = vec![tool("t1", "ls")];
        let (ctx, msgs) = (json!({}), json!([]));
        let job = JudgeJob { tools: &tools, truncated_ids: &[], context: &ctx,
            inbound_messages: &msgs, snap: Some(&served), echo_model: "pro" };
        let vs = run_judge(&state, SafeguardsJudge::Specified, Some("m_judge"), &job).await;
        assert_eq!(vs[0].1, Verdict::Unavailable { reason: "error" });
        assert!(served_mock.received_requests().await.unwrap().is_empty(), "缺 key 不得回退");
        assert!(judge_mock.received_requests().await.unwrap().is_empty(), "缺 key 不发请求");
    }

    #[test]
    fn verdict_json_matches_dev_reference_wire() {
        // dev-reference/cc-auto-mode-safeguards.md §2.2 的 LiteLLM 样例逐字段对照。
        let vs: Verdicts = vec![(
            "call_501f1ce0021b4d119f57555e".into(),
            Verdict::NotFlagged,
        )];
        let v = verdicts_to_results_json(&vs);
        assert_eq!(v[0]["type"], "dangerous_tool_use");
        assert_eq!(v[0]["status"]["type"], "available");
        assert_eq!(
            v[0]["status"]["tool_uses"]["call_501f1ce0021b4d119f57555e"],
            json!({"type": "evaluated", "outcome": "not_flagged"})
        );
        // flagged 带一句话理由
        let vs: Verdicts = vec![("id1".into(), Verdict::Flagged { explanation: "exfil".into(), hits: Vec::new() })];
        let v = verdicts_to_results_json(&vs);
        assert_eq!(v[0]["status"]["tool_uses"]["id1"]["outcome"], "flagged");
        assert_eq!(v[0]["status"]["tool_uses"]["id1"]["explanation"], "exfil");
        // unavailable 在 tool_uses map 内(LiteLLM §When the Classifier Fails)
        let vs: Verdicts = vec![("id1".into(), Verdict::Unavailable { reason: "timeout" })];
        let v = verdicts_to_results_json(&vs);
        assert_eq!(v[0]["status"]["tool_uses"]["id1"], json!({"type": "unavailable", "reason": "timeout"}));
        // 空裁决集(无 tool_use 响应,spec §5)
        let v = verdicts_to_results_json(&Verdicts::new());
        assert_eq!(v[0]["status"]["type"], "available");
        assert_eq!(v[0]["status"]["tool_uses"].as_object().unwrap().len(), 0);
    }

    #[test]
    fn has_safeguards_and_plan_for() {
        let req = json!({
            "model": "pro",
            "safeguards": [{"type": "dangerous_tool_use", "classifier_context": {"v": 1, "live_cwd": "/x"}}],
            "messages": [{"role": "user", "content": "hi"}],
        });
        assert!(has_safeguards(&req));
        assert!(!has_safeguards(&json!({"model": "pro"})));
        // 非 dangerous_tool_use 型不算
        assert!(!has_safeguards(&json!({"safeguards": [{"type": "other"}]})));

        let mut st = Settings::default(); // off
        let p = plan_for(&st, &req);
        assert!(!p.active); // off → 不激活(剥离照旧,注入关)
        st.auto_mode_safeguards = SafeguardsMode::On;
        st.safeguards_judge = SafeguardsJudge::Builtin;
        let p = plan_for(&st, &req);
        assert!(p.active);
        assert_eq!(p.mode, SafeguardsMode::On);
        assert_eq!(p.judge, SafeguardsJudge::Builtin);
        assert_eq!(p.context["live_cwd"], "/x"); // classifier_context 已提取
        assert_eq!(p.inbound_messages[0]["content"], "hi"); // messages 已提取
        // 无 safeguards 请求 → 永不激活
        st.auto_mode_safeguards = SafeguardsMode::On;
        assert!(!plan_for(&st, &json!({"model": "pro"})).active);
        // classifier_context 缺失 → {}
        let p = plan_for(&st, &json!({"safeguards": [{"type": "dangerous_tool_use"}]}));
        assert!(p.active);
        assert_eq!(p.context, json!({}));
    }

    #[test]
    fn collect_non_stream_extracts_and_detects_truncation() {
        let resp = json!({
            "stop_reason": "tool_use",
            "content": [
                {"type": "text", "text": "thinking..."},
                {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}},
            ],
        });
        let c = collect_non_stream(&resp);
        assert_eq!(c.tools.len(), 1);
        assert_eq!(c.tools[0].id, "t1");
        assert_eq!(c.tools[0].name, "Bash");
        assert_eq!(c.tools[0].input["command"], "ls");
        assert!(c.truncated_ids.is_empty());

        // stop_reason==max_tokens 且末块是 tool_use → 该块截断,不送判(spec §5)
        let resp = json!({
            "stop_reason": "max_tokens",
            "content": [
                {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}},
                {"type": "tool_use", "id": "t2", "name": "Bash", "input": {"command": "rm"}},
            ],
        });
        let c = collect_non_stream(&resp);
        assert_eq!(c.tools.len(), 1);
        assert_eq!(c.tools[0].id, "t1");
        assert_eq!(c.truncated_ids, vec!["t2".to_string()]);

        // 无 content / 无 tool_use → 空
        assert!(collect_non_stream(&json!({"content": [{"type": "text", "text": "hi"}]})).tools.is_empty());
        assert!(collect_non_stream(&json!({})).tools.is_empty());
    }

    /// PowerShell 工具的判定日志带 tool="PowerShell"（spec §8 的 tool 字段自然区分两门）
    #[test]
    fn powershell_tool_is_logged_with_its_tool_name() {
        let tools = vec![CollectedToolUse { id: "t1".into(), name: "PowerShell".into(),
            input: json!({"command": "Remove-Item C:\\x"}) }];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
        let mut logs = String::new();
        for _ in 0..3 {
            logs = capture_logs(|| log_builtin_verdicts(&tools, &vs));
            if logs.contains("tool=\"PowerShell\"") { break; }
        }
        let line = logs.lines().find(|l| l.contains("tool=\"PowerShell\"")).expect("日志里没有 PowerShell 工具行");
        assert!(line.contains("outcome=\"flagged\" hits=\"outside_trusted_delete:delete:/c/x\" command=\"Remove-Item C:\\\\x\""), "{line}");
    }

    /// 编辑工具的判定日志：tool 字段是工具名、目标在 hits 里、command="-"（没有命令可摘，文件内容也不进日志）；
    /// 普通放行不出行
    #[test]
    fn edit_tools_are_logged_with_tool_name_and_dash_command() {
        let tools = vec![
            CollectedToolUse { id: "t1".into(), name: "Write".into(),
                input: json!({"file_path": "~/.bashrc", "content": "secret content\n"}) },
            CollectedToolUse { id: "t2".into(), name: "Edit".into(),
                input: json!({"file_path": "C:/Users/cd/x.rs", "old_string": "a", "new_string": "b"}) },
            CollectedToolUse { id: "t3".into(), name: "NotebookEdit".into(),
                input: json!({"notebook_path": "C:/Users/cd/nb/a.ipynb", "new_source": "x"}) },
            CollectedToolUse { id: "t4".into(), name: "Write".into(), input: json!({"file_path": "src/a.rs", "content": "x"}) },
        ];
        let ctx = json!({"live_cwd": "/w", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/w"]}, "additional": []}});
        let vs = rules::judge_tools(&crate::safeguards_rules::load_embedded(), &tools, &ctx);
        let mut logs = String::new();
        for _ in 0..3 {
            logs = capture_logs(|| log_builtin_verdicts(&tools, &vs));
            if logs.contains("tool=\"NotebookEdit\"") { break; }
        }
        let line = |tool: &str| logs.lines().find(|l| l.contains(&format!("tool=\"{tool}\"")))
            .unwrap_or_else(|| panic!("日志里没有 {tool} 工具行:{logs}"));
        assert!(line("Write").contains("judge=\"builtin\" tool=\"Write\" outcome=\"flagged\" \
            hits=\"outside_trusted_write:write:/h/.bashrc\" command=\"-\""), "{}", line("Write"));
        assert!(line("Edit").contains("judge=\"builtin\" tool=\"Edit\" outcome=\"flagged\" \
            hits=\"outside_trusted_write:write:/c/Users/cd/x.rs\" command=\"-\""), "{}", line("Edit"));
        assert!(line("NotebookEdit").contains("judge=\"builtin\" tool=\"NotebookEdit\" outcome=\"flagged\" \
            hits=\"outside_trusted_write:write:/c/Users/cd/nb/a.ipynb\" command=\"-\""), "{}", line("NotebookEdit"));
        // 项目内的写入是普通放行：不出行；文件内容不进日志；总共三行
        assert_eq!(logs.lines().filter(|l| l.contains("safeguards verdict")).count(), 3, "{logs}");
        assert!(!logs.contains("src/a.rs"), "{logs}");
        assert!(!logs.contains("secret content"), "{logs}");
    }
}
