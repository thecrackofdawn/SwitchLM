//! `powershell` / `pwsh` 命令行的脚本定位（spec 2026-12-17 §5）。bash 侧（Bash 命令里嵌的
//! powershell 调用）与 PS 侧（PS 脚本里再调 powershell）共用。
//! 两个 host 的行为不同（实测 Windows PowerShell 5.1.26100 与 pwsh 7.7.1），各查各的参数表。

use base64::prelude::*;

/// 求不出来的实参在脚本文本里的占位词（与 bash 侧 `__SWLM_DYNAMIC__` 同一个词）
pub(crate) const DYNAMIC: &str = "__SWLM_DYNAMIC__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host { WindowsPowershell, Pwsh }

/// 归一后的命令名 → host
pub(crate) fn host_of(name: &str) -> Option<Host> {
    match name {
        "powershell" => Some(Host::WindowsPowershell),
        "pwsh" | "pwsh-preview" => Some(Host::Pwsh),
        _ => None,
    }
}

/// 脚本在哪
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Where {
    /// `-Command` 之后、或 powershell.exe 裸串默认参数：从 `at` 起的全部实参空格拼接成脚本
    Script,
    /// pwsh 的 `-CommandWithArgs`：第 `at` 个实参整段是脚本
    ScriptOne,
    /// `-EncodedCommand`：第 `at` 个实参是 base64
    Encoded,
    /// 脚本来自 stdin
    Stdin,
    /// 脚本在文件里（`-File`、pwsh 的裸串默认参数集）
    File,
    /// 什么都不执行（`-Command` 后为空、`-?`）
    None,
}

/// `-WorkingDirectory` 的去向：没有 / 值在第几个实参 / 有歧义（`-w`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkDir { None, At(usize), Unknown }

/// 扫描结果：脚本（或 base64）首个实参的下标（`File` / `None` / `Stdin` 时不使用——消费方对这三类都
/// 不产出），以及 `-WorkingDirectory` 值的下标（仅 pwsh 记录）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scanned {
    pub kind: Where,
    pub at: usize,
    pub workdir: WorkDir,
}

/// host 自己的参数表：(全名, 是否带值)。`-Version` 不在表里（见 `switch_step`：只打印版本）。
/// 依据 = 两个 host 自己的帮助文本（`pwsh -h` / `powershell -?`）+ 探针（Windows PowerShell 5.1.26100、
/// pwsh 7.7.1）。版本差异：5.1 有 PSConsoleFile；7 有 Login / NoProfileLoadTime / Interactive /
/// ConfigurationFile / CustomPipeName / SettingsFile / SshServerMode，另把 `-Sta` / `-Mta` 当空操作认下
const WINPS: &[(&str, bool)] = &[
    ("PSConsoleFile", true), ("NoLogo", false), ("NoExit", false), ("Sta", false), ("Mta", false),
    ("NoProfile", false), ("NonInteractive", false), ("InputFormat", true), ("OutputFormat", true),
    ("WindowStyle", true), ("ConfigurationName", true), ("WorkingDirectory", true), ("ExecutionPolicy", true),
];
const PWSH: &[(&str, bool)] = &[
    ("Login", false), ("NoLogo", false), ("NoExit", false), ("Sta", false), ("Mta", false),
    ("NoProfile", false), ("NoProfileLoadTime", false), ("NonInteractive", false), ("Interactive", false),
    ("InputFormat", true), ("OutputFormat", true), ("WindowStyle", true), ("ConfigurationName", true),
    ("ConfigurationFile", true), ("CustomPipeName", true), ("WorkingDirectory", true),
    ("ExecutionPolicy", true), ("SettingsFile", true), ("SshServerMode", false),
];

/// 帮助文本里列出的、**不是全名前缀**的缩写：(缩写, 全名)。其余缩写就是全名的唯一前缀（实测两 host 都认
/// `-comm` / `-noprof` / `-nonint` / `-window`；`-c` / `-e` / `-f` / `-nop` / `-ex` 由前缀覆盖）。
/// 真实 host 的前缀规则比这里严（实测 pwsh 拒 `-set` / `-cw` / `-st`，两 host 拒 `-nl`）：多认的只会多审一段
/// 真实没跑的脚本（吵的方向），少认的落到定位不到（也是吵），两边都不会漏
const SHORT_WINPS: &[(&str, &str)] = &[
    ("ep", "ExecutionPolicy"), ("wd", "WorkingDirectory"), ("i", "InputFormat"), ("if", "InputFormat"),
];
const SHORT_PWSH: &[(&str, &str)] = &[
    ("ep", "ExecutionPolicy"), ("wd", "WorkingDirectory"), ("if", "InputFormat"), ("i", "Interactive"),
    ("l", "Login"), ("o", "OutputFormat"), ("of", "OutputFormat"), ("cwa", "CommandWithArgs"),
    ("config", "ConfigurationName"), ("settings", "SettingsFile"), ("sshs", "SshServerMode"),
];

/// 扫描到一个选项之后怎么走
enum Step {
    /// 找到脚本（或它的去向）的去向，`usize` 是脚本（或 base64）首个实参的下标
    Found(Where, usize),
    /// 与脚本无关的选项：跳过 n 个实参
    Skip(usize),
    /// 脚本来自 stdin
    Stdin,
}

/// 定位脚本。`Err(())` = 定位不到（选项区有动态词、不认识的选项、载荷实参求不出来）。
/// 实测要点：`-Command` 后的多个实参是"空格拼接后执行"；`-c` / `-e` 等缩写被接受；`/` 也是选项前缀；
/// 裸串默认参数只有 powershell.exe 是 `-Command`，pwsh 是 `-File`；`-Command` 后为空 → 什么都不执行；
/// `-Command -` / `-File -` / 只有选项 → 脚本来自 stdin；`-Version` / `-?` / `-h` 什么都不执行
pub(crate) fn scan(host: Host, toks: &[Option<String>]) -> Result<Scanned, ()> {
    let mut workdir = WorkDir::None;
    let mut i = 0;
    while i < toks.len() {
        let tok = toks[i].as_deref().ok_or(())?;          // 选项区的动态词：定位不到
        // `/` 也是选项前缀（实测两 host 都认 `/c`、`/nop`、`/?`）；对不上任何选项的 `/x` 是操作数
        // （Linux 上 `pwsh /home/u/x.ps1` 的默认参数就是 -File）
        let Some(flag) = tok.strip_prefix('-').or_else(|| tok.strip_prefix('/').filter(|f| !f.is_empty())) else {
            // 不以 `-` 开头的操作数：powershell.exe 的默认参数是 -Command，pwsh 是 -File
            return Ok(Scanned { kind: default_where(host), at: i, workdir });
        };
        let f = abbrev(host, &flag.to_ascii_lowercase());
        let step = if f.is_empty() {
            Step::Stdin                                     // `-`：脚本来自 stdin（先判，否则任何名都以它为前缀）
        } else {
            match switch_step(host, &f, &toks[i + 1..]) {
                Ok(step) => step,
                // 不认识的 `-x`：真实 host 报错退出、什么都不执行 → 定位不到（宁可不判）
                Err(()) if tok.starts_with('-') => return Err(()),
                // 不认识的 `/x`：操作数
                Err(()) => return Ok(Scanned { kind: default_where(host), at: i, workdir }),
            }
        };
        // pwsh 的 -WorkingDirectory 决定子进程的起始位置；分不清是不是它（`-w`）就记成未知
        if host == Host::Pwsh && "workingdirectory".starts_with(&f) {
            workdir = if f == "workingdirectory" { WorkDir::At(i + 1) } else { WorkDir::Unknown };
        }
        match step {
            Step::Skip(n) => i += n,
            Step::Stdin => break,
            Step::Found(kind, rel) => {
                let at = i + rel;
                // 载荷实参必须是静态词
                if matches!(kind, Where::ScriptOne | Where::Encoded) && !matches!(toks.get(at), Some(Some(_))) {
                    return Err(());
                }
                return Ok(Scanned { kind, at, workdir });
            }
        }
    }
    // 选项用尽（或 `-Command -` / `-File -`）：脚本来自 stdin
    Ok(Scanned { kind: Where::Stdin, at: toks.len(), workdir })
}

/// 不带选项的操作数落在哪个默认参数上：powershell.exe 是 `-Command`，pwsh 是 `-File`
fn default_where(host: Host) -> Where {
    if host == Host::WindowsPowershell { Where::Script } else { Where::File }
}

/// 一个选项 token（去掉前导 `-` / `/`、归一缩写之后）怎么走。`rest` 是它之后的实参；
/// `Step::Found` 的下标相对当前 token。`Err(())` = 不认识
fn switch_step(host: Host, f: &str, rest: &[Option<String>]) -> Result<Step, ()> {
    let has = |name: &str| name.starts_with(f);
    // 帮助（`-?` / `-h` / `-Help`）：什么都不执行
    if f == "?" || f == "h" || f == "help" { return Ok(Step::Found(Where::None, 1)); }
    if has("version") {
        // 实测 pwsh：只打印版本，后面的参数一律忽略；5.1：`-Version 3.0` 带版本号时照常往下走，
        // 不带（或不是紧跟一个版本号）才只打印版本。版本号是动态词时分不清 5.1 会不会继续执行 → 定位不到
        let valued = match (host, rest.first()) {
            (Host::WindowsPowershell, Some(Some(v))) if v.starts_with(|c: char| c.is_ascii_digit()) => true,
            (Host::WindowsPowershell, Some(None)) => return Err(()),
            _ => false,
        };
        return Ok(if valued { Step::Skip(2) } else { Step::Found(Where::None, 1) });
    }
    // `-s` / `-servermode`（编辑器协议模式）：脚本从 stdin 上的协议流里来，看不见 → 定位不到（实测
    // `-s -Command "…"` / `-s -e <b64>` 都不执行命令行上的载荷）
    if f == "s" || has("servermode") { return Err(()); }
    // `-c` / `-co` … 是 -Command 的缩写（实测）：**先判它**，再判 pwsh 独有的 -CommandWithArgs
    // （两者的区分前缀是 `commandw`；反过来判会把 `pwsh -c Remove-Item C:\x` 当成只执行第一个词）
    if has("command") {
        // `-Command -`：脚本来自 stdin；`-Command` 后为空：什么都不执行
        return Ok(match rest {
            [] => Step::Found(Where::None, 1),
            [one] if one.as_deref() == Some("-") => Step::Stdin,
            _ => Step::Found(Where::Script, 1),
        });
    }
    if host == Host::Pwsh && has("commandwithargs") { return Ok(Step::Found(Where::ScriptOne, 1)); }
    if has("encodedcommand") { return Ok(Step::Found(Where::Encoded, 1)); }
    // 脚本实参的编码，不是脚本。实测两 host 都认这个参数（帮助文本没列；值编码不对时错误会点名
    // -EncodedArguments，pwsh 同）
    if has("encodedarguments") { return Ok(Step::Skip(2)); }
    // `-File -`：脚本来自 stdin（实测两 host；pwsh 帮助原文 "If the value of File is "-", the command
    // text is read from standard input"）
    if has("file") {
        let stdin = rest.first().is_some_and(|r| r.as_deref() == Some("-"));
        return Ok(if stdin { Step::Stdin } else { Step::Found(Where::File, 0) });
    }
    match unique(host, f) {
        Some((_, true)) => Ok(Step::Skip(2)),       // 带值的选项：连值一起跳
        Some((_, false)) => Ok(Step::Skip(1)),
        None => Err(()),
    }
}

/// 选项名归一：帮助文本里的显式缩写（`SHORT_*`）→ 全名（**归一成小写**，下游 `has` / workdir 判定
/// 都按小写字面量比较），其余原样（按全名前缀匹配）。
/// `-ep` = ExecutionPolicy（两 host 都认，高频写法 `powershell -ep bypass -c …`）
fn abbrev(host: Host, f: &str) -> String {
    let short = if host == Host::WindowsPowershell { SHORT_WINPS } else { SHORT_PWSH };
    short.iter().find(|(s, _)| *s == f).map_or_else(|| f.to_string(), |(_, full)| full.to_ascii_lowercase())
}

/// 前缀缩写 → 参数。多个候选时只有"是否带值"一致才算认得（分不清是哪一个，但知道要不要跳下一个词）
fn unique(host: Host, f: &str) -> Option<(&'static str, bool)> {
    let table = if host == Host::WindowsPowershell { WINPS } else { PWSH };
    let mut hits = table.iter().filter(|(name, _)| name.get(..f.len()).is_some_and(|h| h.eq_ignore_ascii_case(f)));
    let first = *hits.next()?;
    match hits.next() {
        None => Some(first),
        Some(second) if second.1 == first.1 => Some(("", first.1)),
        Some(_) => None,
    }
}

/// `-EncodedCommand` 的载荷：base64 → UTF-16LE（可带 BOM，空白被忽略）。
/// 实测 UTF-8 字节、非 base64、奇数长度的载荷都不执行任何东西
pub(crate) fn decode_encoded(b64: &str) -> Option<String> {
    let compact: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = BASE64_STANDARD.decode(compact.as_bytes()).ok()?;
    if bytes.len() % 2 != 0 { return None; }
    let units: Vec<u16> = bytes.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
    let s = String::from_utf16(&units).ok()?;
    Some(s.strip_prefix('\u{feff}').unwrap_or(&s).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(a: &[&str]) -> Vec<Option<String>> { a.iter().map(|s| Some(s.to_string())).collect() }
    fn ok(host: Host, toks: &[Option<String>]) -> Scanned { scan(host, toks).expect("定位得到") }

    #[test]
    fn scan_windows_powershell() {
        use Host::WindowsPowershell as H;
        use WorkDir::None as No;
        let s = |toks: &[Option<String>]| ok(H, toks);
        assert_eq!(s(&t(&["-Command", "Remove-Item C:\\x"])), Scanned { kind: Where::Script, at: 1, workdir: No });
        assert_eq!(s(&t(&["-NoProfile", "-Command", "Remove-Item", "C:\\x"])), Scanned { kind: Where::Script, at: 2, workdir: No },
            "-Command 之后的实参全部拼接成脚本");
        assert_eq!(s(&t(&["-c", "Get-Date"])), Scanned { kind: Where::Script, at: 1, workdir: No }, "-c 是 -Command 的缩写");
        assert_eq!(s(&t(&["Remove-Item C:\\x"])), Scanned { kind: Where::Script, at: 0, workdir: No }, "裸串的默认参数是 -Command");
        assert_eq!(s(&t(&["-EncodedCommand", "ZQBj"])), Scanned { kind: Where::Encoded, at: 1, workdir: No });
        assert_eq!(s(&t(&["-e", "ZQBj"])).kind, Where::Encoded);
        assert_eq!(s(&t(&["-enc", "ZQBj"])).kind, Where::Encoded);
        assert_eq!(s(&t(&["-File", "x.ps1"])).kind, Where::File);
        assert_eq!(s(&t(&["-f", "x.ps1"])).kind, Where::File);
        assert_eq!(s(&t(&["-ExecutionPolicy", "Bypass", "-ep", "Bypass", "-Command", "x"])).at, 5, "带值的选项连值一起跳");
        assert_eq!(s(&t(&["-WindowStyle", "Hidden", "-Command", "x"])).at, 3);
        assert_eq!(s(&t(&["-Command", "-"])).kind, Where::Stdin, "-Command -：脚本来自 stdin");
        assert_eq!(s(&t(&["-NoProfile", "-"])).kind, Where::Stdin);
        assert_eq!(s(&t(&["-NoProfile", "-NonInteractive"])).kind, Where::Stdin, "只有选项：脚本来自 stdin");
        assert_eq!(s(&t(&["-Command"])).kind, Where::None, "-Command 后为空：什么都不执行");
        // 实测（修复环 R3 的探针）：只打印版本 / 帮助的写法什么都不执行
        assert_eq!(s(&t(&["-v"])).kind, Where::None);
        assert_eq!(s(&t(&["-Version"])).kind, Where::None);
        assert_eq!(s(&t(&["-v", "-Command", "x"])).kind, Where::None, "后面的参数不执行");
        assert_eq!(s(&t(&["-version", "3.0", "-Command", "x"])).at, 3, "5.1：紧跟版本号时照常往下走");
        // 版本号是动态词：分不清 5.1 会不会带版本号继续执行（审查 C-1）→ 定位不到
        assert_eq!(scan(H, &[Some("-Version".into()), None, Some("-Command".into()), Some("x".into())]), Err(()));
        assert_eq!(s(&t(&["-h"])).kind, Where::None);
        assert_eq!(s(&t(&["-?"])).kind, Where::None);
        // `/` 也是选项前缀（cmd.exe 里的写法，实测两 host 都认）
        assert_eq!(s(&t(&["/c", "Get-Date"])).kind, Where::Script);
        assert_eq!(s(&t(&["/nop", "/c", "Get-Date"])).at, 2);
        // `-File -`：脚本来自 stdin（实测两 host）
        assert_eq!(s(&t(&["-File", "-"])).kind, Where::Stdin);
        assert_eq!(s(&t(&["-f", "-"])).kind, Where::Stdin);
        // `-s` / `-servermode`（编辑器协议模式）：脚本从 stdin 上的协议流里来 → 定位不到
        assert_eq!(scan(H, &t(&["-s", "-Command", "x"])), Err(()));
        assert_eq!(scan(H, &t(&["-servermode", "-Command", "x"])), Err(()));
        assert_eq!(s(&t(&["-st", "-Command", "x"])).kind, Where::Script, "-st 是 -Sta 的前缀（实测）");
        // 定位不到：选项区的动态词、不认识的选项、5.1 没有的参数
        assert_eq!(scan(H, &[None, Some("-Command".into()), Some("x".into())]), Err(()));
        assert_eq!(scan(H, &t(&["--future-opt", "-Command", "x"])), Err(()));
        assert_eq!(scan(H, &t(&["-CommandWithArgs", "x"])), Err(()));
        // 脚本区的动态词不拦：调用方把它换成占位词
        assert_eq!(s(&[Some("-Command".into()), None]), Scanned { kind: Where::Script, at: 1, workdir: No });
    }

    #[test]
    fn scan_pwsh() {
        use Host::Pwsh as H;
        let s = |toks: &[Option<String>]| ok(H, toks);
        assert_eq!(s(&t(&["Remove-Item C:\\x"])).kind, Where::File, "pwsh 的默认参数集是 -File");
        assert_eq!(s(&t(&["-Command", "Remove-Item C:\\x"])), Scanned { kind: Where::Script, at: 1, workdir: WorkDir::None });
        assert_eq!(s(&t(&["-CommandWithArgs", "Remove-Item C:\\x"])), Scanned { kind: Where::ScriptOne, at: 1, workdir: WorkDir::None });
        // `-c` 是 -Command 的缩写（实测）：后面的实参全部拼接，不是 CommandWithArgs 的"只取第一个词"
        assert_eq!(s(&t(&["-c", "Remove-Item", "C:\\x"])), Scanned { kind: Where::Script, at: 1, workdir: WorkDir::None });
        assert_eq!(s(&t(&["-cwa", "Write-Output ok"])).kind, Where::ScriptOne, "-cwa 是 -CommandWithArgs 的显式缩写");
        assert_eq!(s(&t(&["-wd", "C:\\Windows", "-Command", "x"])).workdir, WorkDir::At(1), "-wd 是 -WorkingDirectory 的显式缩写");
        // `-v` 只打印版本：后面的参数一律忽略（实测），什么都不执行
        assert_eq!(s(&t(&["-v"])).kind, Where::None);
        assert_eq!(s(&t(&["-Version", "7", "-Command", "x"])).kind, Where::None);
        // pwsh 的 -Version 后面一律忽略：动态版本号也一样，什么都不执行（对照 5.1 的 Err）
        assert_eq!(s(&[Some("-Version".into()), None, Some("-Command".into()), Some("x".into())]).kind, Where::None);
        assert_eq!(s(&t(&["-WorkingDirectory", "C:\\Windows", "-Command", "Remove-Item x"])),
            Scanned { kind: Where::Script, at: 3, workdir: WorkDir::At(1) }, "pwsh 的 -WorkingDirectory 决定子进程的起始位置");
        assert_eq!(s(&t(&["-w", "C:\\Windows", "-Command", "x"])).workdir, WorkDir::Unknown,
            "-w 在 WindowStyle 与 WorkingDirectory 之间有歧义");
        assert_eq!(s(&t(&["-WindowStyle", "Hidden", "-Command", "x"])).workdir, WorkDir::None);
        assert_eq!(scan(H, &t(&["-CommandWithArgs"])), Err(()), "缺值");
        // 实测：`-i` 是 -Interactive 的显式缩写（不是歧义）；后面的裸串落成默认参数 -File
        assert_eq!(s(&t(&["-i", "x", "-Command", "y"])).kind, Where::File);
        assert_eq!(s(&t(&["-i", "-Command", "y"])).kind, Where::Script);
        // 帮助文本里的其余显式缩写
        assert_eq!(s(&t(&["-l", "-Command", "x"])).at, 2, "-l = Login（开关）");
        assert_eq!(s(&t(&["-o", "XML", "-Command", "x"])).at, 3, "-o = OutputFormat（带值）");
        assert_eq!(s(&t(&["-settings", "c.json", "-Command", "x"])).at, 3);
        assert_eq!(s(&t(&["-sshs", "-Command", "x"])).at, 2);
        assert_eq!(s(&t(&["-config", "x", "-File", "-"])).kind, Where::Stdin);
        assert_eq!(s(&t(&["-File", "-"])).kind, Where::Stdin);
        // `/` 前缀；对不上选项的 `/x` 是操作数（Linux 上的绝对路径）
        assert_eq!(s(&t(&["/c", "Get-Date"])).kind, Where::Script);
        assert_eq!(s(&t(&["/home/u/x.ps1"])).kind, Where::File);
        assert_eq!(scan(H, &t(&["-s", "-Command", "x"])), Err(()), "编辑器协议模式");
        // 实测两 host 都拒 `-nl`（不认的选项 → 报错退出、什么都不执行）→ 定位不到，与 `-cw` 同类
        assert_eq!(scan(H, &t(&["-nl", "-Command", "x"])), Err(()));
        assert_eq!(scan(H, &t(&["-cw", "x"])), Err(()), "cwa 不是前缀关系");
    }

    #[test]
    fn host_of_names() {
        assert_eq!(host_of("powershell"), Some(Host::WindowsPowershell));
        assert_eq!(host_of("pwsh"), Some(Host::Pwsh));
        assert_eq!(host_of("pwsh-preview"), Some(Host::Pwsh));
        assert_eq!(host_of("bash"), None);
    }

    #[test]
    fn encoded_command_is_utf16le_base64() {
        // base64("Remove-Item C:\x", UTF-16LE)
        let plain = "UgBlAG0AbwB2AGUALQBJAHQAZQBtACAAQwA6AFwAeAA=";
        assert_eq!(decode_encoded(plain), Some("Remove-Item C:\\x".to_string()));
        assert_eq!(decode_encoded(&format!(" {plain}\n")), Some("Remove-Item C:\\x".to_string()), "空白被忽略");
        // 带 BOM
        assert_eq!(decode_encoded("//5SAGUAbQBvAHYAZQAtAEkAdABlAG0AIABDADoAXAB4AA=="), Some("Remove-Item C:\\x".to_string()));
        // 实测都不执行任何东西的载荷：UTF-8 字节、非 base64、奇数长度的 UTF-16
        assert_eq!(decode_encoded("V3JpdGUtT3V0cHV0IG9r"), None);
        assert_eq!(decode_encoded("not base64!"), None);
        assert_eq!(decode_encoded("ZQBj"), None);
    }
}
