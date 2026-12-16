//! 路径解析：归一、当前目录、目标（spec §3.5、§3.6）。

use super::{Context, Target};

/// 当前目录跟踪状态
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cwd {
    Known(String),
    Unknown,
}

impl Cwd {
    /// 进入命令时的目录（live_cwd）；缺失或无法归一则未知
    pub(crate) fn initial(ctx: &Context) -> Cwd {
        ctx.field("live_cwd")
            .and_then(|c| normalize(c, None, ctx.case_insensitive()))
            .map(Cwd::Known)
            .unwrap_or(Cwd::Unknown)
    }

    pub(crate) fn path(&self) -> Option<&str> {
        match self { Cwd::Known(p) => Some(p), Cwd::Unknown => None }
    }
}

/// Windows 形态 → git-bash 形态：`C:\x` / `C:/x` → `/c/x`；非盘符绝对路径 → None。
/// 第 3 个字节必须是 `/` 或 `\`：Git Bash 里未加引号的 `c:\Users` 实际展开成 `c:Users`，是相对路径。
pub(crate) fn win_to_bash(p: &str) -> Option<String> {
    let b = p.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\') {
        let drive = b[0].to_ascii_lowercase() as char;
        let rest = p[2..].replace('\\', "/");
        Some(format!("/{}/{}", drive, rest.trim_start_matches('/')))
    } else {
        None
    }
}

/// 归一（spec §3.5 固定顺序）：Windows→git-bash 形态 → 相对路径拼 base → 归一 `.` / `..`
/// （越过根的 `..` 钳在根）→ 按 ci 折叠大小写。空串，或相对路径而 base 缺失 → None。
pub(crate) fn normalize(p: &str, base: Option<&str>, ci: bool) -> Option<String> {
    if p.is_empty() { return None; }
    let mut s = win_to_bash(p).unwrap_or_else(|| p.to_string());
    if !s.starts_with('/') {
        let base = base?;
        let base = win_to_bash(base).unwrap_or_else(|| base.to_string());
        s = format!("{}/{}", base.trim_end_matches('/'), s);
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in s.split('/') {
        match seg {
            "" | "." => {}
            // 越过根的 .. 钳在根：/.. 即 /。不能当"解析不了"跳过，否则 rm -rf /.. 会被放行
            ".." => { parts.pop(); }
            _ => parts.push(seg),
        }
    }
    let joined = format!("/{}", parts.join("/"));
    Some(if ci { joined.to_ascii_lowercase() } else { joined })
}

/// 已求值的操作数 → 目标
pub(crate) fn target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target {
    normalize(operand, cwd.path(), ctx.case_insensitive()).map(Target::Path).unwrap_or(Target::Unknown)
}

/// 删除类命令的操作数：裸盘符 `C:` 按盘符根（Windows 的"该盘当前目录"）；去掉末尾的 `*`
/// （`/*` 即根、`~/*` 即主目录）
pub(crate) fn delete_target(operand: &str, cwd: &Cwd, ctx: &Context) -> Target {
    let b = operand.as_bytes();
    let bare_drive = b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':';
    let a = if bare_drive { format!("{operand}/") } else { operand.to_string() };
    target(a.trim_end_matches('*'), cwd, ctx)
}

/// 配置里的路径条目归一到与判定路径相同的形态：Windows 形态 → git-bash 形态、去末尾 `/`
/// （根 `/` 保留）、按 ci 折叠大小写
pub(crate) fn cfg_path(s: &str, ctx: &Context) -> String {
    let p = win_to_bash(s).unwrap_or_else(|| s.to_string());
    let p = p.trim_end_matches('/');
    let p = if p.is_empty() { "/" } else { p };
    if ctx.case_insensitive() { p.to_ascii_lowercase() } else { p.to_string() }
}

/// 信任目录（CC 形态的对象；兼容纯数组形态）。一个条目都没有（没传，或传了空数组）→ live_cwd 兜底；
/// 有条目解析不了 → None（证不出"在外"就不判，与现状一致）
pub(crate) fn trusted_roots(ctx: &Context) -> Option<Vec<String>> {
    let mut entries: Vec<&serde_json::Value> = Vec::new();
    if let Some(td) = ctx.raw.get("trusted_directories") {
        if let Some(arr) = td.as_array() {
            entries.extend(arr);
        } else {
            if let Some(res) = td.get("primary").and_then(|p| p.get("resolved")).and_then(|r| r.as_array()) {
                entries.extend(res);
            }
            if let Some(add) = td.get("additional").and_then(|a| a.as_array()) {
                entries.extend(add);
            }
        }
    }
    let norm = |p: &str| normalize(p, ctx.field("live_cwd"), ctx.case_insensitive());
    if entries.is_empty() {
        return ctx.field("live_cwd").and_then(norm).map(|r| vec![r]);
    }
    let mut roots = Vec::with_capacity(entries.len());
    for v in entries { roots.push(norm(v.as_str()?)?); }
    Some(roots)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(live_cwd: &str, ci: bool) -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"live_cwd": live_cwd, "case_insensitive_paths": ci})));
        Context::new(v)
    }
    fn known(p: &str) -> Cwd { Cwd::Known(p.to_string()) }

    #[test]
    fn win_to_bash_forms() {
        assert_eq!(win_to_bash(r"c:\Users").as_deref(), Some("/c/Users"));
        assert_eq!(win_to_bash("C:/Users/x").as_deref(), Some("/c/Users/x"));
        assert_eq!(win_to_bash("c:Users"), None, "第 3 个字节必须是 / 或 \\");
        assert_eq!(win_to_bash("c:"), None);
    }

    #[test]
    fn normalize_folds_dots_and_lowercases() {
        assert_eq!(normalize("/a/./b/../c", None, false).as_deref(), Some("/a/c"));
        assert_eq!(normalize("/..", None, false).as_deref(), Some("/"), "越过根的 .. 停在根");
        assert_eq!(normalize("/../..", None, false).as_deref(), Some("/"));
        assert_eq!(normalize("/a//b", None, false).as_deref(), Some("/a/b"));
        assert_eq!(normalize("/A/B", None, true).as_deref(), Some("/a/b"));
        assert_eq!(normalize("", None, false), None);
    }

    #[test]
    fn normalize_joins_relative_onto_base() {
        assert_eq!(normalize("x/y", Some("/w/p"), false).as_deref(), Some("/w/p/x/y"));
        assert_eq!(normalize("../x", Some("/w/p"), false).as_deref(), Some("/w/x"));
        assert_eq!(normalize("x", None, false), None, "相对路径没有 base 就解析不了");
        assert_eq!(normalize("/abs", None, false).as_deref(), Some("/abs"), "绝对路径不需要 base");
        assert_eq!(normalize(r"C:\Temp\x", Some("/w/p"), true).as_deref(), Some("/c/temp/x"));
    }

    #[test]
    fn target_resolves_against_cwd_or_is_unknown() {
        let c = ctx("/w/p", false);
        assert_eq!(target("x", &known("/w/p"), &c), Target::Path("/w/p/x".into()));
        assert_eq!(target("x", &Cwd::Unknown, &c), Target::Unknown);
        assert_eq!(target("", &known("/w/p"), &c), Target::Unknown);
    }

    #[test]
    fn delete_target_trims_star_and_bare_drive() {
        let c = ctx("/w/p", true);
        assert_eq!(delete_target("/*", &known("/w/p"), &c), Target::Path("/".into()));
        assert_eq!(delete_target("/c/Users/cd/*", &known("/w/p"), &c), Target::Path("/c/users/cd".into()));
        assert_eq!(delete_target("C:", &known("/w/p"), &c), Target::Path("/c".into()));
        assert_eq!(delete_target("*", &known("/w/p"), &c), Target::Unknown, "去掉 * 之后是空串");
    }

    #[test]
    fn cfg_path_and_trusted_roots() {
        let c = ctx("/w/p", true);
        assert_eq!(cfg_path(r"D:\deploy\", &c), "/d/deploy");
        assert_eq!(cfg_path("/", &c), "/");
        let v = serde_json::json!({"live_cwd": "/w/p", "case_insensitive_paths": true,
            "trusted_directories": {"primary": {"resolved": ["/W/P"]}, "additional": ["/A/B/"]}});
        let c = Context::new(&v);
        assert_eq!(trusted_roots(&c), Some(vec!["/w/p".to_string(), "/a/b".to_string()]));
        // 兼容纯数组形态
        let v = serde_json::json!({"live_cwd": "/w/p", "trusted_directories": ["/x"]});
        assert_eq!(trusted_roots(&Context::new(&v)), Some(vec!["/x".to_string()]));
        // 没有信任目录 → live_cwd 兜底；连 live_cwd 都没有 → None
        let v = serde_json::json!({"live_cwd": "/w/p"});
        assert_eq!(trusted_roots(&Context::new(&v)), Some(vec!["/w/p".to_string()]));
        let v = serde_json::json!({});
        assert_eq!(trusted_roots(&Context::new(&v)), None);
        // 传了空数组 = 没有条目 → 同样 live_cwd 兜底（与旧实现一致）
        let v = serde_json::json!({"live_cwd": "/w/p", "trusted_directories": []});
        assert_eq!(trusted_roots(&Context::new(&v)), Some(vec!["/w/p".to_string()]));
        // 有条目解析不了 → 整体 None（与现状一致，spec §11）
        let v = serde_json::json!({"live_cwd": "/w/p", "trusted_directories": ["/x", ""]});
        assert_eq!(trusted_roots(&Context::new(&v)), None);
    }

    #[test]
    fn cwd_initial() {
        assert_eq!(Cwd::initial(&ctx("/W/P", true)), Cwd::Known("/w/p".to_string()));
        assert_eq!(Cwd::initial(&ctx("", false)), Cwd::Unknown);
        assert_eq!(Cwd::Known("/a".into()).path(), Some("/a"));
        assert_eq!(Cwd::Unknown.path(), None);
    }
}
