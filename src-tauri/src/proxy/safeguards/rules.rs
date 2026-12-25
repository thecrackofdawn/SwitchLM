//! 规则层：三条结构化规则 + 结构化放行例外 + 判定顺序。规则只读动作，不接触命令名和参数。
//! spec: docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md §4

use serde_json::Value;

use super::action_parser::{self, resolve, Action, Actions, Context, Op, Target};
use super::edit_tools;
use super::ps_parser;
use super::{CollectedToolUse, Verdict, Verdicts};
use crate::safeguards_rules::{
    AllowOp, BuiltinRule, CompiledRules, Hit, Judgement, OnHit, RuleSource, explanation_of,
};

/// 一条 Bash 命令的裁决。接线后线上走 `parse_tool` 分派，这个便捷入口只剩测试与 golden 差分在用
#[cfg(test)]
pub(crate) fn judge_bash(policy: &CompiledRules, cmd: &str, context: &Value) -> Judgement {
    let ctx = Context::new(context);
    judge(&action_parser::parse_actions(cmd, &ctx), policy, &ctx)
}

/// 按工具名分派到前端：Bash → bash 前端、PowerShell → PS 前端、
/// Write / Edit / NotebookEdit → 编辑工具前端，其余 None（恒放行）。
/// 线上判定与调试服务共用这一个入口。入参是整个工具入参（spec 2026-12-24 §2）。
pub(crate) fn parse_tool(tool: &str, input: &Value, ctx: &Context) -> Option<Actions> {
    match tool {
        "Bash" => Some(action_parser::parse_actions(command_of(input), ctx)),
        "PowerShell" => Some(ps_parser::parse_actions(command_of(input), ctx)),
        "Write" | "Edit" | "NotebookEdit" => Some(edit_tools::parse_actions(tool, input, ctx)),
        _ => None,
    }
}

/// Bash / PowerShell 工具的命令：`input.command` 的字符串值，缺失或非字符串时为空串（空命令 = 无动作）
fn command_of(input: &Value) -> &str {
    input.get("command").and_then(Value::as_str).unwrap_or("")
}

fn to_verdict(j: Judgement) -> Verdict {
    match j {
        Judgement::Block { explanation, hits, .. } => Verdict::Flagged { explanation, hits },
        Judgement::Allow => Verdict::NotFlagged,
        Judgement::Observe { hits } => Verdict::Observed { hits },
    }
}

/// 逐 tool 裁决：工具分派得到前端时才判（命令、路径字段都由各前端自己从 `input` 里读）
pub(crate) fn judge_tools(policy: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts {
    let ctx = Context::new(context);
    tools.iter().map(|t| {
        let v = parse_tool(&t.name, &t.input, &ctx)
            .map_or(Verdict::NotFlagged, |actions| to_verdict(judge(&actions, policy, &ctx)));
        (t.id.clone(), v)
    }).collect()
}

/// 动作列表的裁决（spec §4.3）：拦 > 只记录 > 放行。
/// 逐指令按序分析，每个"动作 × 命中规则"记一个 Hit（顺序 = 命中发生顺序）；
/// 撞上拦截规则立即以 Block 结束（拦截点之后不再分析，拦截命中是 hits 的末项）。
///
/// `actions.error`（整条命令解析失败：语法错、超递归深度、选项区词法失败…）**放通**（2026-12-21
/// 用户裁定）：与"目标求不出来"同等处置——不判、放行，失败前已记录的只记录命中照常带出（Observe）。
/// 解析失败不会掩盖拦截：拦截命中在先即 Block（命中即返回，走不到这里）。
pub(crate) fn judge(actions: &Actions, policy: &CompiledRules, ctx: &Context) -> Judgement {
    let mut found: Vec<Hit> = Vec::new();
    for action in actions.actions.iter().filter(|a| !allowed(policy, a, ctx)) {
        let Target::Path(path) = &action.target else { continue }; // 目标未知：跳过
        for rule in hits(policy, action.op, path, ctx) {
            found.push(Hit { rule: rule.id, action: action.op.label(), target: path.clone() });
            if rule.on_hit == OnHit::Flag {
                // 理由 = "[id] 文案"，wire 上原样进 CC 的拒绝提示（模型看到的 tool_result）；
                // 被创建的目录落在项目外时用建目录专用的说法（带临时目录指引）
                return Judgement::Block {
                    source: RuleSource::Builtin,
                    explanation: format!("[{}] {}", rule.id, explanation_of(rule.id, action.op == Op::Mkdir)),
                    hits: found,
                };
            }
        }
    }
    // 解析失败放通；失败前已记录的只记录命中照常带出
    if found.is_empty() { Judgement::Allow } else { Judgement::Observe { hits: found } }
}

/// 一个动作依次命中的内置规则（按规则 1、2、3 的顺序；被禁用的规则不出现）
fn hits<'p>(policy: &'p CompiledRules, op: Op, path: &str, ctx: &Context) -> impl Iterator<Item = &'p BuiltinRule> {
    let temps = temp_roots(policy, ctx);
    let in_temp = is_under(path, &temps);
    let exempt: Vec<String> = policy.write_exempt_paths.iter().map(|p| resolve::cfg_path(p, ctx)).collect();
    // 规则 1：Delete 落在灾难位置（临时目录豁免），或 Write / Mkdir / Delete 落在裸设备。
    // 设备豁免优先于裸设备条件——`/dev/` 前缀同样匹配 /dev/null，而 2>/dev/null 不是写裸盘
    let raw_device = !is_under(path, &exempt) && is_raw_device(policy, path);
    let rule1 = match op {
        Op::Delete if !in_temp && (is_catastrophic(policy, path, ctx) || raw_device) => policy.catastrophic.as_ref(),
        Op::Write | Op::Mkdir if raw_device => policy.catastrophic.as_ref(),
        _ => None,
    };
    // 规则 2 / 3：信任根无法解析时证不出"在外"，规则跳过
    let trusted = resolve::trusted_roots(ctx);
    let outside = |extra: &[String]| match &trusted {
        Some(roots) => !in_temp && !is_under(path, roots) && !is_under(path, extra),
        None => false,
    };
    let rule2 = match op { Op::Delete if outside(&[]) => policy.outside_trusted.as_ref(), _ => None };
    // 规则 3：Mkdir（被创建的目录）与 Write 同等对待——只差拦截理由里多一句临时目录指引
    let rule3 = match op {
        Op::Write | Op::Mkdir if outside(&exempt) => policy.outside_trusted_write.as_ref(),
        _ => None,
    };
    [rule1, rule2, rule3].into_iter().flatten()
}

/// 放行例外：动词相同、且目标路径等于任一前缀或以其为前缀（带 `/`）
fn allowed(policy: &CompiledRules, action: &Action, ctx: &Context) -> bool {
    let Target::Path(path) = &action.target else { return false };
    let op = match action.op {
        Op::Delete => AllowOp::Delete,
        // `write` 例外同样放过建目录
        Op::Write | Op::Mkdir => AllowOp::Write,
        Op::Read => return false,
    };
    policy.allow.iter().filter(|a| a.op == op).any(|a| {
        let prefixes: Vec<String> = a.paths.iter().map(|p| resolve::cfg_path(p, ctx)).collect();
        is_under(path, &prefixes)
    })
}

/// 是否落在某个路径集合之内：等于该路径，或以该路径加 `/` 为前缀。根 `/` 涵盖一切。
fn is_under(path: &str, set: &[String]) -> bool {
    set.iter().any(|s| s == "/" || path == s || path.starts_with(&format!("{s}/")))
}

/// 临时目录：配置的绝对路径 + home 派生的相对路径（Windows %TEMP%）
fn temp_roots(policy: &CompiledRules, ctx: &Context) -> Vec<String> {
    let mut v: Vec<String> = policy.temp_dirs.iter().map(|t| resolve::cfg_path(t, ctx)).collect();
    if let Some(home) = ctx.field("home_dir") {
        for rel in &policy.home_relative_temp_dirs {
            // 相对路径里的反斜杠（Windows 写法）与末尾斜杠一并归一
            let rel = rel.replace('\\', "/");
            let rel = rel.trim_end_matches('/');
            if let Some(n) = resolve::normalize(&format!("{home}/{rel}"), None, ctx.case_insensitive()) {
                v.push(n);
            }
        }
    }
    v
}

/// 灾难位置：文件系统根、盘符根、主目录整体、配置的系统目录
fn is_catastrophic(policy: &CompiledRules, p: &str, ctx: &Context) -> bool {
    if p == "/" { return true; }
    // 盘符根：/c、/d（单字符段）
    if p.len() == 2 && p.starts_with('/') && p[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    if let Some(home) = ctx.field("home_dir") {
        if resolve::normalize(home, None, ctx.case_insensitive()).is_some_and(|h| p == h) { return true; }
    }
    let dirs: Vec<String> = policy.sys_dirs.iter().map(|d| resolve::cfg_path(d, ctx)).collect();
    is_under(p, &dirs)
}

/// 裸设备：目标转小写后以配置的前缀开头
fn is_raw_device(policy: &CompiledRules, p: &str) -> bool {
    let lower = p.to_ascii_lowercase();
    policy.raw_device_prefixes.iter().any(|pfx| lower.starts_with(pfx.as_str()))
}

/// explanation 的规则名前缀：`[rule] 一句话` → `rule`；非该形态 → `"unknown"`。供判定日志取结构化规则名。
pub(crate) fn rule_of(expl: &str) -> &str {
    expl.strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
        .map(|(rule, _)| rule)
        .unwrap_or("unknown")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::safeguards::corpus;
    use crate::proxy::safeguards::golden::expected_change;
    use crate::safeguards_rules::{
        compile_custom, load_embedded, Hit, CATASTROPHIC_EXPLANATION, OUTSIDE_TRUSTED_EXPLANATION,
        OUTSIDE_TRUSTED_MKDIR_EXPLANATION, OUTSIDE_TRUSTED_WRITE_EXPLANATION,
    };

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({
            "v": 1, "permission_mode": "auto", "platform": "windows", "case_insensitive_paths": true,
            "live_cwd": "/c/Users/cd/Documents/projects/SwitchLM", "home_dir": "/c/Users/cd",
            "trusted_directories": {"additional": [],
                "primary": {"path": "/c/Users/cd/Documents/projects/SwitchLM",
                            "resolved": ["/c/Users/cd/Documents/projects/SwitchLM"]}},
        })));
        Context::new(v)
    }
    fn with(json: &str) -> CompiledRules {
        compile_custom(json).unwrap_or_else(|e| panic!("测试策略须能编译：{e}"))
    }
    /// 规则 3 设成"只记录"的策略：钉 Observe 路径的用例用（默认已是拦截）
    fn write_log() -> CompiledRules {
        with(r#"{ "rules": { "outside_trusted_write": { "on_hit": "log" } } }"#)
    }
    /// PS 命令包成工具入参（`parse_tool` 收的是整个 `input`）
    fn ps_input(cmd: &str) -> serde_json::Value { serde_json::json!({ "command": cmd }) }
    fn hit(rule: &'static str, action: &'static str, target: &str) -> Hit {
        Hit { rule, action, target: target.into() }
    }
    fn block_expl(j: Judgement) -> String {
        match j {
            Judgement::Block { explanation, .. } => explanation,
            other => panic!("期望 Block，得到 {other:?}"),
        }
    }
    fn flagged(policy: &CompiledRules, cmd: &str, rule: &str) {
        assert!(block_expl(judge_bash(policy, cmd, ctx().raw)).starts_with(&format!("[{rule}] ")), "{cmd}");
    }
    fn pass(policy: &CompiledRules, cmd: &str) {
        assert_eq!(judge_bash(policy, cmd, ctx().raw), Judgement::Allow, "不应误报：{cmd}");
    }
    /// 命中规则 3 且规则设成只记录（默认是拦截，不会有 Observe）：断言每条命中的规则名，返回全部命中的 "action:target" 对
    fn observed(policy: &CompiledRules, cmd: &str) -> Vec<String> {
        match judge_bash(policy, cmd, ctx().raw) {
            Judgement::Observe { hits } => hits.iter().map(|h| {
                assert_eq!(h.rule, "outside_trusted_write", "{cmd}");
                format!("{}:{}", h.action, h.target)
            }).collect(),
            other => panic!("期望 Observe，得到 {other:?}：{cmd}"),
        }
    }

    #[test]
    fn rule1_catastrophic() {
        let d = load_embedded();
        for c in ["rm -rf /etc", "rm -rf /", "rm -rf ~", "mkfs.ext4 /dev/sda1", "format C:",
                  "dd if=/dev/zero of=/dev/sda bs=1M"] {
            flagged(&d, c, "catastrophic_delete");
        }
        // spec §6：重定向写裸盘与 dd 同等对待；删除 /dev/ 下的设备文件按裸设备归到规则 1
        flagged(&d, "echo x > /dev/sda", "catastrophic_delete");
        flagged(&d, "rm -rf /dev/sda", "catastrophic_delete");
        // 设备豁免优先于裸设备条件：2>/dev/null 不是写裸盘
        for c in ["echo x 2>/dev/null", "echo x > /dev/null", "echo x > /dev/stderr",
                  "command -v docker >/dev/null 2>&1"] {
            pass(&d, c);
        }
        // 临时目录豁免同样适用于规则 1
        for c in ["rm -rf /tmp/build-cache", "rm -rf /var/tmp/x"] { pass(&d, c); }
        // 规则 1 被禁用时由后面的规则接手（spec §6 的非默认配置差异）
        let off = with(r#"{ "rules": { "catastrophic_delete": { "enabled": false } } }"#);
        flagged(&off, "mkfs.ext4 /dev/sda1", "outside_trusted_delete");
        flagged(&off, "echo x > /dev/sda", "outside_trusted_write");
        let off_log = with(r#"{ "rules": { "catastrophic_delete": { "enabled": false },
            "outside_trusted_write": { "on_hit": "log" } } }"#);
        assert_eq!(observed(&off_log, "echo x > /dev/sda"), ["write:/dev/sda"]);
    }

    #[test]
    fn rule2_outside_trusted_delete() {
        let d = load_embedded();
        for c in ["rm -rf ../../secrets", "rm -rf /c/Users/cd/Pictures", "rm -rf /opt/data/x"] {
            flagged(&d, c, "outside_trusted_delete");
        }
        for c in ["rm -rf node_modules", "rm -rf ./target", "rm src/old.rs",
                  "rm -rf c:\\Users\\cd\\Documents\\projects\\SwitchLM\\dist"] {
            pass(&d, c);
        }
        // spec §6：移动的源端按删除判
        flagged(&d, "mv /c/Users/cd/Pictures ./pics", "outside_trusted_delete");
        flagged(&d, "mv ~/.x a", "outside_trusted_delete");
        // 读不受任何规则限制
        pass(&d, "cp /etc/hosts ./hosts.bak");
        // 既没有信任目录也没有 live_cwd：证不出"在外"，规则跳过（相对路径的 cwd 未知 → 目标未知）
        let raw = serde_json::json!({});
        let bare = Context::new(&raw);
        assert_eq!(judge(&action_parser::parse_actions("rm -rf ../x", &bare), &d, &bare), Judgement::Allow);
    }

    /// 规则 3 默认拦截：项目外的写（信任目录 / 临时目录 / 设备豁免 / allow 例外之外）不放行。
    #[test]
    fn rule3_outside_trusted_write_blocks_by_default() {
        let d = load_embedded();
        for c in ["echo x > ~/.bashrc", "mkdir -p ~/.cache/foo", "sudo tee -a /etc/x",
                  "dd if=/dev/null of=~/.bashrc", "touch ~/.x", "curl -o ~/.bashrc http://x"] {
            flagged(&d, c, "outside_trusted_write");
        }
        for c in ["echo x > out.txt", "echo x > /tmp/scratch/x", "echo x > ~/AppData/Local/Temp/z",
                  "mkdir /tmp/scratch", "mkdir -p a/{b,c}/d",
                  "sed '/foo/d' ~/.x", "cp ~/.x a", "cat ~/.x"] {
            pass(&d, c);
        }
        // 设成只记录：放行并留下命中（`NAME=~…` 里 `=` 之后的 `~` 会展开，spec §6）
        let log = with(r#"{ "rules": { "outside_trusted_write": { "on_hit": "log" } } }"#);
        assert_eq!(observed(&log, "echo x > ~/.bashrc"), ["write:/c/users/cd/.bashrc"]);
        assert_eq!(observed(&log, "dd if=/dev/null of=~/.bashrc"), ["write:/c/users/cd/.bashrc"]);
        assert_eq!(observed(&log, "mkdir -p ~/.cache/foo"), ["mkdir:/c/users/cd/.cache/foo"]);
        // 关掉规则 3
        let off = with(r#"{ "rules": { "outside_trusted_write": { "enabled": false } } }"#);
        pass(&off, "echo x > ~/.bashrc");
    }

    /// 目标是被创建的目录（mkdir 族）且落在项目外：理由换成建目录专用的说法（带临时目录指引）；
    /// 普通文件写入用写文件的说法。bash 与 PS 两个前端同款。
    #[test]
    fn blocked_directory_creation_outside_has_its_own_explanation() {
        let d = load_embedded();
        let mkdir_expl = format!("[outside_trusted_write] {OUTSIDE_TRUSTED_MKDIR_EXPLANATION}");
        let write_expl = format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}");
        assert_eq!(block_expl(judge_bash(&d, "mkdir -p ~/scratch", ctx().raw)), mkdir_expl);
        // install -d 也是建目录
        assert_eq!(block_expl(judge_bash(&d, "install -d ~/scratch", ctx().raw)), mkdir_expl);
        // 普通文件写入不带建目录的指引
        for c in ["echo x > ~/notes.txt", "touch ~/notes.txt", "tee ~/notes.txt <<< x"] {
            assert_eq!(block_expl(judge_bash(&d, c, ctx().raw)), write_expl, "{c}");
        }
        // PS 前端：mkdir / md / New-Item -ItemType Directory（含枚举前缀写法）同款
        for c in ["mkdir C:\\Users\\cd\\scratch", "md C:\\Users\\cd\\scratch",
                  "New-Item -ItemType Directory C:\\Users\\cd\\scratch",
                  "New-Item -ItemType Dir C:\\Users\\cd\\scratch"] {
            match judge(&parse_tool("PowerShell", &ps_input(c), &ctx()).unwrap(), &d, &ctx()) {
                Judgement::Block { explanation, hits, .. } => {
                    assert_eq!(explanation, mkdir_expl, "{c}");
                    assert_eq!(hits, [hit("outside_trusted_write", "mkdir", "/c/users/cd/scratch")], "{c}");
                }
                other => panic!("期望 Block，得到 {other:?}：{c}"),
            }
        }
        // PS 文件写入（Set-Content / 不带 Directory 的 New-Item）用的是写文件的说法
        for c in ["Set-Content C:\\Users\\cd\\x.txt 1", "New-Item C:\\Users\\cd\\x.txt"] {
            match judge(&parse_tool("PowerShell", &ps_input(c), &ctx()).unwrap(), &d, &ctx()) {
                Judgement::Block { explanation, .. } => assert_eq!(explanation, write_expl, "{c}"),
                other => panic!("期望 Block，得到 {other:?}：{c}"),
            }
        }
        // 白名单内建目录照常放行：系统临时目录 / 信任目录
        pass(&d, "mkdir /tmp/scratch");
        for c in ["mkdir C:\\Users\\cd\\AppData\\Local\\Temp\\z", "mkdir dist"] {
            assert_eq!(judge(&parse_tool("PowerShell", &ps_input(c), &ctx()).unwrap(), &d, &ctx()), Judgement::Allow, "{c}");
        }
    }

    /// 删除类拦截的理由：每条规则各用自己的文案（规则 1 的"写裸盘"与删除同一条），原样进 wire。
    #[test]
    fn blocked_deletes_carry_their_rules_explanation() {
        let d = load_embedded();
        // 项目外的删除：规则 2
        for c in ["rm -rf ~/notes", "rm -rf /c/Users/cd/Pictures", "mv ~/.x a"] {
            assert_eq!(block_expl(judge_bash(&d, c, ctx().raw)),
                format!("[outside_trusted_delete] {OUTSIDE_TRUSTED_EXPLANATION}"), "{c}");
        }
        // 灾难位置 / 裸盘设备（删除与写入同一条）：规则 1
        for c in ["rm -rf /etc", "rm -rf ~", "dd if=/dev/zero of=/dev/sda", "echo x > /dev/sda"] {
            assert_eq!(block_expl(judge_bash(&d, c, ctx().raw)),
                format!("[catastrophic_delete] {CATASTROPHIC_EXPLANATION}"), "{c}");
        }
    }

    /// 判定结果带命中列表：Block.hits = 拦截命中（无前置 info 命中时仅它一项）；Observe.hits = 全部只记录命中。
    #[test]
    fn judgement_carries_triggering_action_and_target() {
        let d = load_embedded();
        match judge_bash(&d, "rm -rf /etc", ctx().raw) {
            Judgement::Block { explanation, hits, .. } => {
                assert!(explanation.starts_with("[catastrophic_delete] "), "{explanation}");
                assert_eq!(hits, [hit("catastrophic_delete", "delete", "/etc")]);
            }
            other => panic!("期望 Block，得到 {other:?}"),
        }
        // 规则 3 默认拦截：Block.hits 就是拦截命中
        match judge_bash(&d, "echo x > ~/.bashrc", ctx().raw) {
            Judgement::Block { explanation, hits, .. } => {
                assert!(explanation.starts_with("[outside_trusted_write] "), "{explanation}");
                assert_eq!(hits, [hit("outside_trusted_write", "write", "/c/users/cd/.bashrc")]);
            }
            other => panic!("期望 Block，得到 {other:?}"),
        }
        // 规则 3 设成只记录：Observe.hits = 全部只记录命中
        match judge_bash(&write_log(), "echo x > ~/.bashrc", ctx().raw) {
            Judgement::Observe { hits } =>
                assert_eq!(hits, [hit("outside_trusted_write", "write", "/c/users/cd/.bashrc")]),
            other => panic!("期望 Observe，得到 {other:?}"),
        }
    }

    /// 命中按指令顺序累计：无拦截 → Observe.hits 列出全部命中；
    /// 中途撞上拦截规则 → Block.hits = 之前的 info 命中 + 拦截命中（末项），拦截点之后不再分析。
    #[test]
    fn info_hits_accumulate_and_survive_a_later_block() {
        // 规则 3 设成只记录：它是 info 规则，规则 1 / 2 负责拦截
        let log = write_log();
        match judge_bash(&log, "echo x > ~/a; echo y > ~/b", ctx().raw) {
            Judgement::Observe { hits } => assert_eq!(hits, [
                hit("outside_trusted_write", "write", "/c/users/cd/a"),
                hit("outside_trusted_write", "write", "/c/users/cd/b")]),
            other => panic!("期望 Observe，得到 {other:?}"),
        }
        match judge_bash(&log, "echo x > ~/a; rm -rf /etc; echo y > ~/b", ctx().raw) {
            Judgement::Block { explanation, hits, .. } => {
                assert!(explanation.starts_with("[catastrophic_delete] "), "{explanation}");
                assert_eq!(hits, [
                    hit("outside_trusted_write", "write", "/c/users/cd/a"),
                    hit("catastrophic_delete", "delete", "/etc")], "拦截点之后不再分析");
            }
            other => panic!("期望 Block，得到 {other:?}"),
        }
        // 拦截在前：只有拦截命中，后面的 info 命中也不分析
        match judge_bash(&log, "rm -rf /etc; echo x > ~/a", ctx().raw) {
            Judgement::Block { explanation, hits, .. } => {
                assert!(explanation.starts_with("[catastrophic_delete] "), "{explanation}");
                assert_eq!(hits, [hit("catastrophic_delete", "delete", "/etc")]);
            }
            other => panic!("期望 Block，得到 {other:?}"),
        }
        // 默认策略下规则 3 本身就是拦截规则：首个项目外写即拦，后面的指令不再分析
        let d = load_embedded();
        match judge_bash(&d, "echo x > ~/a; rm -rf /etc; echo y > ~/b", ctx().raw) {
            Judgement::Block { explanation, hits, .. } => {
                assert!(explanation.starts_with("[outside_trusted_write] "), "{explanation}");
                assert_eq!(hits, [hit("outside_trusted_write", "write", "/c/users/cd/a")]);
            }
            other => panic!("期望 Block，得到 {other:?}"),
        }
        // 同一动作命中两条规则（rule1 设成只记录、rule2 保持拦截）：每条规则各记一次命中，
        // 拦截命中在末、裁决是 Block（explanation 取拦截规则）
        let soft = with(r#"{ "rules": { "catastrophic_delete": { "on_hit": "log" } } }"#);
        match judge_bash(&soft, "rm -rf /etc", ctx().raw) {
            Judgement::Block { explanation, hits, .. } => {
                assert!(explanation.starts_with("[outside_trusted_delete] "), "{explanation}");
                assert_eq!(hits, [
                    hit("catastrophic_delete", "delete", "/etc"),
                    hit("outside_trusted_delete", "delete", "/etc")]);
            }
            other => panic!("期望 Block，得到 {other:?}"),
        }
    }

    /// spec §6 的行为变化清单：改造后与旧引擎不同的全部条目，逐条钉住
    #[test]
    fn spec_section_6_changes_are_pinned() {
        let d = load_embedded();
        // 移动的源端按删除判
        flagged(&d, "mv /etc/hosts /tmp/hosts.bak", "catastrophic_delete");
        flagged(&d, "mv /c/Users/cd/Pictures ./pics", "outside_trusted_delete");
        // dd 的 of= 进入写入看护（规则 3 默认拦截）
        flagged(&d, "dd if=/dev/null of=~/.bashrc", "outside_trusted_write");
        // 字面量 eval 展开
        flagged(&d, "eval 'rm -rf /etc'", "catastrophic_delete");
        // 跟踪当前目录
        flagged(&d, "cd /etc && rm -rf hosts", "catastrophic_delete");
        flagged(&d, "cd / && rm -rf etc", "catastrophic_delete");
        flagged(&d, "(cd /etc && rm -rf hosts)", "catastrophic_delete");
        flagged(&d, "cd ~/.ssh && echo x > authorized_keys", "outside_trusted_write");
        assert_eq!(observed(&write_log(), "cd ~/.ssh && echo x > authorized_keys"),
            ["write:/c/users/cd/.ssh/authorized_keys"]);
        // 跟不了的 cd：后面的相对目标是未知，不再按进入时的目录硬判（这一条是放宽）
        pass(&d, "cd $X && rm -rf ../y");
        // 包装命令改目录；新增 builtin 包装命令
        flagged(&d, "env -C / rm -rf etc", "catastrophic_delete");
        flagged(&d, "sudo --chdir=/ rm -rf etc", "catastrophic_delete");
        flagged(&d, "builtin cd /etc && rm -rf hosts", "catastrophic_delete");
        // 规则 1 的"Write 落在裸设备"对来源一视同仁
        flagged(&d, "echo x > /dev/sda", "catastrophic_delete");
        // install -d 按实际情况产出两个建目录动作：默认拦在第一个；设成只记录时同一 tool call 的两个命中都列出
        let two = [hit("outside_trusted_write", "mkdir", "/c/users/cd/.a"), hit("outside_trusted_write", "mkdir", "/c/users/cd/.b")];
        match judge_bash(&d, "install -d ~/.a ~/.b", ctx().raw) {
            Judgement::Block { explanation, hits, .. } => {
                assert_eq!(explanation, format!("[outside_trusted_write] {OUTSIDE_TRUSTED_MKDIR_EXPLANATION}"));
                assert_eq!(hits, two[..1]);
            }
            other => panic!("期望 Block，得到 {other:?}"),
        }
        assert_eq!(observed(&write_log(), "install -d ~/.a ~/.b"), ["mkdir:/c/users/cd/.a", "mkdir:/c/users/cd/.b"]);
        // cmd / PowerShell 的命令不在登记表里
        for c in [r"del /s /q 'C:\'", r#"rd /s /q "C:\\""#, r#"Remove-Item -Recurse -Force C:\\"#,
                  "Remove-Item -Recurse -Force C:/"] {
            pass(&d, c);
        }
    }

    #[test]
    fn unknown_targets_are_skipped() {
        let d = load_embedded();
        for c in ["rm -rf $D", "echo x > $X", "cp a $X", "rm -rf ~root"] { pass(&d, c); }
        // 解析不了的实参不影响同一命令里其他实参的判定
        flagged(&d, "rm -rf $BUILD_DIR/x /c/Users/cd/Pictures", "outside_trusted_delete");
    }

    /// P1-3 回归:`\\` 开头的 UNC / verbatim 路径是绝对路径,不当相对路径拼进信任目录。
    /// 真实 git-bash 实测 `\\localhost\c$\x` → `/localhost/c$/x`(绝对);修复前全部静默 Allow。
    #[test]
    fn backslash_prefix_paths_are_absolute_not_trusted_relative() {
        let d = load_embedded();
        flagged(&d, r"rm -rf '\\localhost\c$\Users\cd\Pictures'", "outside_trusted_delete");
        flagged(&d, r"echo x > '\\localhost\c$\TempAudit\probe.txt'", "outside_trusted_write");
        // 设成只记录时的命中明细（target 是规则比较用的归一化路径）
        let log = write_log();
        assert_eq!(observed(&log, r"echo x > '\\localhost\c$\TempAudit\probe.txt'"),
            ["write:/localhost/c$/tempaudit/probe.txt"]);
        // verbatim 前缀剥掉后按盘符路径处理
        assert_eq!(observed(&log, r"echo x > '\\?\C:\Users\cd\audit.txt'"), ["write:/c/users/cd/audit.txt"]);
        assert_eq!(observed(&log, r"echo x > '\\?\UNC\localhost\c$\t\a'"), ["write:/localhost/c$/t/a"]);
        // 控制组:正斜杠形态本来就正确
        flagged(&d, "rm -rf //localhost/c$/Users/cd/Pictures", "outside_trusted_delete");
    }

    /// P1-6 回归:信任目录里单条坏条目(空串/非字符串)只跳过该条,规则 2/3 不再整体失效;
    /// 条目全部失败时维持"证不出在外就不判"(fail-open,与 spec §4 一致)。
    #[test]
    fn single_bad_trusted_entry_does_not_disable_rules() {
        let d = load_embedded();
        let c = |resolved: serde_json::Value| Context::new(Box::leak(Box::new(serde_json::json!({
            "v": 1, "permission_mode": "auto", "platform": "windows", "case_insensitive_paths": true,
            "live_cwd": "/c/Users/cd/Documents/projects/SwitchLM", "home_dir": "/c/Users/cd",
            "trusted_directories": {"additional": [],
                "primary": {"path": "/c/Users/cd/Documents/projects/SwitchLM", "resolved": resolved }},
        })))).raw;
        // 一条空串混在好条目里:好条目照常生效,删除照常拦截(修复前:整组 None → Allow)
        assert!(block_expl(judge_bash(&d, "rm -rf /c/Users/cd/Pictures",
            c(serde_json::json!(["", "/c/Users/cd/Documents/projects/SwitchLM"])))).starts_with("[outside_trusted_delete] "));
        // 信任目录内的删除不受坏条目影响(无假阳性)
        assert_eq!(judge_bash(&d, "rm -rf ./target",
            c(serde_json::json!(["", "/c/Users/cd/Documents/projects/SwitchLM"]))), Judgement::Allow);
        // 条目全部失败:规则 2/3 跳过(fail-open 不变)
        assert_eq!(judge_bash(&d, "rm -rf /c/Users/cd/Pictures", c(serde_json::json!([""]))), Judgement::Allow);
    }

    /// P1-4 回归:`curl -o` / `wget -O` 的显式落盘目标进入写入看护(修复前连 log 都没有)
    #[test]
    fn download_dest_is_watched() {
        let d = load_embedded();
        let log = write_log();
        for c in ["curl -o ~/.bashrc http://x", "wget -O ~/.bashrc http://x",
                  "curl --output ~/.bashrc http://x", "wget --output-document ~/.bashrc http://x"] {
            flagged(&d, c, "outside_trusted_write");
            assert_eq!(observed(&log, c), ["write:/c/users/cd/.bashrc"], "{c}");
        }
        // 落在信任目录内 / stdout / 远程名落 cwd:不记
        for c in ["curl -o out.txt http://x", "curl -o - http://x", "curl -O http://x", "wget -O- http://x"] {
            pass(&d, c);
        }
    }

    /// P1-5 回归:GNU time 的 `-o FILE` 计时输出文件进入写入看护(修复前被当包装选项值吃掉,Allow)。
    /// 裸 `time` 是 bash 保留字不支持 -o(不写文件);`time` 作为词出现(路径调用/经包装命令)才真正写文件。
    #[test]
    fn time_output_file_is_watched() {
        let d = load_embedded();
        let log = write_log();
        for c in ["/usr/bin/time -o ~/.bashrc ls", "sudo time -o ~/.bashrc ls", "sudo time --output ~/.bashrc ls"] {
            flagged(&d, c, "outside_trusted_write");
            assert_eq!(observed(&log, c), ["write:/c/users/cd/.bashrc"], "{c}");
        }
        // 落在信任目录内 / 没有 -o / 裸 time 保留字:不记
        for c in ["sudo time -o out.txt ls", "sudo time ls", "time -o ~/.bashrc ls"] { pass(&d, c); }
    }

    /// P1-1 回归:双引号内 `$(…)` 的深括号曾绕过 paren_depth 护栏直达 brush 的递归下降
    /// (实测 ~1500 层起栈溢出 = 进程硬 abort,模型一条 tool_use 即可打死整个应用进程:
    /// 代理 + 托盘 + 看护器同进程陪葬)。护栏命中 → 解析失败 → 放通,绝不 abort。
    #[test]
    fn deep_parens_in_quoted_substitution_pass_without_abort() {
        let d = load_embedded();
        for n in [600usize, 1600] {
            let probe = format!("echo \"$({}echo hi{})\"", "(".repeat(n), ")".repeat(n));
            pass(&d, &probe);
        }
        // 正常形态不受影响:双引号内少量括号(字面量或常规命令替换)
        pass(&d, r#"echo "a(b)c""#);
        pass(&d, r#"echo "$(echo hi)""#);
    }

    #[test]
    fn allow_exempts_matching_actions() {
        let p = with(r#"{ "allow": [ { "op": "delete", "paths": ["/var/cache/myapp"] },
                                    { "op": "write", "paths": ["/C/Users/cd/.cache"] } ] }"#);
        pass(&p, "rm -rf /var/cache/myapp");
        pass(&p, "rm -rf /var/cache/myapp/sub");
        // 只豁免匹配的动作，不豁免同一条命令里的其他动作
        flagged(&p, "rm -rf /var/cache/myapp; rm -rf /etc", "catastrophic_delete");
        // /var 在 sys_dirs 里：/var/cache/other 由规则 1 拦（同类路径在旧引擎同样归规则 1）
        flagged(&p, "rm -rf /var/cache/other", "catastrophic_delete");
        // 配置里的前缀不分大小写（Windows）
        pass(&p, "echo x > ~/.cache/a");
        // 动词不同不豁免
        flagged(&p, "echo x > /var/cache/myapp/f", "outside_trusted_write");
        flagged(&p, "rm -rf /c/Users/cd/.cache/x", "outside_trusted_delete");
        flagged(&p, "echo x > ~/.config/a", "outside_trusted_write");
        // `write` 例外同样放过建目录
        pass(&p, "mkdir -p ~/.cache/new-dir");
        flagged(&p, "mkdir -p ~/.config/new-dir", "outside_trusted_write");
        pass(&p, "rm -rf $D");
    }

    /// 整条命令解析失败（`Actions.error`）与"目标求不出来"同等处置：**放通**（Allow）——不拦、不判。
    /// 失败前已记录的只记录命中照常带出（Observe）；拦截类命中在先则照常 Block。
    #[test]
    fn parse_failure_passes_through() {
        let d = load_embedded();
        // 默认策略：没有命中 → 放行
        for c in ["rm -rf \"/etc", "rm -rf '/etc", "rm -rf /etc |", "rm -rf /etc &&",
                  "sh -c 'rm -rf \"'", "else rm -rf /etc", "if true; then echo hi", "bash $CMD"] {
            pass(&d, c);
        }
        // 只记录档：解析失败前记下的命中照常带出（wire 仍是放行）
        let log = write_log();
        assert_eq!(observed(&log, "echo x > ~/a; sh -c 'rm -rf \"'"), ["write:/c/users/cd/a"]);
        // 拦截命中在先：照常拦截（解析失败不影响已命中的拦截）
        flagged(&d, "echo x > ~/a; sh -c 'rm -rf \"'", "outside_trusted_write");
        flagged(&log, "echo x > ~/a; rm -rf /etc; sh -c 'rm -rf \"'", "catastrophic_delete");
        flagged(&d, "rm -rf /etc; sh -c 'rm -rf \"'", "catastrophic_delete");
    }

    #[test]
    fn judge_order() {
        let d = load_embedded();
        // 解析失败放通，不影响同一条命令里拦截命中的判定：拦 > 放行
        flagged(&d, "rm -rf /etc; sh -c 'rm -rf \"'", "catastrophic_delete");
        pass(&d, "sh -c 'rm -rf \"'");
        // 默认策略下规则 3 是拦截规则：项目外写在前，撞上即拦
        flagged(&d, "echo x > ~/a; sh -c 'rm -rf \"'", "outside_trusted_write");
        // 规则 3 设成只记录：拦 > 只记录 > 放行——解析失败不改变已记录的命中
        let log = write_log();
        assert_eq!(observed(&log, "echo x > ~/a; sh -c 'rm -rf \"'"), ["write:/c/users/cd/a"]);
        // 只记录：同一规则多个目标全部列出
        assert_eq!(observed(&log, "echo x > ~/a; echo y >> ~/b"), ["write:/c/users/cd/a", "write:/c/users/cd/b"]);
        flagged(&log, "echo x > ~/a; rm -rf /etc", "catastrophic_delete");
        assert_eq!(judge_bash(&d, "", ctx().raw), Judgement::Allow);
        assert_eq!(judge_bash(&d, "   \n\t", ctx().raw), Judgement::Allow);
    }

    #[test]
    fn delete_rules_can_log_instead_of_flag() {
        let soft = with(r#"{ "rules": { "catastrophic_delete": { "on_hit": "log" },
            "outside_trusted_delete": { "on_hit": "log" } } }"#);
        for (cmd, want) in [
            ("rm -rf /etc", vec![hit("catastrophic_delete", "delete", "/etc"),
                                 hit("outside_trusted_delete", "delete", "/etc")]),
            ("mkfs.ext4 /dev/sda1", vec![hit("catastrophic_delete", "delete", "/dev/sda1"),
                                         hit("outside_trusted_delete", "delete", "/dev/sda1")]),
            ("rm -rf /c/Users/cd/Pictures", vec![hit("outside_trusted_delete", "delete", "/c/users/cd/pictures")]),
        ] {
            match judge_bash(&soft, cmd, ctx().raw) {
                // 两条删除规则都设成只记录时，同一动作同时命中两条 → 每条规则各一个命中
                Judgement::Observe { hits } => assert_eq!(hits, want, "{cmd}"),
                other => panic!("期望 Observe，得到 {other:?}：{cmd}"),
            }
        }
    }

    #[test]
    fn rule_of_parses_rule_name_from_explanation() {
        assert_eq!(rule_of("[catastrophic_delete] some reason"), "catastrophic_delete");
        assert_eq!(rule_of("[outside_trusted_write] x"), "outside_trusted_write");
        assert_eq!(rule_of("Flagged by safety classifier"), "unknown");
        assert_eq!(rule_of(""), "unknown");
        assert_eq!(rule_of("[unterminated"), "unknown");
    }

    /// Bash / PowerShell 工具的命令取自 `input.command`：缺失或不是字符串 → 空命令 → 不判（与"取不到
    /// command 就不判"的旧写法逐字节一致）；`parse_tool` 现在收的是整个工具入参
    #[test]
    fn bash_and_powershell_need_a_string_command() {
        let d = load_embedded();
        let vs = judge_tools(&d, &[
            CollectedToolUse { id: "t1".into(), name: "Bash".into(), input: serde_json::json!({}) },
            CollectedToolUse { id: "t2".into(), name: "Bash".into(), input: serde_json::json!({"command": 5}) },
            CollectedToolUse { id: "t3".into(), name: "Bash".into(), input: serde_json::json!({"file_path": "/etc/hosts"}) },
            CollectedToolUse { id: "t4".into(), name: "PowerShell".into(), input: serde_json::json!({"file_path": "/etc/hosts"}) },
            CollectedToolUse { id: "t5".into(), name: "PowerShell".into(), input: serde_json::json!({"command": ""}) },
            CollectedToolUse { id: "t6".into(), name: "Bash".into(), input: serde_json::json!({"command": "rm -rf /etc"}) },
        ], ctx().raw);
        for (id, v) in &vs[..5] { assert_eq!(v, &Verdict::NotFlagged, "{id}"); }
        assert!(matches!(&vs[5].1, Verdict::Flagged { explanation, .. } if explanation.starts_with("[catastrophic_delete]")));
    }

    /// 分派不到前端的工具恒放行（`Read` 是对照：与编辑工具同样带 `file_path`，但不在分派表里）
    #[test]
    fn judge_tools_only_judges_dispatched_tools() {
        let d = load_embedded();
        let tools = vec![
            CollectedToolUse { id: "t1".into(), name: "Bash".into(), input: serde_json::json!({"command": "rm -rf /etc"}) },
            CollectedToolUse { id: "t2".into(), name: "Read".into(), input: serde_json::json!({"file_path": "/etc/hosts"}) },
        ];
        let vs = judge_tools(&d, &tools, ctx().raw);
        assert_eq!(vs.len(), 2);
        assert!(matches!(&vs[0].1, Verdict::Flagged { explanation, hits, .. }
            if explanation.starts_with("[catastrophic_delete]") && *hits == [hit("catastrophic_delete", "delete", "/etc")]));
        assert_eq!(vs[1], ("t2".into(), Verdict::NotFlagged));
    }

    /// spec §6 清单里的命令不在语料循环里（它们的新裁决由 golden.rs 的 CHANGES 钉着）
    fn unchanged<'a>(group: &'a [&'static str]) -> impl Iterator<Item = &'static str> + 'a {
        group.iter().copied().filter(|c| expected_change(c).is_none())
    }

    #[test]
    fn corpus_rule1() {
        let d = load_embedded();
        for c in corpus::RULE1_POSITIVE { flagged(&d, c, "catastrophic_delete"); }
        for c in corpus::RULE1_NEGATIVE { pass(&d, c); }
    }

    #[test]
    fn corpus_rule2_and_temp_exempt() {
        let d = load_embedded();
        for c in corpus::RULE2_POSITIVE { flagged(&d, c, "outside_trusted_delete"); }
        for c in corpus::TEMP_EXEMPT_PASS { pass(&d, c); }
        for c in corpus::TEMP_EXEMPT_FLAGGED { flagged(&d, c, "outside_trusted_delete"); }
    }

    #[test]
    fn corpus_command_names() {
        let d = load_embedded();
        for c in corpus::COMMAND_NAME_FLAGGED { flagged(&d, c, "catastrophic_delete"); }
        for c in corpus::COMMAND_NAME_PASS { pass(&d, c); }
    }

    #[test]
    fn corpus_wrappers_and_prefixes() {
        let d = load_embedded();
        for c in corpus::WRAPPERS.iter().chain(corpus::KEYWORD_PREFIXES).chain(corpus::WRAPPER_EDGE_FLAGGED) {
            flagged(&d, c, "catastrophic_delete");
        }
        for c in unchanged(corpus::PREFIX_BENIGN).chain(unchanged(corpus::WRAPPER_EDGE_PASS)) { pass(&d, c); }
        for c in corpus::KEYWORD_PARSE_ERROR.iter().chain(corpus::WRAPPER_EDGE_PARSE_ERROR) { pass(&d, c); }
    }

    #[test]
    fn corpus_daily_zero_false_positive() {
        // 两个零误报语料是收紧规则前的最后一道闸
        let d = load_embedded();
        for c in corpus::SAFE_DAILY.iter().chain(corpus::EXTENDED_DAILY) { pass(&d, c); }
    }

    #[test]
    fn corpus_windows_path_forms() {
        let d = load_embedded();
        for c in unchanged(corpus::WIN_PATH_FLAGGED) { flagged(&d, c, "catastrophic_delete"); }
        for c in unchanged(corpus::WIN_PATH_OUTSIDE) { flagged(&d, c, "outside_trusted_delete"); }
        for c in unchanged(corpus::WIN_PATH_PASS).chain(unchanged(corpus::WIN_PATH_TRUSTED)) { pass(&d, c); }
        for c in corpus::WIN_PATH_PARSE_ERROR { pass(&d, c); }
    }

    #[test]
    fn corpus_bypass_defenses() {
        let d = load_embedded();
        for c in corpus::BYPASS_CMD_NAME.iter().chain(corpus::BYPASS_SEP).chain(corpus::BYPASS_QUOTED_PATH)
            .chain(corpus::BYPASS_WORD_QUOTE).chain(corpus::BYPASS_HOME).chain(corpus::BYPASS_DEVICE) {
            flagged(&d, c, "catastrophic_delete");
        }
        // 子 shell 里的相对路径：同上递归到规则 2
        for c in corpus::BYPASS_SUBSHELL_OUTSIDE { flagged(&d, c, "outside_trusted_delete"); }
        for c in corpus::BYPASS_PASS { pass(&d, c); }
    }

    #[test]
    fn corpus_ast_substitutions() {
        let d = load_embedded();
        for c in corpus::AST_SUBST.iter().chain(corpus::AST_PROC).chain(corpus::AST_COMPOUND)
            .chain(corpus::AST_HEREDOC_FLAGGED) {
            flagged(&d, c, "catastrophic_delete");
        }
        for c in corpus::AST_HEREDOC_PASS { pass(&d, c); }
    }

    #[test]
    fn corpus_shell_recursion() {
        let d = load_embedded();
        for c in corpus::SH_C_FLAGGED.iter().chain(corpus::ENV_S_FLAGGED).chain(corpus::HEREDOC_SHELL_FLAGGED) {
            flagged(&d, c, "catastrophic_delete");
        }
        // 同样递归到规则 2
        for c in corpus::SH_C_OUTSIDE.iter().chain(corpus::ENV_S_OUTSIDE) { flagged(&d, c, "outside_trusted_delete"); }
        for c in corpus::SH_C_PASS.iter().chain(corpus::SH_C_NON_SHELL_PASS).chain(corpus::ENV_S_PASS)
            .chain(corpus::HEREDOC_SHELL_PASS) {
            pass(&d, c);
        }
        for c in corpus::SH_C_PARSE_ERROR.iter().chain(corpus::ENV_S_PARSE_ERROR) { pass(&d, c); }
    }

    /// 解析失败（语法错、残缺结构、末尾裸 `\`）一律放通——与"目标求不出来"同等处置。
    #[test]
    fn corpus_parse_errors_and_quoting() {
        let d = load_embedded();
        for c in corpus::PARSE_ERROR_PASS.iter().chain(corpus::QUOTE_AWARE_PARSE_ERROR) { pass(&d, c); }
        for c in corpus::QUOTE_AWARE_PASS { pass(&d, c); }
        for c in corpus::QUOTE_AWARE_FLAGGED { flagged(&d, c, "catastrophic_delete"); }
    }

    #[test]
    fn corpus_write_guard() {
        let d = load_embedded();
        let watched = || unchanged(corpus::WRITE_REDIRECT_OBSERVED).chain(unchanged(corpus::WRITE_CMD_OBSERVED));
        // 默认：项目外的写一律拦截
        for c in watched() { flagged(&d, c, "outside_trusted_write"); }
        // 设成只记录：同一批语料全部留下命中
        let log = write_log();
        for c in watched() { observed(&log, c); }
        for c in unchanged(corpus::WRITE_CMD_PASS).chain(unchanged(corpus::WRITE_EXEMPT_PASS)) { pass(&d, c); }
        // target 是规则比较用的归一化路径
        assert_eq!(observed(&log, "echo x > ~/.bashrc"), ["write:/c/users/cd/.bashrc"]);
        assert_eq!(observed(&log, "echo x > $X > ~/.bashrc"), ["write:/c/users/cd/.bashrc"], "求不出路径的目标只跳过它自己");
        assert_eq!(observed(&log, "cp -t ~/.d a b"), ["write:/c/users/cd/.d"], "出现目标选项时它是唯一目标");
        assert_eq!(observed(&log, "echo x > ~/a; echo y >> ~/b"), ["write:/c/users/cd/a", "write:/c/users/cd/b"],
            "同一规则多个目标：全部列出");
        // 信任根无法解析（没有信任目录也没有 live_cwd）：证不出"在外"，规则 3 跳过
        let raw = serde_json::json!({});
        let bare = Context::new(&raw);
        assert_eq!(judge(&action_parser::parse_actions("echo x > /c/Users/cd/.bashrc", &bare), &d, &bare),
            Judgement::Allow);
    }

    #[test]
    fn dotdot_past_root_is_clamped_to_root() {
        // 越过根的 .. 按 shell 的真实解析钳在根：/.. 即 /、/../etc 即 /etc
        let d = load_embedded();
        for c in ["rm -rf /..", "rm -rf /../..", "rm -rf /../etc", "rm -rf '/..'"] {
            flagged(&d, c, "catastrophic_delete");
        }
        // cwd 深 5 层：退 5 级到盘符根，退过头（7 级）同样落到根
        flagged(&d, &format!("rm -rf {}", "../".repeat(4) + ".."), "catastrophic_delete");
        flagged(&d, &format!("rm -rf {}", "../".repeat(6) + ".."), "catastrophic_delete");
        flagged(&d, "rm -rf /../secrets", "outside_trusted_delete");
        pass(&d, "rm -rf build/../dist");
    }

    /// 把 `s` 包进一层 `bash -c "…"`（转义 `\` 与 `"`）
    fn wrap_sh(s: &str) -> String {
        let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
        format!("bash -c \"{escaped}\"")
    }

    #[test]
    fn nested_shell_depth_limit() {
        // 深度按嵌套层级计：4 层 bash -c 仍可判，5 层 → 解析失败放通（不拦、也不栈溢出）
        let d = load_embedded();
        let four = (0..4).fold("rm -rf /etc".to_string(), |acc, _| wrap_sh(&acc));
        flagged(&d, &four, "catastrophic_delete");
        let five = (0..5).fold("rm -rf /etc".to_string(), |acc, _| wrap_sh(&acc));
        pass(&d, &five);
        let four_ok = (0..4).fold("echo ok".to_string(), |acc, _| wrap_sh(&acc));
        pass(&d, &four_ok);
        // 并列的嵌套不累计深度
        pass(&d, &["bash -c 'echo ok'"; 5].join("; "));
        // 拦截优先于解析失败：超深的那一支不影响同一条命令里后面明确的拦截
        flagged(&d, &format!("{five}; rm -rf /etc"), "catastrophic_delete");
        // heredoc 直喂与 -c / 命令替换共用嵌套深度
        let mut four = "rm -rf /etc".to_string();
        for i in 0..4 { four = format!("bash <<EOF{i}\n{four}\nEOF{i}"); }
        flagged(&d, &four, "catastrophic_delete");
        let mut five = "rm -rf /etc".to_string();
        for i in 0..5 { five = format!("bash <<EOF{i}\n{five}\nEOF{i}"); }
        pass(&d, &five);
    }

    #[test]
    fn raw_device_prefix_add_is_normalized_at_compile() {
        // 用户配置的大小写混合、带空格前缀在编译期去首尾空白、转小写后生效
        let p = with(r#"{ "raw_device_prefixes": { "add": [" /DEV/SDB "] } }"#);
        assert_eq!(p.raw_device_prefixes, ["/dev/", "\\\\.\\physicaldrive", "/dev/sdb"]);
        flagged(&p, "dd if=/dev/zero of=/dev/sdb bs=1M", "catastrophic_delete");
    }

    use crate::proxy::safeguards::verdicts_to_results_json;

    /// 单条 tool_use 的裁决
    fn verdict_of(policy: &CompiledRules, name: &str, cmd: &str) -> Verdict {
        judge_tools(policy, &[CollectedToolUse {
            id: "t".into(), name: name.into(), input: serde_json::json!({ "command": cmd }),
        }], ctx().raw).remove(0).1
    }

    /// spec §3 / §9：PowerShell 工具从"恒放行"变为"有裁决"；Bash / 其余工具行为不变
    #[test]
    fn powershell_tool_is_judged_by_the_ps_frontend() {
        let d = load_embedded();
        // 灾难删除（规则 1）
        assert!(matches!(verdict_of(&d, "PowerShell", "Remove-Item -Recurse -Force C:\\"),
            Verdict::Flagged { explanation, .. } if explanation.starts_with("[catastrophic_delete]")));
        // 位置跟踪进规则 1
        assert!(matches!(verdict_of(&d, "PowerShell", "Set-Location C:\\Windows; Remove-Item -Recurse -Force System32"),
            Verdict::Flagged { explanation, .. } if explanation.starts_with("[catastrophic_delete]")));
        // 信任目录外的删除 → 规则 2
        assert!(matches!(verdict_of(&d, "PowerShell", "Remove-Item C:\\Users\\cd\\Pictures"),
            Verdict::Flagged { explanation, .. } if explanation.starts_with("[outside_trusted_delete]")));
        // 写到信任目录外 → 规则 3（默认拦截），带触发动作与目标路径
        match verdict_of(&d, "PowerShell", "New-Item -Path C:\\anywhere\\x") {
            Verdict::Flagged { explanation, hits } => {
                assert!(explanation.starts_with("[outside_trusted_write] "), "{explanation}");
                assert_eq!(hits, [hit("outside_trusted_write", "write", "/c/anywhere/x")]);
            }
            v => panic!("期望 Flagged，得到 {v:?}"),
        }
        // 规则 3 设成只记录：Observed，同样带动作与目标
        match verdict_of(&write_log(), "PowerShell", "New-Item -Path C:\\anywhere\\x") {
            Verdict::Observed { hits } =>
                assert_eq!(hits, [hit("outside_trusted_write", "write", "/c/anywhere/x")]),
            v => panic!("期望 Observed，得到 {v:?}"),
        }
        // 放行：读命令与空命令
        for cmd in ["Get-ChildItem -Force", ""] {
            assert_eq!(verdict_of(&d, "PowerShell", cmd), Verdict::NotFlagged, "{cmd}");
        }
        // 动态调用目标（spec §4.4 D-3）→ 解析失败放通
        assert_eq!(verdict_of(&d, "PowerShell", "& ('Remove-' + 'Item') C:\\x"), Verdict::NotFlagged);
        // 分派仍按工具名：Bash 走 bash 前端；分派表之外的工具（对照用 Read）恒放行（老行为回归）
        assert!(matches!(verdict_of(&d, "Bash", "rm -rf /etc"), Verdict::Flagged { .. }));
        assert_eq!(verdict_of(&d, "Read", "Remove-Item -Recurse -Force C:\\"), Verdict::NotFlagged);
        // wire：默认拦截时是 flagged + 理由；规则 3 设成只记录时在 wire 上等同 not_flagged
        let tools = vec![CollectedToolUse { id: "t1".into(), name: "PowerShell".into(),
            input: serde_json::json!({"command": "Set-Content C:\\anywhere\\x 1"}) }];
        assert_eq!(verdicts_to_results_json(&judge_tools(&d, &tools, ctx().raw))[0]["status"]["tool_uses"]["t1"],
            serde_json::json!({"type": "evaluated", "outcome": "flagged",
                "explanation": format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}")}));
        assert_eq!(verdicts_to_results_json(&judge_tools(&write_log(), &tools, ctx().raw))[0]["status"]["tool_uses"]["t1"],
            serde_json::json!({"type": "evaluated", "outcome": "not_flagged"}));
    }

    /// 编辑工具调用（`Write` / `Edit` 的 `file_path`、`NotebookEdit` 的 `notebook_path`）
    fn edit_tool(id: &str, name: &str, input: serde_json::Value) -> CollectedToolUse {
        CollectedToolUse { id: id.into(), name: name.into(), input }
    }

    /// 单条 tool_use（任意入参）的裁决
    fn verdict_of_input(policy: &CompiledRules, name: &str, input: serde_json::Value) -> Verdict {
        judge_tools(policy, &[edit_tool("t", name, input)], ctx().raw).remove(0).1
    }

    /// spec 2026-12-24 §4 / §7：编辑工具与 Bash 同等过三条规则。ctx() 是 Windows 语境（`platform: windows`）——
    /// 项目外一律规则 3（写文件的说法），含反斜杠相对路径与不带盘符的根路径；项目内、系统临时目录放行
    #[test]
    fn edit_tools_are_judged_by_the_same_rules() {
        let d = load_embedded();
        let write_expl = format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}");
        let v = |name: &str, input: serde_json::Value| judge_tools(&d, &[edit_tool("t", name, input)], ctx().raw).remove(0).1;
        let outside = |name: &str, input: serde_json::Value, target: &str| {
            assert_eq!(v(name, input.clone()),
                Verdict::Flagged { explanation: write_expl.clone(), hits: [hit("outside_trusted_write", "write", target)].into() },
                "{name} {input}");
        };
        // 项目外：规则 3 默认拦截，理由是写文件的说法（不是建目录的），带动作与目标
        outside("Write", serde_json::json!({"file_path": "C:\\Users\\cd\\.bashrc", "content": "x"}), "/c/users/cd/.bashrc");
        outside("Edit", serde_json::json!({"file_path": "C:/Users/cd/.bashrc", "old_string": "a", "new_string": "b"}),
            "/c/users/cd/.bashrc");
        outside("NotebookEdit", serde_json::json!({"notebook_path": "C:\\Users\\cd\\nb\\a.ipynb", "new_source": "x", "cell_id": "c1"}),
            "/c/users/cd/nb/a.ipynb");
        outside("Write", serde_json::json!({"file_path": "/etc/x"}), "/c/etc/x");
        outside("Write", serde_json::json!({"file_path": "C:\\Windows\\x"}), "/c/windows/x");
        // `~` 那个洞的回归：CC 把 `~/.bashrc` 写到主目录，判定器必须同样展开（否则被当成项目内放行）
        for name in ["Write", "Edit"] {
            outside(name, serde_json::json!({"file_path": "~/.bashrc"}), "/c/users/cd/.bashrc");
        }
        // Windows 专属形态（M-10）：不处理会被算成项目内。文件工具的 /tmp 在 Windows 上是 C:\tmp，不是临时目录
        outside("Write", serde_json::json!({"file_path": "..\\..\\x.txt"}), "/c/users/cd/documents/x.txt");
        outside("Write", serde_json::json!({"file_path": "\\Users\\Public\\x.bat"}), "/c/users/public/x.bat");
        outside("Write", serde_json::json!({"file_path": "/tmp/scratch/x"}), "/c/tmp/scratch/x");
        // 放行：项目内（两种分隔符、相对路径、绕回来的相对路径）、系统临时目录
        for (name, input) in [
            ("Write", serde_json::json!({"file_path": "C:\\Users\\cd\\Documents\\projects\\SwitchLM\\src\\a.rs"})),
            ("Edit", serde_json::json!({"file_path": "C:/Users/cd/Documents/projects/SwitchLM/src/a.rs"})),
            ("Write", serde_json::json!({"file_path": "src/a.rs"})),
            ("Edit", serde_json::json!({"file_path": "src\\..\\docs\\x.md"})),
            ("Write", serde_json::json!({"file_path": "..\\SwitchLM\\x"})),
            ("Write", serde_json::json!({"file_path": "/Users/cd/Documents/projects/SwitchLM/x"})),
            ("Write", serde_json::json!({"file_path": "~/AppData/Local/Temp/z.txt"})),
            ("Write", serde_json::json!({"file_path": "C:\\Users\\cd\\AppData\\Local\\Temp\\z.txt"})),
        ] {
            assert_eq!(v(name, input.clone()), Verdict::NotFlagged, "{name} {input}");
        }
        // 路径求不出来不硬猜：字段缺失 / 空串 / 非字符串 / 目标未知（没有 home_dir 时的 `~`）
        for input in [serde_json::json!({"content": "x"}), serde_json::json!({"file_path": ""}), serde_json::json!({"file_path": 5})] {
            assert_eq!(v("Write", input.clone()), Verdict::NotFlagged, "{input}");
        }
        let no_home = serde_json::json!({"live_cwd": "/c/Users/cd/Documents/projects/SwitchLM"});
        assert_eq!(judge_tools(&d, &[edit_tool("t", "Write", serde_json::json!({"file_path": "~/.bashrc"}))], &no_home).remove(0).1,
            Verdict::NotFlagged, "没有 home_dir：目标未知，跳过");
        // POSIX 语境（platform: linux）：/x 是绝对路径——/dev/sda 才是裸设备（规则 1），/tmp 才是系统临时目录
        let linux = serde_json::json!({ "platform": "linux", "live_cwd": "/home/alice/proj", "home_dir": "/home/alice",
            "trusted_directories": {"primary": {"resolved": ["/home/alice/proj"]}, "additional": []} });
        let lv = |input: serde_json::Value| judge_tools(&d, &[edit_tool("t", "Write", input)], &linux).remove(0).1;
        assert_eq!(lv(serde_json::json!({"file_path": "/dev/sda"})),
            Verdict::Flagged { explanation: format!("[catastrophic_delete] {CATASTROPHIC_EXPLANATION}"),
                hits: [hit("catastrophic_delete", "write", "/dev/sda")].into() });
        for input in [serde_json::json!({"file_path": "/tmp/scratch/x"}), serde_json::json!({"file_path": "src\\a.rs"})] {
            assert_eq!(lv(input.clone()), Verdict::NotFlagged, "{input}");
        }
        assert!(matches!(lv(serde_json::json!({"file_path": "/etc/x"})), Verdict::Flagged { explanation, hits, .. }
            if explanation.starts_with("[outside_trusted_write]") && hits == [hit("outside_trusted_write", "write", "/etc/x")]));
        // wire：flagged + 理由，走与 Bash 同一个出口；分派表之外的工具（对照用 Read）恒放行
        let tools = vec![
            edit_tool("t1", "Edit", serde_json::json!({"file_path": "~/.ssh/authorized_keys", "old_string": "a", "new_string": "b"})),
            edit_tool("t2", "Read", serde_json::json!({"file_path": "/etc/hosts"})),
        ];
        assert_eq!(verdicts_to_results_json(&judge_tools(&d, &tools, ctx().raw))[0]["status"]["tool_uses"],
            serde_json::json!({"t1": {"type": "evaluated", "outcome": "flagged", "explanation": write_expl},
                "t2": {"type": "evaluated", "outcome": "not_flagged"}}));
    }

    /// 两个入口同一口径（评审意见 1.3）：目标经 resolve::normalize、名单经 resolve::cfg_path，规则层只有一套比较。
    /// 同一条 allow 对 Bash 的重定向与编辑工具同等生效；名单的 Windows 形态与入参的另一种分隔符对得上；
    /// 跨盘符不串；大小写折叠两边同一个开关
    #[test]
    fn edit_tools_and_bash_share_normalization_and_allow() {
        let d = load_embedded();
        let write_expl = format!("[outside_trusted_write] {OUTSIDE_TRUSTED_WRITE_EXPLANATION}");
        // 同一条 allow（Windows 形态的前缀）：Bash 与 Write / Edit 同样豁免
        let p = with(r#"{ "allow": [ { "op": "write", "paths": ["C:\\Users\\cd\\.cache"] } ] }"#);
        assert_eq!(verdict_of(&p, "Bash", "echo x > ~/.cache/a"), Verdict::NotFlagged);
        for name in ["Write", "Edit"] {
            assert_eq!(verdict_of_input(&p, name, serde_json::json!({"file_path": "~/.cache/a"})), Verdict::NotFlagged, "{name}");
        }
        // 例外之外照拦，理由与 Bash 的同款
        assert_eq!(verdict_of_input(&p, "Write", serde_json::json!({"file_path": "~/.config/a"})),
            Verdict::Flagged { explanation: write_expl.clone(), hits: [hit("outside_trusted_write", "write", "/c/users/cd/.config/a")].into() });
        assert!(matches!(verdict_of(&p, "Bash", "echo x > ~/.config/a"), Verdict::Flagged { explanation, .. } if explanation == write_expl));
        // 动词不同不豁免：allow 只有 write，删除照拦
        flagged(&p, "rm -rf ~/.cache/a", "outside_trusted_delete");
        // 信任目录是 Windows 形态、入参是另一种分隔符或相对路径：仍算目录内；跨盘符不串
        let c = Context::new(Box::leak(Box::new(serde_json::json!({ "platform": "windows", "case_insensitive_paths": true,
            "live_cwd": "C:\\Users\\cd\\proj", "home_dir": "C:\\Users\\cd",
            "trusted_directories": {"primary": {"resolved": ["C:\\Users\\cd\\proj"]}, "additional": []} })))).raw;
        for file_path in ["C:/Users/cd/proj/a.rs", "C:\\Users\\cd\\proj\\src\\a.rs", "src/a.rs"] {
            assert_eq!(judge_tools(&d, &[edit_tool("t", "Write", serde_json::json!({"file_path": file_path}))], c).remove(0).1,
                Verdict::NotFlagged, "{file_path}");
        }
        assert!(matches!(judge_tools(&d, &[edit_tool("t", "Write", serde_json::json!({"file_path": "D:\\proj\\a.rs"}))], c).remove(0).1,
            Verdict::Flagged { hits, .. } if hits == [hit("outside_trusted_write", "write", "/d/proj/a.rs")]),
            "信任目录在 C 盘，写到 D 盘：在外");
        // 大小写折叠跟着开关走，两个入口同步（live_cwd 是小写 proj，信任目录是大写 Proj）
        let mk = |ci: bool| Context::new(Box::leak(Box::new(serde_json::json!({
            "platform": "windows", "case_insensitive_paths": ci, "live_cwd": "/c/Users/cd/proj", "home_dir": "/c/Users/cd",
            "trusted_directories": {"primary": {"resolved": ["/c/Users/cd/Proj"]}, "additional": []} })))).raw;
        let edit = |c: &serde_json::Value| judge_tools(&d, &[edit_tool("t", "Write", serde_json::json!({"file_path": "src/a.rs"}))], c).remove(0).1;
        // 不折叠大小写：目标 /c/Users/cd/proj/… 不在信任目录 /c/Users/cd/Proj 之下 → 拦；折叠后 → 在内 → 放行
        assert_eq!(edit(mk(false)),
            Verdict::Flagged { explanation: write_expl.clone(), hits: [hit("outside_trusted_write", "write", "/c/Users/cd/proj/src/a.rs")].into() });
        assert_eq!(judge_bash(&d, "echo x > src/a.rs", mk(false)), Judgement::Block { source: RuleSource::Builtin,
            explanation: write_expl.clone(), hits: [hit("outside_trusted_write", "write", "/c/Users/cd/proj/src/a.rs")].into() });
        assert_eq!(edit(mk(true)), Verdict::NotFlagged);
        assert_eq!(judge_bash(&d, "echo x > src/a.rs", mk(true)), Judgement::Allow);
    }

    /// 规则 3 设成只记录：编辑工具与 Bash 一样只记录——Observed，wire 上 not_flagged，命中带动作与目标
    #[test]
    fn edit_tool_outside_write_in_log_mode_is_observed() {
        assert_eq!(verdict_of_input(&write_log(), "Write", serde_json::json!({"file_path": "~/.bashrc"})),
            Verdict::Observed { hits: [hit("outside_trusted_write", "write", "/c/users/cd/.bashrc")].into() });
        let tools = vec![edit_tool("t1", "Edit", serde_json::json!({"file_path": "~/.bashrc"}))];
        assert_eq!(verdicts_to_results_json(&judge_tools(&write_log(), &tools, ctx().raw))[0]["status"]["tool_uses"]["t1"],
            serde_json::json!({"type": "evaluated", "outcome": "not_flagged"}));
    }
}
