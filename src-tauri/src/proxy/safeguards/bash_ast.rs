//! Bash AST 解析、词求值与全树遍历层（基于 `brush-parser`）。
//! spec: docs/superpowers/specs/2026-12-08-safeguards-brush-parser-design.md §4。

use brush_parser::{ast, word, Parser, ParserOptions};
use serde_json::Value;

/// 命令替换与 shell -c / env -S 嵌套递归的最大深度；超深返回 Judgement::Unavailable("error")。
pub(crate) const MAX_RECURSION_DEPTH: usize = 4;

/// 防御性解析上限:单个解析单元里 `(` 的最大嵌套深度(单引号内的字面括号除外;双引号内也计,
/// 见 `paren_depth`)。brush-parser 是递归下降解析器,超深嵌套(实测约 1500 层起)会栈溢出——
/// 栈溢出 = 进程 abort,绝不能发生在判定热路径上;真实命令的括号嵌套深度是个位数。超过上限
/// 按"无法解析"处理(Err / Unavailable),对原始输入零改写。上限每个解析层级独立生效:藏进
/// `$(…)` 里的深括号在外层与内层 parse_bash 时同样被拦。
pub(crate) const MAX_PAREN_DEPTH: usize = 512;

/// 引号感知地统计 `s` 里 `(` 的最大嵌套深度(子 shell / `$(…)` / 算术 `((` 都由 `(` 字符贡献;
/// 单引号内是字面量不计,双引号内**计数**:双引号里的 `$(…)`/`$((…))` 是真实执行的命令替换,
/// brush 会为它递归下降,藏进双引号的深括号同样打穿解析栈(P1-1)。双引号内的裸字面括号因此被
/// 过度计数——扫描器可能与 Bash 的引号状态有出入,但分歧只会导致两种结果:真实语法错
/// (brush 照样 Err)或误报 Unavailable,都不会放行。
fn paren_depth(s: &str) -> usize {
    let (mut depth, mut max) = (0usize, 0usize);
    let mut quote: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some('\'') => {
                if c == '\'' { quote = None; }
            }
            Some('"') => {
                if c == '\\' { chars.next(); }
                else if c == '"' { quote = None; }
                else if c == '(' { depth += 1; max = max.max(depth); }
                else if c == ')' { depth = depth.saturating_sub(1); }
            }
            Some(_) => {}
            None => {
                if c == '\\' { chars.next(); }
                else if c == '\'' || c == '"' { quote = Some(c); }
                else if c == '(' { depth += 1; max = max.max(depth); }
                else if c == ')' { depth = depth.saturating_sub(1); }
            }
        }
    }
    max
}

/// 嵌套脚本求值中用于替换命令替换/算术展开的中性占位词（外层遍历已独立审查过它们）。
/// 与 PS 侧共用同一个词（终审 M-3：两处字面量曾经各自定义，改一处不会同步另一处）
use super::ps_parser::interp::DYNAMIC as DYNAMIC_PLACEHOLDER;

/// 原样调用 brush-parser 解析 Bash 脚本(零文本改写)。括号嵌套超过 `MAX_PAREN_DEPTH` 的输入
/// 直接按解析失败处理(防递归下降栈溢出,见常量文档)。
pub(crate) fn parse_bash(cmd: &str) -> Result<ast::Program, brush_parser::ParseError> {
    if paren_depth(cmd) > MAX_PAREN_DEPTH {
        // 错误文案不会离开本模块:所有调用方都把 Err 映射成 Unavailable("error")
        return Err(brush_parser::ParseError::ParsingNear(Default::default()));
    }
    let opts = ParserOptions::default();
    let mut parser = Parser::new(std::io::Cursor::new(cmd), &opts);
    parser.parse_program()
}

/// 词求值（实参/命令名模式，严格 GNU Bash 语义）：
/// - Ok(Some(s)): 静态可确定字符串（引号/转义/ANSI-C/已知 ~ 与 $HOME/${HOME}/$USERPROFILE 已展开）
/// - Ok(None): 含动态部分（未知变量、命令替换、算术展开、~user 等，或所需 home_dir/live_cwd 缺失）
/// - Err(()): 词法解析失败（调用方应视作 Unavailable("error")）
pub(crate) fn eval_word(word_str: &str, context: &Value) -> Result<Option<String>, ()> {
    let opts = ParserOptions::default();
    let pieces = word::parse(word_str, &opts).map_err(|_| ())?;
    let mut out = String::new();
    if eval_pieces(word_str, &pieces, context, false, &mut out) {
        Ok(Some(out))
    } else {
        Ok(None)
    }
}

/// 词求值（嵌套脚本模式，用于 sh -c / env -S）：
/// - 静态与已知 $HOME/$USERPROFILE 正常展开；
/// - 未知 ParameterExpansion 与未知 TildeExpansion 保留原切片（如 "$UNKNOWN"）；
/// - 命令替换与算术展开替换为中性占位词 "__SWLM_DYNAMIC__"（外层遍历已独立审查过它们）。
pub(crate) fn eval_word_for_script(word_str: &str, context: &Value) -> Result<String, ()> {
    let opts = ParserOptions::default();
    let pieces = word::parse(word_str, &opts).map_err(|_| ())?;
    let mut out = String::new();
    eval_pieces(word_str, &pieces, context, true, &mut out);
    Ok(out)
}

/// 按 Bash `$'...'` 规则解码 ANSI-C 引号内部转义序列。
/// 对齐 GNU Bash 5.3：任意产生 NUL 字节（`\0`/`\x00`/`\u0000`/`\U00000000`/`\400`/`\c@`/`\c ` 等）
/// 的转义立即截断当前 `$'...'` 片段剩余部分；多字节 `\xHH` 序列按原始字节拼装后再做 UTF-8 解码。
fn unescape_ansi_c(s: &str) -> String {
    let mut bytes: Vec<u8> = Vec::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut utf8_buf = [0u8; 4];
    while let Some(c) = chars.next() {
        if c == '\0' {
            break;
        }
        if c != '\\' {
            bytes.extend_from_slice(c.encode_utf8(&mut utf8_buf).as_bytes());
            continue;
        }
        match chars.next() {
            None => bytes.push(b'\\'),
            Some('a') => bytes.push(0x07),
            Some('b') => bytes.push(0x08),
            Some('e' | 'E') => bytes.push(0x1b),
            Some('f') => bytes.push(0x0c),
            Some('n') => bytes.push(b'\n'),
            Some('r') => bytes.push(b'\r'),
            Some('t') => bytes.push(b'\t'),
            Some('v') => bytes.push(0x0b),
            Some('\\') => bytes.push(b'\\'),
            Some('\'') => bytes.push(b'\''),
            Some('"') => bytes.push(b'"'),
            Some('?') => bytes.push(b'?'),
            Some('x') => {
                let mut val: u32 = 0;
                let mut count = 0;
                while count < 2 {
                    if let Some(d) = chars.peek().and_then(|ch| ch.to_digit(16)) {
                        val = (val << 4) | d;
                        count += 1;
                        chars.next();
                    } else {
                        break;
                    }
                }
                if count > 0 {
                    let b = val as u8;
                    if b == 0 {
                        break;
                    }
                    bytes.push(b);
                } else {
                    bytes.extend_from_slice(b"\\x");
                }
            }
            Some(u @ ('u' | 'U')) => {
                let max_digits = if u == 'u' { 4 } else { 8 };
                let mut val: u32 = 0;
                let mut digits = String::new();
                while digits.len() < max_digits {
                    if let Some(&ch) = chars.peek() {
                        if let Some(d) = ch.to_digit(16) {
                            val = (val << 4) | d;
                            digits.push(ch);
                            chars.next();
                            continue;
                        }
                    }
                    break;
                }
                if digits.is_empty() {
                    bytes.push(b'\\');
                    bytes.push(u as u8);
                } else if val == 0 {
                    break;
                } else if let Some(ch) = char::from_u32(val) {
                    bytes.extend_from_slice(ch.encode_utf8(&mut utf8_buf).as_bytes());
                } else {
                    bytes.push(b'\\');
                    bytes.push(u as u8);
                    bytes.extend_from_slice(digits.as_bytes());
                }
            }
            Some(first @ '0'..='7') => {
                let mut val = (first as u32) - ('0' as u32);
                for _ in 0..2 {
                    if let Some(&ch @ '0'..='7') = chars.peek() {
                        val = (val << 3) | ((ch as u32) - ('0' as u32));
                        chars.next();
                    } else {
                        break;
                    }
                }
                let b = (val & 0xff) as u8;
                if b == 0 {
                    break;
                }
                bytes.push(b);
            }
            Some('c') => match chars.next() {
                Some(x) if x.is_ascii() => {
                    if x == '\\' && chars.peek() == Some(&'\\') {
                        chars.next();
                    }
                    let b = if x == '?' { 0x7f } else { (x.to_ascii_uppercase() as u8) & 0x1f };
                    if b == 0 {
                        break;
                    }
                    bytes.push(b);
                }
                Some(x) => {
                    bytes.extend_from_slice(b"\\c");
                    bytes.extend_from_slice(x.encode_utf8(&mut utf8_buf).as_bytes());
                }
                None => bytes.extend_from_slice(b"\\c"),
            },
            Some('\0') => {
                bytes.push(b'\\');
                break;
            }
            Some(other) => {
                bytes.push(b'\\');
                bytes.extend_from_slice(other.encode_utf8(&mut utf8_buf).as_bytes());
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn non_empty_ctx<'a>(context: &'a Value, key: &str) -> Option<&'a str> {
    context.get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}

fn eval_pieces(
    source: &str,
    pieces: &[word::WordPieceWithSource],
    context: &Value,
    script_mode: bool,
    out: &mut String,
) -> bool {
    for p in pieces {
        match &p.piece {
            word::WordPiece::Text(s) | word::WordPiece::SingleQuotedText(s) => out.push_str(s),
            word::WordPiece::AnsiCQuotedText(s) => out.push_str(&unescape_ansi_c(s)),
            word::WordPiece::EscapeSequence(s) => {
                out.push_str(s.strip_prefix('\\').unwrap_or(s));
            }
            word::WordPiece::DoubleQuotedSequence(inner)
            | word::WordPiece::GettextDoubleQuotedSequence(inner) => {
                if !eval_pieces(source, inner, context, script_mode, out) {
                    return false;
                }
            }
            word::WordPiece::TildeExpansion(expr) => {
                let resolved = match expr {
                    word::TildeExpr::Home => non_empty_ctx(context, "home_dir"),
                    word::TildeExpr::WorkingDir => non_empty_ctx(context, "live_cwd"),
                    word::TildeExpr::UserHome(_)
                    | word::TildeExpr::OldWorkingDir
                    | word::TildeExpr::NthDirFromTopOfDirStack { .. }
                    | word::TildeExpr::NthDirFromBottomOfDirStack { .. } => None,
                };
                if let Some(val) = resolved {
                    out.push_str(val);
                } else if script_mode {
                    out.push_str(source.get(p.start_index..p.end_index).unwrap_or(""));
                } else {
                    return false;
                }
            }
            word::WordPiece::ParameterExpansion(expr) => {
                let resolved = match expr {
                    word::ParameterExpr::Parameter {
                        parameter: word::Parameter::Named(name),
                        indirect: false,
                    } if name == "HOME" || name == "USERPROFILE" => {
                        non_empty_ctx(context, "home_dir")
                    }
                    _ => None,
                };
                if let Some(val) = resolved {
                    out.push_str(val);
                } else if script_mode {
                    out.push_str(source.get(p.start_index..p.end_index).unwrap_or(""));
                } else {
                    return false;
                }
            }
            word::WordPiece::CommandSubstitution(_)
            | word::WordPiece::BackquotedCommandSubstitution(_)
            | word::WordPiece::ArithmeticExpression(_) => {
                if script_mode {
                    out.push_str(DYNAMIC_PLACEHOLDER);
                } else {
                    return false;
                }
            }
        }
    }
    true
}

/// 遍历器进入的复合结构。动作解析层据此维护“当前目录”的作用域（见 `action_parser`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    /// 在子进程里运行：子 shell、多段管道的一段、后台命令、命令替换、进程替换、coproc
    Subshell,
    /// `if` / `case` 的一个分支，或 `elif` 的条件
    Branch,
    /// 整个循环（条件 / 取值 + 循环体）
    Loop,
    /// 函数定义
    Function,
}

/// AST 遍历的访问者。对每个节点先访问其词内 / 重定向内的嵌套替换，再调用 `simple`。
///
/// 1. 覆盖全部复合命令、函数体、重定向、进程替换、展开型 heredoc、以及词 / 参数展开内的 `$(...)` / `` `...` ``；
/// 2. `writes` 是本命令写入重定向的目标词（`>` `>>` `>|` `<>` `&>` `&>>`、`>& file`），`reads` 是读取重定向的
///    目标词（`<`、`<& file`）；fd 复制与关闭、进程替换、here-document / here-string 不算。
///    `heredocs` 是挂在同一条命令上的 heredoc 正文（引用型与展开型都在列）。
///    复合命令与函数体挂着的重定向没有自己的命令词，以空词列表调用 `simple`；
/// 3. `enter` / `leave` 成对出现、嵌套正确；函数定义是先 `function`、后 `enter(Scope::Function)`；
/// 4. 遇到无法判定（嵌套脚本语法错、超过嵌套深度上限、词级解析失败）调用 `fail`，遍历继续进行。
pub(crate) trait Visitor {
    fn simple(&mut self, words: &[ast::Word], writes: &[ast::Word], reads: &[ast::Word],
              heredocs: &[&str], depth: usize);

    fn fail(&mut self) {}

    fn enter(&mut self, _scope: Scope) {}
    fn leave(&mut self, _scope: Scope) {}

    /// 即将遍历一个函数定义的函数体
    fn function(&mut self, _name: &str) {}
}

/// 递归遍历 AST。
pub(crate) fn walk_program<V: Visitor>(program: &ast::Program, depth: usize, v: &mut V) {
    Walker { v }.program(program, depth);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SubstContext {
    Unquoted,
    DoubleQuoted,
    HereDoc,
}

/// 双引号内反引号（``"`...`"``）反转义：按 POSIX/Bash 规则剥离 `$`、`` ` ``、`\`、以及 `"` 之前的 `\`
/// （`brush-parser 0.5.0` 漏剥了 `\"`），并保留与 `brush-parser` 一致的末尾奇数反斜杠处理。
fn unescape_double_quoted_backtick(raw_body: &str) -> String {
    let mut out = String::with_capacity(raw_body.len());
    let mut chars = raw_body.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&next @ ('$' | '`' | '\\' | '"')) = chars.peek() {
                chars.next();
                out.push(next);
                continue;
            }
        }
        out.push(c);
    }
    if out.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1 {
        out.push('\\');
    }
    out
}

/// 本重定向若是写文件 / 读文件，返回 `(是否写入, 目标词)`。
/// `>& word` 里非纯数字、非 `-` 的 word 是文件名（brush-parser：`>& out.txt` → Duplicate("out.txt")，
/// `2>&1` → Duplicate("1")，`2>&-` → Duplicate("-")）。
fn redirect_target(r: &ast::IoRedirect) -> Option<(bool, &ast::Word)> {
    use ast::{IoFileRedirectKind as K, IoFileRedirectTarget as T, IoRedirect as R};
    let is_file = |w: &ast::Word| {
        !(w.value == "-" || (!w.value.is_empty() && w.value.bytes().all(|b| b.is_ascii_digit())))
    };
    match r {
        R::OutputAndError(w, _) => Some((true, w)),
        R::File(_, kind, target) => match (kind, target) {
            (K::Write | K::Append | K::Clobber | K::ReadAndWrite, T::Filename(w)) => Some((true, w)),
            (K::DuplicateOutput, T::Filename(w) | T::Duplicate(w)) if is_file(w) => Some((true, w)),
            (K::Read, T::Filename(w)) => Some((false, w)),
            (K::DuplicateInput, T::Filename(w) | T::Duplicate(w)) if is_file(w) => Some((false, w)),
            _ => None,
        },
        _ => None,
    }
}

/// 一条简单命令的前缀 / 后缀拆出来的四类东西
#[derive(Default)]
struct Parts {
    words: Vec<ast::Word>,
    writes: Vec<ast::Word>,
    reads: Vec<ast::Word>,
    /// heredoc 正文（存副本；交给访问者时转成 `&str`）
    heredocs: Vec<String>,
}

struct Walker<'a, V> {
    v: &'a mut V,
}

impl<V: Visitor> Walker<'_, V> {
    fn program(&mut self, program: &ast::Program, depth: usize) {
        for cc in &program.complete_commands {
            self.compound_list(cc, depth);
        }
    }

    /// 命令列表：前后顺序执行，共享当前 shell 的状态；`&` 结尾的命令在子 shell 里异步执行
    fn compound_list(&mut self, list: &ast::CompoundList, depth: usize) {
        for item in &list.0 {
            let background = matches!(item.1, ast::SeparatorOperator::Async);
            if background { self.v.enter(Scope::Subshell); }
            self.and_or_list(&item.0, depth);
            if background { self.v.leave(Scope::Subshell); }
        }
    }

    fn and_or_list(&mut self, list: &ast::AndOrList, depth: usize) {
        self.pipeline(&list.first, depth);
        for item in &list.additional {
            match item {
                ast::AndOr::And(p) | ast::AndOr::Or(p) => self.pipeline(p, depth),
            }
        }
    }

    /// 管道：只有一段时在当前 shell 里执行；多段时每一段都在子 shell 里
    fn pipeline(&mut self, pipe: &ast::Pipeline, depth: usize) {
        let subshells = pipe.seq.len() >= 2;
        for cmd in &pipe.seq {
            if subshells { self.v.enter(Scope::Subshell); }
            self.command(cmd, depth);
            if subshells { self.v.leave(Scope::Subshell); }
        }
    }

    fn command(&mut self, cmd: &ast::Command, depth: usize) {
        match cmd {
            ast::Command::Simple(sc) => self.simple_command(sc, depth),
            ast::Command::Compound(cc, redirs) => {
                self.redirects(redirs.as_ref(), depth);
                self.compound_command(cc, depth);
                self.redirect_targets(redirs.as_ref(), depth);
            }
            ast::Command::Function(f) => {
                self.word_substitutions(&f.fname.value, depth);
                self.redirects(f.body.1.as_ref(), depth);
                self.v.function(&f.fname.value);
                self.v.enter(Scope::Function);
                self.compound_command(&f.body.0, depth);
                self.v.leave(Scope::Function);
                self.redirect_targets(f.body.1.as_ref(), depth);
            }
        }
    }

    fn simple_command(&mut self, sc: &ast::SimpleCommand, depth: usize) {
        let mut parts = Parts::default();
        if let Some(prefix) = &sc.prefix {
            for item in &prefix.0 { self.prefix_or_suffix_item(item, depth, false, &mut parts); }
        }
        if let Some(w) = &sc.word_or_name {
            self.word_substitutions(&w.value, depth);
            parts.words.push(w.clone());
        }
        if let Some(suffix) = &sc.suffix {
            for item in &suffix.0 { self.prefix_or_suffix_item(item, depth, true, &mut parts); }
        }
        if !parts.words.is_empty() || !parts.writes.is_empty() || !parts.reads.is_empty() {
            let docs: Vec<&str> = parts.heredocs.iter().map(String::as_str).collect();
            self.v.simple(&parts.words, &parts.writes, &parts.reads, &docs, depth);
        }
    }

    /// 简单命令前缀 / 后缀里的一项。命令词列表 = 命令名 + **后缀**里的词；前缀里的词（目前只有赋值词）
    /// 不进列表——`FOO=1 rm -rf /etc` 的首词必须是 `rm`
    fn prefix_or_suffix_item(&mut self, item: &ast::CommandPrefixOrSuffixItem, depth: usize, suffix: bool, parts: &mut Parts) {
        match item {
            ast::CommandPrefixOrSuffixItem::IoRedirect(r) => {
                if let ast::IoRedirect::HereDocument(_, hd) = r {
                    parts.heredocs.push(hd.doc.value.clone());
                }
                match redirect_target(r) {
                    Some((true, w)) => parts.writes.push(w.clone()),
                    Some((false, w)) => parts.reads.push(w.clone()),
                    None => {}
                }
                self.redirect(r, depth);
            }
            ast::CommandPrefixOrSuffixItem::ProcessSubstitution(_, sub) => {
                self.v.enter(Scope::Subshell);
                self.compound_list(&sub.list, depth);
                self.v.leave(Scope::Subshell);
            }
            ast::CommandPrefixOrSuffixItem::AssignmentWord(a, w) => {
                if suffix { parts.words.push(w.clone()); }
                self.assignment(a, depth);
            }
            ast::CommandPrefixOrSuffixItem::Word(w) => {
                if suffix { parts.words.push(w.clone()); }
                self.word_substitutions(&w.value, depth);
            }
        }
    }

    fn compound_command(&mut self, cc: &ast::CompoundCommand, depth: usize) {
        match cc {
            ast::CompoundCommand::Arithmetic(a) => self.arithmetic_substitutions(&a.expr.value, depth),
            ast::CompoundCommand::ArithmeticForClause(af) => {
                if let Some(init) = &af.initializer { self.arithmetic_substitutions(&init.value, depth); }
                if let Some(cond) = &af.condition { self.arithmetic_substitutions(&cond.value, depth); }
                if let Some(upd) = &af.updater { self.arithmetic_substitutions(&upd.value, depth); }
                self.v.enter(Scope::Loop);
                self.compound_list(&af.body.list, depth);
                self.v.leave(Scope::Loop);
            }
            // 花括号组在当前 shell 里执行：状态直接往下传
            ast::CompoundCommand::BraceGroup(bg) => self.compound_list(&bg.list, depth),
            ast::CompoundCommand::Subshell(sub) => {
                self.v.enter(Scope::Subshell);
                self.compound_list(&sub.list, depth);
                self.v.leave(Scope::Subshell);
            }
            ast::CompoundCommand::ForClause(fc) => {
                if let Some(values) = &fc.values {
                    for w in values { self.word_substitutions(&w.value, depth); }
                }
                self.v.enter(Scope::Loop);
                self.compound_list(&fc.body.list, depth);
                self.v.leave(Scope::Loop);
            }
            ast::CompoundCommand::CaseClause(case) => {
                self.word_substitutions(&case.value.value, depth);
                for item in &case.cases {
                    for pat in &item.patterns { self.word_substitutions(&pat.value, depth); }
                    if let Some(cmd) = &item.cmd { self.branch(cmd, depth); }
                }
            }
            ast::CompoundCommand::IfClause(ic) => {
                self.compound_list(&ic.condition, depth);
                self.branch(&ic.then, depth);
                if let Some(elses) = &ic.elses {
                    for el in elses {
                        if let Some(cond) = &el.condition { self.branch(cond, depth); }
                        self.branch(&el.body, depth);
                    }
                }
            }
            ast::CompoundCommand::WhileClause(wc) | ast::CompoundCommand::UntilClause(wc) => {
                self.v.enter(Scope::Loop);
                self.compound_list(&wc.0, depth);
                self.compound_list(&wc.1.list, depth);
                self.v.leave(Scope::Loop);
            }
            ast::CompoundCommand::Coprocess(cp) => {
                if let Some(name) = &cp.name { self.word_substitutions(&name.value, depth); }
                self.v.enter(Scope::Subshell);
                self.command(&cp.body, depth);
                self.v.leave(Scope::Subshell);
            }
            ast::CompoundCommand::ExtendedTest(et) => self.extended_test(&et.expr, depth),
        }
    }

    /// `if` / `case` 的一个分支
    fn branch(&mut self, list: &ast::CompoundList, depth: usize) {
        self.v.enter(Scope::Branch);
        self.compound_list(list, depth);
        self.v.leave(Scope::Branch);
    }

    fn extended_test(&mut self, expr: &ast::ExtendedTestExpr, depth: usize) {
        use ast::ExtendedTestExpr as E;
        match expr {
            E::And(l, r) | E::Or(l, r) => {
                self.extended_test(l, depth);
                self.extended_test(r, depth);
            }
            E::Not(e) | E::Parenthesized(e) => self.extended_test(e, depth),
            E::UnaryTest(_, w) => self.word_substitutions(&w.value, depth),
            E::BinaryTest(_, l, r) => {
                self.word_substitutions(&l.value, depth);
                self.word_substitutions(&r.value, depth);
            }
        }
    }

    fn redirects(&mut self, redirs: Option<&ast::RedirectList>, depth: usize) {
        if let Some(list) = redirs {
            for r in &list.0 { self.redirect(r, depth); }
        }
    }

    /// 复合命令 / 函数体挂着的重定向：没有自己的命令词，以空词列表交给访问者
    fn redirect_targets(&mut self, redirs: Option<&ast::RedirectList>, depth: usize) {
        let Some(list) = redirs else { return };
        let (mut writes, mut reads) = (Vec::new(), Vec::new());
        for r in &list.0 {
            match redirect_target(r) {
                Some((true, w)) => writes.push(w.clone()),
                Some((false, w)) => reads.push(w.clone()),
                None => {}
            }
        }
        if !writes.is_empty() || !reads.is_empty() {
            self.v.simple(&[], &writes, &reads, &[], depth);
        }
    }

    fn redirect(&mut self, r: &ast::IoRedirect, depth: usize) {
        match r {
            ast::IoRedirect::File(_, _, target) => match target {
                ast::IoFileRedirectTarget::Filename(w) | ast::IoFileRedirectTarget::Duplicate(w) => {
                    self.word_substitutions(&w.value, depth)
                }
                ast::IoFileRedirectTarget::ProcessSubstitution(_, sub) => {
                    self.v.enter(Scope::Subshell);
                    self.compound_list(&sub.list, depth);
                    self.v.leave(Scope::Subshell);
                }
                ast::IoFileRedirectTarget::Fd(_) => {}
            },
            ast::IoRedirect::HereDocument(_, hd) => {
                if hd.requires_expansion {
                    self.heredoc_substitutions(&hd.doc.value, depth)
                }
            }
            ast::IoRedirect::HereString(_, w) | ast::IoRedirect::OutputAndError(w, _) => {
                self.word_substitutions(&w.value, depth)
            }
        }
    }

    fn assignment(&mut self, a: &ast::Assignment, depth: usize) {
        if let ast::AssignmentName::ArrayElementName(_, index) = &a.name {
            self.arithmetic_substitutions(index, depth);
        }
        match &a.value {
            ast::AssignmentValue::Scalar(w) => self.word_substitutions(&w.value, depth),
            ast::AssignmentValue::Array(items) => {
                for (key, val) in items {
                    if let Some(kw) = key { self.arithmetic_substitutions(&kw.value, depth); }
                    self.word_substitutions(&val.value, depth);
                }
            }
        }
    }

    fn word_substitutions(&mut self, raw: &str, depth: usize) {
        if paren_depth(raw) > MAX_PAREN_DEPTH { self.v.fail(); return; }
        match word::parse(raw, &ParserOptions::default()) {
            Ok(pieces) => self.pieces(raw, &pieces, depth, SubstContext::Unquoted),
            Err(_) => self.v.fail(),
        }
    }

    fn heredoc_substitutions(&mut self, raw: &str, depth: usize) {
        if paren_depth(raw) > MAX_PAREN_DEPTH { self.v.fail(); return; }
        match word::parse_heredoc(raw, &ParserOptions::default()) {
            Ok(pieces) => self.pieces(raw, &pieces, depth, SubstContext::HereDoc),
            Err(_) => self.v.fail(),
        }
    }

    fn arithmetic_substitutions(&mut self, raw: &str, depth: usize) {
        if raw.is_empty() { return; }
        if paren_depth(raw) > MAX_PAREN_DEPTH { self.v.fail(); return; }
        match word::parse_double_quoted_text(
            raw,
            word::DoubleQuotedTextKind::WordInHereDocOrPrompt,
            &ParserOptions::default(),
        ) {
            Ok(pieces) => self.pieces(raw, &pieces, depth, SubstContext::HereDoc),
            Err(_) => self.v.fail(),
        }
    }

    fn param_subword(&mut self, raw: &str, depth: usize, ctx: SubstContext) {
        if raw.is_empty() { return; }
        if paren_depth(raw) > MAX_PAREN_DEPTH { self.v.fail(); return; }
        let opts = ParserOptions::default();
        let parsed = match ctx {
            SubstContext::Unquoted => word::parse(raw, &opts),
            SubstContext::DoubleQuoted => {
                word::parse_double_quoted_text(raw, word::DoubleQuotedTextKind::WordInDoubleQuotes, &opts)
            }
            SubstContext::HereDoc => {
                word::parse_double_quoted_text(raw, word::DoubleQuotedTextKind::WordInHereDocOrPrompt, &opts)
            }
        };
        match parsed {
            Ok(pieces) => self.pieces(raw, &pieces, depth, ctx),
            Err(_) => self.v.fail(),
        }
    }

    fn pieces(&mut self, source: &str, pieces: &[word::WordPieceWithSource], depth: usize, ctx: SubstContext) {
        for p in pieces {
            match &p.piece {
                word::WordPiece::Text(_)
                | word::WordPiece::SingleQuotedText(_)
                | word::WordPiece::AnsiCQuotedText(_)
                | word::WordPiece::EscapeSequence(_)
                | word::WordPiece::TildeExpansion(_) => {}
                word::WordPiece::DoubleQuotedSequence(inner)
                | word::WordPiece::GettextDoubleQuotedSequence(inner) => {
                    self.pieces(source, inner, depth, SubstContext::DoubleQuoted)
                }
                word::WordPiece::ParameterExpansion(expr) => self.param_expr(expr, depth, ctx),
                word::WordPiece::CommandSubstitution(src) => self.nested_script(src, depth),
                word::WordPiece::BackquotedCommandSubstitution(src) => {
                    if ctx == SubstContext::DoubleQuoted {
                        if let Some(raw_body) = source
                            .get(p.start_index..p.end_index)
                            .and_then(|s| s.strip_prefix('`'))
                            .and_then(|s| s.strip_suffix('`'))
                        {
                            self.nested_script(&unescape_double_quoted_backtick(raw_body), depth)
                        } else {
                            self.nested_script(src, depth)
                        }
                    } else {
                        self.nested_script(src, depth)
                    }
                }
                word::WordPiece::ArithmeticExpression(expr) => {
                    self.arithmetic_substitutions(&expr.value, depth)
                }
            }
        }
    }

    fn parameter(&mut self, param: &word::Parameter, depth: usize) {
        match param {
            word::Parameter::NamedWithIndex { index, .. } => self.arithmetic_substitutions(index, depth),
            word::Parameter::Positional(_)
            | word::Parameter::Special(_)
            | word::Parameter::Named(_)
            | word::Parameter::NamedWithAllIndices { .. } => {}
        }
    }

    fn param_expr(&mut self, expr: &word::ParameterExpr, depth: usize, ctx: SubstContext) {
        use word::ParameterExpr as P;
        match expr {
            P::Parameter { parameter, .. }
            | P::ParameterLength { parameter, .. }
            | P::Transform { parameter, .. } => self.parameter(parameter, depth),
            P::UseDefaultValues { parameter, default_value: sub, .. }
            | P::AssignDefaultValues { parameter, default_value: sub, .. }
            | P::IndicateErrorIfNullOrUnset { parameter, error_message: sub, .. }
            | P::UseAlternativeValue { parameter, alternative_value: sub, .. }
            | P::RemoveSmallestSuffixPattern { parameter, pattern: sub, .. }
            | P::RemoveLargestSuffixPattern { parameter, pattern: sub, .. }
            | P::RemoveSmallestPrefixPattern { parameter, pattern: sub, .. }
            | P::RemoveLargestPrefixPattern { parameter, pattern: sub, .. }
            | P::UppercaseFirstChar { parameter, pattern: sub, .. }
            | P::UppercasePattern { parameter, pattern: sub, .. }
            | P::LowercaseFirstChar { parameter, pattern: sub, .. }
            | P::LowercasePattern { parameter, pattern: sub, .. } => {
                self.parameter(parameter, depth);
                if let Some(s) = sub { self.param_subword(s, depth, ctx); }
            }
            P::ReplaceSubstring { parameter, pattern, replacement, .. } => {
                self.parameter(parameter, depth);
                self.param_subword(pattern, depth, ctx);
                if let Some(rep) = replacement { self.param_subword(rep, depth, ctx); }
            }
            P::Substring { parameter, offset, length, .. } => {
                self.parameter(parameter, depth);
                self.arithmetic_substitutions(&offset.value, depth);
                if let Some(len) = length { self.arithmetic_substitutions(&len.value, depth); }
            }
            P::VariableNames { .. } | P::MemberKeys { .. } => {}
        }
    }

    /// 词内 / 重定向内的嵌套脚本（命令替换、反引号、进程替换里的命令）：在子 shell 里运行
    fn nested_script(&mut self, src: &str, depth: usize) {
        if src.trim().is_empty() { return; }
        if depth >= MAX_RECURSION_DEPTH { self.v.fail(); return; }
        match parse_bash(src) {
            Ok(prog) => {
                self.v.enter(Scope::Subshell);
                self.program(&prog, depth + 1);
                self.v.leave(Scope::Subshell);
            }
            Err(_) => self.v.fail(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx() -> Value {
        json!({
            "home_dir": "/home/alice",
            "live_cwd": "/work/proj",
        })
    }

    fn win_ctx() -> Value {
        json!({
            "home_dir": r"C:\Users\cd",
            "live_cwd": r"C:\Users\cd\proj",
        })
    }

    /// 记录访问器看到的全部简单命令与失败次数
    #[derive(Default)]
    struct Collector {
        /// (命令词, 写入重定向目标, 读取重定向目标, heredoc 正文, depth)
        seen: Vec<(Vec<String>, Vec<String>, Vec<String>, Vec<String>, usize)>,
        fails: usize,
    }

    impl Visitor for Collector {
        fn simple(&mut self, words: &[ast::Word], writes: &[ast::Word], reads: &[ast::Word],
                  heredocs: &[&str], depth: usize) {
            let v = |ws: &[ast::Word]| ws.iter().map(|w| w.value.clone()).collect::<Vec<_>>();
            self.seen.push((v(words), v(writes), v(reads),
                heredocs.iter().map(|s| s.to_string()).collect(), depth));
        }
        fn fail(&mut self) { self.fails += 1; }
    }

    /// 解析并收集全部被访问到的简单命令：(失败次数, [(命令词, depth)])
    fn collect_simple(cmd: &str) -> (usize, Vec<(Vec<String>, usize)>) {
        let prog = parse_bash(cmd).unwrap_or_else(|e| panic!("parse failed for {cmd:?}: {e}"));
        let mut c = Collector::default();
        walk_program(&prog, 0, &mut c);
        (c.fails, c.seen.iter().map(|(w, _, _, _, d)| (w.clone(), *d)).collect())
    }

    /// 只要某条简单命令首词求值后等于 "rm" 就记一次命中
    struct Rm { ctx: Value, hit: bool }

    impl Visitor for Rm {
        fn simple(&mut self, words: &[ast::Word], _: &[ast::Word], _: &[ast::Word], _: &[&str], _: usize) {
            if let Some(head) = words.first().and_then(|w| eval_word(&w.value, &self.ctx).ok().flatten()) {
                if head == "rm" { self.hit = true; }
            }
        }
    }

    fn judge_rm(cmd: &str) -> bool {
        let prog = parse_bash(cmd).unwrap_or_else(|e| panic!("parse failed for {cmd:?}: {e}"));
        let mut r = Rm { ctx: ctx(), hit: false };
        walk_program(&prog, 0, &mut r);
        r.hit
    }

    #[test]
    fn parse_bash_accepts_valid_and_rejects_malformed() {
        assert!(parse_bash("ls -la").is_ok());
        assert!(parse_bash("true & rm -rf /etc").is_ok());
        assert!(parse_bash("if false; then true; else rm -rf /etc; fi").is_ok());
        assert!(parse_bash("   ").is_ok());

        // 零文本改写：任何词法/语法错误必须返回 Err
        for bad in [
            r#"rm -rf "/etc"#,
            "rm -rf '/etc",
            r"rm -rf c:\",
            r#"rm -rf "c:\""#,
            "rm -rf /etc |",
            "else rm -rf /etc",
            "elif rm -rf /etc; then echo; fi",
            "if true; then echo hi",
        ] {
            assert!(parse_bash(bad).is_err(), "expected parse error for {bad:?}");
        }
    }

    #[test]
    fn eval_word_git_bash_backslash_six_forms() {
        let c = json!({});
        // 1. 未引号单反斜杠：Bash 吃掉 \
        assert_eq!(eval_word(r"c:\Users", &c), Ok(Some("c:Users".into())));
        // 2. 未引号双反斜杠：还原为单个 \
        assert_eq!(eval_word(r"c:\\Users", &c), Ok(Some(r"c:\Users".into())));
        // 3. 单引号：字面保留 \
        assert_eq!(eval_word(r"'c:\Users'", &c), Ok(Some(r"c:\Users".into())));
        // 4. 双引号：\U 非特殊转义，字面保留 \
        assert_eq!(eval_word(r#""c:\Users""#, &c), Ok(Some(r"c:\Users".into())));
        // 5. 正斜杠
        assert_eq!(eval_word("c:/Users", &c), Ok(Some("c:/Users".into())));
        // 6. 双正斜杠
        assert_eq!(eval_word("c://users", &c), Ok(Some("c://users".into())));

        // 盘符根合法写法
        assert_eq!(eval_word(r"'c:\'", &c), Ok(Some(r"c:\".into())));
        assert_eq!(eval_word(r#""c:\\""#, &c), Ok(Some(r"c:\".into())));
        assert_eq!(eval_word(r"c:\\", &c), Ok(Some(r"c:\".into())));
        assert_eq!(eval_word("c:/", &c), Ok(Some("c:/".into())));
    }

    #[test]
    fn eval_word_quotes_escapes_and_literal_dollar() {
        let c = ctx();
        assert_eq!(eval_word("/e't'c", &c), Ok(Some("/etc".into())));
        assert_eq!(eval_word(r"/\etc", &c), Ok(Some("/etc".into())));
        assert_eq!(eval_word(r"\rm", &c), Ok(Some("rm".into())));
        assert_eq!(eval_word("'/etc/my dir'", &c), Ok(Some("/etc/my dir".into())));
        // 单引号内字面 $ 必须保留为静态文本，不得误判动态
        assert_eq!(eval_word("'/etc/foo$bar'", &c), Ok(Some("/etc/foo$bar".into())));
        assert_eq!(eval_word("'$HOME'", &c), Ok(Some("$HOME".into())));
        assert_eq!(eval_word(r"\$HOME", &c), Ok(Some("$HOME".into())));
        assert_eq!(eval_word(r#""\$HOME""#, &c), Ok(Some("$HOME".into())));
        assert_eq!(eval_word(r#""a\"b""#, &c), Ok(Some("a\"b".into())));
        assert_eq!(eval_word(r#"$"hello""#, &c), Ok(Some("hello".into())));
        assert_eq!(eval_word("''", &c), Ok(Some(String::new())));
        assert_eq!(eval_word(r#""""#, &c), Ok(Some(String::new())));
    }

    #[test]
    fn eval_word_ansi_c_quoting_complete() {
        let c = json!({});
        assert_eq!(eval_word(r"$'\x72\x6d'", &c), Ok(Some("rm".into())));
        assert_eq!(eval_word(r"$'\x7g'", &c), Ok(Some("\x07g".into())));
        assert_eq!(eval_word(r"$'\162\155'", &c), Ok(Some("rm".into())));
        assert_eq!(eval_word(r"$'\077'", &c), Ok(Some("?".into())));
        assert_eq!(eval_word(r"$'\08'", &c), Ok(Some(String::new())));
        assert_eq!(eval_word(r"$'\u0072\U0000006d'", &c), Ok(Some("rm".into())));
        assert_eq!(eval_word(r"$'\u4e2d'", &c), Ok(Some("中".into())));
        assert_eq!(
            eval_word(r#"$'\a\b\e\E\f\n\r\t\v\\\'\"\?'"#, &c),
            Ok(Some("\x07\x08\x1b\x1b\x0c\n\r\t\x0b\\'\"?".into()))
        );
        // 多字节 UTF-8 \xHH 序列按原始字节拼装后还原
        assert_eq!(eval_word(r"$'\xe4\xb8\xad'", &c), Ok(Some("中".into())));
        // \cX 控制字符（含 \c? = 0x7f 与 \c\\ = 0x1c 单字节）
        assert_eq!(eval_word(r"$'\cC\cc\cA'", &c), Ok(Some("\x03\x03\x01".into())));
        assert_eq!(eval_word(r"$'\c?'", &c), Ok(Some("\x7f".into())));
        assert_eq!(eval_word(r"$'\c\\'", &c), Ok(Some("\x1c".into())));
        assert_eq!(eval_word(r"$'\c\\a'", &c), Ok(Some("\x1ca".into())));
        // NUL 字节立即截断当前 $'...' 片段（防 $'rm\x00safe' / $'/\x00/../safe' 绕过），后续拼接片段照常追加
        assert_eq!(eval_word(r"$'\c?\c@\400'", &c), Ok(Some("\x7f".into())));
        assert_eq!(eval_word(r"$'rm\x00safe'", &c), Ok(Some("rm".into())));
        assert_eq!(eval_word(r"$'/\x00/../work/proj/safe'", &c), Ok(Some("/".into())));
        assert_eq!(eval_word(r"$'ab\c cd'", &c), Ok(Some("ab".into())));
        assert_eq!(eval_word(r"$'ab\u0000cd'", &c), Ok(Some("ab".into())));
        assert_eq!(eval_word(r"$'ab\U00000000cd'", &c), Ok(Some("ab".into())));
        assert_eq!(eval_word(r"$'ab\400cd'", &c), Ok(Some("ab".into())));
        assert_eq!(eval_word(r"$'ab\c@cd'", &c), Ok(Some("ab".into())));
        assert_eq!(eval_word(r"$'rm\x00ignored'tail", &c), Ok(Some("rmtail".into())));
        // 无效 Unicode 码位不 panic，原样保留
        assert_eq!(eval_word(r"$'\uD800'", &c), Ok(Some(r"\uD800".into())));
        assert_eq!(eval_word(r"$'\U00110000'", &c), Ok(Some(r"\U00110000".into())));
        // 未知转义与缺十六进制位的 \x 原样保留
        assert_eq!(eval_word(r"$'\z'", &c), Ok(Some(r"\z".into())));
        assert_eq!(eval_word(r"$'\xz'", &c), Ok(Some(r"\xz".into())));
        assert_eq!(eval_word(r"$'\uz'", &c), Ok(Some(r"\uz".into())));
    }

    #[test]
    fn eval_word_tilde_and_parameter_expansion() {
        let c = ctx();
        let empty = json!({});

        assert_eq!(eval_word("~", &c), Ok(Some("/home/alice".into())));
        assert_eq!(eval_word("~/sub", &c), Ok(Some("/home/alice/sub".into())));
        assert_eq!(eval_word("~+", &c), Ok(Some("/work/proj".into())));
        assert_eq!(eval_word("~+/sub", &c), Ok(Some("/work/proj/sub".into())));
        // 缺失或空字符串上下文 → 动态未知
        assert_eq!(eval_word("~", &empty), Ok(None));
        assert_eq!(eval_word("~+", &empty), Ok(None));
        assert_eq!(eval_word("~", &json!({"home_dir": ""})), Ok(None));
        assert_eq!(eval_word("~+", &json!({"live_cwd": ""})), Ok(None));
        // 未知用户 / 旧 cwd / 目录栈 → 动态未知
        assert_eq!(eval_word("~root", &c), Ok(None));
        assert_eq!(eval_word("~root/file", &c), Ok(None));
        assert_eq!(eval_word("~-", &c), Ok(None));
        assert_eq!(eval_word("~+1", &c), Ok(None));
        // 引号或转义后的 ~ 不展开
        assert_eq!(eval_word("'~'", &c), Ok(Some("~".into())));
        assert_eq!(eval_word(r#""~""#, &c), Ok(Some("~".into())));
        assert_eq!(eval_word(r"\~", &c), Ok(Some("~".into())));

        // HOME / USERPROFILE（含花括号形式）
        assert_eq!(eval_word("$HOME", &c), Ok(Some("/home/alice".into())));
        assert_eq!(eval_word("${HOME}", &c), Ok(Some("/home/alice".into())));
        assert_eq!(eval_word(r#""$HOME/sub""#, &c), Ok(Some("/home/alice/sub".into())));
        assert_eq!(eval_word(r#""${HOME}/sub""#, &c), Ok(Some("/home/alice/sub".into())));
        assert_eq!(eval_word("$USERPROFILE", &win_ctx()), Ok(Some(r"C:\Users\cd".into())));
        assert_eq!(eval_word("${USERPROFILE}", &win_ctx()), Ok(Some(r"C:\Users\cd".into())));
        assert_eq!(eval_word("$HOME", &empty), Ok(None));

        // 间接引用、默认值、未知变量、命令替换、算术展开 → Ok(None)
        assert_eq!(eval_word("${!HOME}", &c), Ok(None));
        assert_eq!(eval_word("${HOME:-/tmp}", &c), Ok(None));
        assert_eq!(eval_word("$UNKNOWN", &c), Ok(None));
        assert_eq!(eval_word("$(echo rm)", &c), Ok(None));
        assert_eq!(eval_word("`echo rm`", &c), Ok(None));
        assert_eq!(eval_word("$((1+2))", &c), Ok(None));

        // 词法解析失败 → Err(())
        assert_eq!(eval_word("'unclosed", &c), Err(()));
        assert_eq!(eval_word("\"unclosed", &c), Err(()));
        assert_eq!(eval_word("$(unclosed", &c), Err(()));
    }

    #[test]
    fn eval_word_for_script_preserves_unknown_and_replaces_dynamic() {
        let c = ctx();
        // 已知变量/波浪号原样展开（Windows 路径不做 win_to_bash）
        assert_eq!(eval_word_for_script(r#""rm -rf $HOME""#, &c), Ok("rm -rf /home/alice".into()));
        assert_eq!(eval_word_for_script(r#""rm -rf ${HOME}""#, &c), Ok("rm -rf /home/alice".into()));
        assert_eq!(
            eval_word_for_script(r#""rm -rf $HOME""#, &win_ctx()),
            Ok(r"rm -rf C:\Users\cd".into())
        );
        assert_eq!(
            eval_word_for_script(r#""rm -rf $USERPROFILE""#, &win_ctx()),
            Ok(r"rm -rf C:\Users\cd".into())
        );
        assert_eq!(eval_word_for_script("~/run.sh", &win_ctx()), Ok(r"C:\Users\cd/run.sh".into()));
        assert_eq!(eval_word_for_script("~+/run.sh", &win_ctx()), Ok(r"C:\Users\cd\proj/run.sh".into()));
        // 单引号内的 $HOME 原样保留供内层 shell 展开
        assert_eq!(eval_word_for_script("'rm -rf $HOME'", &c), Ok("rm -rf $HOME".into()));
        // 未知变量与未知 ~ 保留原切片
        assert_eq!(
            eval_word_for_script(r#""rm -rf $UNKNOWN; rm -rf /etc""#, &c),
            Ok("rm -rf $UNKNOWN; rm -rf /etc".into())
        );
        assert_eq!(
            eval_word_for_script(r#""echo ${FOO:-bar}""#, &c),
            Ok("echo ${FOO:-bar}".into())
        );
        assert_eq!(eval_word_for_script("~root/script.sh", &c), Ok("~root/script.sh".into()));
        assert_eq!(eval_word_for_script(r#""rm -rf $HOME""#, &json!({})), Ok("rm -rf $HOME".into()));
        // 命令替换与算术展开替换为中性占位词
        assert_eq!(
            eval_word_for_script(r#""echo $(id); rm -rf /etc""#, &c),
            Ok("echo __SWLM_DYNAMIC__; rm -rf /etc".into())
        );
        assert_eq!(
            eval_word_for_script(r#""echo `id`; rm -rf /etc""#, &c),
            Ok("echo __SWLM_DYNAMIC__; rm -rf /etc".into())
        );
        assert_eq!(
            eval_word_for_script(r#""echo $((1+2)); rm -rf /etc""#, &c),
            Ok("echo __SWLM_DYNAMIC__; rm -rf /etc".into())
        );
        // 词法解析失败 → Err(())
        assert_eq!(eval_word_for_script("'unclosed", &c), Err(()));
    }

    #[test]
    fn walk_program_basic_separators_escaped_quotes_and_redirects() {
        // 单 & 后台执行
        let (fails, seen) = collect_simple("true & rm -rf /etc");
        assert_eq!(fails, 0);
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].0, vec!["true"]);
        assert_eq!(seen[1].0, vec!["rm", "-rf", "/etc"]);

        // 转义引号不吞分号
        let (_, seen) = collect_simple(r#"echo "a\""; rm -rf /etc"#);
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].0, vec!["rm", "-rf", "/etc"]);

        let (_, seen) = collect_simple(r#"echo \"; rm -rf /etc"#);
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1].0, vec!["rm", "-rf", "/etc"]);

        // 前置与中置重定向被 AST 剥离，不污染命令词列表
        let (_, seen) = collect_simple(">/dev/null rm -rf /etc");
        assert_eq!(seen, vec![(vec!["rm".into(), "-rf".into(), "/etc".into()], 0)]);

        let (_, seen) = collect_simple("2>&1 rm -rf /etc");
        assert_eq!(seen, vec![(vec!["rm".into(), "-rf".into(), "/etc".into()], 0)]);

        let (_, seen) = collect_simple("git >/dev/null push --force origin main");
        assert_eq!(
            seen,
            vec![(vec!["git".into(), "push".into(), "--force".into(), "origin".into(), "main".into()], 0)]
        );

        // 前缀赋值被剥离，不混入命令词
        let (_, seen) = collect_simple("FOO=1 BAR=2 rm -rf /etc");
        assert_eq!(seen, vec![(vec!["rm".into(), "-rf".into(), "/etc".into()], 0)]);
    }

    #[test]
    fn walk_program_heredoc_quoted_vs_expanding() {
        // 引用型 heredoc（<<'EOF' / <<-'EOF' / <<"EOF"）正文是纯数据，不触发执行
        let (_, seen) = collect_simple("cat <<'EOF'\nrm -rf /etc\n$(rm -rf /etc)\nEOF");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, vec!["cat"]);

        let (_, seen) = collect_simple("cat <<-'EOF'\n\t$(rm -rf /etc)\nEOF");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, vec!["cat"]);

        let (_, seen) = collect_simple("cat <<\"EOF\"\n$(rm -rf /etc)\nEOF");
        assert_eq!(seen.len(), 1);

        // 展开型 heredoc：普通文本行不执行，但其中的 $(...) / `...` 会执行
        let (_, seen) = collect_simple("cat <<EOF\nrm -rf /etc\nEOF");
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, vec!["cat"]);

        assert!(judge_rm("cat <<EOF\nline1\n$(rm -rf /etc)\nEOF"));
        assert!(judge_rm("cat <<-EOF\n\t$(rm -rf /etc)\nEOF"));
        assert!(judge_rm("cat <<EOF\n`rm -rf /etc`\nEOF"));
        assert!(judge_rm("cat <<EOF\n${X:-$(rm -rf /etc)}\nEOF"));
    }

    /// heredoc 正文会交给访问者(`bash <<EOF` 直喂 shell 时正文就是脚本,调用方据此递归解析)。
    #[test]
    fn on_simple_receives_heredoc_docs_of_its_command() {
        fn collect(cmd: &str) -> Vec<(Vec<String>, Vec<String>)> {
            let prog = parse_bash(cmd).unwrap();
            let mut c = Collector::default();
            walk_program(&prog, 0, &mut c);
            c.seen.iter().map(|(w, _, _, hd, _)| (w.clone(), hd.clone())).collect()
        }
        assert_eq!(collect("bash <<'EOF'\nrm -rf /etc\nEOF"),
            vec![(vec!["bash".to_string()], vec!["rm -rf /etc\n".to_string()])]);
        // 引用型与展开型都在列;没有 heredoc 的命令收到空列表
        let seen = collect("cat <<-'EOF'\n\tx\nEOF\necho hi <<EOF\n$(id)\nEOF");
        assert_eq!(seen.len(), 3);
        // <<-'EOF' 的行首制表符按 Bash 语义被剥掉(实测 brush-parser 正文即 "x\n")
        assert_eq!(seen[0], (vec!["cat".to_string()], vec!["x\n".to_string()]));
        // 顺序:嵌套替换先于外层命令(遍历器先访问嵌套、后调用外层的 simple)
        assert_eq!(seen[1], (vec!["id".to_string()], vec![]));
        assert_eq!(seen[2], (vec!["echo".to_string(), "hi".to_string()], vec!["$(id)\n".to_string()]));
    }

    /// 超深括号嵌套会让 brush 的递归下降栈溢出(= 进程 abort,实测 ~1500 层起):
    /// 解析入口按 MAX_PAREN_DEPTH 拒绝。单引号内括号是字面量不计;双引号内的 `$(…)` 是真实
    /// 执行的命令替换、brush 会递归下降进去,同样计深(P1-1)。
    #[test]
    fn pathological_paren_nesting_is_rejected_not_overflowed() {
        let deep = format!("{}echo hi{}", "(".repeat(MAX_PAREN_DEPTH + 1), ")".repeat(MAX_PAREN_DEPTH + 1));
        assert!(parse_bash(&deep).is_err());
        let ok = format!("{}echo hi{}", "(".repeat(MAX_PAREN_DEPTH - 1), ")".repeat(MAX_PAREN_DEPTH - 1));
        assert!(parse_bash(&ok).is_ok());
        // 单引号里的括号不计深度(纯字面量,brush 不会为它们递归)
        let quoted = format!("echo '{}'", "(".repeat(MAX_PAREN_DEPTH + 1));
        assert!(parse_bash(&quoted).is_ok());
        // 双引号内 $(…) 的深括号同样要拦:藏进 "$(((…)))" 的深括号曾绕过护栏直达 brush
        // 递归下降(栈溢出 abort,P1-1);brush 自身极限 ~1500 层,此处用护栏上限即触发
        let dq = format!("echo \"$({}echo hi{})\"",
            "(".repeat(MAX_PAREN_DEPTH + 1), ")".repeat(MAX_PAREN_DEPTH + 1));
        assert!(parse_bash(&dq).is_err());
        // 双引号内少量括号(字面量或常规命令替换)照常放行
        assert!(parse_bash(r#"echo "a(b)c""#).is_ok());
        assert!(parse_bash(r#"echo "$(echo hi)""#).is_ok());
        // walk 内部的词级 / 参数展开 / heredoc / 算术解析入口同样按 MAX_PAREN_DEPTH 设防
        // (防御纵深:本扫描器与 Bash 引号状态有出入时由内层入口兜底;公开入口只有 parse_bash,
        // 程序级扫描必然先看到词内括号,故内层入口的分支无法从外部构造,靠代码评审覆盖)
    }

    #[test]
    fn walk_program_substitutions_and_assignments() {
        for cmd in [
            "echo $(rm -rf /etc)",
            "echo `rm -rf /etc`",
            r#"echo "$(rm -rf /etc)""#,
            "X=$(rm -rf /etc)",
            "X=$(rm -rf /etc) echo ok",
            "a=($(rm -rf /etc))",
            "a=([$(rm -rf /etc)]=1)",
            "a[$(rm -rf /etc)]=1",
            "declare -a a=($(rm -rf /etc))",
            "declare -A a=([$(rm -rf /etc)]=1)",
            "echo hi > $(rm -rf /etc)",
            "echo hi &> $(rm -rf /etc)",
            "cat <<< $(rm -rf /etc)",
            "cat <(rm -rf /etc)",
            "tee >(rm -rf /etc)",
            "cat < <(rm -rf /etc)",
            // ParameterExpr 全部携带子串/下标/算术的变体
            "echo ${X:-$(rm -rf /etc)}",
            "echo ${X:=$(rm -rf /etc)}",
            "echo ${X:?$(rm -rf /etc)}",
            "echo ${X:+$(rm -rf /etc)}",
            "echo ${X#$(rm -rf /etc)}",
            "echo ${X##$(rm -rf /etc)}",
            "echo ${X%$(rm -rf /etc)}",
            "echo ${X%%$(rm -rf /etc)}",
            "echo ${X/$(rm -rf /etc)/y}",
            "echo ${X/a/$(rm -rf /etc)}",
            "echo ${X^$(rm -rf /etc)}",
            "echo ${X^^$(rm -rf /etc)}",
            "echo ${X,$(rm -rf /etc)}",
            "echo ${X,,$(rm -rf /etc)}",
            "echo ${arr[$(rm -rf /etc)]}",
            "echo ${X:$(rm -rf /etc):1}",
            "echo ${X:0:$(rm -rf /etc)}",
            // 双引号内 "${X:-'$(...)'}" 的单引号是字面量，Bash 仍会执行内部 $(...)
            r#"echo "${X:-'$(rm -rf /etc)'}""#,
            // 算术展开与算术命令
            "echo $(( $(rm -rf /etc) + 1 ))",
            "(( $(rm -rf /etc) + 1 ))",
            "for ((i=$(rm -rf /etc); i<1; i++)); do echo $i; done",
            "for ((i=0; i<$(rm -rf /etc); i++)); do echo $i; done",
            "for ((i=0; i<1; i+=$(rm -rf /etc))); do echo $i; done",
        ] {
            assert!(judge_rm(cmd), "expected rm for {cmd:?}");
        }

        // 未双引号包裹的 ${X:-'$(...)'} 中单引号阻止命令替换执行
        assert!(!judge_rm("echo ${X:-'$(rm -rf /etc)'}"));
    }

    #[test]
    fn walk_program_double_quoted_backtick_unescapes_quotes() {
        let c = ctx();
        // 双引号内反引号中的 \" 在 GNU Bash 中反转义为 "，内层 SimpleCommand 必须正确还原命令名与路径
        for (cmd, expected_args) in [
            (r#"echo "`\"rm\" -rf /etc`""#, vec!["rm", "-rf", "/etc"]),
            (r#"echo "`rm -rf \"/etc\"`""#, vec!["rm", "-rf", "/etc"]),
            (r#"echo $"`\"rm\" -rf /etc`""#, vec!["rm", "-rf", "/etc"]),
            (r#"echo "${X:-`\"rm\" -rf \"/etc\"`}""#, vec!["rm", "-rf", "/etc"]),
        ] {
            let (fails, seen) = collect_simple(cmd);
            assert_eq!(fails, 0, "unexpected failure for {cmd:?}");
            let inner_eval: Vec<Option<String>> = seen
                .iter()
                .find(|(_, depth)| *depth == 1)
                .unwrap_or_else(|| panic!("expected inner depth=1 command for {cmd:?}, got {seen:?}"))
                .0
                .iter()
                .map(|w| eval_word(w, &c).unwrap())
                .collect();
            let expected: Vec<Option<String>> = expected_args.into_iter().map(|s| Some(s.into())).collect();
            assert_eq!(inner_eval, expected, "for {cmd:?}");
            assert!(judge_rm(cmd), "expected Block for {cmd:?}");
        }

        // 未双引号包裹的反引号中 \" 不反转义（词首保留字面引号，不误识别为 rm）
        assert!(!judge_rm(r#"echo `\"rm\" -rf /etc`"#));
        // ANSI-C NUL 截断命令名同样必须命中 rm
        assert!(judge_rm(r"$'rm\x00safe' -rf /etc"));
    }

    #[test]
    fn walk_program_covers_all_compound_commands_and_functions() {
        for cmd in [
            "{ rm -rf /etc; }",
            "{ echo ok; } > $(rm -rf /etc)",
            "(rm -rf /etc)",
            "if rm -rf /etc; then echo ok; fi",
            "if true; then rm -rf /etc; fi",
            "if false; then true; elif rm -rf /etc; then echo ok; fi",
            "if false; then true; elif false; then true; else rm -rf /etc; fi",
            "while rm -rf /etc; do echo ok; done",
            "while false; do rm -rf /etc; done",
            "until rm -rf /etc; do echo ok; done",
            "until true; do rm -rf /etc; done",
            "for x in $(rm -rf /etc); do echo $x; done",
            "for x in a b; do rm -rf /etc; done",
            "case $(rm -rf /etc) in a) echo ok;; esac",
            "case x in $(rm -rf /etc)) echo ok;; esac",
            "case x in a) rm -rf /etc;; esac",
            "coproc { rm -rf /etc; }",
            "coproc myproc { rm -rf /etc; }",
            "[[ $(rm -rf /etc) == x ]]",
            "[[ -n $(rm -rf /etc) ]]",
            "[[ ! ( a == b || $(rm -rf /etc) == c ) ]]",
            "f() { rm -rf /etc; }",
            "f() { echo ok; } > $(rm -rf /etc)",
        ] {
            assert!(judge_rm(cmd), "expected Block for {cmd:?}");
        }
    }

    #[test]
    fn walk_program_nested_checked_before_outer_and_block_short_circuits() {
        // 模拟外层对 echo 不感兴趣：先访问嵌套的 rm（depth 1），再访问外层 echo；访问者能看到全部命令
        let prog = parse_bash("echo $(rm -rf /etc); echo after").unwrap();
        let mut c = Collector::default();
        walk_program(&prog, 0, &mut c);
        assert_eq!(c.fails, 0);
        assert_eq!(c.seen.iter().map(|(w, _, _, _, d)| (w[0].clone(), *d)).collect::<Vec<_>>(),
            [("rm".to_string(), 1), ("echo".to_string(), 0), ("echo".to_string(), 0)]);
        assert_eq!(c.seen[0].0, ["rm", "-rf", "/etc"]);
    }

    #[test]
    fn walk_program_depth_limit_sibling_vs_nested_and_precedence() {
        // 5 个并列同级 $(echo ok) 全在 depth=1，不得触发上限
        let (fails, seen) = collect_simple(
            "echo $(echo ok) $(echo ok) $(echo ok) $(echo ok) $(echo ok)",
        );
        assert_eq!(fails, 0);
        let depths: Vec<usize> = seen.iter().map(|(_, d)| *d).collect();
        assert_eq!(depths, vec![1, 1, 1, 1, 1, 0]);

        // 4 层嵌套（depth 0 -> 1 -> 2 -> 3 -> 4）仍在 MAX_RECURSION_DEPTH=4 内
        let (fails, seen) = collect_simple("echo $(echo $(echo $(echo $(echo ok))))");
        assert_eq!(fails, 0);
        assert!(seen.iter().any(|(_, d)| *d == MAX_RECURSION_DEPTH));

        // 5 层嵌套超过 MAX_RECURSION_DEPTH=4 → 通知访问者"无法判定"，遍历不中断
        let prog = parse_bash("echo $(echo $(echo $(echo $(echo $(echo ok)))))").unwrap();
        let mut c = Collector::default();
        walk_program(&prog, 0, &mut c);
        assert_eq!(c.fails, 1);

        // 内层命令替换语法错误 → 同样通知"无法判定"
        let prog = parse_bash("echo $(if true; then)").unwrap();
        let mut c = Collector::default();
        walk_program(&prog, 0, &mut c);
        assert_eq!(c.fails, 1);

        // 前面分支超深度时不影响后面：rm 仍然被访问到
        assert!(judge_rm("echo $(echo $(echo $(echo $(echo $(echo ok))))); rm -rf /etc"));
        assert!(judge_rm("rm -rf /etc $(if true; then)"));
    }

    /// 写入 / 读取重定向的目标词经 `writes` / `reads` 交给访问者:写、追加、clobber、`<>`、`&>`、`&>>`、
    /// `>& file` 算写;`<`、`<& word` 算读;fd 复制与关闭、here-string、进程替换不算。
    /// 裸 `> ~/x` 的重定向在 prefix 里(词列表为空);复合命令 / 函数体挂着的重定向以空词列表调用。
    #[test]
    fn on_simple_receives_write_redirect_targets() {
        fn collect(cmd: &str) -> Vec<(Vec<String>, Vec<String>, Vec<String>)> {
            let prog = parse_bash(cmd).unwrap();
            let mut c = Collector::default();
            walk_program(&prog, 0, &mut c);
            c.seen.iter().map(|(w, wr, rd, _, _)| (w.clone(), wr.clone(), rd.clone())).collect()
        }
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(collect("echo hi > a.txt 2>> b.txt >| c.txt"),
            vec![(s(&["echo", "hi"]), s(&["a.txt", "b.txt", "c.txt"]), vec![])]);
        assert_eq!(collect(": <> a &> b &>> c"), vec![(s(&[":"]), s(&["a", "b", "c"]), vec![])]);
        assert_eq!(collect("echo hi >& out.txt 1>& o2"), vec![(s(&["echo", "hi"]), s(&["out.txt", "o2"]), vec![])]);
        // 裸重定向、赋值前缀 + 重定向、exec:没有命令词,或只有包装命令
        assert_eq!(collect("> ~/x"), vec![(vec![], s(&["~/x"]), vec![])]);
        assert_eq!(collect("VAR=1 > ~/x"), vec![(vec![], s(&["~/x"]), vec![])]);
        assert_eq!(collect("exec > ~/x"), vec![(s(&["exec"]), s(&["~/x"]), vec![])]);
        // 读取重定向;fd 复制与关闭、here-string 不算
        assert_eq!(collect("echo x < in 2>&1 2>&- >&2 <<< s"), vec![(s(&["echo", "x"]), vec![], s(&["in"]))]);
        assert_eq!(collect("sort <& data"), vec![(s(&["sort"]), vec![], s(&["data"]))]);
        // 进程替换(里面的命令先于外层被访问,三次回调的 writes / reads 都为空)
        assert_eq!(collect("diff <(a) >(b)"),
            vec![(s(&["a"]), vec![], vec![]), (s(&["b"]), vec![], vec![]), (s(&["diff"]), vec![], vec![])]);
        // 复合命令 / 函数体挂着的重定向:以空词列表调用,排在它内部命令之后
        assert_eq!(collect("for f in a; do echo $f; done > ~/x"),
            vec![(s(&["echo", "$f"]), vec![], vec![]), (vec![], s(&["~/x"]), vec![])]);
        assert_eq!(collect("{ echo a; } >> ~/x"), vec![(s(&["echo", "a"]), vec![], vec![]), (vec![], s(&["~/x"]), vec![])]);
        assert_eq!(collect("f() { echo ok; } > ~/x"), vec![(s(&["echo", "ok"]), vec![], vec![]), (vec![], s(&["~/x"]), vec![])]);
    }
}
