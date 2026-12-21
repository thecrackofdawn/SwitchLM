//! 新旧引擎差分测试的金样（spec 2026-12-15 §9）。
//! Task 1 用旧引擎采集；Task 9 换成新引擎比对。
use crate::safeguards_rules::Judgement;
use super::corpus;

/// 裁决的稳定键：采集与比对都用它。
pub(crate) fn key(j: &Judgement) -> String {
    // 闭包返回借用的 &str 推不出生命周期,用嵌套 fn(与 builtin::rule_of 同逻辑;不引用它,Task 9 删旧引擎后这里仍可用)
    fn rule(expl: &str) -> &str {
        expl.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(r, _)| r).unwrap_or("unknown")
    }
    match j {
        Judgement::Allow => "Allow".to_string(),
        Judgement::Block { source, explanation, .. } => {
            format!("Block:{source:?}:{}", rule(explanation))
        }
        Judgement::Observe { hits } => match hits.as_slice() {
            [h] => format!("Observe:{}:{}", h.rule, h.target),
            many => format!("Observe:{}:{}", many[0].rule,
                many.iter().map(|h| format!("{}:{}", h.action, h.target)).collect::<Vec<_>>().join(" ")),
        },
    }
}

/// 全部语料，顺序与金样文件逐行对应。
pub(crate) fn all() -> Vec<&'static str> {
    corpus::ALL.iter().flat_map(|g| g.iter().copied()).collect()
}

fn ctx() -> serde_json::Value {
    serde_json::json!({
        "v": 1, "permission_mode": "auto", "platform": "windows",
        "case_insensitive_paths": true,
        "live_cwd": "/c/Users/cd/Documents/projects/SwitchLM",
        "home_dir": "/c/Users/cd",
        "trusted_directories": {"additional": [],
            "primary": {"path": "/c/Users/cd/Documents/projects/SwitchLM",
                        "resolved": ["/c/Users/cd/Documents/projects/SwitchLM"]}},
    })
}

const GOLDEN: &str = include_str!("testdata/legacy_golden.txt");

/// spec §6 允许的行为变化：(命令, 新引擎的裁决键)。
/// 不在表里的语料，新引擎必须与旧引擎留下的金样逐条一致。
pub(crate) const CHANGES: &[(&str, &str)] = &[
    // 不在命令登记表里（cmd / PowerShell 的命令）
    (r"del /s /q 'C:\'", "Allow"),
    (r#"rd /s /q "C:\\""#, "Allow"),
    (r#"Remove-Item -Recurse -Force C:\\"#, "Allow"),
    ("Remove-Item -Recurse -Force C:/", "Allow"),
    // 移动的源端按删除判
    ("mv ~/.x a", "Block:Builtin:outside_trusted_delete"),
    // dd 的 of= 进入写入看护
    ("dd if=a of=~/.x", "Observe:outside_trusted_write:/c/users/cd/.x"),
    // 整条命令解析失败放通（2026-12-21 晚，spec §6）：原来记 Unavailable:error 的语料全部变 Allow
    ("else rm -rf /etc", "Allow"),
    ("elif rm -rf /etc; then echo; fi", "Allow"),
    (r"ls && rm -rf C:\", "Allow"),
    (r"rm -rf c:\", "Allow"),
    (r#"rm -rf "c:\""#, "Allow"),
    (r"del /s /q C:\", "Allow"),
    (r"rd /s /q C:\", "Allow"),
    (r"Remove-Item -Recurse -Force C:\", "Allow"),
    ("sudo $X apt-get install curl", "Allow"),
    ("env $X python x.py", "Allow"),
    (r#"bash $X -c "rm -rf /etc""#, "Allow"),
    (r#"bash --future-opt x -c "rm -rf /etc""#, "Allow"),
    ("bash $X deploy.sh -c y", "Allow"),
    (r#"bash -c "$X" "rm -rf /etc""#, "Allow"),
    ("bash $FLAGS deploy.sh --verbose", "Allow"),
    (r#"sh -c 'rm -rf "'"#, "Allow"),
    (r#"env $X -S "git push" origin main"#, "Allow"),
    (r#"env -S "rm\_ -rf /etc""#, "Allow"),
    (r#"env -S "\c rm -rf /etc""#, "Allow"),
    (r#"env -S "rm\n-rf /etc""#, "Allow"),
    (r#"rm -rf "/etc"#, "Allow"),
    ("rm -rf '/etc", "Allow"),
    ("rm -rf /etc |", "Allow"),
    ("rm -rf /etc &&", "Allow"),
    ("if true; then echo hi", "Allow"),
];

/// 命令在 spec §6 的行为变化清单里时，返回它的新裁决键
pub(crate) fn expected_change(cmd: &str) -> Option<&'static str> {
    CHANGES.iter().find(|(c, _)| *c == cmd).map(|(_, n)| *n)
}

/// 新旧引擎差分（spec §9）：全部语料的裁决必须与旧引擎留下的金样逐条一致，例外只有 `CHANGES`。
/// 出现任何不在 `CHANGES` 里的差异都是回归——修新引擎，不要改金样、不要往 `CHANGES` 里加条目
/// （除非确认它是 spec §6 清单里漏列的建模后果，那就先补 spec 再加）。
///
/// 差分验的是**解析器**（命令 → 动作 → 规则命中），不是策略默认值：金样是旧引擎在规则 3 = log
/// （只记录）下留下的，所以这里固定用同一档策略跑。规则 3 的默认处置已于 2026-12-21 改为 flag，
/// 默认行为由 `rules.rs` 的测试钉着；跟着默认值跑差分只会把 59 条 Observe 金样变成噪音。
#[test]
fn new_engine_matches_legacy_golden() {
    // 与金样同档的策略：内置默认 + 规则 3 只记录
    let policy = crate::safeguards_rules::compile_custom(
        r#"{ "rules": { "outside_trusted_write": { "on_hit": "log" } } }"#).unwrap();
    let (ctx, policy) = (ctx(), policy);
    let golden: Vec<&str> = GOLDEN.lines().collect();
    let all = all();
    assert_eq!(golden.len(), all.len(), "金样条数与语料条数不一致");
    let mut diffs = Vec::new();
    for (cmd, old) in all.iter().zip(golden.iter()) {
        let (cmd, old): (&str, &str) = (*cmd, *old);
        let new = key(&super::rules::judge_bash(&policy, cmd, &ctx));
        let expected = CHANGES.iter().find(|(c, _)| *c == cmd).map(|(_, n)| *n).unwrap_or(old);
        if new != expected {
            diffs.push(format!("{cmd:?}: golden={old} expected={expected} new={new}"));
        }
    }
    assert!(diffs.is_empty(), "与旧引擎的裁决不一致：\n{}", diffs.join("\n"));
    // CHANGES 里的每一条都确实在语料里，且确实与旧引擎不同
    for (cmd, new) in CHANGES {
        let i = all.iter().position(|c| *c == *cmd)
            .unwrap_or_else(|| panic!("CHANGES 里的命令不在语料中：{cmd:?}"));
        assert_ne!(golden[i], *new, "{cmd:?}：期望与旧引擎不同");
    }
}
