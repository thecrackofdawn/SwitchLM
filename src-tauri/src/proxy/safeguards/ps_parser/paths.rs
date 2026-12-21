//! PowerShell 路径 → 归一化绝对路径（spec 2026-12-17 §4.3）。
//! 形态与 bash 侧 `resolve::normalize` 一致，规则层不用区分来源。

use super::super::action_parser::resolve::{self, Cwd};
use super::super::action_parser::{Context, Target};

/// PS 路径 → 归一化绝对路径；解析不了 → None
pub(crate) fn resolve_ps(operand: &str, cwd: &Cwd, ctx: &Context) -> Option<String> {
    if operand.is_empty() { return None; }
    // provider 路径（`HKLM:\x`、`Env:X`、`Registry::…`）、盘符相对路径（`C:foo`）、裸盘符（`C:`，
    // 该盘的当前目录）都跟踪不了。冒号之前带斜杠的不是 provider（`\\?\C:\x` 这类）
    if let Some((head, _)) = operand.split_once(':') {
        if !head.contains(['\\', '/']) {
            let drive = head.len() == 1 && head.as_bytes()[0].is_ascii_alphabetic();
            let separated = operand.as_bytes().get(head.len() + 1).is_some_and(|b| matches!(b, b'\\' | b'/'));
            if !drive || !separated { return None; }
        }
    }
    // `~`、`~/…`、`~\…`：主目录
    let expanded = if operand == "~" || operand.starts_with("~/") || operand.starts_with("~\\") {
        let home = ctx.field("home_dir")?;
        format!("{}{}", home.trim_end_matches(['\\', '/']), &operand[1..])
    } else {
        operand.to_string()
    };
    // 反斜杠统一成正斜杠；盘符 / UNC / `\\?\` 形态交给 bash 侧的转换
    let mut p = resolve::win_to_bash(&expanded).unwrap_or_else(|| expanded.replace('\\', "/"));
    // 以单个 `\` / `/` 开头：当前盘（或当前 UNC 共享）的根。实测 `Set-Location \Windows` → C:\Windows。
    // 例外：`/c/…`（斜杠 + 单个盘符字母 + 斜杠）是 bash 形态的绝对路径——`$HOME` 按配置原值注入
    // （eval 只做替换，ctx 的 home_dir 就是 bash 侧形态），不能再按当前盘根拼一次（task-7 偏差）
    if operand.starts_with(['\\', '/']) && !operand.starts_with(r"\\")
        && !(operand.starts_with('/')
            && operand.as_bytes().get(1).is_some_and(|b| b.is_ascii_alphabetic())
            && operand.as_bytes().get(2) == Some(&b'/')) {
        p = format!("{}/{}", drive_root(cwd.path()?)?, p.trim_start_matches('/'));
    }
    resolve::normalize(&p, cwd.path(), ctx.case_insensitive())
}

/// 当前位置的根：盘符位置 `/c/…` → `/c`；UNC 位置（归一后是 `/host/share/…`）→ `//host/share`
fn drive_root(base: &str) -> Option<String> {
    let mut it = base.trim_start_matches('/').split('/');
    let first = it.next()?;
    Some(if first.len() == 1 { format!("/{first}") } else { format!("//{first}/{}", it.next()?) })
}

/// `-Path` / 位置实参（通配符语义）：去掉末尾的 `*`（`C:\*` 即删 `C:\` 根）
pub(crate) fn glob_target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target {
    resolve_ps(operand.trim_end_matches('*'), cwd, ctx).map(Target::Path).unwrap_or(Target::Unknown)
}

/// `-LiteralPath`：字面路径，不剥通配符
pub(crate) fn literal_target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target {
    resolve_ps(operand, cwd, ctx).map(Target::Path).unwrap_or(Target::Unknown)
}

/// `New-Item -Path 目录 -Name 叶`：拼成一个目标
pub(crate) fn join(dir: &str, name: &str) -> String { format!("{dir}\\{name}") }

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"home_dir": "/c/Users/cd", "case_insensitive_paths": true})));
        Context::new(v)
    }
    fn known() -> Cwd { Cwd::Known("/c/Users/cd/proj".into()) }
    fn r(p: &str) -> Option<String> { resolve_ps(p, &known(), &ctx()) }
    fn t(p: &str, f: fn(&str, &Cwd, &Context) -> Target) -> Target { f(p, &known(), &ctx()) }
    fn path(s: &str) -> Target { Target::Path(s.to_string()) }

    #[test]
    fn absolute_forms() {
        assert_eq!(r("C:\\Windows\\System32"), Some("/c/windows/system32".into()));
        assert_eq!(r("C:/Users/x"), Some("/c/users/x".into()));
        assert_eq!(r("\\\\?\\C:\\x"), Some("/c/x".into()));
        assert_eq!(r("\\\\server\\share\\x"), Some("/server/share/x".into()), "UNC 归一后是单斜杠形态（与 bash 侧一致）");
        assert_eq!(resolve_ps("C:\\x", &Cwd::Unknown, &ctx()), Some("/c/x".into()), "绝对路径不需要当前位置");
        // 顺延项 (e)：当前位置本身是 UNC 时，`\Windows` 落到该共享的根下（drive_root 的 UNC 分支）
        assert_eq!(resolve_ps("\\Windows", &Cwd::Known("/host/share/dir".into()), &ctx()),
            Some("/host/share/windows".into()));
    }

    #[test]
    fn relative_forms() {
        // 偏差记录（task-3 报告·偏差 1）：brief/计划这四条断言（此处两条 + glob_vs_literal_target
        // 两条）期望混合大小写 "/c/Users/cd/proj/…"，与同一 ctx 的 `case_insensitive_paths: true`
        // 矛盾——同一测试里 `..\\x` 的期望就是全小写。spec §4.3 规定 normalize 按 ci 折叠大小写，
        // 按 spec 语义把期望值改为全小写（实现逐字未动）
        assert_eq!(r("x\\y"), Some("/c/users/cd/proj/x/y".into()));
        assert_eq!(r(".\\x"), Some("/c/users/cd/proj/x".into()));
        assert_eq!(r("..\\x"), Some("/c/users/cd/x".into()));
        assert_eq!(resolve_ps("x", &Cwd::Unknown, &ctx()), None, "位置未知时相对路径解析不了");
        // `~` / `~/` / `~\`：主目录
        assert_eq!(r("~"), Some("/c/users/cd".into()));
        assert_eq!(r("~/x"), Some("/c/users/cd/x".into()));
        assert_eq!(r("~\\x"), Some("/c/users/cd/x".into()));
        // 以单个 `\` / `/` 开头：当前盘的根（实测 `Set-Location \Windows` → C:\Windows）
        assert_eq!(r("\\Windows"), Some("/c/windows".into()));
        assert_eq!(r("/Windows"), Some("/c/windows".into()));
        assert_eq!(r("\\"), Some("/c".into()));
    }

    #[test]
    fn provider_and_drive_relative_are_unknown() {
        // provider 路径、盘符相对路径、裸盘符（该盘的当前目录）、空串
        for p in ["C:", "C:foo", "HKLM:\\SOFTWARE\\x", "Registry::HKEY_LOCAL_MACHINE\\X", "Cert:\\LocalMachine\\My",
                  "Env:PATH", "Function:\\x", ""] {
            assert_eq!(r(p), None, "{p}");
        }
    }

    #[test]
    fn glob_vs_literal_target() {
        assert_eq!(t("C:\\*", glob_target), path("/c"), "去掉末尾的 *：C:\\* 即 C:\\ 根");
        assert_eq!(t("\\*", glob_target), path("/c"));
        // 同偏差 1：期望值按 ci 折叠为全小写
        assert_eq!(t(".\\x\\*", glob_target), path("/c/users/cd/proj/x"));
        assert_eq!(t("*", glob_target), Target::Unknown, "去掉 * 之后是空串");
        assert_eq!(t("C:", glob_target), Target::Unknown);
        assert_eq!(t("C:\\x\\*", glob_target), path("/c/x"));
        assert_eq!(t("C:\\x\\*", literal_target), path("/c/x/*"), "-LiteralPath 不剥通配符");
        assert_eq!(t("x", glob_target), path("/c/users/cd/proj/x"));
    }

    #[test]
    fn join_appends_leaf() {
        assert_eq!(r(&join("C:\\a", "b")), Some("/c/a/b".into()));
        assert_eq!(r(&join("C:\\a\\", "b")), Some("/c/a/b".into()));
    }
}
