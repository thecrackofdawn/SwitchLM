//! 公用 GNU 选项扫描器（spec §3.3）。

/// 一个命令的选项语法
pub(crate) struct OptSpec {
    /// 带值短选项：值不是操作数
    pub val_short: &'static str,
    /// 带值长选项名（不带 `--`）：值不是操作数
    pub val_long: &'static [&'static str],
    /// 值为目标的短选项字母；`\0` 表示没有
    pub dest_short: char,
    /// 值为目标的长选项名（不带 `--`）
    pub dest_long: &'static [&'static str],
}

/// 扫描结果
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Scanned {
    /// 操作数，保持原顺序；`None` = 求不出值的词
    pub operands: Vec<Option<String>>,
    /// 目标选项的值：`None` = 没出现目标选项；`Some(None)` = 出现了但值求不出来
    pub dest: Option<Option<String>>,
}

/// 实参扫描里"上一个词在等它的值"的状态
#[derive(Clone, Copy, PartialEq)]
enum Pending {
    None,
    /// 上一个词是带值选项：当前词是它的值
    Value,
    /// 上一个词是目标选项：当前词是目标
    Dest,
}

/// 按 GNU 选项语义扫描实参：以 `-` 开头的是选项，`--` 之后全是操作数；短选项可连写；
/// 长选项 `--name=value` 连写 / `--name value` 独立成词；带值选项的值不是操作数；
/// 目标选项出现时它的值是唯一目标（`dest`），此时其余操作数都是源，由调用方决定怎么用。
pub(crate) fn scan(args: &[Option<String>], spec: &OptSpec) -> Scanned {
    let mut out = Scanned::default();
    let mut after_dashdash = false;
    let mut pending = Pending::None;
    for t in args {
        if after_dashdash {
            out.operands.push(t.clone());
            continue;
        }
        match pending {
            Pending::None => {}
            Pending::Value => { pending = Pending::None; continue; }
            Pending::Dest => { out.dest = Some(t.clone()); pending = Pending::None; continue; }
        }
        // 求不出值的词：可能是选项、选项值或操作数。按操作数占位
        let Some(t) = t else { out.operands.push(None); continue; };
        if t == "--" {
            after_dashdash = true;
        } else if let Some(long) = t.strip_prefix("--") {
            let (name, inline_value) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long, None),
            };
            if spec.dest_long.contains(&name) {
                out.dest = Some(inline_value.map(str::to_string));
                pending = if inline_value.is_some() { Pending::None } else { Pending::Dest };
            } else if spec.val_long.contains(&name) {
                pending = if inline_value.is_some() { Pending::None } else { Pending::Value };
            }
        } else if let Some(cluster) = t.strip_prefix('-') {
            let mut k = 0usize; // 当前字母在簇里的字节下标
            for c in cluster.chars() {
                let inline = k + c.len_utf8() < cluster.len();
                if spec.dest_short != '\0' && spec.dest_short == c {
                    out.dest = Some(inline.then(|| cluster[k + c.len_utf8()..].to_string()));
                    pending = if inline { Pending::None } else { Pending::Dest };
                    break;
                }
                if spec.val_short.contains(c) {
                    pending = if inline { Pending::None } else { Pending::Value };
                    break;
                }
                k += c.len_utf8();
            }
        } else {
            out.operands.push(Some(t.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: OptSpec = OptSpec { val_short: "", val_long: &[], dest_short: '\0', dest_long: &[] };
    const CP: OptSpec = OptSpec { val_short: "S", val_long: &["sparse"], dest_short: 't', dest_long: &["target-directory"] };
    const TOUCH: OptSpec = OptSpec { val_short: "drt", val_long: &["date", "reference", "time"], dest_short: '\0', dest_long: &[] };
    fn t(a: &[&str]) -> Vec<Option<String>> { a.iter().map(|x| Some(x.to_string())).collect() }
    fn ops(s: &Scanned) -> Vec<Option<&str>> { s.operands.iter().map(|o| o.as_deref()).collect() }

    #[test]
    fn scan_table() {
        // 带值选项的值不是操作数；`--` 之后全是操作数；短选项可连写
        assert_eq!(ops(&scan(&t(&["-a", "~/.x"]), &NONE)), [Some("~/.x")]);
        assert_eq!(ops(&scan(&t(&["-r", "~/.ref", "a"]), &TOUCH)), [Some("a")]);
        assert_eq!(ops(&scan(&t(&["-m", "755", "--", "~/.d"]), &OptSpec { val_short: "m", ..NONE })), [Some("~/.d")]);
        assert_eq!(ops(&scan(&t(&["-S", ".bak", "a", "~/.x"]), &CP)), [Some("a"), Some("~/.x")]);
        // 目标选项的四种写法：出现时它是唯一目标，其余操作数都是源
        assert_eq!(scan(&t(&["-t", "~/.d", "a", "b"]), &CP).dest, Some(Some("~/.d".into())));
        assert_eq!(ops(&scan(&t(&["-t", "~/.d", "a", "b"]), &CP)), [Some("a"), Some("b")]);
        assert_eq!(scan(&t(&["-t~/.d", "a"]), &CP).dest, Some(Some("~/.d".into())));
        assert_eq!(scan(&t(&["--target-directory=~/.d", "a"]), &CP).dest, Some(Some("~/.d".into())));
        assert_eq!(scan(&t(&["--target-directory", "~/.d", "a"]), &CP).dest, Some(Some("~/.d".into())));
        // 不认识的选项不吞下一个词：`--strip-program` 不在 CP 的带值选项里，`s` 是操作数
        assert_eq!(ops(&scan(&t(&["--strip-program", "s", "a", "~/.x"]), &CP)),
            [Some("s"), Some("a"), Some("~/.x")]);
        // 动态词（求不出值）按操作数占位
        assert_eq!(ops(&scan(&[Some("a".into()), None], &CP)), [Some("a"), None]);
        assert_eq!(ops(&scan(&[None, Some("~/.x".into())], &CP)), [None, Some("~/.x")]);
        // 目标选项的值是动态词：dest = Some(None)，它不占操作数位
        assert_eq!(scan(&[Some("-t".into()), None, Some("a".into())], &CP).dest, Some(None));
        assert_eq!(ops(&scan(&[Some("-t".into()), None, Some("a".into())], &CP)), [Some("a")]);
    }
}
