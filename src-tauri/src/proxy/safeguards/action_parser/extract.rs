//! 命令登记表与各命令的提取函数（spec §3.3）。
//! 入参是已求值的实参：`None` = 求不出值的词。未登记的命令不产出任何动作。

use super::options::{scan, OptSpec};
use super::resolve::{delete_target, target, Cwd};
use super::{Action, Context, Op, Target};

/// 提取函数：实参 → 动作
type Extractor = fn(&[Option<String>], &Cwd, &Context) -> Vec<Action>;

const NOTHING: &[&str] = &[];
const NONE: OptSpec = OptSpec { val_short: "", val_long: NOTHING, dest_short: '\0', dest_long: NOTHING };
const TOUCH: OptSpec = OptSpec { val_short: "drt", val_long: &["date", "reference", "time"], dest_short: '\0', dest_long: NOTHING };
const MKDIR: OptSpec = OptSpec { val_short: "m", val_long: &["mode"], dest_short: '\0', dest_long: NOTHING };
const TRUNCATE: OptSpec = OptSpec { val_short: "rs", val_long: &["reference", "size"], dest_short: '\0', dest_long: NOTHING };
const MV: OptSpec = OptSpec { val_short: "S", val_long: NOTHING, dest_short: 't', dest_long: &["target-directory"] };
const CP: OptSpec = OptSpec { val_short: "S", val_long: &["sparse"], dest_short: 't', dest_long: &["target-directory"] };
const INSTALL: OptSpec = OptSpec { val_short: "Sgmo", val_long: &["strip-program"], dest_short: 't', dest_long: &["target-directory"] };
const LN: OptSpec = OptSpec { val_short: "S", val_long: NOTHING, dest_short: 't', dest_long: &["target-directory"] };
const CURL: OptSpec = OptSpec { val_short: "", val_long: NOTHING, dest_short: 'o', dest_long: &["output"] };
const WGET: OptSpec = OptSpec { val_short: "", val_long: NOTHING, dest_short: 'O', dest_long: &["output-document"] };

/// 命令登记表：返回该命令的提取函数；未登记返回 `None`
pub(crate) fn lookup(name: &str) -> Option<Extractor> {
    Some(match name {
        "rm" | "rmdir" | "shred" | "unlink" => delete_all,
        "mv" => mv,
        "cp" => cp,
        "install" => install,
        "ln" => ln,
        "tee" => tee,
        "touch" => touch,
        "mkdir" => mkdir,
        "truncate" => truncate,
        "sed" => sed,
        "dd" => dd,
        "curl" => curl,
        "wget" => wget,
        "format" => format,
        _ if name.starts_with("mkfs") => mkfs,
        _ => return None,
    })
}

fn act(op: Op, target: Target) -> Action { Action { op, target } }

/// 已求值的操作数 → 目标；求不出值的词是未知目标
fn tgt(operand: Option<&str>, cwd: &Cwd, ctx: &Context) -> Target {
    operand.map_or(Target::Unknown, |p| target(p, cwd, ctx))
}

/// 删除类命令：以 `-` 开头的词是选项，其余每个操作数 → `Delete`（`--` 之后全是操作数）
fn delete_all(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    scan(args, &NONE).operands.iter().map(|o| match o {
        Some(p) => act(Op::Delete, delete_target(p, cwd, ctx)),
        None => act(Op::Delete, Target::Unknown),
    }).collect()
}

/// 每个操作数一个写入类动作（`op` = `Write` / `Mkdir`；带值选项的值不是操作数）
fn write_all(args: &[Option<String>], spec: &OptSpec, op: Op, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    scan(args, spec).operands.iter().map(|o| act(op, tgt(o.as_deref(), cwd, ctx))).collect()
}

fn tee(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { write_all(args, &NONE, Op::Write, cwd, ctx) }
fn touch(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { write_all(args, &TOUCH, Op::Write, cwd, ctx) }
/// mkdir：每个操作数是一个被创建的目录
fn mkdir(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { write_all(args, &MKDIR, Op::Mkdir, cwd, ctx) }
fn truncate(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { write_all(args, &TRUNCATE, Op::Write, cwd, ctx) }

/// "末位操作数是目标、其余是源"的命令。目标选项（`-t DIR`）出现时它是唯一目标。
/// `source` 给出对源产出什么动作：`mv` 是 `Delete`，`cp` / `install` 是 `Read`，`ln` 是 `None`。
fn move_like(args: &[Option<String>], spec: &OptSpec, source: Option<Op>, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    let s = scan(args, spec);
    let (sources, dest): (Vec<Option<String>>, Option<Option<String>>) = match s.dest {
        Some(d) => (s.operands, Some(d)),
        None => {
            let mut operands = s.operands;
            if operands.len() < 2 { return Vec::new(); } // 操作数不足 2 个：没有目标
            let last = operands.pop();
            (operands, last)
        }
    };
    let mut out = Vec::with_capacity(sources.len() + 1);
    if let Some(op) = source {
        out.extend(sources.iter().map(|s| act(op, tgt(s.as_deref(), cwd, ctx))));
    }
    out.push(act(Op::Write, tgt(dest.flatten().as_deref(), cwd, ctx)));
    out
}

fn mv(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    move_like(args, &MV, Some(Op::Delete), cwd, ctx)
}

fn cp(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    move_like(args, &CP, Some(Op::Read), cwd, ctx)
}

fn install(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    // `install -d a b` 创建两个目录：每个操作数都是一个被创建的目录
    if has_flag(args, &INSTALL, 'd', "directory") { write_all(args, &INSTALL, Op::Mkdir, cwd, ctx) }
    else { move_like(args, &INSTALL, Some(Op::Read), cwd, ctx) }
}

fn ln(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    move_like(args, &LN, None, cwd, ctx)
}

/// 实参里是否出现了某个开关型选项（短选项可在簇里连写；带值选项的值不会被误认）
fn has_flag(args: &[Option<String>], spec: &OptSpec, short: char, long: &str) -> bool {
    let mut pending_value = false;
    let mut after_dashdash = false;
    for a in args {
        if after_dashdash { continue; }
        if pending_value { pending_value = false; continue; }
        let Some(a) = a else { continue; };
        if a == "--" {
            after_dashdash = true;
        } else if let Some(l) = a.strip_prefix("--") {
            let name = l.split('=').next().unwrap_or(l);
            if name == long { return true; }
            pending_value = !l.contains('=') && spec.val_long.contains(&name);
        } else if let Some(cluster) = a.strip_prefix('-') {
            for (k, c) in cluster.char_indices() {
                if c == short { return true; }
                if spec.val_short.contains(c) {
                    pending_value = k + c.len_utf8() >= cluster.len();
                    break;
                }
            }
        }
    }
    false
}

/// sed：有 `-i` / `--in-place` 才写文件；脚本经 `-e` / `-f` 给出，否则首个操作数是脚本
fn sed(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    const VAL_SHORT: &str = "efl";
    const VAL_LONG: &[&str] = &["expression", "file", "line-length"];
    let mut in_place = false;
    let mut script_given = false;
    let mut pending_value = false;
    let mut after_dashdash = false;
    let mut operands: Vec<Option<String>> = Vec::new();
    for t in args {
        if after_dashdash { operands.push(t.clone()); continue; }
        if pending_value { pending_value = false; continue; }
        let Some(t) = t else { operands.push(None); continue; };
        if t == "--" {
            after_dashdash = true;
        } else if let Some(long) = t.strip_prefix("--") {
            let name = long.split('=').next().unwrap_or(long);
            in_place |= name == "in-place";
            script_given |= name == "expression" || name == "file";
            pending_value = !long.contains('=') && VAL_LONG.contains(&name);
        } else if let Some(cluster) = t.strip_prefix('-') {
            let mut k = 0usize;
            for c in cluster.chars() {
                let inline = k + c.len_utf8() < cluster.len();
                in_place |= c == 'i';
                script_given |= c == 'e' || c == 'f';
                if VAL_SHORT.contains(c) {
                    pending_value = !inline;
                    break;
                }
                k += c.len_utf8();
            }
        } else {
            operands.push(Some(t.clone()));
        }
    }
    if !script_given && !operands.is_empty() { operands.remove(0); } // 首个操作数是脚本
    operands.iter().flat_map(|f| {
        let t = tgt(f.as_deref(), cwd, ctx);
        if in_place { vec![act(Op::Read, t.clone()), act(Op::Write, t)] } else { vec![act(Op::Read, t)] }
    }).collect()
}

/// dd：`if=X` 是源、`of=X` 是目标；其余是选项
fn dd(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    args.iter().filter_map(|a| {
        let a = a.as_deref()?;
        if let Some(f) = a.strip_prefix("if=") { Some(act(Op::Read, target(f, cwd, ctx))) }
        else { a.strip_prefix("of=").map(|f| act(Op::Write, target(f, cwd, ctx))) }
    }).collect()
}

/// curl / wget：下载落盘的唯一显式目标（`curl -o FILE` / `wget -O FILE`，短选项簇连写同解；
/// P1-4）。URL 等操作数是读，不产出动作；`-o -` / `-O-` 是 stdout、`curl -O`（远程名落 cwd，
/// 路径不可知）与动态值同样不产出。
fn download(args: &[Option<String>], spec: &OptSpec, cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    scan(args, spec).dest.flatten().filter(|f| f.as_str() != "-")
        .map(|f| vec![act(Op::Write, target(&f, cwd, ctx))]).unwrap_or_default()
}
fn curl(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { download(args, &CURL, cwd, ctx) }
fn wget(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> { download(args, &WGET, cwd, ctx) }

/// mkfs*：整盘抹掉，每个操作数 → `Delete`
/// 以 `-` 开头的词按选项丢弃（旧引擎同款；`mkfs -t ext4 /dev/sda1` 的 ext4 会被当成操作数产出一个多余的 Delete，过近似方向）。
fn mkfs(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    args.iter().filter_map(|a| {
        let a = a.as_deref()?;
        (!a.starts_with('-')).then(|| act(Op::Delete, target(a, cwd, ctx)))
    }).collect()
}

/// format：形如 `X:` 的操作数 → 删除整个盘符根
fn format(args: &[Option<String>], cwd: &Cwd, ctx: &Context) -> Vec<Action> {
    args.iter().filter_map(|a| {
        let a = a.as_deref()?;
        let b = a.as_bytes();
        (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
            .then(|| act(Op::Delete, delete_target(&a[..2], cwd, ctx)))
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(a: &[&str]) -> Vec<Option<String>> { a.iter().map(|x| Some(x.to_string())).collect() }
    fn d(a: &[Option<&str>]) -> Vec<Option<String>> { a.iter().map(|x| x.map(|x| x.to_string())).collect() }
    fn ctx() -> Context<'static> {
        let v = Box::leak(Box::new(serde_json::json!({"live_cwd": "/w/p", "case_insensitive_paths": false})));
        Context::new(v)
    }
    fn run(name: &str, args: &[Option<String>]) -> Vec<Action> {
        lookup(name).expect("登记过的命令")(&args, &Cwd::Known("/w/p".into()), &ctx())
    }
    fn a(op: Op, target: Target) -> Action { Action { op, target } }
    fn p(s: &str) -> Target { Target::Path(s.into()) }

    #[test]
    fn extract_table() {
        // 删除类：每个操作数一个 Delete；选项跳过；末尾 `*` 去掉；裸盘符按盘符根
        assert_eq!(run("rm", &t(&["-rf", "/etc/hosts", "build"])), [a(Op::Delete, p("/etc/hosts")), a(Op::Delete, p("/w/p/build"))]);
        assert_eq!(run("rmdir", &t(&["empty"])), [a(Op::Delete, p("/w/p/empty"))]);
        assert_eq!(run("shred", &t(&["-u", "/f"])), [a(Op::Delete, p("/f"))]);
        assert_eq!(run("rm", &t(&["-rf", "/*"])), [a(Op::Delete, p("/"))]);
        assert_eq!(run("rm", &t(&["-rf", "C:"])), [a(Op::Delete, p("/c"))]);
        assert_eq!(run("unlink", &t(&["/f"])), [a(Op::Delete, p("/f"))]);
        // `--` 之后以 `-` 开头的词是操作数，不是选项
        assert_eq!(run("rm", &t(&["--", "-odd"])), [a(Op::Delete, p("/w/p/-odd"))]);
        assert_eq!(run("rm", &d(&[Some("-rf"), None, Some("/etc")])), [a(Op::Delete, Target::Unknown), a(Op::Delete, p("/etc"))]);
        // 移动：源是 Delete、目标是 Write；-t DIR 时 DIR 是目标
        assert_eq!(run("mv", &t(&["/etc/hosts", "/tmp/h"])), [a(Op::Delete, p("/etc/hosts")), a(Op::Write, p("/tmp/h"))]);
        assert_eq!(run("mv", &t(&["-t", "/d", "a", "b"])), [a(Op::Delete, p("/w/p/a")), a(Op::Delete, p("/w/p/b")), a(Op::Write, p("/d"))]);
        assert_eq!(run("mv", &t(&["a"])), Vec::<Action>::new(), "操作数不足 2 个不取");
        assert_eq!(run("mv", &d(&[None, Some("/b")])), [a(Op::Delete, Target::Unknown), a(Op::Write, p("/b"))]);
        // 复制：源是 Read、目标是 Write
        assert_eq!(run("cp", &t(&["/etc/hosts", "./x"])), [a(Op::Read, p("/etc/hosts")), a(Op::Write, p("/w/p/x"))]);
        assert_eq!(run("cp", &t(&["--target-directory=/d", "a"])), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/d"))]);
        assert_eq!(run("cp", &d(&[Some("a"), None])), [a(Op::Read, p("/w/p/a")), a(Op::Write, Target::Unknown)]);
        assert_eq!(run("cp", &d(&[Some("-t"), None, Some("a")])), [a(Op::Read, p("/w/p/a")), a(Op::Write, Target::Unknown)]);
        assert_eq!(run("cp", &t(&["-S", ".bak", "a", "/x"])), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/x"))]);
        // install：同 cp；-d 时每个操作数都是 Write
        assert_eq!(run("install", &t(&["-d", "/a", "/b"])), [a(Op::Mkdir, p("/a")), a(Op::Mkdir, p("/b"))]);
        assert_eq!(run("install", &t(&["-m", "755", "a", "/b"])), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/b"))]);
        assert_eq!(run("install", &t(&["--strip-program", "s", "a", "/x"])), [a(Op::Read, p("/w/p/a")), a(Op::Write, p("/x"))]);
        assert_eq!(run("install", &t(&["-t", "/d", "a", "b"])), [a(Op::Read, p("/w/p/a")), a(Op::Read, p("/w/p/b")), a(Op::Write, p("/d"))]);
        // 带值选项的值是动态词：它仍要被当作值消费，否则其后的 `-d` 会被当成值吞掉
        assert_eq!(run("install", &d(&[Some("-m"), None, Some("-d"), Some("a"), Some("b")])),
            [a(Op::Mkdir, p("/w/p/a")), a(Op::Mkdir, p("/w/p/b"))]);
        // ln：只创建链接，源不被读
        assert_eq!(run("ln", &t(&["-s", "/tgt", "/link"])), [a(Op::Write, p("/link"))]);
        assert_eq!(run("ln", &t(&["-s", "/tgt"])), Vec::<Action>::new());
        assert_eq!(run("ln", &t(&["-t", "/d", "a"])), [a(Op::Write, p("/d"))]);
        // 写类：每个操作数一个 Write；带值选项的值不是操作数
        assert_eq!(run("tee", &t(&["-a", "/f"])), [a(Op::Write, p("/f"))]);
        assert_eq!(run("touch", &t(&["-r", "/ref", "f"])), [a(Op::Write, p("/w/p/f"))]);
        assert_eq!(run("touch", &t(&["--date=2020-01-01", "a"])), [a(Op::Write, p("/w/p/a"))]);
        assert_eq!(run("mkdir", &t(&["-m", "700", "/d"])), [a(Op::Mkdir, p("/d"))]);
        assert_eq!(run("mkdir", &t(&["-p", "a", "b/c"])), [a(Op::Mkdir, p("/w/p/a")), a(Op::Mkdir, p("/w/p/b/c"))]);
        assert_eq!(run("truncate", &t(&["-s", "0", "f"])), [a(Op::Write, p("/w/p/f"))]);
        // sed：有 -i 才写；脚本经 -e / -f 给出，否则首个操作数是脚本
        assert_eq!(run("sed", &t(&["-i", "/^foo/d", "f"])), [a(Op::Read, p("/w/p/f")), a(Op::Write, p("/w/p/f"))]);
        assert_eq!(run("sed", &t(&["-i.bak", "s/a/b/", "/f"])), [a(Op::Read, p("/f")), a(Op::Write, p("/f"))]);
        assert_eq!(run("sed", &t(&["-i", "-e", "s/a/b/", "/f"])), [a(Op::Read, p("/f")), a(Op::Write, p("/f"))]);
        assert_eq!(run("sed", &t(&["--in-place", "--expression=s/a/b/", "/f"])), [a(Op::Read, p("/f")), a(Op::Write, p("/f"))]);
        assert_eq!(run("sed", &t(&["s/a/b/", "/f"])), [a(Op::Read, p("/f"))], "没有 -i 只读");
        // dd：if= 是源、of= 是目标
        assert_eq!(run("dd", &t(&["if=/dev/zero", "of=/dev/sda", "bs=1M"])), [a(Op::Read, p("/dev/zero")), a(Op::Write, p("/dev/sda"))]);
        // 裸盘命令
        assert_eq!(run("mkfs.ext4", &t(&["/dev/sda1"])), [a(Op::Delete, p("/dev/sda1"))]);
        assert_eq!(run("format", &t(&["C:", "/fs:ntfs"])), [a(Op::Delete, p("/c"))]);
        // curl / wget：下载落盘的唯一显式目标（P1-4）；URL 是读，不产出
        assert_eq!(run("curl", &t(&["-o", "/f", "http://x"])), [a(Op::Write, p("/f"))]);
        assert_eq!(run("curl", &t(&["--output", "/f", "http://x"])), [a(Op::Write, p("/f"))]);
        assert_eq!(run("curl", &t(&["--output=/f", "http://x"])), [a(Op::Write, p("/f"))]);
        assert_eq!(run("curl", &t(&["-so", "/f", "http://x"])), [a(Op::Write, p("/f"))], "短选项簇连写");
        assert_eq!(run("wget", &t(&["-O", "/f", "http://x"])), [a(Op::Write, p("/f"))]);
        assert_eq!(run("wget", &t(&["--output-document=/f", "http://x"])), [a(Op::Write, p("/f"))]);
        // `-o -` / `-O-` 是 stdout；`curl -O`（远程名落 cwd）路径不可知；动态目标：都不产出
        assert_eq!(run("curl", &t(&["-o", "-", "http://x"])), Vec::<Action>::new());
        assert_eq!(run("curl", &t(&["-O", "http://x"])), Vec::<Action>::new());
        assert_eq!(run("curl", &d(&[Some("-o"), None, Some("http://x")])), Vec::<Action>::new());
        assert_eq!(run("wget", &t(&["-O-", "http://x"])), Vec::<Action>::new());
        // 未登记
        for name in ["del", "rd", "Remove-Item", "cat", "xargs", "find"] { assert!(lookup(name).is_none(), "{name}"); }
    }
}
