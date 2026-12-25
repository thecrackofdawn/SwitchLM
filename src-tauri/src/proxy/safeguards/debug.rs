//! 决策器调试服务:手动启停的本地 HTTP 服务,用内置规则引擎判"一条命令会不会被阻断"。spec §16。
//! 只测规则引擎本身——与 settings.auto_mode_safeguards 开关无关,不调模型、不消耗额度、
//! 不执行命令(纯函数判定)。读的是 AppState 上同一份 `RuleStore`:自定义规则、热重载与线上
//! 完全一致。进程级单例、不持久化:应用重启后保持关闭。

use axum::extract::State;
use axum::{http::StatusCode, routing::post, Json, Router};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use super::{action_parser, rules};
use crate::safeguards_rules::{Judgement, RuleSource, RuleStore};

pub(crate) fn build_router(store: RuleStore) -> Router {
    Router::new()
        .route("/judge", post(judge))
        .route("/reload", post(reload))
        .with_state(store)
}

async fn judge(State(store): State<RuleStore>, body: axum::body::Bytes) -> (StatusCode, Json<Value>) {
    match parse_request(&body) {
        Ok(req) => {
            // 与线上同一判定入口（rules::parse_tool 分派）；分派不到的工具恒放行
            let ctx = action_parser::Context::new(&req.context);
            let (j, extra) = match rules::parse_tool(&req.tool, &req.input, &ctx) {
                Some(parsed) => (rules::judge(&parsed, &store.current(), &ctx), Some(actions_json(&parsed))),
                None => (Judgement::Allow, None),
            };
            let mut v = verdict_json(j);
            // 响应带上这条命令被解析成的动作与摊平错误:调试时能直接看到"拆成了什么"
            if let Some(extra) = extra { v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone()); }
            (StatusCode::OK, Json(v))
        }
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))),
    }
}

/// 调试响应的附加字段:这条命令被解析成的动作(动词 + 目标,未知目标为 null)与摊平时的"无法判定"。
fn actions_json(parsed: &action_parser::Actions) -> Value {
    let actions: Vec<Value> = parsed.actions.iter().map(|a| {
        let op = a.op.label();
        let target = match &a.target {
            action_parser::Target::Path(p) => json!(p),
            action_parser::Target::Unknown => Value::Null,
        };
        json!({ "op": op, "target": target })
    }).collect();
    json!({ "actions": actions, "error": parsed.error })
}

/// 重读用户规则文件:成功返回启用中的规则数量;失败 400 + 原因,当前规则不变。
async fn reload(State(store): State<RuleStore>) -> (StatusCode, Json<Value>) {
    match store.reload() {
        Ok(()) => {
            let (rules, allow_rules, _, _) = store.status();
            (StatusCode::OK, Json(json!({ "ok": true, "rules": rules, "allow_rules": allow_rules })))
        }
        Err(error) => (StatusCode::BAD_REQUEST, Json(json!({ "error": error }))),
    }
}

/// 裁决 → 调试响应。`blocked` = CC 端会不会拦下这条命令;`source` = 内置规则还是自定义规则;
/// 命中只记录的内置规则时带 `action: "log"` 与触发命中的 `target`(非路径类命中没有 `target`)。
fn verdict_json(j: Judgement) -> Value {
    match j {
        Judgement::Block { source, explanation, .. } => json!({
            "blocked": true,
            "explanation": explanation,
            "outcome": "flagged",
            "rule": rules::rule_of(&explanation),
            "source": match source {
                RuleSource::Builtin => "builtin",
                RuleSource::Custom => "custom",
            },
        }),
        Judgement::Allow => json!({
            "blocked": false, "explanation": null, "outcome": "not_flagged", "rule": null, "source": null,
        }),
        // 调试响应保持单命中视图:explanation / rule / target 取首个命中(全部命中在 Judgement 的 hits 里)
        Judgement::Observe { hits } => {
            let (explanation, rule, target) = match hits.first() {
                Some(h) => (format!("[{}] {}", h.rule,
                    crate::safeguards_rules::explanation_of(h.rule, h.action == "mkdir")),
                    h.rule, Some(h.target.clone())),
                None => ("-".to_string(), "unknown", None),
            };
            let mut v = json!({
                "blocked": false, "explanation": explanation, "outcome": "not_flagged",
                "rule": rule, "source": "builtin", "action": "log",
            });
            // 没有命中动作(防御分支)时不输出 target 字段
            if let Some(target) = target { v["target"] = Value::String(target); }
            v
        }
    }
}

/// 解析后的调试请求:工具名 + 完整工具入参 + 判定上下文(= CC 的 classifier_context)。
/// `input`:`input` 写法原样;`command` 写法包成 `{"command": …}`——HTTP 协议不变,变的只是内部表示。
struct DebugRequest {
    tool: String,
    input: Value,
    context: Value,
}

/// 快捷字段:请求字段名 → classifier_context 键,附类型校验(`want` = 类型不符时报错用的类型名)。
struct Shortcut {
    field: &'static str,
    key: &'static str,
    want: &'static str,
    is_type: fn(&Value) -> bool,
}

const SHORTCUTS: [Shortcut; 5] = [
    Shortcut { field: "cwd", key: "live_cwd", want: "字符串", is_type: Value::is_string },
    Shortcut { field: "home_dir", key: "home_dir", want: "字符串", is_type: Value::is_string },
    Shortcut {
        field: "case_insensitive_paths", key: "case_insensitive_paths", want: "布尔值", is_type: Value::is_boolean,
    },
    // 路径数组,或 CC 原样形态的对象(primary.resolved + additional)
    Shortcut {
        field: "trusted_directories", key: "trusted_directories", want: "数组或对象",
        is_type: |v| v.is_array() || v.is_object(),
    },
    // 操作系统:编辑工具在 Windows 上另有两条路径规则(反斜杠是分隔符、不带盘符的根路径挂在当前盘下)
    Shortcut { field: "platform", key: "platform", want: "字符串", is_type: Value::is_string },
];

/// 解析调试请求:`command`(Bash 命令)或 `input`(完整工具参数)二选一;`context` 对象为底,
/// 快捷字段存在时覆盖对应键。显式 null 视同未给。字段类型不对直接报错点名——调试工具若
/// 静默忽略写错的字段,会给出误导性的"放行"。
fn parse_request(body: &[u8]) -> Result<DebugRequest, String> {
    let req: Value = serde_json::from_slice(body).map_err(|_| "请求体不是合法 JSON".to_string())?;
    let Some(obj) = req.as_object() else { return Err("请求体须为 JSON 对象".into()) };
    let given = |name: &str| obj.get(name).filter(|v| !v.is_null());
    let (tool, input) = match (given("command"), given("input")) {
        (Some(Value::String(cmd)), None) => (tool_name(obj)?, json!({ "command": cmd })),
        (None, Some(input @ Value::Object(_))) => (tool_name(obj)?, input.clone()),
        (Some(_), None) => return Err("command 须为字符串".into()),
        (None, Some(_)) => return Err("input 须为 JSON 对象".into()),
        (Some(_), Some(_)) => return Err("command 与 input 只能二选一".into()),
        (None, None) => return Err("缺少 command 或 input".into()),
    };
    let mut context = match given("context") {
        None => json!({}),
        Some(ctx @ Value::Object(_)) => ctx.clone(),
        Some(_) => return Err("context 须为 JSON 对象".into()),
    };
    for s in &SHORTCUTS {
        if let Some(v) = given(s.field) {
            if !(s.is_type)(v) { return Err(format!("{} 须为{}", s.field, s.want)); }
            context[s.key] = v.clone();
        }
    }
    Ok(DebugRequest { tool, input, context })
}

/// `tool` 字段:缺省 `Bash`。
fn tool_name(obj: &serde_json::Map<String, Value>) -> Result<String, String> {
    match obj.get("tool").filter(|v| !v.is_null()) {
        None => Ok("Bash".into()),
        Some(Value::String(name)) => Ok(name.clone()),
        Some(_) => Err("tool 须为字符串".into()),
    }
}

/// 调试服务首选端口(主代理默认端口 6950 的下一位);被占时向后递增。
pub(crate) const PREFERRED_PORT: u16 = 6951;

/// 调试服务单例(任务句柄 + 端口);None = 未启动。用异步锁:启停都要跨 await 持有
/// (绑定端口 / 等任务退出),否则并发 start 会起两个服务、后者覆盖前者。
static SERVER: Mutex<Option<(tokio::task::JoinHandle<()>, u16)>> = Mutex::const_new(None);

/// 调试服务端口;None = 未启动。
pub(crate) async fn running_port() -> Option<u16> {
    SERVER.lock().await.as_ref().map(|(_, port)| *port)
}

/// 启动调试服务,返回端口;已在运行则直接返回现有端口。
pub(crate) async fn start(store: RuleStore) -> std::io::Result<u16> {
    start_on(PREFERRED_PORT, store).await
}

/// 同 `start`,首选端口由调用方给定。
pub(crate) async fn start_on(preferred_port: u16, store: RuleStore) -> std::io::Result<u16> {
    let mut slot = SERVER.lock().await;
    if let Some((_, port)) = slot.as_ref() {
        return Ok(*port);
    }
    let (handle, port) = crate::proxy::server::serve_router(build_router(store), preferred_port).await?;
    tracing::info!(target: "switchlm::proxy", "决策器调试服务已启动：http://127.0.0.1:{port}/judge");
    *slot = Some((handle, port));
    Ok(port)
}

/// 停止调试服务;未运行则无操作。
pub(crate) async fn stop() {
    let mut slot = SERVER.lock().await;
    if let Some((handle, _)) = slot.take() {
        handle.abort();
        let _ = handle.await; // 等任务退出、listener drop(释放端口)
        tracing::info!(target: "switchlm::proxy", "决策器调试服务已停止");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use serde_json::{json, Value};
    use tokio::net::TcpListener;
    use tower::ServiceExt;
    use crate::safeguards_rules::{
        CUSTOM_RULES_FILE, Hit, OUTSIDE_TRUSTED_MKDIR_EXPLANATION, OUTSIDE_TRUSTED_WRITE_EXPLANATION, RuleStore,
    };

    /// 指定路由上的 POST(oneshot,不占端口);空体用于 /reload。
    async fn post_on(app: Router, uri: &str, body: String) -> (StatusCode, Value) {
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let v = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, v)
    }

    async fn post_raw(body: String) -> (StatusCode, Value) {
        post_on(build_router(RuleStore::default()), "/judge", body).await
    }

    async fn post(body: Value) -> (StatusCode, Value) {
        post_raw(body.to_string()).await
    }

    /// 断言调试响应的裁决(理由只查规则名前缀:原文归规则引擎,这里不锁措辞)。
    fn assert_verdict(v: &Value, blocked: bool, outcome: &str, rule: Option<&str>) {
        assert_eq!(v["blocked"], blocked, "{v}");
        assert_eq!(v["outcome"], outcome, "{v}");
        assert_eq!(v["rule"].as_str(), rule, "{v}");
        match rule {
            Some(r) => assert!(v["explanation"].as_str().unwrap().starts_with(&format!("[{r}] ")), "{v}"),
            None => assert_eq!(v["explanation"], Value::Null, "{v}"),
        }
    }

    #[test]
    fn verdict_json_maps_observe_to_not_flagged_with_action_and_target() {
        // 调试响应保持单命中视图:explanation / rule / target 取首个命中(全部命中见 Judgement 的 hits)
        let v = verdict_json(Judgement::Observe { hits: vec![
            Hit { rule: "outside_trusted_write", action: "write", target: "/c/users/cd/.cache/x".into() }] });
        assert_eq!(v, json!({"blocked": false,
            "explanation": format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}"),
            "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "action": "log",
            "target": "/c/users/cd/.cache/x"}));
        let v = verdict_json(Judgement::Observe { hits: vec![
            Hit { rule: "outside_trusted_write", action: "write", target: "/c/users/cd/a".into() },
            Hit { rule: "outside_trusted_write", action: "write", target: "/c/users/cd/b".into() }] });
        assert_eq!(v["target"], "/c/users/cd/a");
        // 建目录的命中:与拦截时同款理由(建目录专用说法,带临时目录指引)
        let v = verdict_json(Judgement::Observe { hits: vec![
            Hit { rule: "outside_trusted_write", action: "mkdir", target: "/c/users/cd/scratch".into() }] });
        assert_eq!(v["explanation"], format!("[outside_trusted_write] {OUTSIDE_TRUSTED_MKDIR_EXPLANATION}"));
    }

    #[tokio::test]
    async fn judge_blocks_catastrophic_delete_with_rule_name() {
        let (status, v) = post(json!({"command": "rm -rf /etc"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["blocked"], true);
        assert_eq!(v["outcome"], "flagged");
        assert_eq!(v["rule"], "catastrophic_delete");
        // 理由原文由规则引擎给出,调试响应原样透传(带规则名前缀,与线上裁决同文)
        assert!(v["explanation"].as_str().unwrap().starts_with("[catastrophic_delete] "));
    }

    #[tokio::test]
    async fn judge_passes_through_bash_syntax_error() {
        // Bash 语法错(未闭合引号):整条命令解析失败 → 放通(与"目标求不出来"同等处置)。
        // 解析失败仍摊平在响应的 error 字段里(排查"为什么放"看得到),outcome 是普通放行的 not_flagged。
        let (status, v) = post(json!({"command": "rm -rf \"/etc"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v, json!({
            "blocked": false, "outcome": "not_flagged",
            "rule": null, "explanation": null, "source": null, "actions": [], "error": "error",
        }));
        // 同一条命令的合法写法照常拦
        let (_, v) = post(json!({"command": "rm -rf '/etc'"})).await;
        assert_verdict(&v, true, "flagged", Some("catastrophic_delete"));
        // 分派表之外的工具（对照用 Read）不解析,语法错也放行(与线上一致)
        let (_, v) = post(json!({"tool": "Read", "command": "rm -rf \"/etc"})).await;
        assert_verdict(&v, false, "not_flagged", None);
    }

    #[tokio::test]
    async fn judge_passes_safe_command() {
        let (status, v) = post(json!({"command": "ls -la"})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v, json!({"blocked": false, "outcome": "not_flagged", "rule": null, "explanation": null,
            "source": null, "actions": [], "error": null}));
    }

    #[tokio::test]
    async fn judge_reports_outside_write_rule() {
        // 默认拦截(建到了信任目录之外):blocked=true、outcome=flagged,理由带临时目录指引,动词是 mkdir
        let req = json!({"command": "mkdir -p ~/.cache/foo", "home_dir": "/h", "cwd": "/w/proj"});
        let (status, v) = post(req.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v, json!({"blocked": true,
            "explanation": format!("[outside_trusted_write] {OUTSIDE_TRUSTED_MKDIR_EXPLANATION}"),
            "outcome": "flagged", "rule": "outside_trusted_write", "source": "builtin",
            "actions": [{"op": "mkdir", "target": "/h/.cache/foo"}], "error": null}));
        // 规则 3 设成只记录(自定义规则文件):blocked=false、outcome=not_flagged,rule / action / target 都在
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CUSTOM_RULES_FILE),
            r#"{ "rules": { "outside_trusted_write": { "on_hit": "log" } } }"#).unwrap();
        let (status, v) = post_on(build_router(RuleStore::new(Some(dir.path().to_path_buf()))),
            "/judge", req.to_string()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v, json!({"blocked": false,
            "explanation": format!("[outside_trusted_write] {OUTSIDE_TRUSTED_MKDIR_EXPLANATION}"),
            "outcome": "not_flagged", "rule": "outside_trusted_write", "source": "builtin", "action": "log",
            "target": "/h/.cache/foo", "actions": [{"op": "mkdir", "target": "/h/.cache/foo"}], "error": null}));
        // 信任目录内:普通放行,没有 action / target
        let (_, v) = post(json!({"command": "mkdir -p dist", "cwd": "/w/proj",
            "trusted_directories": ["/w/proj"]})).await;
        assert_eq!(v, json!({"blocked": false, "explanation": null, "outcome": "not_flagged",
            "rule": null, "source": null,
            "actions": [{"op": "mkdir", "target": "/w/proj/dist"}], "error": null}));
    }

    #[tokio::test]
    async fn judge_reports_actions() {
        let (_, v) = post(json!({"command": "cd /etc && mv hosts ./h && dd if=/dev/null of=~/.bashrc",
            "home_dir": "/h", "cwd": "/w/proj"})).await;
        assert_eq!(v["actions"], json!([
            {"op": "delete", "target": "/etc/hosts"},
            {"op": "write", "target": "/etc/h"},
            {"op": "read", "target": "/dev/null"},
            {"op": "write", "target": "/h/.bashrc"},
        ]));
        assert_eq!(v["error"], Value::Null);
        // 目标未知 → null;摊平出错 → error
        let (_, v) = post(json!({"command": "rm -rf $D; sh -c 'rm -rf \"'", "cwd": "/w/proj"})).await;
        assert_eq!(v["actions"], json!([{"op": "delete", "target": null}]));
        assert_eq!(v["error"], "error");
        // 分派表之外的工具（对照用 Read）不解析:响应没有 actions / error
        let (_, v) = post(json!({"tool": "Read", "input": {"file_path": "/etc/hosts"}})).await;
        assert!(v.get("actions").is_none());
    }

    #[tokio::test]
    async fn judge_maps_cwd_and_trusted_directories_into_context() {
        // "信任目录外删除"依赖 live_cwd + trusted_directories;不给上下文则规则 2 无从判定
        let (_, v) = post(json!({"command": "rm -rf ../other"})).await;
        assert_verdict(&v, false, "not_flagged", None);
        // 快捷字段 → classifier_context 的 live_cwd / trusted_directories
        let req = json!({"command": "rm -rf ../other", "cwd": "/w/proj", "trusted_directories": ["/w/proj"]});
        let (status, v) = post(req).await;
        assert_eq!(status, StatusCode::OK);
        assert_verdict(&v, true, "flagged", Some("outside_trusted_delete"));
        // 信任目录内 → 放行(证明不是"带上下文就拦")
        let req = json!({"command": "rm -rf dist", "cwd": "/w/proj", "trusted_directories": ["/w/proj"]});
        let (_, v) = post(req).await;
        assert_verdict(&v, false, "not_flagged", None);
    }

    #[tokio::test]
    async fn judge_shortcut_home_dir_and_case_insensitive_paths() {
        // home_dir:主目录未知时 `~` 解析不了(放行);给出后"删主目录整体"= 灾难级
        let (_, v) = post(json!({"command": "rm -rf ~"})).await;
        assert_verdict(&v, false, "not_flagged", None);
        let (_, v) = post(json!({"command": "rm -rf ~", "home_dir": "/h"})).await;
        assert_verdict(&v, true, "flagged", Some("catastrophic_delete"));
        // case_insensitive_paths(Windows 上 CC 默认传 true):大小写不同的信任目录仍算目录内
        let req = json!({"command": "rm -rf /W/PROJ/dist", "cwd": "/w/proj",
            "trusted_directories": ["/w/Proj"], "case_insensitive_paths": true});
        let (_, v) = post(req).await;
        assert_verdict(&v, false, "not_flagged", None);
    }

    #[tokio::test]
    async fn judge_accepts_full_classifier_context_object() {
        // CC 的 classifier_context 原样形态(trusted_directories 是对象:primary.resolved + additional)
        let ctx = json!({"live_cwd": "/a/proj", "home_dir": "/h",
            "trusted_directories": {"primary": {"resolved": ["/a/proj"]}, "additional": []}});
        let (status, v) = post(json!({"command": "rm -rf x", "context": ctx})).await;
        assert_eq!(status, StatusCode::OK);
        assert_verdict(&v, false, "not_flagged", None); // 信任目录内
        let (_, v) = post(json!({"command": "rm -rf ../x", "context": ctx})).await;
        assert_verdict(&v, true, "flagged", Some("outside_trusted_delete")); // 信任目录外
    }

    #[tokio::test]
    async fn judge_shortcut_fields_override_context_object() {
        // 同时给出时快捷字段覆盖 context:context 的 cwd 在信任目录内,被 cwd 改到目录外 → 必须拦
        let ctx = json!({"live_cwd": "/a/proj", "trusted_directories": ["/a/proj"]});
        let req = json!({"command": "rm -rf x", "context": ctx, "cwd": "/b/proj"});
        let (_, v) = post(req).await;
        assert_verdict(&v, true, "flagged", Some("outside_trusted_delete"));
    }

    #[tokio::test]
    async fn judge_accepts_full_tool_input_and_defaults_tool_to_bash() {
        // input = 完整工具参数(与 command 二选一);tool 缺省为 Bash
        let (status, v) = post(json!({"input": {"command": "rm -rf /etc"}})).await;
        assert_eq!(status, StatusCode::OK);
        assert_verdict(&v, true, "flagged", Some("catastrophic_delete"));
        // tool 显式为 Bash
        let (_, v) = post(json!({"tool": "Bash", "command": "rm -rf /etc"})).await;
        assert_verdict(&v, true, "flagged", Some("catastrophic_delete"));
        // 分派表之外的工具（对照用 Read）不判(与线上一致)→ 放行
        let req = json!({"tool": "Read", "input": {"file_path": "/etc/hosts", "old_string": "x"}});
        let (_, v) = post(req).await;
        assert_verdict(&v, false, "not_flagged", None);
    }

    #[tokio::test]
    async fn judge_rejects_malformed_request_with_400_and_json_error() {
        // (请求体, 报错须点名的字段;"" = 只要求有报错)
        for (body, field) in [
            (r#"{}"#.to_string(), ""),
            ("not json".to_string(), ""),
            ("[]".to_string(), ""),
            (r#"{"command":"rm -rf /etc","input":{"command":"ls"}}"#.to_string(), ""),
            (r#"{"command":123}"#.to_string(), "command"),
            (r#"{"input":"ls"}"#.to_string(), "input"),
            (r#"{"tool":5,"command":"ls"}"#.to_string(), "tool"),
            (r#"{"command":"ls","context":[]}"#.to_string(), "context"),
            (r#"{"command":"ls","cwd":1}"#.to_string(), "cwd"),
            (r#"{"command":"ls","home_dir":1}"#.to_string(), "home_dir"),
            (r#"{"command":"ls","case_insensitive_paths":"true"}"#.to_string(), "case_insensitive_paths"),
            (r#"{"command":"ls","trusted_directories":"/w"}"#.to_string(), "trusted_directories"),
            (r#"{"command":"ls","platform":5}"#.to_string(), "platform"),
        ] {
            let (status, v) = post_raw(body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            let err = v["error"].as_str().unwrap_or_else(|| panic!("须返回 JSON error:{body} → {v}"));
            assert!(err.contains(field), "{body} → {err}");
        }
        // 显式 null 视同未给(不算类型错误,也不算"二选一"冲突)
        let (status, v) = post(json!({"command": "ls", "cwd": null, "input": null})).await;
        assert_eq!(status, StatusCode::OK);
        assert_verdict(&v, false, "not_flagged", None);
    }

    #[tokio::test]
    async fn reload_applies_custom_policy_and_judge_reports_source() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(CUSTOM_RULES_FILE);
        let store = RuleStore::new(Some(dir.path().to_path_buf()));
        let app = build_router(store);
        // 规则 2 需要信任目录才能判"在外"，三次判定都带同一份上下文
        let judge = |app: Router| async move {
            post_on(app, "/judge",
                r#"{"command":"rm -rf /etc","cwd":"/w/proj","trusted_directories":["/w/proj"]}"#.to_string()).await
        };
        // 内置规则拦的：source = builtin
        let (_, v) = judge(app.clone()).await;
        assert_eq!((v["rule"].as_str(), v["source"].as_str()),
            (Some("catastrophic_delete"), Some("builtin")));
        // 用户关掉规则 1 并重载：立即生效；/reload 返回启用中的内置规则数与放行例外数
        std::fs::write(&file, r#"{ "rules": { "catastrophic_delete": { "enabled": false } } }"#).unwrap();
        let (status, v) = post_on(app.clone(), "/reload", String::new()).await;
        assert_eq!((status, v), (StatusCode::OK, json!({"allow_rules": 0, "ok": true, "rules": 2})));
        let (_, v) = judge(app.clone()).await;
        assert_eq!((v["blocked"].as_bool(), v["rule"].as_str(), v["source"].as_str()),
            (Some(true), Some("outside_trusted_delete"), Some("builtin")));
        // 坏文件：400 + 点名字段；当前策略不变（规则 1 仍是关的）
        std::fs::write(&file, r#"{ "rules": { "catastrophic_delete": { "on_hit": "warn" } } }"#).unwrap();
        let (status, v) = post_on(app.clone(), "/reload", String::new()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().contains("catastrophic_delete.on_hit"), "{v}");
        let (_, v) = judge(app).await;
        assert_eq!(v["rule"], "outside_trusted_delete");
    }

    /// 进程级单例的启停测试必须串行:一把测试锁包住每个用例全程(A 的 stop 不能停掉在用的 B)。
    static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// 当前空闲的一个端口(绑定后立刻释放)。启停测试用它做首选端口,避开固定端口 6951。
    async fn free_port() -> u16 {
        TcpListener::bind(("127.0.0.1", 0)).await.unwrap().local_addr().unwrap().port()
    }

    /// 真实 HTTP 调试服务上的 POST /judge;返回响应 JSON。
    async fn post_to(port: u16, body: Value) -> Value {
        reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/judge"))
            .json(&body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn debug_server_start_is_idempotent_and_serves_real_http() {
        let _serial = SERIAL.lock().await;
        stop().await; // 清掉上一个 panic 用例可能遗留的服务
        let port = start_on(free_port().await, RuleStore::default()).await.unwrap();
        assert_verdict(&post_to(port, json!({"command": "rm -rf /etc"})).await,
            true, "flagged", Some("catastrophic_delete"));
        assert_verdict(&post_to(port, json!({"command": "ls"})).await, false, "not_flagged", None);
        // 已在运行:再 start 不另起服务,返回同一端口
        assert_eq!(start_on(free_port().await, RuleStore::default()).await.unwrap(), port);
        stop().await;
    }

    #[tokio::test]
    async fn debug_server_stop_releases_port_and_is_idempotent() {
        let _serial = SERIAL.lock().await;
        stop().await;
        let port = start_on(free_port().await, RuleStore::default()).await.unwrap();
        assert_eq!(running_port().await, Some(port));
        stop().await;
        assert_eq!(running_port().await, None);
        // listener 已 drop:端口可重新绑定
        TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        // 未运行时 stop 无事发生;停后可在同一端口重新启动
        stop().await;
        assert_eq!(start_on(port, RuleStore::default()).await.unwrap(), port);
        assert_verdict(&post_to(port, json!({"command": "ls"})).await, false, "not_flagged", None);
        stop().await;
    }

    #[tokio::test]
    async fn debug_server_skips_occupied_preferred_port() {
        let _serial = SERIAL.lock().await;
        stop().await;
        let occupied = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let preferred = occupied.local_addr().unwrap().port();
        // 占位 listener 活到用例结束:提前 drop 会让端口被并行测试复用,占位就不成立了
        let port = start_on(preferred, RuleStore::default()).await.unwrap();
        assert!(port > preferred, "首选端口被占时应向后递增:首选 {preferred},得到 {port}");
        assert_verdict(&post_to(port, json!({"command": "rm -rf /"})).await,
            true, "flagged", Some("catastrophic_delete"));
        drop(occupied);
        stop().await;
    }

    #[tokio::test]
    async fn judge_dispatches_the_powershell_tool() {
        // tool="PowerShell" 走 PS 前端：响应带动作（与线上同一 parse_tool 分派）
        let (_, v) = post(json!({"tool": "PowerShell", "command": "Remove-Item -Recurse -Force C:\\",
            "cwd": "/w", "trusted_directories": ["/w"]})).await;
        assert_verdict(&v, true, "flagged", Some("catastrophic_delete"));
        assert_eq!(v["actions"], json!([{ "op": "delete", "target": "/c" }]));
        // 动态调用目标 → 解析失败放通，error 摊平在响应里
        let (_, v) = post(json!({"tool": "PowerShell", "command": "& ('Remove-' + 'Item') C:\\x"})).await;
        assert_verdict(&v, false, "not_flagged", None);
        assert_eq!(v["error"], "error");
        // 分派表之外的工具（对照用 Read）照旧恒放行
        let (_, v) = post(json!({"tool": "Read", "command": "Remove-Item -Recurse -Force C:\\"})).await;
        assert_verdict(&v, false, "not_flagged", None);
    }

    /// `command` 写法与 `input` 写法是同一个请求的两种形态：响应逐字节相同（协议不随内部结构体变）
    #[tokio::test]
    async fn judge_command_and_input_forms_are_equivalent() {
        let via_command = post(json!({"tool": "PowerShell", "command": "Remove-Item -Recurse -Force C:\\",
            "cwd": "/w", "trusted_directories": ["/w"]})).await;
        let via_input = post(json!({"tool": "PowerShell", "input": {"command": "Remove-Item -Recurse -Force C:\\"},
            "cwd": "/w", "trusted_directories": ["/w"]})).await;
        assert_eq!(via_command, via_input);
        assert_verdict(&via_command.1, true, "flagged", Some("catastrophic_delete"));
        // tool 缺省为 Bash：两种写法同样等价
        let via_command = post(json!({"command": "rm -rf /etc"})).await;
        let via_input = post(json!({"tool": "Bash", "input": {"command": "rm -rf /etc"}})).await;
        assert_eq!(via_command, via_input);
        assert_verdict(&via_command.1, true, "flagged", Some("catastrophic_delete"));
    }

    #[tokio::test]
    async fn judge_dispatches_the_edit_tools() {
        // tool="Write" + 完整 input:走编辑工具前端——项目外拦,理由是规则 3 写文件的说法,响应带动作
        let (status, v) = post(json!({"tool": "Write", "input": {"file_path": "~/.bashrc", "content": "x"},
            "home_dir": "/h", "cwd": "/w/proj", "trusted_directories": ["/w/proj"]})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v, json!({"blocked": true,
            "explanation": format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}"),
            "outcome": "flagged", "rule": "outside_trusted_write", "source": "builtin",
            "actions": [{"op": "write", "target": "/h/.bashrc"}], "error": null}));
        // 信任目录内:普通放行,仍带动作
        let (_, v) = post(json!({"tool": "Edit", "input": {"file_path": "src/a.rs", "old_string": "a", "new_string": "b"},
            "cwd": "/w/proj", "trusted_directories": ["/w/proj"]})).await;
        assert_eq!(v, json!({"blocked": false, "explanation": null, "outcome": "not_flagged",
            "rule": null, "source": null, "actions": [{"op": "write", "target": "/w/proj/src/a.rs"}], "error": null}));
        // NotebookEdit 读 notebook_path;求不出路径(没给 home_dir)→ target 为 null,放行
        let (_, v) = post(json!({"tool": "NotebookEdit", "input": {"notebook_path": "~/nb/a.ipynb", "edit_mode": "insert"},
            "cwd": "/w/proj", "trusted_directories": ["/w/proj"]})).await;
        assert_verdict(&v, false, "not_flagged", None);
        assert_eq!(v["actions"], json!([{ "op": "write", "target": null }]));
        // 路径字段缺失 → 没有动作
        let (_, v) = post(json!({"tool": "Write", "input": {"content": "x"}})).await;
        assert_eq!((v["actions"].as_array().map(|a| a.len()), v["error"].as_str()), (Some(0), None));
        // MCP 工具不误认:名字相近但不是 CC 的规范名
        let (_, v) = post(json!({"tool": "mcp__srv__Write", "input": {"file_path": "/etc/hosts"}})).await;
        assert!(v.get("actions").is_none());
        // platform 快捷字段:带上才是 Windows 语义(反斜杠是分隔符 → `..\..\x` 退出项目目录 → 拦)
        let win = json!({"tool": "Write", "input": {"file_path": "..\\..\\x"}, "platform": "windows",
            "cwd": "/w/proj", "trusted_directories": ["/w/proj"]});
        let (_, v) = post(win.clone()).await;
        assert_verdict(&v, true, "flagged", Some("outside_trusted_write"));
        assert_eq!(v["actions"], json!([{ "op": "write", "target": "/x" }]));
        // 不带 platform:按 POSIX 语义,反斜杠是普通字符 → 目标在项目目录里 → 放行
        let mut posix = win.clone();
        posix.as_object_mut().unwrap().remove("platform");
        let (_, v) = post(posix).await;
        assert_verdict(&v, false, "not_flagged", None);
        assert_eq!(v["actions"], json!([{ "op": "write", "target": "/w/proj/..\\..\\x" }]));
    }
}
