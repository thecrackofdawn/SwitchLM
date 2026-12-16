//! 定位 shell 的脚本：`-c` 的命令串、脚本文件，还是 stdin（spec §3.4）。

use brush_parser::ast;

use super::Context;
use crate::proxy::safeguards::bash_ast;

/// 字面量 POSIX shell：`-c` 的脚本是内联的，可以递归解析
pub(crate) const POSIX_SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "ash", "mksh"];

pub(crate) fn is_shell(name: &str) -> bool { POSIX_SHELLS.contains(&name) }

/// shell 参数串的解析结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShellScript {
    /// `-c` 的脚本词（原始文本）
    Script(String),
    /// 没有 `-c`，带脚本文件操作数：heredoc 只是该脚本的 stdin，不会被执行
    ScriptFile,
    /// 没有 `-c`、也没有脚本文件操作数（或显式 `-s`）：脚本从 stdin 读
    FromStdin,
    /// 选项串里有无法静态确定或不认识的形态，定位不到脚本词
    Unknown,
}

/// 长选项里"带独立参数"的：其后那个词是值，不是脚本（bash 的 rcfile / init-file，zsh 的 emulate）
const SHELL_LONG_WITH_ARG: &[&str] = &["rcfile", "init-file", "emulate"];

/// 长选项里不带参数的（bash / zsh）。名单之外的长选项一概按"定位不到脚本词"处理：
/// 漏认一个带值的长选项，就会把它的值当成脚本、把真正的 `-c` 脚本放过去
const SHELL_LONG_FLAGS: &[&str] = &[
    "debugger", "dump-po-strings", "dump-strings", "help", "login", "noediting", "noprofile", "norc",
    "posix", "restricted", "verbose", "version", "wordexp",
    "no-zle", "no-rcs", "norcs", "rcs", "no-globalrcs", "globalrcs",
];

/// 从 shell 的参数串里定位 `-c` 的脚本词：`-c`（可与其他开关连写：`-lc`、`-ec`、`-xec`）之后的第一个
/// 非选项词。`-o` / `+o` 后跟一个选项名；`+e` / `+x` 是关闭开关；`--` 结束选项；`-s` 显式从 stdin 读
/// 脚本（此时操作数是位置参数，不再是脚本文件）。
pub(crate) fn locate(args: &[ast::Word], ctx: &Context) -> ShellScript {
    let mut saw_c = false;
    let mut saw_stdin = false;
    let mut i = 0;
    while i < args.len() {
        let text = match bash_ast::eval_word(&args[i].value, ctx.raw) {
            Ok(Some(t)) => t,
            // 动态词：不知道展开成什么（可能是一个带值的选项，吃掉后面的词）。有 -c 且它是最后一个词时，
            // 后面没有别的词可以当命令串，它只能就是命令串本身
            _ if saw_c && i + 1 == args.len() => return ShellScript::Script(args[i].value.clone()),
            _ => return ShellScript::Unknown,
        };
        if text == "--" {
            return match (saw_c, args.get(i + 1)) {
                (true, Some(w)) => ShellScript::Script(w.value.clone()),
                (false, Some(_)) if saw_stdin => ShellScript::FromStdin,
                (false, Some(_)) => ShellScript::ScriptFile,
                _ => ShellScript::FromStdin,
            };
        }
        let Some(flags) = text.strip_prefix(['-', '+']) else {
            // 首个非选项词：有 -c 即脚本；没有 -c 时它是脚本文件（除非显式 -s）
            return match saw_c {
                true => ShellScript::Script(args[i].value.clone()),
                false if saw_stdin => ShellScript::FromStdin,
                false => ShellScript::ScriptFile,
            };
        };
        if let Some(long) = flags.strip_prefix('-') {
            // 长选项：`=` 连写值（`--rcfile=/x`）已随本词消费，不能再吞下一个词——否则 `-c` 自己会被
            // 当成值吞掉、saw_c 就丢了；带独立参数的形式（`--rcfile FILE`）才吃下一个词
            let name = long.split('=').next().unwrap_or(long);
            let inline = long.contains('=');
            if SHELL_LONG_WITH_ARG.contains(&name) {
                i += if inline { 1 } else { 2 };
            } else {
                if !SHELL_LONG_FLAGS.contains(&name) { return ShellScript::Unknown; }
                i += 1;
            }
            continue;
        }
        // 短选项簇：c = 内联脚本；s = 从 stdin 读脚本；o / O 带一个参数（簇内连写或下一个词）；其余都是开关
        let mut value_next = false;
        for (at, c) in flags.char_indices() {
            match c {
                'c' => saw_c = true,
                's' => saw_stdin = true,
                'o' | 'O' => {
                    value_next = at + c.len_utf8() == flags.len();
                    break;
                }
                _ => {}
            }
        }
        i += if value_next { 2 } else { 1 };
    }
    // 选项用尽、没有操作数：脚本从 stdin 读
    ShellScript::FromStdin
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(items: &[&str]) -> Vec<ast::Word> {
        items.iter().map(|s| ast::Word { value: s.to_string(), loc: None }).collect()
    }
    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"home_dir": "/h"})));
        Context::new(v)
    }
    fn s(script: &str) -> ShellScript { ShellScript::Script(script.to_string()) }

    #[test]
    fn locate_shell_script() {
        assert!(is_shell("bash") && is_shell("sh") && is_shell("zsh") && is_shell("dash") && is_shell("mksh"));
        assert!(!is_shell("python") && !is_shell("bashful"));

        assert_eq!(locate(&ws(&["-c", "\"rm -rf /etc\""]), &ctx()), s("\"rm -rf /etc\""));
        assert_eq!(locate(&ws(&["-lc", "'rm -rf /etc'"]), &ctx()), s("'rm -rf /etc'"));
        assert_eq!(locate(&ws(&["-ec", "'rm -rf /etc'"]), &ctx()), s("'rm -rf /etc'"));
        assert_eq!(locate(&ws(&["-o", "errexit", "-c", "\"x\""]), &ctx()), s("\"x\""));
        assert_eq!(locate(&ws(&["--norc", "-c", "\"x\""]), &ctx()), s("\"x\""));
        assert_eq!(locate(&ws(&["--rcfile", "/dev/null", "-c", "\"x\""]), &ctx()), s("\"x\""));
        assert_eq!(locate(&ws(&["--rcfile=/x", "-c", "\"x\""]), &ctx()), s("\"x\""), "`=` 连写值不吞下一个词");
        assert_eq!(locate(&ws(&["-c", "--", "\"rm -rf /etc\""]), &ctx()), s("\"rm -rf /etc\""));
        assert_eq!(locate(&ws(&["-c", "'rm -rf $HOME'", "arg0", "arg1"]), &ctx()), s("'rm -rf $HOME'"));
        assert_eq!(locate(&ws(&["-c", "\"-v\"", "\"rm -rf /etc\""]), &ctx()), s("\"rm -rf /etc\""), "-c 之后以 - 开头的词仍按选项解析");
        // -c 之后只剩一个动态词：它只能就是命令串
        assert_eq!(locate(&ws(&["-c", "$CMD"]), &ctx()), s("$CMD"));
        // 脚本来自文件 / stdin
        assert_eq!(locate(&ws(&["deploy.sh"]), &ctx()), ShellScript::ScriptFile);
        assert_eq!(locate(&ws(&["--", "script.sh", "-c", "x"]), &ctx()), ShellScript::ScriptFile);
        assert_eq!(locate(&ws(&["-e", "-o", "pipefail", "scripts/build.sh"]), &ctx()), ShellScript::ScriptFile);
        assert_eq!(locate(&ws(&[]), &ctx()), ShellScript::FromStdin, "bash（无参数）");
        assert_eq!(locate(&ws(&["-s"]), &ctx()), ShellScript::FromStdin, "显式 -s：操作数是位置参数");
        assert_eq!(locate(&ws(&["-c"]), &ctx()), ShellScript::FromStdin);
        assert_eq!(locate(&ws(&["--", "-c"]), &ctx()), ShellScript::ScriptFile, "`--` 之后的词是脚本文件，哪怕长得像选项");
        // 定位不到：选项区有动态词或不认识的长选项
        assert_eq!(locate(&ws(&["$X", "-c", "\"rm -rf /etc\""]), &ctx()), ShellScript::Unknown);
        assert_eq!(locate(&ws(&["--future-opt", "x", "-c", "\"rm -rf /etc\""]), &ctx()), ShellScript::Unknown);
        assert_eq!(locate(&ws(&["-c", "$X", "\"rm -rf /etc\""]), &ctx()), ShellScript::Unknown);
        assert_eq!(locate(&ws(&["$FLAGS", "deploy.sh", "--verbose"]), &ctx()), ShellScript::Unknown);
    }
}
