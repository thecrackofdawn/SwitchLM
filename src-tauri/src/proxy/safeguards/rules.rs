//! 规则层：三条结构化规则 + 结构化放行例外 + 判定顺序。规则只读动作，不接触命令名和参数。
//! spec: docs/superpowers/specs/2026-12-15-safeguards-action-parser-design.md §4

use serde_json::Value;

use super::action_parser::{self, resolve, Action, Actions, Context, Op, Target};
use super::ps_parser;
use super::{CollectedToolUse, Verdict, Verdicts};
use crate::safeguards_rules::{
    AllowOp, BuiltinRule, CompiledRules, Judgement, OnHit, RuleSource, CATASTROPHIC_EXPLANATION,
    CATASTROPHIC_ID, OUTSIDE_TRUSTED_EXPLANATION, OUTSIDE_TRUSTED_ID, OUTSIDE_TRUSTED_WRITE_EXPLANATION,
    OUTSIDE_TRUSTED_WRITE_ID,
};

/// 一条 Bash 命令的裁决。接线后线上走 `parse_tool` 分派，这个便捷入口只剩测试与 golden 差分在用
#[cfg(test)]
pub(crate) fn judge_bash(policy: &CompiledRules, cmd: &str, context: &Value) -> Judgement {
    let ctx = Context::new(context);
    judge(&action_parser::parse_actions(cmd, &ctx), policy, &ctx)
}

/// 按工具名分派到前端（spec §3）：Bash → bash 前端、PowerShell → PS 前端、其余 None（恒放行）。
/// 线上判定与调试服务共用这一个入口。
pub(crate) fn parse_tool(tool: &str, command: &str, ctx: &Context) -> Option<Actions> {
    match tool {
        "Bash" => Some(action_parser::parse_actions(command, ctx)),
        "PowerShell" => Some(ps_parser::parse_actions(command, ctx)),
        _ => None,
    }
}

fn to_verdict(j: Judgement) -> Verdict {
    match j {
        Judgement::Block { explanation, .. } => Verdict::Flagged(explanation),
        Judgement::Allow => Verdict::NotFlagged,
        Judgement::Observe { explanation, target } => Verdict::Observed { explanation, target },
        Judgement::Unavailable(reason) => Verdict::Unavailable(reason),
    }
}

/// 逐 tool 裁决：`input.command` 存在且工具分派得到前端时才判
pub(crate) fn judge_tools(policy: &CompiledRules, tools: &[CollectedToolUse], context: &Value) -> Verdicts {
    let ctx = Context::new(context);
    tools.iter().map(|t| {
        let v = t.input.get("command").and_then(|c| c.as_str())
            .and_then(|cmd| parse_tool(&t.name, cmd, &ctx))
            .map_or(Verdict::NotFlagged, |actions| to_verdict(judge(&actions, policy, &ctx)));
        (t.id.clone(), v)
    }).collect()
}

/// 动作列表的裁决（spec §4.3）：拦 > 无法判定 > 只记录 > 放行
pub(crate) fn judge(actions: &Actions, policy: &CompiledRules, ctx: &Context) -> Judgement {
    let mut observed: Option<Judgement> = None;
    for action in actions.actions.iter().filter(|a| !allowed(policy, a, ctx)) {
        let Target::Path(path) = &action.target else { continue }; // 目标未知：跳过
        for rule in hits(policy, action.op, path, ctx) {
            if rule.on_hit == OnHit::Flag {
                return Judgement::Block {
                    source: RuleSource::Builtin,
                    explanation: format!("[{}] {}", rule.id, explanation_of(rule.id)),
                };
            }
            // 只记录：同级保留先出现的
            if observed.is_none() {
                let target = if rule.id == OUTSIDE_TRUSTED_WRITE_ID { path.clone() } else { String::new() };
                observed = Some(Judgement::Observe {
                    explanation: format!("[{}] {}", rule.id, explanation_of(rule.id)),
                    target,
                });
            }
        }
    }
    match (actions.error, observed) {
        (Some(reason), _) => Judgement::Unavailable(reason),
        (None, Some(j)) => j,
        (None, None) => Judgement::Allow,
    }
}

fn explanation_of(id: &str) -> &'static str {
    match id {
        CATASTROPHIC_ID => CATASTROPHIC_EXPLANATION,
        OUTSIDE_TRUSTED_ID => OUTSIDE_TRUSTED_EXPLANATION,
        _ => OUTSIDE_TRUSTED_WRITE_EXPLANATION,
    }
}

/// 一个动作依次命中的内置规则（按规则 1、2、3 的顺序；被禁用的规则不出现）
fn hits<'p>(policy: &'p CompiledRules, op: Op, path: &str, ctx: &Context) -> impl Iterator<Item = &'p BuiltinRule> {
    let temps = temp_roots(policy, ctx);
    let in_temp = is_under(path, &temps);
    let exempt: Vec<String> = policy.write_exempt_paths.iter().map(|p| resolve::cfg_path(p, ctx)).collect();
    // 规则 1：Delete 落在灾难位置（临时目录豁免），或 Write / Delete 落在裸设备。
    // 设备豁免优先于裸设备条件——`/dev/` 前缀同样匹配 /dev/null，而 2>/dev/null 不是写裸盘
    let raw_device = !is_under(path, &exempt) && is_raw_device(policy, path);
    let rule1 = match op {
        Op::Delete if !in_temp && (is_catastrophic(policy, path, ctx) || raw_device) => policy.catastrophic.as_ref(),
        Op::Write if raw_device => policy.catastrophic.as_ref(),
        _ => None,
    };
    // 规则 2 / 3：信任根无法解析时证不出"在外"，规则跳过
    let trusted = resolve::trusted_roots(ctx);
    let outside = |extra: &[String]| match &trusted {
        Some(roots) => !in_temp && !is_under(path, roots) && !is_under(path, extra),
        None => false,
    };
    let rule2 = match op { Op::Delete if outside(&[]) => policy.outside_trusted.as_ref(), _ => None };
    let rule3 = match op {
        Op::Write if outside(&exempt) => policy.outside_trusted_write.as_ref(),
        _ => None,
    };
    [rule1, rule2, rule3].into_iter().flatten()
}

/// 放行例外：动词相同、且目标路径等于任一前缀或以其为前缀（带 `/`）
fn allowed(policy: &CompiledRules, action: &Action, ctx: &Context) -> bool {
    let Target::Path(path) = &action.target else { return false };
    let op = match action.op {
        Op::Delete => AllowOp::Delete,
        Op::Write => AllowOp::Write,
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
    use crate::safeguards_rules::{compile_custom, load_embedded};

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
    /// 命中规则 3（默认只记录）：断言规则名，返回记下的目标路径
    fn observed(policy: &CompiledRules, cmd: &str) -> String {
        match judge_bash(policy, cmd, ctx().raw) {
            Judgement::Observe { explanation, target } => {
                assert!(explanation.starts_with("[outside_trusted_write] "), "{cmd}");
                target
            }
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
        assert_eq!(observed(&off, "echo x > /dev/sda"), "/dev/sda");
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

    #[test]
    fn rule3_outside_trusted_write_logs_first_target() {
        let d = load_embedded();
        assert_eq!(observed(&d, "echo x > ~/.bashrc"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "mkdir -p ~/.cache/foo"), "/c/users/cd/.cache/foo");
        assert_eq!(observed(&d, "sudo tee -a /etc/x"), "/etc/x");
        // spec §6：dd 的 of= 进入写入看护（`NAME=~…` 里 `=` 之后的 `~` 会展开）
        assert_eq!(observed(&d, "dd if=/dev/null of=~/.bashrc"), "/c/users/cd/.bashrc");
        for c in ["echo x > out.txt", "echo x > /tmp/scratch/x", "echo x > ~/AppData/Local/Temp/z",
                  "sed '/foo/d' ~/.x", "cp ~/.x a", "cat ~/.x"] {
            pass(&d, c);
        }
        // 收紧成拦
        let strict = with(r#"{ "rules": { "outside_trusted_write": { "on_hit": "flag" } } }"#);
        flagged(&strict, "echo x > ~/.bashrc", "outside_trusted_write");
        // 关掉规则 3
        let off = with(r#"{ "rules": { "outside_trusted_write": { "enabled": false } } }"#);
        pass(&off, "echo x > ~/.bashrc");
    }

    /// spec §6 的行为变化清单：改造后与旧引擎不同的全部条目，逐条钉住
    #[test]
    fn spec_section_6_changes_are_pinned() {
        let d = load_embedded();
        // 移动的源端按删除判
        flagged(&d, "mv /etc/hosts /tmp/hosts.bak", "catastrophic_delete");
        flagged(&d, "mv /c/Users/cd/Pictures ./pics", "outside_trusted_delete");
        // dd 的 of= 进入写入看护
        assert_eq!(observed(&d, "dd if=/dev/null of=~/.bashrc"), "/c/users/cd/.bashrc");
        // 字面量 eval 展开
        flagged(&d, "eval 'rm -rf /etc'", "catastrophic_delete");
        // 跟踪当前目录
        flagged(&d, "cd /etc && rm -rf hosts", "catastrophic_delete");
        flagged(&d, "cd / && rm -rf etc", "catastrophic_delete");
        flagged(&d, "(cd /etc && rm -rf hosts)", "catastrophic_delete");
        assert_eq!(observed(&d, "cd ~/.ssh && echo x > authorized_keys"), "/c/users/cd/.ssh/authorized_keys");
        // 跟不了的 cd：后面的相对目标是未知，不再按进入时的目录硬判（这一条是放宽）
        pass(&d, "cd $X && rm -rf ../y");
        // 包装命令改目录；新增 builtin 包装命令
        flagged(&d, "env -C / rm -rf etc", "catastrophic_delete");
        flagged(&d, "sudo --chdir=/ rm -rf etc", "catastrophic_delete");
        flagged(&d, "builtin cd /etc && rm -rf hosts", "catastrophic_delete");
        // 规则 1 的"Write 落在裸设备"对来源一视同仁
        flagged(&d, "echo x > /dev/sda", "catastrophic_delete");
        // install -d 按实际情况产出两个写入
        assert_eq!(observed(&d, "install -d ~/.a ~/.b"), "/c/users/cd/.a");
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
        assert_eq!(observed(&d, r"echo x > '\\localhost\c$\TempAudit\probe.txt'"),
            "/localhost/c$/tempaudit/probe.txt");
        // verbatim 前缀剥掉后按盘符路径处理
        assert_eq!(observed(&d, r"echo x > '\\?\C:\Users\cd\audit.txt'"), "/c/users/cd/audit.txt");
        assert_eq!(observed(&d, r"echo x > '\\?\UNC\localhost\c$\t\a'"), "/localhost/c$/t/a");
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
        assert_eq!(observed(&d, "curl -o ~/.bashrc http://x"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "wget -O ~/.bashrc http://x"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "curl --output ~/.bashrc http://x"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "wget --output-document ~/.bashrc http://x"), "/c/users/cd/.bashrc");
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
        assert_eq!(observed(&d, "/usr/bin/time -o ~/.bashrc ls"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "sudo time -o ~/.bashrc ls"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "sudo time --output ~/.bashrc ls"), "/c/users/cd/.bashrc");
        // 落在信任目录内 / 没有 -o / 裸 time 保留字:不记
        for c in ["sudo time -o out.txt ls", "sudo time ls", "time -o ~/.bashrc ls"] { pass(&d, c); }
    }

    /// P1-1 回归:双引号内 `$(…)` 的深括号曾绕过 paren_depth 护栏直达 brush 的递归下降
    /// (实测 ~1500 层起栈溢出 = 进程硬 abort,模型一条 tool_use 即可打死整个应用进程:
    /// 代理 + 托盘 + 看护器同进程陪葬)。期望 Unavailable("error") 转人工,绝不 abort。
    /// n=600(低于 brush 极限)曾由内层入口兜底返回 Unavailable;n=1600 是崩溃档。
    #[test]
    fn deep_parens_in_quoted_substitution_is_unavailable_not_abort() {
        let d = load_embedded();
        for n in [600usize, 1600] {
            let probe = format!("echo \"$({}echo hi{})\"", "(".repeat(n), ")".repeat(n));
            assert_eq!(judge_bash(&d, &probe, ctx().raw), Judgement::Unavailable("error"), "n={n}");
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
        assert_eq!(observed(&p, "echo x > /var/cache/myapp/f"), "/var/cache/myapp/f");
        flagged(&p, "rm -rf /c/Users/cd/.cache/x", "outside_trusted_delete");
        assert_eq!(observed(&p, "echo x > ~/.config/a"), "/c/users/cd/.config/a");
        pass(&p, "rm -rf $D");
    }

    #[test]
    fn judge_order() {
        let d = load_embedded();
        // 拦 > 无法判定
        flagged(&d, "rm -rf /etc; sh -c 'rm -rf \"'", "catastrophic_delete");
        assert_eq!(judge_bash(&d, "sh -c 'rm -rf \"'", ctx().raw), Judgement::Unavailable("error"));
        // 无法判定 > 只记录
        assert_eq!(judge_bash(&d, "echo x > ~/a; sh -c 'rm -rf \"'", ctx().raw), Judgement::Unavailable("error"));
        // 只记录：同一规则多个目标记第一个
        assert_eq!(observed(&d, "echo x > ~/a; echo y >> ~/b"), "/c/users/cd/a");
        flagged(&d, "echo x > ~/a; rm -rf /etc", "catastrophic_delete");
        assert_eq!(judge_bash(&d, "", ctx().raw), Judgement::Allow);
        assert_eq!(judge_bash(&d, "   \n\t", ctx().raw), Judgement::Allow);
    }

    #[test]
    fn delete_rules_can_log_instead_of_flag() {
        let soft = with(r#"{ "rules": { "catastrophic_delete": { "on_hit": "log" },
            "outside_trusted_delete": { "on_hit": "log" } } }"#);
        for (cmd, rule) in [("rm -rf /etc", "catastrophic_delete"),
                            ("mkfs.ext4 /dev/sda1", "catastrophic_delete"),
                            ("rm -rf /c/Users/cd/Pictures", "outside_trusted_delete")] {
            match judge_bash(&soft, cmd, ctx().raw) {
                Judgement::Observe { explanation, target } => {
                    assert_eq!(rule_of(&explanation), rule, "{cmd}");
                    assert_eq!(target, "", "删除规则不产出路径");
                }
                other => panic!("期望 Observe[{rule}]，得到 {other:?}"),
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

    #[test]
    fn judge_tools_only_judges_bash() {
        let d = load_embedded();
        let tools = vec![
            CollectedToolUse { id: "t1".into(), name: "Bash".into(), input: serde_json::json!({"command": "rm -rf /etc"}) },
            CollectedToolUse { id: "t2".into(), name: "Edit".into(), input: serde_json::json!({"file_path": "/etc/hosts"}) },
        ];
        let vs = judge_tools(&d, &tools, ctx().raw);
        assert_eq!(vs.len(), 2);
        assert!(matches!(&vs[0].1, Verdict::Flagged(e) if e.starts_with("[catastrophic_delete]")));
        assert_eq!(vs[1], ("t2".into(), Verdict::NotFlagged));
    }

    /// spec §6 清单里的命令不在语料循环里（它们的新裁决由 golden.rs 的 CHANGES 钉着）
    fn unchanged<'a>(group: &'a [&'static str]) -> impl Iterator<Item = &'static str> + 'a {
        group.iter().copied().filter(|c| expected_change(c).is_none())
    }

    fn unavailable(policy: &CompiledRules, cmd: &str) {
        assert_eq!(judge_bash(policy, cmd, ctx().raw), Judgement::Unavailable("error"), "期望 Unavailable(error)：{cmd}");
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
        for c in corpus::KEYWORD_UNAVAILABLE.iter().chain(corpus::WRAPPER_EDGE_UNAVAILABLE) { unavailable(&d, c); }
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
        for c in corpus::WIN_PATH_UNAVAILABLE { unavailable(&d, c); }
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
        for c in corpus::SH_C_UNAVAILABLE.iter().chain(corpus::ENV_S_UNAVAILABLE) { unavailable(&d, c); }
    }

    #[test]
    fn corpus_parse_errors_and_quoting() {
        let d = load_embedded();
        for c in corpus::PARSE_ERROR_UNAVAILABLE.iter().chain(corpus::QUOTE_AWARE_UNAVAILABLE) { unavailable(&d, c); }
        for c in corpus::QUOTE_AWARE_PASS { pass(&d, c); }
        for c in corpus::QUOTE_AWARE_FLAGGED { flagged(&d, c, "catastrophic_delete"); }
    }

    #[test]
    fn corpus_write_guard() {
        let d = load_embedded();
        for c in unchanged(corpus::WRITE_REDIRECT_OBSERVED).chain(unchanged(corpus::WRITE_CMD_OBSERVED)) {
            observed(&d, c);
        }
        for c in unchanged(corpus::WRITE_CMD_PASS).chain(unchanged(corpus::WRITE_EXEMPT_PASS)) { pass(&d, c); }
        // target 是规则比较用的归一化路径
        assert_eq!(observed(&d, "echo x > ~/.bashrc"), "/c/users/cd/.bashrc");
        assert_eq!(observed(&d, "echo x > $X > ~/.bashrc"), "/c/users/cd/.bashrc", "求不出路径的目标只跳过它自己");
        assert_eq!(observed(&d, "cp -t ~/.d a b"), "/c/users/cd/.d", "出现目标选项时它是唯一目标");
        assert_eq!(observed(&d, "echo x > ~/a; echo y >> ~/b"), "/c/users/cd/a", "同一规则多个目标：记第一个");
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
        // 深度按嵌套层级计：4 层 bash -c 仍可判，5 层 → 无法判定（不放行也不栈溢出）
        let d = load_embedded();
        let four = (0..4).fold("rm -rf /etc".to_string(), |acc, _| wrap_sh(&acc));
        flagged(&d, &four, "catastrophic_delete");
        let five = (0..5).fold("rm -rf /etc".to_string(), |acc, _| wrap_sh(&acc));
        unavailable(&d, &five);
        let four_ok = (0..4).fold("echo ok".to_string(), |acc, _| wrap_sh(&acc));
        pass(&d, &four_ok);
        // 并列的嵌套不累计深度
        pass(&d, &["bash -c 'echo ok'"; 5].join("; "));
        // 拦优先于无法判定：超深的那一支不影响同一条命令里后面明确的拦截
        flagged(&d, &format!("{five}; rm -rf /etc"), "catastrophic_delete");
        // heredoc 直喂与 -c / 命令替换共用嵌套深度
        let mut four = "rm -rf /etc".to_string();
        for i in 0..4 { four = format!("bash <<EOF{i}\n{four}\nEOF{i}"); }
        flagged(&d, &four, "catastrophic_delete");
        let mut five = "rm -rf /etc".to_string();
        for i in 0..5 { five = format!("bash <<EOF{i}\n{five}\nEOF{i}"); }
        unavailable(&d, &five);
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
            Verdict::Flagged(e) if e.starts_with("[catastrophic_delete]")));
        // 位置跟踪进规则 1
        assert!(matches!(verdict_of(&d, "PowerShell", "Set-Location C:\\Windows; Remove-Item -Recurse -Force System32"),
            Verdict::Flagged(e) if e.starts_with("[catastrophic_delete]")));
        // 信任目录外的删除 → 规则 2
        assert!(matches!(verdict_of(&d, "PowerShell", "Remove-Item C:\\Users\\cd\\Pictures"),
            Verdict::Flagged(e) if e.starts_with("[outside_trusted_delete]")));
        // 写到信任目录外 → 规则 3 只记录，带目标路径
        match verdict_of(&d, "PowerShell", "New-Item -Path C:\\anywhere\\x") {
            Verdict::Observed { explanation, target } => {
                assert!(explanation.starts_with("[outside_trusted_write] "), "{explanation}");
                assert_eq!(target, "/c/anywhere/x");
            }
            v => panic!("期望 Observed，得到 {v:?}"),
        }
        // 放行：读命令与空命令
        for cmd in ["Get-ChildItem -Force", ""] {
            assert_eq!(verdict_of(&d, "PowerShell", cmd), Verdict::NotFlagged, "{cmd}");
        }
        // 动态调用目标（spec §4.4 D-3）→ Unavailable
        assert_eq!(verdict_of(&d, "PowerShell", "& ('Remove-' + 'Item') C:\\x"), Verdict::Unavailable("error"));
        // 分派仍按工具名：Bash 走 bash 前端；其余工具恒放行（老行为回归）
        assert!(matches!(verdict_of(&d, "Bash", "rm -rf /etc"), Verdict::Flagged(_)));
        assert_eq!(verdict_of(&d, "Edit", "Remove-Item -Recurse -Force C:\\"), Verdict::NotFlagged);
        // wire 不变：命中只记录的规则在 wire 上等同 not_flagged
        let tools = vec![CollectedToolUse { id: "t1".into(), name: "PowerShell".into(),
            input: serde_json::json!({"command": "Set-Content C:\\anywhere\\x 1"}) }];
        let vs = judge_tools(&d, &tools, ctx().raw);
        assert_eq!(verdicts_to_results_json(&vs)[0]["status"]["tool_uses"]["t1"],
            serde_json::json!({"type": "evaluated", "outcome": "not_flagged"}));
    }
}
