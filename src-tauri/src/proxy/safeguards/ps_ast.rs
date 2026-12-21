//! PowerShell 语法树封装（tree-sitter + wharflab 语法 `tree-sitter-pwsh`）。
//! spec: docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md §2 / §2.1。
//! 整个决策器里只有本文件接触 tree-sitter；`ps_parser` 只认 `Node`。
//!
//! 偏移不变预扫描（`prepass`）：wharflab 语法的两类词法盲区（独立 `--`、原生选项的连写引号值）
//! 在进解析器之前做 1:1 字节改写。每处恰好 1 字节换 1 字节且都是 ASCII，因此改写文本与原文
//! 逐字节等长、语法树偏移在两份文本上通用——**树按改写文本建，文本提取用原文**（`Eval.src`
//! 是原文），下游拿到的仍是 `--`、`my file.txt` 等真实文本。

/// 源码长度上限：病态输入的解析耗时与错误恢复开销没有上界，超长直接按"无法判定"处理
/// （实测解析近似线性、300 KB 最坏约 0.2–0.6 秒；真实命令不到 2 KB）
pub(crate) const MAX_SRC_LEN: usize = 64 * 1024;

/// 遍历树深上限：日常命令的最大树深是 40，一层括号占 4 层；超限即无法判定。
/// tree-sitter 自身不递归（256 KB 小栈上解析 2 万层括号无恙），这里防的是 ps_parser 自己的递归
pub(crate) const MAX_TREE_DEPTH: usize = 256;

/// 预扫描：两类改写（spec §2.1）。返回与 `src` 逐字节等长的副本；一切替换都是 ASCII 单字节。
pub(crate) fn prepass(src: &str) -> String {
    let mut b = src.as_bytes().to_vec();
    let n = b.len();
    // 参数 token 带不动的字符（wharflab 的 command_parameter 尾字符表取反）：空白 + 语法标点。
    // 连写引号值里出现这些字符会把 token 切断（`--output='my file.txt'` 断在空格、`.txt'` 断在点）
    const BREAKS: &[u8] = b"{}();,|&.[:";
    let is_ws = |c: u8| c.is_ascii_whitespace();
    let mut i = 0;
    while i < n {
        // (a) 独立 `--`（前后都是空白 / 行界 / 文本端）：第 2 个 `-` → `q`
        if b[i] == b'-' && i + 1 < n && b[i + 1] == b'-' && (i == 0 || is_ws(b[i - 1]))
            && (i + 2 == n || is_ws(b[i + 2]))
        {
            b[i + 1] = b'q';
            i += 2;
            continue;
        }
        // (b) 原生选项的连写引号值：`--opt="a b"` / `--opt='a b'`（`-opt=…` 同样命中）
        if b[i] == b'-' && (i == 0 || is_ws(b[i - 1])) {
            let mut j = i + 1;
            if j < n && b[j] == b'-' { j += 1; }
            if j < n && (b[j].is_ascii_alphabetic() || b[j] == b'_') {
                j += 1;
                while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'-') { j += 1; }
                // 值必须是引号连写（`=` 紧跟引号）；引号内逐字节扫描
                if j + 1 < n && b[j] == b'=' && matches!(b[j + 1], b'"' | b'\'') {
                    let quote = b[j + 1];
                    let mut k = j + 2;
                    while k < n && b[k] != quote && b[k] != b'\n' && b[k] != b'\r' {
                        if is_ws(b[k]) || BREAKS.contains(&b[k]) { b[k] = b'x'; }
                        k += 1;
                    }
                    if k > i { i = k; continue; }
                }
            }
        }
        i += 1;
    }
    // 逐字节等长 + 全 ASCII：偏移不变的前提（破坏即 bug，测试钉住）
    String::from_utf8(b).expect("预扫描只做 ASCII 单字节替换")
}

/// 解析出的树；`Node` 借用它
pub(crate) struct Tree(tree_sitter::Tree);

/// 语法树节点（`Copy`，按值传递）
#[derive(Clone, Copy)]
pub(crate) struct Node<'a>(pub(crate) tree_sitter::Node<'a>);

/// 预扫描后解析（对原文零语义改写：改写只影响树的形状，spec §2.1）。长度超限、语言不匹配、
/// 解析不出 → `Err(())`，调用方记 `Actions.error`。语法错误不在这里报：tree-sitter 会恢复，
/// 坏掉的部分是树里的 `ERROR` 节点（`Node::has_error`）。
pub(crate) fn parse_ps(src: &str) -> Result<Tree, ()> {
    if src.len() > MAX_SRC_LEN { return Err(()); }
    let language: tree_sitter::Language = tree_sitter_pwsh::LANGUAGE.into();
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&language).map_err(|_| ())?;
    parser.parse(prepass(src).as_bytes(), None).map(Tree).ok_or(())
}

impl Tree {
    pub(crate) fn root(&self) -> Node<'_> { Node(self.0.root_node()) }
}

impl<'a> Node<'a> {
    /// 具名节点的种类名；匿名节点（标点、运算符）返回它的字面文本
    pub(crate) fn kind(self) -> &'static str { self.0.kind() }

    pub(crate) fn text(self, src: &'a str) -> &'a str { self.0.utf8_text(src.as_bytes()).unwrap_or("") }

    pub(crate) fn children(self) -> impl Iterator<Item = Node<'a>> {
        (0..self.0.child_count()).map(move |i| Node(self.0.child(i as u32).expect("下标小于 child_count")))
    }

    /// 具名子节点（跳过标点、运算符这类匿名节点）
    pub(crate) fn named_children(self) -> impl Iterator<Item = Node<'a>> {
        self.children().filter(|n| n.0.is_named())
    }

    /// 按字段名取子节点（`command_name` / `command_elements` / `script_block_body` …）
    pub(crate) fn field(self, name: &str) -> Option<Node<'a>> { self.0.child_by_field_name(name).map(Node) }

    /// 第一个该种类的直接子节点
    pub(crate) fn child_of_kind(self, kind: &str) -> Option<Node<'a>> { self.children().find(|c| c.kind() == kind) }

    /// 子树里（含自身）第一个该种类的节点，先序遍历
    #[cfg(test)]
    pub(crate) fn find(self, kind: &'static str) -> Option<Node<'a>> {
        let mut stack = vec![self];
        while let Some(n) = stack.pop() {
            if n.kind() == kind { return Some(n); }
            stack.extend(n.children());
        }
        None
    }

    pub(crate) fn start_byte(self) -> usize { self.0.start_byte() }

    pub(crate) fn end_byte(self) -> usize { self.0.end_byte() }

    /// `ERROR` 节点与 MISSING 节点
    pub(crate) fn is_error(self) -> bool { self.0.is_error() || self.0.is_missing() }

    /// 自身或子孙里有没有错误节点
    pub(crate) fn has_error(self) -> bool { self.0.has_error() }

    /// 自身或子孙里有没有某种节点（迭代实现：树可以很深）
    pub(crate) fn has_descendant(self, kind: &'static str) -> bool {
        let mut stack = vec![self];
        while let Some(n) = stack.pop() {
            if n.kind() == kind { return true; }
            stack.extend(n.children());
        }
        false
    }

    /// 调试用：S 表达式
    #[cfg(test)]
    pub(crate) fn sexp(self) -> String { self.0.to_sexp() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_script_and_flags_broken_tail() {
        let ok = parse_ps("Remove-Item -Recurse -Force C:\\x; Get-ChildItem").unwrap();
        assert!(!ok.root().has_error());
        // 后半句语法错：整棵树带错误标记
        let bad = parse_ps("Remove-Item C:\\x; Remove-Item \"C:\\").unwrap();
        assert!(bad.root().has_error());
    }

    #[test]
    fn source_length_cap() {
        assert!(parse_ps(&"x".repeat(MAX_SRC_LEN + 1)).is_err());
        assert!(parse_ps(&format!("Write-Output {}", "a".repeat(1024))).is_ok());
    }

    /// 预扫描：偏移不变是全设计的前提，钉死等长与 ASCII；改写规则逐条钉住（spec §2.1）
    #[test]
    fn prepass_is_offset_preserving_and_rewrites_the_two_blind_spots() {
        let eq = |s: &str| { let m = prepass(s); assert_eq!(m.len(), s.len(), "偏移不变被破坏：{s:?}"); assert_eq!(m.is_ascii(), s.is_ascii()); m };
        // (a) 独立 `--`
        assert_eq!(eq("git checkout -- ."), "git checkout -q .");
        assert_eq!(eq("npm run build -- --watch"), "npm run build -q --watch");
        assert_eq!(eq("Write-Output --"), "Write-Output -q");
        assert_eq!(eq("a --\nb"), "a -q\nb", "行界也算独立");
        // 不该动的形态
        assert_eq!(eq("--format=%H"), "--format=%H", "连写不是独立 `--`");
        assert_eq!(eq("a--b"), "a--b", "不是空白界");
        assert_eq!(eq("$q = '--'"), "$q = '--'", "带引号不是独立实参");
        assert_eq!(eq("git --% diff --stat"), "git --% diff --stat", "--% 后的 -- 不在实参位");
        // (b) 连写引号值：空白与语法包带不动的字符都换成 x
        assert_eq!(eq("docker run --name=\"my app\" alpine"), "docker run --name=\"myxapp\" alpine");
        assert_eq!(eq("curl --output='my file.txt' https://x"), "curl --output='myxfilextxt' https://x");
        assert_eq!(eq("dotnet -prop=\"v (1)\" x"), "dotnet -prop=\"vxx1x\" x");
        // 分离的引号实参不动（语法包本来就认）
        assert_eq!(eq("curl -o \"out file.txt\" https://x"), "curl -o \"out file.txt\" https://x");
        // 选项名里的连字符在 token 内
        assert_eq!(eq("wsl -d X --cd Y -u root -- bash -c \"s\""), "wsl -d X --cd Y -u root -q bash -c \"s\"");
    }

    /// tree-sitter 自身不递归：256KB 的小栈上解析 2 万层括号也不溢出（防的是 ps_parser 自己的递归）
    #[test]
    fn deep_nesting_parses_on_a_small_stack() {
        let src = format!("Write-Output {}1{}", "(".repeat(20_000), ")".repeat(20_000));
        let ok = std::thread::Builder::new().stack_size(256 * 1024)
            .spawn(move || parse_ps(&src).is_ok_and(|t| !t.root().has_error()))
            .unwrap().join().unwrap();
        assert!(ok);
    }

    /// 探索用：看一条 PS 命令的树长什么样（排错时把命令换掉即可）。
    /// `cargo test --manifest-path src-tauri/Cargo.toml --lib ps_ast::tests::dump_tree -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dump_tree() {
        for src in [r#"Remove-Item -Path "$HOME\x" -Recurse"#, "Get-ChildItem | Where-Object { $_.Name } > out.txt"] {
            println!("=== {src}\n{}", parse_ps(src).unwrap().root().sexp());
        }
    }
}
