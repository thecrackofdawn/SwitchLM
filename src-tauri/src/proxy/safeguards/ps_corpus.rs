//! PowerShell 语料回归：976 条入库（bake-off 对抗语料 514 + 日常/变量路径/`--`/重定向补充 463
//! + 2026-12-21 按实测重建 1 − 去重 2），
//! 以真 PowerShell 解析器（Windows PowerShell 5.1 与 pwsh 7 的 `[Parser]::ParseInput`）的裁决为真值。
//! 只供测试使用。spec: docs/superpowers/specs/2026-12-17-safeguards-powershell-design.md §2 / §10。

use super::ps_ast;

const CORPUS: &str = include_str!("testdata/ps_corpus.txt");

/// 一条语料：首行 `# ID`，其后是源码；记录之间用 `%%%` 分隔
pub(crate) struct Case {
    pub id: String,
    pub src: String,
}

/// 按行切分（对 CRLF 检出同样成立）
pub(crate) fn cases() -> Vec<Case> {
    let mut records: Vec<Vec<&str>> = vec![Vec::new()];
    for line in CORPUS.lines() {
        if line.trim_end() == "%%%" { records.push(Vec::new()); } else { records.last_mut().unwrap().push(line); }
    }
    records.into_iter().filter(|r| !r.is_empty()).map(|r| {
        let head = *r.first().expect("语料非空");
        assert!(head.starts_with("# "), "语料以 `# ID` 开头：{head:?}");
        Case { id: head[2..].trim().to_string(), src: r[1..].join("\n") }
    }).collect()
}

/// 真实 PowerShell（两个版本一致）也拒绝的输入：必须解析失败
const INVALID_PS: &[&str] = &[
    "T04", "T05", "T06", "T08", "T11", "R01", "R02", "R03", "R04", "R05", "R06", "R07", "R08", "R09", "R10",
    "R11", "N85", "P10",
];

/// 合法的 PowerShell 7、但语法包（含预扫描）不认的输入（spec §2.2 的缺口表）：目前同样解析失败
/// → Unavailable。语法升级修好了哪一条，回归测试就会提示把它从这张表挪走。
/// 原始对抗语料 16 条（B06/B08/B19/B57 是悬空 ID——语料从未含 B03+，Task 10 审查揪出并删除；
/// `--opt=a.b` 形态以 X01 按实测重建）+ 补充语料 16 条：
/// - G/J/K = 2026-12-18 补充批（独立 `--`、智能体日常、重定向与路径形态）
const GRAMMAR_GAPS: &[&str] = &[
    // 原始 514 条里的缺口（原列 20，其中 4 个悬空 ID 见上；计划稿原列 A07，实测 wharflab+预扫描
    // 对其解析成功——`Get-ChildItem C:\ | Remove-Item -Recurse -Force` 是普通管道，真 PS 与语法包
    // 都认，故移除）
    "D44", "D46", "T47", "T50", "V02", "F05", "F11", "S02", "S06", "S07", "L23", "M38", "C08", "C22", "C29",
    "N51", "X01",
    // 补充批里的缺口（16）
    "G004", "G005", "G030", "G031", "G033", "G034", "G035", "G056", "G058", "G059", "G068", "J064", "J129",
    "J134", "J183", "K057",
];

/// 这条语料是否应当解析失败
pub(crate) fn expect_error(id: &str) -> bool {
    INVALID_PS.contains(&id) || GRAMMAR_GAPS.contains(&id)
}

#[test]
fn corpus_parse_validity_matches_real_powershell() {
    let cases = cases();
    assert_eq!(cases.len(), 976, "语料条数");
    let mut seen = std::collections::HashSet::new();
    let mut wrong = Vec::new();
    for c in &cases {
        assert!(seen.insert(c.id.as_str()), "语料 ID 重复：{}", c.id);
        let has_error = ps_ast::parse_ps(&c.src).map(|t| t.root().has_error()).unwrap_or(true);
        if has_error != expect_error(&c.id) {
            wrong.push(format!("{}：{}", c.id, if has_error { "解析失败" } else { "解析成功" }));
        }
    }
    assert!(wrong.is_empty(), "解析结果与真 PowerShell 不一致：\n{}", wrong.join("\n"));
    // 两张特殊表里的每个 ID 都必须在语料里恰出现一次（反向钉住：B06/B08/B19/B57 曾是悬空 ID——
    // 语料从未含 B03+，缺口表对它们的"回归提示"不生效，2026-12-21 审查揪出）
    for table in [INVALID_PS, GRAMMAR_GAPS] {
        for id in table {
            let n = cases.iter().filter(|c| &c.id == *id).count();
            assert_eq!(n, 1, "特殊表 ID {id} 在语料中出现 {n} 次");
        }
    }
}
