//! 归一化：命令名归一、剥赋值前缀与包装命令（spec §3.1）。

use brush_parser::ast;

use super::resolve::{self as resolve, Cwd};
use super::{Context, Target};
use crate::proxy::safeguards::bash_ast;

/// 包装命令条目
#[derive(Debug, PartialEq)]
pub(crate) struct Wrapper {
    pub name: &'static str,
    /// 带值短选项（值不是被包装命令）
    pub val_short: &'static str,
    /// 带值长选项（不带 `--`）
    pub val_long: &'static [&'static str],
    /// 选项之后、真正的命令之前的位置参数个数
    pub positional_args: usize,
    /// 值是"切换到的目录"的选项；空串 = 没有
    pub chdir_short: &'static str,
    pub chdir_long: &'static str,
    /// 值是写入目标的选项字母（time 的 `-o`）；空串 = 没有
    pub write_short: &'static str,
    /// 值是写入目标的长选项名（time 的 `--output`）
    pub write_long: &'static [&'static str],
}

const NOTHING: &[&str] = &[];

pub(crate) const WRAPPERS: &[Wrapper] = &[
    Wrapper { name: "sudo", val_short: "aCcCDghpRrTtUu",
        val_long: &["user", "group", "host", "chroot", "chdir", "role", "type", "class", "close-from",
            "prompt", "command-timeout", "other-user"],
        positional_args: 0, chdir_short: "", chdir_long: "chdir", write_short: "", write_long: NOTHING },
    Wrapper { name: "doas", val_short: "Cu", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "", write_short: "", write_long: NOTHING },
    Wrapper { name: "env", val_short: "CSu", val_long: &["chdir", "split-string", "unset", "argv0"],
        positional_args: 0, chdir_short: "C", chdir_long: "chdir", write_short: "", write_long: NOTHING },
    Wrapper { name: "command", val_short: "", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "", write_short: "", write_long: NOTHING },
    Wrapper { name: "builtin", val_short: "", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "", write_short: "", write_long: NOTHING },
    Wrapper { name: "exec", val_short: "a", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "", write_short: "", write_long: NOTHING },
    // GNU time 的 -o / --output 是计时输出文件（P1-5）：值按写入目标进入看护
    Wrapper { name: "time", val_short: "fo", val_long: &["format", "output"], positional_args: 0, chdir_short: "", chdir_long: "", write_short: "o", write_long: &["output"] },
    Wrapper { name: "nice", val_short: "n", val_long: &["adjustment"], positional_args: 0, chdir_short: "", chdir_long: "", write_short: "", write_long: NOTHING },
    Wrapper { name: "nohup", val_short: "", val_long: NOTHING, positional_args: 0, chdir_short: "", chdir_long: "", write_short: "", write_long: NOTHING },
    Wrapper { name: "timeout", val_short: "ks", val_long: &["kill-after", "signal"], positional_args: 1, chdir_short: "", chdir_long: "", write_short: "", write_long: NOTHING },
];

pub(crate) fn wrapper(name: &str) -> Option<&'static Wrapper> {
    WRAPPERS.iter().find(|w| w.name == name)
}

/// 命令名归一：取路径末段、折叠大小写、去 `.exe` 后缀。入参是已按 Bash 展开的命令名。
/// Windows 路径里的反斜杠是分隔符，其余反斜杠是转义（求值时已还原）。
pub(crate) fn command_name(word: &str) -> String {
    let win_path = matches!(word.as_bytes(), [d, b':', b'\\', ..] if d.is_ascii_alphabetic());
    let name = if win_path { word.replace('\\', "/") } else { word.to_string() };
    let base = name.rsplit('/').next().unwrap_or(&name);
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// 前缀剥离的结果
pub(crate) struct StrippedWords<'a> {
    /// 以 shell 真正会执行的那条命令开头（可能为空）
    pub remaining: &'a [ast::Word],
    /// `env -S` 拆出的合成脚本 `env <拆分串> <尾部实参…>`；此时 `remaining` 为空
    pub env_split_scripts: Vec<String>,
    /// 选项词词法失败
    pub unavailable: bool,
    /// 包装命令的选项区跳过了动态词，其后又出现静态词：对不齐
    pub uncertain: bool,
    /// 拆分串含 env 专有的转义序列
    pub env_ambiguous: bool,
    /// 包装命令的改目录选项（`env -C DIR`、`sudo --chdir=DIR`）给出的目录；`None` = 没有这种选项
    pub chdir: Option<Cwd>,
    /// 包装命令的写入目标选项（`time -o FILE`）给出的目标（P1-5）
    pub writes: Vec<Target>,
}

/// 包装命令选项跳过的结果
struct WrapperSkip<'a> {
    rest: &'a [ast::Word],
    split_string: Option<&'a str>,
    unavailable: bool,
    uncertain: bool,
    dynamic_skipped: bool,
    chdir: Option<Cwd>,
    writes: Vec<Target>,
}

/// 剥离命令之前的词，返回"以真正的命令开头"的词切片：赋值前缀、包装命令及其选项与位置参数。
pub(crate) fn strip_wrapper_words<'a>(words: &'a [ast::Word], ctx: &Context, cwd: &Cwd) -> StrippedWords<'a> {
    let mut out = StrippedWords {
        remaining: words, env_split_scripts: Vec::new(), unavailable: false, uncertain: false,
        env_ambiguous: false, chdir: None, writes: Vec::new(),
    };
    let mut rest = words;
    let mut stripped_any = false;
    while let Some((first, after)) = rest.split_first() {
        let word0 = match bash_ast::eval_word(&first.value, ctx.raw) {
            Err(()) => { out.unavailable = true; break; }
            // 首词含动态展开：还没剥过前缀 → 这就是命令；已剥过 → 当开关跳过继续剥
            Ok(None) => {
                if !stripped_any { break; }
                if !after.is_empty() { out.uncertain = true; }
                rest = after;
                continue;
            }
            Ok(Some(w)) => w,
        };
        let name = command_name(&word0);
        if let Some(w) = wrapper(&name) {
            let mut skip = skip_wrapper_options(after, w, ctx, cwd);
            out.unavailable |= skip.unavailable;
            out.uncertain |= skip.uncertain;
            out.writes.append(&mut skip.writes);
            if skip.chdir.is_some() { out.chdir = skip.chdir; }
            if let Some(raw) = skip.split_string {
                match bash_ast::eval_word_for_script(raw, ctx.raw) {
                    Err(()) => out.unavailable = true,
                    Ok(split) => {
                        let tail = skip.rest.iter().map(|t| t.value.as_str()).collect::<Vec<_>>().join(" ");
                        out.env_ambiguous = has_env_escape(&split);
                        out.env_split_scripts.push(if tail.is_empty() {
                            format!("env {split}")
                        } else {
                            format!("env {split} {tail}")
                        });
                    }
                }
                rest = &[];
                break;
            }
            // 选项区跳过的那个动态词，可能本身就是位置参数（timeout $DURATION rm …）
            let positional = w.positional_args.saturating_sub(usize::from(skip.dynamic_skipped));
            let n = positional.min(skip.rest.len());
            rest = skip_assignment_words(&skip.rest[n..], ctx);
            stripped_any = true;
            continue;
        }
        if assignment_base_name(&first.value, ctx).is_some() {
            rest = skip_assignment_words(after, ctx);
            stripped_any = true;
            continue;
        }
        break;
    }
    out.remaining = rest;
    out
}

/// 目录实参 → 当前目录状态：能解析就是已知，否则未知
fn dir_of(word: Option<&ast::Word>, cwd: &Cwd, ctx: &Context) -> Cwd {
    let Some(word) = word else { return Cwd::Unknown; };
    match bash_ast::eval_word(&word.value, ctx.raw) {
        Ok(Some(s)) => dir_of_str(&s, cwd, ctx),
        _ => Cwd::Unknown,
    }
}

/// 写入目标实参 → 目标：静态可求值就按当前目录解析；动态词（`time -o $X`）是未知
fn word_target(word: Option<&ast::Word>, cwd: &Cwd, ctx: &Context) -> Target {
    match word.and_then(|w| bash_ast::eval_word(&w.value, ctx.raw).ok().flatten()) {
        Some(s) => resolve::target(&s, cwd, ctx),
        None => Target::Unknown,
    }
}

fn dir_of_str(s: &str, cwd: &Cwd, ctx: &Context) -> Cwd {
    resolve::normalize(s, cwd.path(), ctx.case_insensitive()).map(Cwd::Known).unwrap_or(Cwd::Unknown)
}

/// 跳过包装命令的选项，返回第一个非选项词起的剩余词切片。
fn skip_wrapper_options<'a>(rest: &'a [ast::Word], w: &Wrapper, ctx: &Context, cwd: &Cwd) -> WrapperSkip<'a> {
    let mut skip = WrapperSkip {
        rest, split_string: None, unavailable: false, uncertain: false, dynamic_skipped: false, chdir: None,
        writes: Vec::new(),
    };
    // env 的 -S / --split-string 不看配置：真实 env 永远认它
    let is_env = w.name == "env";
    let mut rest = rest;
    let mut saw_dynamic = false;
    while let Some((word, after)) = rest.split_first() {
        let text = match bash_ast::eval_word(&word.value, ctx.raw) {
            Err(()) => { skip.unavailable = true; break; }
            // 动态词：不知道展开成什么，当开关跳过继续扫
            Ok(None) => { saw_dynamic = true; rest = after; continue; }
            Ok(Some(t)) => t,
        };
        if text == "--" { rest = after; break; }
        if let Some(long) = text.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, _)) => (n, true),
                None => (long, false),
            };
            if is_env && name == "split-string" {
                if !inline {
                    skip.split_string = Some(after.first().map_or("", |n| n.value.as_str()));
                    rest = after.get(1..).unwrap_or(&[]);
                } else {
                    // 连写值：原词里第一个未引用的 `=` 之后
                    match top_level_eq(&word.value) {
                        Some(eq) => skip.split_string = Some(&word.value[eq + 1..]),
                        None => skip.unavailable = true,
                    }
                    rest = after;
                }
                break;
            }
            let is_chdir = !w.chdir_long.is_empty() && w.chdir_long == name;
            if is_chdir {
                skip.chdir = Some(if inline {
                    dir_of_str(&long[name.len() + 1..], cwd, ctx)
                } else {
                    dir_of(after.first(), cwd, ctx)
                });
            }
            // 值为写入目标的长选项（time --output）：连写值即 `=` 之后，否则值在下一个词
            if w.write_long.contains(&name) {
                skip.writes.push(if inline {
                    resolve::target(&long[name.len() + 1..], cwd, ctx)
                } else {
                    word_target(after.first(), cwd, ctx)
                });
            }
            let takes_value = w.val_long.contains(&name) || is_chdir || w.write_long.contains(&name);
            rest = if !inline && takes_value {
                after.get(1..).unwrap_or(&[])
            } else {
                after
            };
            continue;
        }
        let Some(cluster) = text.strip_prefix('-') else { break; }; // 非选项 = 真正的命令
        // 短选项簇：走到带值的那个字母时，其后若还有字符即为连写的值，否则值在下一个词
        let mut value_next = false;
        let mut k = 0usize; // 当前字母在簇里的字节下标
        for c in cluster.chars() {
            let inline = k + c.len_utf8() < cluster.len();
            if is_env && c == 'S' {
                if inline {
                    // 连写值：取原词里 S 之后的部分。S 之前的簇字符必须没被引用，求值后的下标才与原词对得上
                    let at = 1 + k;
                    let same_prefix = word.value.as_bytes().get(..at) == text.as_bytes().get(..at)
                        && word.value.as_bytes().get(at) == Some(&b'S');
                    if same_prefix {
                        skip.split_string = Some(&word.value[at + 1..]);
                    } else {
                        skip.unavailable = true;
                    }
                    skip.rest = after;
                } else {
                    skip.split_string = Some(after.first().map_or("", |n| n.value.as_str()));
                    skip.rest = after.get(1..).unwrap_or(&[]);
                }
                skip.dynamic_skipped = saw_dynamic;
                skip.uncertain = saw_dynamic && !skip.rest.is_empty();
                return skip;
            }
            let is_chdir = !w.chdir_short.is_empty() && w.chdir_short.contains(c);
            // 值为写入目标的短选项（time -o）：连写值即其后的簇字符，否则值在下一个词
            if w.write_short.contains(c) {
                skip.writes.push(if inline {
                    resolve::target(&cluster[k + c.len_utf8()..], cwd, ctx)
                } else {
                    word_target(after.first(), cwd, ctx)
                });
            }
            if w.val_short.contains(c) || is_chdir || w.write_short.contains(c) {
                if is_chdir {
                    skip.chdir = Some(if inline {
                        dir_of_str(&cluster[k + c.len_utf8()..], cwd, ctx)
                    } else {
                        dir_of(after.first(), cwd, ctx)
                    });
                }
                value_next = !inline;
                break;
            }
            k += c.len_utf8();
        }
        rest = if value_next { after.get(1..).unwrap_or(&[]) } else { after };
    }
    skip.dynamic_skipped = saw_dynamic;
    skip.uncertain = saw_dynamic && !rest.is_empty();
    skip.rest = rest;
    skip
}

/// 跳过紧跟的赋值词。
pub(crate) fn skip_assignment_words<'a>(rest: &'a [ast::Word], ctx: &Context) -> &'a [ast::Word] {
    let mut rest = rest;
    while let Some((first, after)) = rest.split_first() {
        if assignment_base_name(&first.value, ctx).is_none() { break; }
        rest = after;
    }
    rest
}

/// 词里第一个未被引用、未转义的 `=` 的字节下标。
fn top_level_eq(word: &str) -> Option<usize> {
    let b = word.as_bytes();
    let mut quote = b'\0';
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match quote {
            b'\'' => { if c == b'\'' { quote = b'\0'; } }
            b'"' => { if c == b'\\' { i += 1; } else if c == b'"' { quote = b'\0'; } }
            _ => {
                if c == b'\\' { i += 1; }
                else if c == b'\'' || c == b'"' { quote = c; }
                else if c == b'=' { return Some(i); }
            }
        }
        i += 1;
    }
    None
}

/// 赋值词识别：`=` 之前是合法变量名（`NAME` / `NAME[下标]` / 追加的 `NAME+`），返回变量名。
pub(crate) fn assignment_base_name(word: &str, ctx: &Context) -> Option<String> {
    let eq = top_level_eq(word)?;
    let name = bash_ast::eval_word(&word[..eq], ctx.raw).ok()??;
    let name = name.strip_suffix('+').unwrap_or(&name);
    let base = match name.find('[') {
        Some(i) if name.ends_with(']') => &name[..i],
        Some(_) => return None,
        None => name,
    };
    (!base.is_empty() && base.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).then(|| base.to_string())
}

/// env 的 -S 拆分串有自己的转义（`\_` 空格、`\n`、`\t`、`\c` 清环境…），与 Bash 对反斜杠的解释不同。
pub(crate) fn has_env_escape(s: &str) -> bool {
    s.as_bytes().windows(2).any(|w| w[0] == b'\\' && (w[1].is_ascii_alphanumeric() || w[1] == b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::safeguards::action_parser::Context;

    fn w(s: &str) -> ast::Word { ast::Word { value: s.to_string(), loc: None } }
    fn ws(items: &[&str]) -> Vec<ast::Word> { items.iter().map(|s| w(s)).collect() }
    fn names(words: &[ast::Word]) -> Vec<String> { words.iter().map(|x| x.value.clone()).collect() }
    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!(
            {"home_dir": "/h", "live_cwd": "/w", "case_insensitive_paths": false})));
        Context::new(v)
    }
    fn cwd() -> Cwd { Cwd::Known("/w".into()) }

    #[test]
    fn command_name_is_normalized() {
        assert_eq!(command_name("sudo"), "sudo");
        assert_eq!(command_name(r"C:\Windows\System32\SUDO.EXE"), "sudo");
        assert_eq!(command_name("/usr/bin/rm.exe"), "rm");
        assert_eq!(command_name("RM"), "rm");
        assert_eq!(wrapper("builtin").map(|x| x.name), Some("builtin"));
        assert_eq!(wrapper("nope"), None);
    }

    #[test]
    fn strips_wrappers_assignments_and_options() {
        let (c, d) = (ctx(), cwd());
        // 词绑定到局部变量再传入：返回值借用输入切片，临时值活不过语句末尾
        let words = ws(&["sudo", "-u", "root", "rm", "-rf", "/etc"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(names(r.remaining), ["rm", "-rf", "/etc"]);
        assert!(!r.unavailable && !r.uncertain && r.chdir.is_none());
        let words = ws(&["FOO=1", "B=2", "rm", "-rf", "/etc"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(names(r.remaining), ["rm", "-rf", "/etc"]);
        let words = ws(&["builtin", "cd", "/etc"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(names(r.remaining), ["cd", "/etc"]);
        let words = ws(&["timeout", "10", "rm"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(names(r.remaining), ["rm"]);
        let words = ws(&["sudo", "-u", "root", "env", "FOO=1", "rm", "-rf", "/etc"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(names(r.remaining), ["rm", "-rf", "/etc"], "多层包装 + 赋值前缀");
        // 选项区跳过了动态词、其后又有静态词 → uncertain
        let words = ws(&["sudo", "$X", "rm", "-rf", "/etc"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert!(r.uncertain);
        assert_eq!(names(r.remaining), ["rm", "-rf", "/etc"]);
        // 首词是动态词：这就是命令（还没剥过前缀），不往下剥
        let words = ws(&["$CMD", "-rf", "/etc"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(names(r.remaining), ["$CMD", "-rf", "/etc"]);
        // env -S：合成脚本 `env <拆分串> <尾部实参>`
        let words = ws(&["env", "-S", "\"rm -rf /etc\""]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(r.env_split_scripts, ["env rm -rf /etc".to_string()]);
        assert!(r.remaining.is_empty());
        let words = ws(&["env", "-S", "\"rm -rf\"", "/etc"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(r.env_split_scripts, ["env rm -rf /etc".to_string()]);
        // env 专有转义还原不出等价源码
        let words = ws(&["env", "-S", "\"rm\\_ -rf /etc\""]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert!(r.env_ambiguous);
    }

    #[test]
    fn captures_chdir_of_wrappers() {
        let (c, d) = (ctx(), cwd());
        let words = ws(&["env", "-C", "/etc", "rm", "-rf", "x"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Known("/etc".into())));
        assert_eq!(names(r.remaining), ["rm", "-rf", "x"]);
        let words = ws(&["env", "-C/etc", "rm"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Known("/etc".into())));
        let words = ws(&["env", "--chdir=rel", "rm"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Known("/w/rel".into())), "相对目录按当前目录解析");
        let words = ws(&["sudo", "--chdir", "/x", "rm"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Known("/x".into())));
        let words = ws(&["env", "-C", "$X", "rm"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(r.chdir, Some(Cwd::Unknown));
        let words = ws(&["sudo", "-u", "root", "rm"]);
        let r = strip_wrapper_words(&words, &c, &d);
        assert_eq!(r.chdir, None, "没有改目录的选项");
    }
}
