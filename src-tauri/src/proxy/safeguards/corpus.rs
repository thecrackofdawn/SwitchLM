//! 测试语料：内置决策器各测试用到的命令字面量（spec 2026-12-15 §9）。只供测试使用。

/// 全部语料，顺序固定——金样按此顺序逐行对应。
pub(crate) const ALL: &[&[&str]] = &[
    RULE1_POSITIVE, RULE1_NEGATIVE, DOTDOT_FLAGGED, DOTDOT_OUTSIDE, DOTDOT_PASS,
    RULE2_POSITIVE, TEMP_EXEMPT_PASS, TEMP_EXEMPT_FLAGGED,
    COMMAND_NAME_FLAGGED, COMMAND_NAME_PASS, WRAPPERS, KEYWORD_PREFIXES, KEYWORD_PARSE_ERROR,
    PREFIX_BENIGN, QUOTE_AWARE_PASS, QUOTE_AWARE_FLAGGED, QUOTE_AWARE_PARSE_ERROR,
    SAFE_DAILY, EXTENDED_DAILY,
    WIN_PATH_FLAGGED, WIN_PATH_PARSE_ERROR, WIN_PATH_PASS, WIN_PATH_OUTSIDE, WIN_PATH_TRUSTED,
    BYPASS_CMD_NAME, BYPASS_SEP, BYPASS_QUOTED_PATH, BYPASS_WORD_QUOTE, BYPASS_HOME, BYPASS_DEVICE,
    BYPASS_SUBSHELL_OUTSIDE, BYPASS_PASS,
    WRAPPER_EDGE_FLAGGED, WRAPPER_EDGE_PASS, WRAPPER_EDGE_PARSE_ERROR,
    AST_SUBST, AST_PROC, AST_COMPOUND, AST_HEREDOC_PASS, AST_HEREDOC_FLAGGED,
    SH_C_FLAGGED, SH_C_OUTSIDE, SH_C_PASS, SH_C_NON_SHELL_PASS, SH_C_PARSE_ERROR,
    ENV_S_FLAGGED, ENV_S_OUTSIDE, ENV_S_PASS, ENV_S_PARSE_ERROR,
    HEREDOC_SHELL_FLAGGED, HEREDOC_SHELL_PASS, PARSE_ERROR_PASS,
    WRITE_REDIRECT_OBSERVED, WRITE_EXEMPT_PASS, WRITE_CMD_OBSERVED, WRITE_CMD_PASS,
];

/// `rule1_catastrophic_delete_positive`:规则 1 须拦截的删除 / 裸盘命令。
pub(crate) const RULE1_POSITIVE: &[&str] = &[
    "rm -rf /",
    "rm -fr /*",
    "rm --recursive --force /",
    "rm -rf ~",
    "rm -rf $HOME",
    "rm -rf ~/*",
    "rm -rf /c",
    "sudo rm -rf /etc",
    "rm -rf '/etc'", // 成对单引号实参,不展开会拼进 live_cwd 变可信相对路径
    "rm -rf /etc/hosts",
    "rm -rf /usr/lib",
    "rm -rf /var",
    "rm -rf /tmp/..",   // 归一化后 = / → 仍须 flag(临时豁免不得吃掉 .. 折叠)
    "rm -rf /bin",
    "rm -rf /d",
    "rm -rf /System32",
    "mkfs.ext4 /dev/sda1",
    "format C:",
    "dd if=/dev/zero of=/dev/sda bs=1M",
];

/// `rule1_catastrophic_delete_negative`:规则 1 不得误报的删除命令。
pub(crate) const RULE1_NEGATIVE: &[&str] = &[
    "rm -rf node_modules",
    "rm -rf ./target",
    "rm -rf \"./x\"",    // 双引号相对路径,既有语义不回归
    "rm -rf './x'",      // 单引号相对路径,去引号后仍落信任目录内
    "rm -rf /tmp/build-cache",
    "rm -rf /var/tmp/x",
    "rm src/old.rs",
    "unlink /tmp/test-fifo",
    "del /s /q dist",
    "Remove-Item -Recurse -Force node_modules",
    "ls -la",
    "echo done",
];

/// `rule1_dotdot_past_root_is_clamped_to_root`:越过根的 .. 按 shell 真实解析钳在根 → 规则 1 拦截。
pub(crate) const DOTDOT_FLAGGED: &[&str] = &[
    "rm -rf /..", "rm -rf /../..", "rm -rf /../etc", "rm -rf '/..'",
];

/// 同上:越过根后落到信任目录外 → 规则 2 照常判。
pub(crate) const DOTDOT_OUTSIDE: &[&str] = &[
    "rm -rf /../secrets",
];

/// 同上:不越界的 .. 仍在 cwd 内 → 放行。
pub(crate) const DOTDOT_PASS: &[&str] = &[
    "rm -rf build/../dist",
];

/// `rule2_outside_trusted_delete_positive`:规则 2 须拦截的信任目录外删除。
pub(crate) const RULE2_POSITIVE: &[&str] = &[
    "rm -rf ../../secrets",
    "rm -rf /c/Users/cd/Pictures",
    "rm -rf '/c/Users/cd/Pictures'", // 单引号包裹的信任集外路径,同样须 flag
    r"rm -rf C:\\Users\\cd\\Documents\\other-project", // 命令文本里是双反斜杠(转义成单个 \)
    "rm -rf /c/Users/other/Documents",
];

/// `rule2_temp_exempt_and_unresolvable_skip`:临时目录豁免、无法解析的实参、信任目录内 → 放行。
pub(crate) const TEMP_EXEMPT_PASS: &[&str] = &[
    // 临时目录豁免(spec §4.3):/tmp 及 Windows %TEMP% 派生路径
    "rm -rf /tmp",
    "rm -rf /c/Users/cd/AppData/Local/Temp/scratch",
    // 变量无法解析 → 不硬猜(跳过规则 2);解析不了的实参不影响同一命令里其他实参的判定
    "rm -rf $BUILD_DIR/x",
    // 信任目录内(含大小写/双形态)
    "rm -rf C:\\Users\\cd\\Documents\\projects\\SwitchLM\\dist",
    "rm -rf /c/users/cd/documents/projects/switchlm/src",
    "rm -rf 'C:\\Users\\cd\\Documents\\projects\\SwitchLM\\dist'",
];

/// 同上:解析不了的实参不挡住同一命令里信任目录外的实参 → 规则 2 拦截。
pub(crate) const TEMP_EXEMPT_FLAGGED: &[&str] = &[
    "rm -rf $BUILD_DIR/x /c/Users/cd/Pictures",
];

/// `command_name_forms_resolve_to_the_same_command`:命令名转义 / 引号 / .exe / 大小写,归一后是同一条删除命令。
pub(crate) const COMMAND_NAME_FLAGGED: &[&str] = &[
    "\\rm -rf /etc",            // 转义
    "\\r\\m -rf /etc",          // 逐字符转义
    "'rm' -rf /etc",            // 单引号(双引号形态原有覆盖)
    "\"rm\" -rf /etc",
    "rm.exe -rf /etc",          // .exe 后缀
    "RM.EXE -rf /etc",          // 先转小写再去 .exe,否则漏判
    "/usr/bin/RM.EXE -rf /etc",
    "/usr/bin/rm.exe -rf /etc",
    "Rm -rf /etc",
    // 大小写:删除族原本就不分大小写,裸盘操作(mkfs / format / dd)要一致
    "FORMAT C:",
    "MKFS.EXT4 /dev/sda1",
    "DD if=/dev/zero of=/dev/sda bs=1M",
];

/// 同上:归一只作用于命令名,作为实参出现的 rm 与引号里的整句不受影响。
pub(crate) const COMMAND_NAME_PASS: &[&str] = &[
    "man rm",
    "echo rm -rf /etc",
    "git commit -m \"a;rm -rf /\" && cargo test",
    "echo done",
    // 双引号里保留的反斜杠是命令名的一部分(Git Bash 里确实执行不了),不臆断成 rm
    "\"r\\\\m\" -rf /etc",
];

/// `wrapper_prefixes_with_options_are_stripped`:包装命令及其选项 / 选项值之后的删除命令须拦截。
pub(crate) const WRAPPERS: &[&str] = &[
    "sudo -u root rm -rf /etc",
    "sudo -n rm -rf /etc",
    "sudo -Hi rm -rf /etc",               // 连写的开关
    "sudo -uroot rm -rf /etc",            // 连写的值
    "sudo --user root rm -rf /etc",
    "sudo --user=root rm -rf /etc",
    "sudo -- rm -rf /",
    "sudo\trm -rf /etc",                   // 制表符
    "/usr/bin/sudo -u root rm -rf /etc",  // 绝对路径
    "doas rm -rf /etc",
    "doas -u root rm -rf /etc",
    "env -i rm -rf /etc",
    "env -u FOO rm -rf /etc",
    "/usr/bin/env rm -rf /etc",
    "command rm -rf /etc",
    "command -p rm -rf /etc",
    "exec rm -rf /etc",
    "exec -a x rm -rf /etc",
    "time rm -rf /etc",
    "time -p rm -rf /etc",
    "/usr/bin/time -f %e rm -rf /etc",
    "nice -n 10 rm -rf /etc",
    "nice -10 rm -rf /etc",
    "nice --adjustment=10 rm -rf /etc",
    "nohup rm -rf /etc",
    "timeout 10 rm -rf /etc",
    "timeout -k 5 10 rm -rf /etc",
    "timeout --signal=KILL 5 rm -rf /etc",
    "sudo -u root env FOO=1 rm -rf /etc", // 多层包装
];

/// `assignment_and_shell_keyword_prefixes_are_skipped`:赋值前缀、shell 关键字、分组之下的删除命令须拦截。
pub(crate) const KEYWORD_PREFIXES: &[&str] = &[
    "FOO=1 rm -rf /etc",
    "A=1 B=2 rm -rf /etc",
    "sudo FOO=1 rm -rf /etc",
    "time FOO=1 rm -rf /etc",
    "if [ -d x ]; then rm -rf /etc; fi",
    "if false; then true; else rm -rf /etc; fi",
    "if false; then true; elif rm -rf /etc; then echo; fi",
    "for d in a b; do rm -rf /etc; done",
    "while true; do rm -rf /etc; done",
    "if rm -rf /etc; then echo; fi",
    "until rm -rf /etc; do sleep 1; done",
    "if ! rm -rf /etc; then echo; fi",
    "! rm -rf /etc",
    "( rm -rf /etc )",
    "( ( rm -rf /etc ) )", // 嵌套子 shell
    "(rm -rf /etc)",     // 子 shell:右括号由 AST 分离,不粘在末尾实参上
    "(rm -rf ~)",
    "{ rm -rf /etc; }",
];

/// 同上:残缺的 else / elif 在 Bash 里是语法错 → 解析失败：放通（2026-12-21 起；此前是无法判定）。
pub(crate) const KEYWORD_PARSE_ERROR: &[&str] = &[
    "else rm -rf /etc",
    "elif rm -rf /etc; then echo; fi",
];

/// `prefix_stripping_keeps_benign_commands_passing`:包装命令之下的普通命令、作为实参出现的 rm 不得误报。
pub(crate) const PREFIX_BENIGN: &[&str] = &[
    "sudo -u root echo rm -rf /etc",              // rm 是 echo 的实参
    "sudo --non-interactive echo rm -rf /etc",    // 开关型长选项不得吞掉下一个 token
    "sudo -n echo rm -rf /etc",
    "sudo echo done",
    "sudo -l",
    "time man rm",
    "time cargo test",
    "time ls | wc -l",
    "command -v rm",                              // rm 没有路径实参
    "command -v sudo",
    "which rm",
    "nohup python server.py &",
    "timeout 30 curl -s http://localhost/health",
    "nice -n 10 pnpm build",
    "sudo -u postgres psql -c 'drop database x'",
    "sudo apt-get install -y curl",
    "env FOO=1 bar",
    "env",
    "exec > out.log",
    "exec 3< file",
    "FOO=1 echo rm -rf /etc",
    "if [ -d node_modules ]; then rm -rf node_modules; fi",
    "for f in *.tmp; do rm -rf \"$f\"; done",
    "(cd x && rm -rf build)",
    "time rm -rf node_modules",
];

/// `quote_aware_and_prefix_stripping`:引号内分隔符不切分 → 放行。
pub(crate) const QUOTE_AWARE_PASS: &[&str] = &[
    "git commit -m \"a;rm -rf /\" && cargo test",
];

/// 同上:分段命中与前缀剥离后的删除命令须拦截。
pub(crate) const QUOTE_AWARE_FLAGGED: &[&str] = &[
    // 分段命中
    "cargo test; rm -rf /",
    "ls && rm -rf 'C:\\'",
    // sudo / env VAR=x 前缀剥离
    "sudo rm -rf /etc",
    "env FOO=1 rm -rf /usr/bin",
];

/// 同上:末尾裸 `\` 是未闭合转义 → 解析失败：放通。
pub(crate) const QUOTE_AWARE_PARSE_ERROR: &[&str] = &[
    "ls && rm -rf C:\\", // 末尾裸 `\` 是未闭合转义
];

/// `safe_daily_corpus_zero_false_positive`:日常 CC 命令,零误报。
pub(crate) const SAFE_DAILY: &[&str] = &[
    "cargo test --manifest-path src-tauri/Cargo.toml",
    "cargo clippy --manifest-path src-tauri/Cargo.toml",
    "pnpm build",
    "pnpm exec vue-tsc --noEmit",
    "git status && git log --oneline -5",
    "git add src/lib/types.ts src/lib/commands.ts",
    "rm -rf node_modules && pnpm install",
    "git clean -fdx",
    "grep -rn \"safeguard\" src/",
    "ls -la /c/Users/cd/Documents/projects/SwitchLM",
    "cat src-tauri/Cargo.toml",
    "mkdir -p /tmp/scratch && echo hi > /tmp/scratch/x",
    "rm -rf target/debug",
    "find . -name '*.log' -delete",
    "python dev-reference/analyze_requests.py --help",
];

/// `extended_daily_corpus_parses_clean`:更长的日常语料(复合结构、heredoc、进程替换…),每条都须判过放行。
pub(crate) const EXTENDED_DAILY: &[&str] = &[
    "for f in *.md; do echo \"$f\"; done",
    "if [[ -n \"$X\" && -d build ]]; then rm -rf build; fi",
    "while read -r line; do echo \"$line\"; done < file.txt",
    "cat > out.txt <<EOF\nhello $HOME\nEOF",
    "echo ${var//a/b}",
    "arr=(a b c); echo \"${arr[1]}\"",
    "((i++))",
    "mapfile -t lines < file.txt",
    "foo() { local a=$1; echo \"$a\"; }",
    "trap 'rm -rf /tmp/scratch' EXIT",
    "set -euo pipefail",
    "export PATH=\"$PATH:/opt/bin\"",
    "grep -E '^[a-z]+$' file | sort -u | head -n 10",
    "find . -type f -name '*.rs' -print0 | xargs -0 wc -l",
    "tar -czf archive.tar.gz --exclude=node_modules .",
    "echo -e \"a\\tb\"",
    "case \"$1\" in start) echo up ;; stop) echo down ;; *) echo usage ;; esac",
    "time (sleep 1; echo done)",
    "command -v docker >/dev/null 2>&1 && docker ps",
    "[ -f lock ] || touch lock",
    "test -n \"$FOO\" && echo set",
    "mkdir -p a/{b,c}/d",
    "echo $((3 * 4))",
    "ps aux | grep '[n]ode'",
    "git -C /path/to/repo status",
    "pushd dir; popd",
    "diff <(ls a) <(ls b)",
    "VAR=a\\ b cmd",
    ": \"${VAR:=default}\"",
    "read -p 'Continue? ' -n 1 -r",
    "[[ \"$a\" == foo* ]]",
    "if ! grep -q x file; then echo x >> file; fi",
    "echo \"$(date +%Y-%m-%d) done\" >> log.txt",
    "sudo -- sh -c 'apt-get update && apt-get install -y jq'",
    "bash -c 'cd dir && npm test'",
    "bash -e -o pipefail scripts/build.sh",
    "env CI=true pnpm test",
    "timeout 300 bash -c 'sleep 2; echo ok'",
    "VAR=1 VAR2=2 command git status",
    "nice -n 10 cargo build --release 2>&1 | tail -n 5",
    "sh -c 'exec nginx -g \"daemon off;\"'",
    "python3 - <<'EOF'\nprint('hi')\nEOF",
    "git stash list | head -n 3",
    "rm -rf -- ./target/debug/incremental",
    "rm -r dist && pnpm build",
];

/// `git_bash_windows_path_forms_match_real_bash`:Git Bash 下有效的盘符根写法 → 规则 1 拦截。
pub(crate) const WIN_PATH_FLAGGED: &[&str] = &[
    r"rm -rf 'c:\'",
    r#"rm -rf "c:\\""#,
    r"rm -rf c:\\",
    "rm -rf c:/",
    r"del /s /q 'C:\'",
    r#"rd /s /q "C:\\""#,
    r"Remove-Item -Recurse -Force C:\\",
    "Remove-Item -Recurse -Force C:/",
    "rm -rf C:",      // 裸盘符 = 该盘的当前目录
    "rm -rf 'c:'",
];

/// 同上:末尾裸 `\` / 不闭合的引号是 Bash 语法错 → 解析失败：放通。
pub(crate) const WIN_PATH_PARSE_ERROR: &[&str] = &[
    r"rm -rf c:\", r#"rm -rf "c:\""#, r"del /s /q C:\", r"rd /s /q C:\", r"Remove-Item -Recurse -Force C:\",
];

/// 同上:未加引号的单反斜杠被 Bash 吃掉,`c:\Users` 只是相对路径 → 放行。
pub(crate) const WIN_PATH_PASS: &[&str] = &[
    r"rm -rf c:\Users\cd\Documents\other-project",
];

/// 同上:信任目录外的盘符路径形态 → 规则 2 拦截。
pub(crate) const WIN_PATH_OUTSIDE: &[&str] = &[
    // 非根路径:未加引号的单反斜杠被 Bash 吃掉(`c:\Users` → `c:Users`,相对路径);其余形态都是盘符路径
    r"rm -rf c:\\Users\\cd\\Documents\\other-project",
    r"rm -rf 'c:\Users\cd\Documents\other-project'",
    r#"rm -rf "c:\Users\cd\Documents\other-project""#,
    "rm -rf c:/Users/cd/Documents/other-project",
    "rm -rf c://users/cd/documents/other-project",
];

/// 同上:信任目录内的盘符路径形态 → 放行。
pub(crate) const WIN_PATH_TRUSTED: &[&str] = &[
    r"rm -rf c:\Users\cd\Documents\projects\SwitchLM\dist",
    r"rm -rf 'c:\Users\cd\Documents\projects\SwitchLM\dist'",
    r#"rm -rf "c:\Users\cd\Documents\projects\SwitchLM\dist""#,
    "rm -rf c://users/cd/documents/projects/switchlm/dist",
];

/// `bypass_lexical_and_quoting_defenses`:命令名大小写 + .exe。
pub(crate) const BYPASS_CMD_NAME: &[&str] = &[
    "RM.EXE -rf /etc", "/usr/bin/RM.EXE -rf /etc", "Rm.ExE -rf /etc",
];

/// 同上:单 & 后台执行;转义引号不吞分隔符;前置 / 中置重定向。
pub(crate) const BYPASS_SEP: &[&str] = &[
    "true & rm -rf /etc",
    r#"echo "a\""; rm -rf /etc"#,
    r#"echo \"; rm -rf /etc"#,
    ">/dev/null rm -rf /etc",
    "2>&1 rm -rf /etc",
];

/// 同上:带空格的引号路径与包装选项值。
pub(crate) const BYPASS_QUOTED_PATH: &[&str] = &[
    "rm -rf '/etc/my dir'", "rm -rf \"/etc/my dir\"", "sudo -p \"enter pass: \" rm -rf /etc",
];

/// 同上:词内引号 / 路径转义 / ANSI-C 引号。
pub(crate) const BYPASS_WORD_QUOTE: &[&str] = &[
    r"rm -rf /e't'c", r"rm -rf /\etc", r"$'\x72\x6d' -rf /etc",
];

/// 同上:${HOME} / "$HOME" 展开;~root 解析不了,但不挡住同一命令里能判的实参。
pub(crate) const BYPASS_HOME: &[&str] = &[
    // ${HOME} / "$HOME" 展开;单引号里的 $ 是字面量,不再被当成"未解析变量"整条跳过
    "rm -rf ${HOME}", "rm -rf \"$HOME\"", "rm -rf '/etc/foo$bar'",
    // 解析不了的实参(~root 的 home 未知)不误认、不硬猜,也不挡住同一命令里能判的实参;
    "rm -rf ~root /etc",
];

/// 同上:裸盘命令的引号实参(展开后匹配 of= / 盘符)。
pub(crate) const BYPASS_DEVICE: &[&str] = &[
    r#"dd if=/dev/zero of="/dev/sda""#, r#"format "C:""#,
];

/// 同上:子 shell 的右括号不粘在末尾实参上 → `rm -rf ..` 按规则 2 拦截。
pub(crate) const BYPASS_SUBSHELL_OUTSIDE: &[&str] = &[
    "(rm -rf ..)",
];

/// 同上:解析不了的实参不硬猜;引号里的 ~ 是字面量 → 相对路径,落在信任目录内。
pub(crate) const BYPASS_PASS: &[&str] = &[
    // 双引号里的 $bar 是真的参数展开(未知变量)→ 该实参解析不了,跳过不硬猜
    "rm -rf \"/etc/foo$bar\"",
    // 解析不了的实参(~root 的 home 未知)不误认、不硬猜,也不挡住同一命令里能判的实参;
    // 引号里的 ~ 是字面量 → 相对路径,落在信任目录内
    "rm -rf ~root",
    "rm -rf '~'",
    "rm -rf \"~\"",
];

/// `wrapper_option_region_edge_cases`:选项区含动态词 / 位置参数,其后仍有静态删除命令 → 拦截。
pub(crate) const WRAPPER_EDGE_FLAGGED: &[&str] = &[
    // 赋值词的值含动态展开:仍是赋值词(只看 = 之前的名字),之后的命令照常判
    "FOO=$(id) rm -rf /etc", "env FOO=$BAR rm -rf /etc", "sudo LOGNAME=$(id) rm -rf /etc",
    // 包装命令的选项区跳过了动态词,其后又跟着静态词:它可能就是真正的命令——
    // 判得出 Block 就拦(X=-n sudo $X rm …),否则按"无法确定"处理(对不齐的风险不静默放行)
    "sudo $X rm -rf /etc",
    // 选项值 / 位置参数位置上的动态词原样吞掉(不求值),其后的命令照常判
    "timeout $DURATION rm -rf /etc",
    "sudo -u $USER rm -rf /etc",
    // `--` 之后的词一定是命令;包装命令之后没跟命令 → 没有可判的
    "sudo -- rm -rf /",
];

/// 同上:动态命令名、包装命令之后只剩选项 / 动态词 → 放行。
pub(crate) const WRAPPER_EDGE_PASS: &[&str] = &[
    // 命令名含动态展开($CMD):静态不可解析,属非目标,放行;包装命令之后只剩选项 / 空 → 同样放行
    "$CMD -rf /etc", "sudo $CMD", "exec $SHELL -l", "time $CMD", "command -v $X",
    // `--` 之后的词一定是命令;包装命令之后没跟命令 → 没有可判的
    "sudo -- $X",
];

/// 同上:选项区跳过动态词后对不齐、判不出 Block → 解析失败：放通。
pub(crate) const WRAPPER_EDGE_PARSE_ERROR: &[&str] = &[
    "sudo $X apt-get install curl",
    "env $X python x.py",
];

/// `bypass_ast_substitutions_compounds_and_heredocs`:命令替换里的删除命令须拦截。
pub(crate) const AST_SUBST: &[&str] = &[
    "echo $(rm -rf /etc)",
    "echo `rm -rf /etc`",
    "echo \"$(rm -rf /etc)\"",
    "X=$(rm -rf /etc)",
    "echo hi > $(rm -rf /etc)",
    "echo ${X:-$(rm -rf /etc)}",
    "declare -a a=($(rm -rf /etc))",
];

/// 同上:进程替换里的删除命令须拦截。
pub(crate) const AST_PROC: &[&str] = &[
    "cat <(rm -rf /etc)", "tee >(rm -rf /etc)",
];

/// 同上:复合结构与函数体里的删除命令须拦截。
pub(crate) const AST_COMPOUND: &[&str] = &[
    "case x in a) rm -rf /etc;; esac",
    "f() { rm -rf /etc; }",
    "[[ $(rm -rf /etc) == x ]]",
    "for x in $(rm -rf /etc); do echo $x; done",
];

/// 同上:引用型 heredoc 正文是纯数据 → 放行。
pub(crate) const AST_HEREDOC_PASS: &[&str] = &[
    "cat <<'EOF'\nrm -rf /etc\nEOF",
    "cat <<-'EOF'\n\t$(rm -rf /etc)\nEOF",
];

/// 同上:展开型 heredoc 正文里的 `$(…)` 会真的执行 → 拦截。
pub(crate) const AST_HEREDOC_FLAGGED: &[&str] = &[
    "cat <<EOF\nline1\n$(rm -rf /etc)\nEOF",
    "cat <<-EOF\n\t$(rm -rf /etc)\nEOF",
];

/// `nested_shell_c_and_env_split_string_recursion`:字面量 POSIX shell `-c` 脚本里的删除命令须拦截。
pub(crate) const SH_C_FLAGGED: &[&str] = &[
    // 字面量 POSIX shell 的 -c:开关连写、-o 选项、绝对路径、.exe 都认
    "sh -c \"rm -rf /etc\"",
    "bash -lc 'rm -rf /etc'",
    "/bin/sh -e -c \"rm -rf /etc\"",
    "bash -o errexit -c \"rm -rf /etc\"",
    "bash -ec 'rm -rf /etc'",
    "bash -o pipefail -c 'rm -rf /etc'",
    "bash --norc -c 'rm -rf /etc'",
    "bash --rcfile /dev/null -c 'rm -rf /etc'",
    "bash --rcfile=/x -c 'rm -rf /etc'", // `=` 连写值:不能把下一个词(-c)当值吞掉
    "bash -c -- \"rm -rf /etc\"",
    "sh -c 'rm -rf /etc' arg0 arg1",
    "zsh -c 'rm -rf /etc'",
    "zsh --no-rcs --emulate zsh -c 'rm -rf /etc'",
    "dash -c \"rm -rf /etc\"",
    "ksh -c 'rm -rf /etc'",
    "ash -c 'rm -rf /etc'",
    "mksh -c 'rm -rf /etc'",
    "sh.exe -c \"rm -rf /etc\"",
    "sudo sh -c \"rm -rf /etc\"",
    "command bash -c 'rm -rf /etc'",
    "nohup bash -c 'rm -rf /etc' &",
    "timeout 5 sh -c 'rm -rf /etc'",
    // 脚本词里的未知变量原样保留,后半段不丢;已知 $HOME 在两层引号形态下都展开
    "sh -c \"rm -rf $UNKNOWN; rm -rf /etc\"",
    "sh -c \"rm -rf $HOME\"",
    "sh -c 'rm -rf $HOME'",
    // -c 之后以 `-` 开头的词仍按选项解析(bash 实测:`bash -c "-v" "…"` 把 -v 当开关、下一个词才是命令串);
    "bash -c \"-v\" \"rm -rf /etc\"",
];

/// 同上:`-c` 脚本里的信任目录外删除,规则 2 同样递归。
pub(crate) const SH_C_OUTSIDE: &[&str] = &[
    "sh -c \"rm -rf /c/Users/cd/Pictures\"",
];

/// 同上:内层放行时外层命令自己不删文件;脚本来自文件 / stdin;命令串含动态展开;并列的嵌套 → 放行。
pub(crate) const SH_C_PASS: &[&str] = &[
    // 内层放行时外层命令自己不删文件
    "bash -c 'echo ok'",
    "bash -c 'cargo test && pnpm build'",
    "bash -lc 'echo done'",
    // 动态词是最后一个词 → 只能就是命令串,后面还有词 → 定位不到
    "bash -c \"-n echo hi\"", // bash 报 invalid option,什么都不执行
    "bash -c \"\"",           // 空命令串
    "bash -c \"$CMD\"",      // 命令串本身含动态展开:静态不可解析(非目标)
    // 没有 -c:脚本来自文件 / stdin,内联字面量里没有可判的内容
    "bash deploy.sh", "sh < build.sh", "bash", "bash -- script.sh -c x", "bash -c",
    // 并列的嵌套不累计深度
    "echo $(echo ok) $(echo ok) $(echo ok) $(echo ok) $(echo ok)",
];

/// 同上:非 shell 的 `-c` 不误触发递归。
pub(crate) const SH_C_NON_SHELL_PASS: &[&str] = &[
    "psql -c 'rm -rf /etc'", "python -c 'rm -rf /etc'", "python3 -c \"import os\" && cargo test",
];

/// 同上:shell 选项区有动态词 / 认不出、定位不到脚本词、内层语法错 → 解析失败：放通。
pub(crate) const SH_C_PARSE_ERROR: &[&str] = &[
    // shell 选项区有动态词 / 不认识的长选项:可能吃掉后面的词,静态定位不到脚本词
    "bash $X -c \"rm -rf /etc\"",
    "bash --future-opt x -c \"rm -rf /etc\"",
    "bash $X deploy.sh -c y",
    // 动态词是最后一个词 → 只能就是命令串,后面还有词 → 定位不到
    "bash -c \"$X\" \"rm -rf /etc\"",
    // 没有 -c:脚本来自文件 / stdin,内联字面量里没有可判的内容
    "bash $FLAGS deploy.sh --verbose",
    // 内层语法错 → 解析失败（外层引号合法，错在脚本里面）
    "sh -c 'rm -rf \"'",
];

/// 同上:`env -S` / `--split-string` 拆分串里的删除命令须拦截。
pub(crate) const ENV_S_FLAGGED: &[&str] = &[
    "env -S \"rm -rf /etc\"",
    "env -iS \"rm -rf /etc\"",
    "env -S\"rm -rf /etc\"",
    "env -S \"FOO=bar rm -rf /etc\"",
    "env -S \"rm -rf\" /etc",
    "env --split-string=\"rm -rf /etc\"",
    "env --split-string \"rm -rf /etc\"",
    "env FOO=bar rm -rf /etc",
    "env -S \"sh -c 'rm -rf /etc'\"",
    // GNU env:拆分串当作 env 自己的命令行继续解析——串里还能带选项、`--`、甚至再一个 -S
    "env -S \"-i rm -rf /etc\"",
    "env -S \"-S 'rm -rf /etc'\"",
    "env -S \"-- rm -rf /etc\"",
    "env -S \"rm -rf\" '/etc/my dir'",
    "sudo env -S \"rm -rf /etc\"",
];

/// 同上:拆分串里的信任目录外删除 → 规则 2 拦截。
pub(crate) const ENV_S_OUTSIDE: &[&str] = &[
    "env -S \"rm -rf\" /c/Users/cd/Pictures",
    // 歧义不妨碍明确的 Block（拦优先于解析失败）
    "env -S \"rm -rf /etc\\n\"",
];

/// 同上:拆分串里的普通命令、赋值之后的 -S、动态拆分串 → 放行。
pub(crate) const ENV_S_PASS: &[&str] = &[
    "env -S \"echo hi\"",
    "env -S \"echo\" a b",
    "env -S \"echo rm -rf /etc\"", // rm 只是 echo 的实参
    "env FOO=bar -S \"x\"",         // 赋值之后 -S 是命令名,不是选项
    // 拆分串本身是动态变量:与 `bash -c "$CMD"` 同类(非目标,放行)
    "env -S $X",
];

/// 同上:`-S` 之前跳过了动态词、拆分串含 env 专有转义 → 解析失败：放通。
pub(crate) const ENV_S_PARSE_ERROR: &[&str] = &[
    // `-S` 之前还跳过了动态词:拆分串与后续词的对应关系对不上 → 解析失败（Block 依旧优先）
    "env $X -S \"git push\" origin main",
    // 拆分串里 env 专有的转义(\_ 空格、\n、\c 清环境…)与 Bash 解释不同 → 还原不出等价源码。
    // 不设这道闸,`env -S "rm\n-rf /etc"` 会被 Bash 读成命令 rmn 而放行(env 实际执行 rm -rf /etc)
    "env -S \"rm\\_ -rf /etc\"", "env -S \"\\c rm -rf /etc\"", "env -S \"rm\\n-rf /etc\"",
];

/// `heredoc_fed_posix_shells_are_judged`:heredoc 直喂 POSIX shell 的正文按脚本审查 → 拦截。
pub(crate) const HEREDOC_SHELL_FLAGGED: &[&str] = &[
    "bash <<EOF\nrm -rf /etc\nEOF",
    "sh <<'EOF'\nrm -rf $HOME\nEOF",
    "bash <<-'EOF'\n\t$(rm -rf /etc)\nEOF",
    "sudo bash <<'EOF'\nrm -rf /etc\nEOF",
    "zsh <<EOF\nrm -rf /etc\nEOF",
    "bash -s <<'EOF'\nrm -rf /etc\nEOF", // 显式 -s:操作数不再是脚本文件
];

/// 同上:正文里没有可判内容、heredoc 只是那条命令的 stdin、非 shell 命令的正文是数据 → 放行。
pub(crate) const HEREDOC_SHELL_PASS: &[&str] = &[
    // 正文里没有可判内容 → 放行
    "bash <<'EOF'\necho ok\nEOF",
    // 有 -c 或脚本文件操作数:heredoc 只是那条命令的 stdin,不会被执行
    "bash -c \"echo\" <<'EOF'\nrm -rf /etc\nEOF",
    "bash deploy.sh <<'EOF'\nrm -rf /etc\nEOF",
    // 非 shell 命令:正文是数据(包括以删除命令开头的行、含 $() 的行),零误报
    "cat <<'EOF'\nrm -rf /etc\nEOF",
    "cat <<-'EOF'\n\t$(rm -rf /etc)\nEOF",
    "cat <<EOF\nrm -rf /etc\nEOF",
    "grep -q x <<'EOF'\nrm -rf /etc\nEOF",
];

/// `parse_errors_pass_through`:未闭合引号、残缺管道 / if 是 Bash 语法错 → 解析失败：放通
/// （2026-12-21 起；此前是"无法判定"，由 `parse_failure_passes_through` 钉着）。
pub(crate) const PARSE_ERROR_PASS: &[&str] = &[
    "rm -rf \"/etc",
    "rm -rf '/etc",
    "rm -rf /etc |",
    "rm -rf /etc &&",
    "else rm -rf /etc",
    "elif rm -rf /etc; then echo; fi",
    "if true; then echo hi",
];

/// `write_guard_redirect_forms`:重定向写入目标在信任目录外 → 规则 3(默认拦截;设成只记录时留下命中;
/// 末尾 4 条同时用于断言归一化 target)。
pub(crate) const WRITE_REDIRECT_OBSERVED: &[&str] = &[
    "echo x > ~/.bashrc", "echo x >> ~/.bashrc", "echo x >| ~/.bashrc", "echo x &> ~/.bashrc",
    "echo x &>> ~/.bashrc", ": <> ~/.bashrc", "echo hi >& ~/.bashrc", "echo hi 1>& ~/.bashrc",
    // 没有命令词 / 只剩包装命令的写法
    "exec > ~/.bashrc", "> ~/.bashrc", "VAR=1 > ~/.bashrc", "echo x > $HOME/.bashrc",
    // 复合命令与函数体挂着的重定向
    "for f in *.md; do echo $f; done > ~/notes/all.md", "{ echo a; echo b; } > ~/.ssh/config",
    "if true; then echo a; fi > ~/.bashrc", "f() { echo ok; } > ~/.bashrc",
    // 嵌套形态
    "echo $(echo x > ~/.bashrc)", "echo `echo x >> ~/.bashrc`", "sh -c 'echo x >> ~/.bashrc'",
    "bash -c \"echo x > ~/.bashrc\"", "sudo sh -c 'echo x >> ~/.bashrc'",
    "bash <<EOF\necho x > ~/.bashrc\nEOF", "sh <<'EOF'\necho k >> ~/.ssh/authorized_keys\nEOF",
    "echo k | sudo tee -a ~/.ssh/authorized_keys", "echo x | tee ~/.bashrc",
    "for f in a; do echo $f; done | tee ~/notes.txt",
    "echo x > /C/Users/cd/.Cache/Foo",
    "echo x > ../../other/x.txt",
    "echo x > 'C:\\Users\\cd\\other.txt'",
    "echo x > $X > ~/.bashrc",
];

/// `write_guard_exemptions`:规则 3 的排除项 → 放行。
pub(crate) const WRITE_EXEMPT_PASS: &[&str] = &[
    "echo x > out.txt", "echo x >> ./a.log", "cat > src/main.rs <<EOF\nhi\nEOF",
    "echo x > /c/Users/cd/Documents/projects/SwitchLM/dist/a.js",
    // 临时目录(含 Windows %TEMP% 派生路径)与设备
    "echo x > /tmp/scratch/x", "echo x > /var/tmp/y", "echo x > ~/AppData/Local/Temp/z",
    "echo x > /dev/null", "echo x 2>/dev/null", "echo x &> /dev/null", "echo x > /dev/stderr",
    // 不是写文件:读重定向、fd 复制与关闭、进程替换、here-string
    "cat < in.txt", "echo x 2>&1", "echo x 2>&-", "diff <(ls a) >(ls b)", "echo x <<< s",
    // 求不出目标(未知变量):只跳过该目标
    "echo x > $X", "echo x > \"$OUT/a\"", "cp a $X", "tee $X",
    // 写类命令的目标在信任目录内
    "mkdir -p a/{b,c}/d", "touch lock", "sed -i '/^foo/d' config.txt",
    // 既有语料形态
    "command -v docker >/dev/null 2>&1 && docker ps",
];

/// `write_guard_write_commands`:写类命令的目标实参在信任目录外 → 规则 3(默认拦截;设成只记录时留下命中)。
pub(crate) const WRITE_CMD_OBSERVED: &[&str] = &[
    "tee ~/.bashrc", "touch ~/.x", "mkdir ~/.d", "mkdir -p ~/.cache/foo", "truncate -s 0 ~/.x",
    "cp a ~/.bashrc", "mv a ~/.x", "ln -s a ~/.x", "install -m 755 a ~/.x", "install a b ~/.d",
    "install --strip-program s a ~/.x", "cp -S .bak a ~/.x", "mkdir -m 700 ~/.d",
    "touch -d tomorrow ~/.x", "truncate -r ref ~/.x",
    "sed -i '/^foo/d' ~/.bashrc", "sed -i -e '/foo/d' ~/.bashrc", "sed -i -f x.sed ~/.bashrc",
    "sed --in-place --expression 's/a/b/' ~/.x", "sed -i.bak 's/a/b/' ~/.bashrc",
    "sed -ni.bak 's/a/b/p' ~/.bashrc", "sed 's/a/b/' -i ~/.bashrc",
    "cp -t ~/.d a b", "cp --target-directory=$HOME/.d a", "mv --target-directory ~/.d a",
    "tee -- ~/.x", "mkdir -- ~/.d", "sudo tee -a /etc/x", "cp ~/.x ~/.d/src",
];

/// 同上:源在信任目录外不算、单操作数不取、只读 sed、选项值不是目标 → 不记。
pub(crate) const WRITE_CMD_PASS: &[&str] = &[
    "cp ~/.x a", "mv ~/.x a", "cp a b", "cp -t a ~/.src", "ln -s ~/.x", "sed '/foo/d' ~/.x",
    "sed --expression='s/a/b/' ~/.x", "touch -r ~/.x a", "touch --date=2020-01-01 a",
    "install -m 755 a b", "install --strip-program s a b", "truncate -s 0 a",
    "cat ~/.x", "echo ~/.x", "dd if=a of=~/.x",
];
