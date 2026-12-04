//! QSYNTAX1: 와일드카드·또는·size:·dm:·dc:·지원하지 않는 문법 안내(합성 이름만).
use kfind_names::query::{Options, Searcher, Sort, hits, parse_groups, parse_groups_at, search};
use kfind_names::source::attr;
use kfind_names::{Builder, Names, parse};

const KB: u64 = 1024;
const MB: u64 = 1024 * 1024;

/// 2026-11-`day` 정오(UTC)의 FILETIME. 정오라 한국 시각으로도 같은 날짜다.
fn nov(day: i64) -> i64 {
    // 2026-11-01 은 1970-01-01 뒤 20758일.
    ((20758 + day - 1) * 86_400 + 43_200) * 10_000_000 + 116_444_736_000_000_000
}

fn build() -> Names {
    let mut b = Builder::new();
    let v = b.add_volume("Z:\\synthetic", 5);
    b.push_meta(v, 10, 5, "문서(보관)", attr::DIRECTORY, 0, nov(1));
    b.push_meta(v, 11, 10, "보고서.hwp", 32, 2 * MB, nov(30));
    b.push_meta(v, 12, 10, "보고서_초안.hwpx", 32, 10 * KB, nov(29));
    b.push_meta(v, 13, 10, "주간 보고.pdf", 32, MB, nov(23));
    b.push_meta(v, 14, 10, "계약(최종).hwp", 32, 500, nov(22));
    b.push_meta(v, 15, 10, "photo1.jpg", 32, 3 * MB, nov(2));
    b.push_meta(v, 16, 10, "photo12.jpg", 32, 5 * MB, nov(3));
    // 크기·날짜를 모르는 파일(MFT 열거 직후).
    b.push_meta(v, 17, 10, "미확인 보고.txt", 32, u64::MAX, i64::MIN);
    b.finish()
}

/// 2026-11-30(월)을 오늘로 고정해 해석한다.
fn run_q(n: &Names, text: &str) -> Vec<String> {
    let groups = parse_groups_at(text, (2026, 11, 30));
    let found = Searcher::new()
        .search_groups(&n.view(), n.generation(), &groups, &Options::default())
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    let mut out: Vec<String> = hits(&n.view(), &found.top).into_iter().map(|h| h.name).collect();
    out.sort();
    out
}

fn check(cases: &[(&str, &[&str])]) {
    let n = build();
    for (q, want) in cases {
        let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(run_q(&n, q), want, "{q}");
    }
}

#[test]
fn wildcards_match_the_whole_name() {
    check(&[
        ("*.hwp", &["보고서.hwp", "계약(최종).hwp"]),
        ("보고*", &["보고서.hwp", "보고서_초안.hwpx"]),
        ("*보고", &[]),
        ("*보고*", &["보고서.hwp", "보고서_초안.hwpx", "주간 보고.pdf", "미확인 보고.txt"]),
        ("PHOTO?.JPG", &["photo1.jpg"]),
        ("photo??.jpg", &["photo12.jpg"]),
        ("보고서?초안*", &["보고서_초안.hwpx"]),
        ("보고서*.hwp* 초안", &["보고서_초안.hwpx"]),
        ("*(최종)*", &["계약(최종).hwp"]),
        ("file: *.hwp -계약*", &["보고서.hwp"]),
        ("synthetic\\*.pdf", &["주간 보고.pdf"]),
    ]);
}

#[test]
fn or_alternatives() {
    check(&[
        ("(주간|계약)", &["주간 보고.pdf", "계약(최종).hwp"]),
        ("주간|계약", &["주간 보고.pdf", "계약(최종).hwp"]),
        ("(주간 | 계약)", &["주간 보고.pdf", "계약(최종).hwp"]),
        ("보고 (초안|주간)", &["보고서_초안.hwpx", "주간 보고.pdf"]),
        ("(*.pdf|photo?.jpg)", &["주간 보고.pdf", "photo1.jpg"]),
        ("보고 -(초안|주간|미확인)", &["보고서.hwp"]),
        ("(_|주간)", &["보고서_초안.hwpx", "주간 보고.pdf"]),
        ("주간|", &["주간 보고.pdf"]),
        ("(주간|계약) ext:hwp", &["계약(최종).hwp"]),
        ("주간|계약; hwp", &["계약(최종).hwp"]),
    ]);
}

#[test]
fn size_conditions_skip_unknown_sizes_and_folders() {
    check(&[
        ("size:>1mb", &["보고서.hwp", "photo1.jpg", "photo12.jpg"]),
        ("size:>=1mb", &["보고서.hwp", "photo1.jpg", "photo12.jpg", "주간 보고.pdf"]),
        ("size:<1kb", &["계약(최종).hwp"]),
        ("size:<=10KB", &["계약(최종).hwp", "보고서_초안.hwpx"]),
        ("size:500", &["계약(최종).hwp"]),
        ("size:1mb..3mb", &["보고서.hwp", "photo1.jpg", "주간 보고.pdf"]),
        ("size:>1mb size:<4mb", &["보고서.hwp", "photo1.jpg"]),
        ("보고 size:<1gb", &["보고서.hwp", "보고서_초안.hwpx", "주간 보고.pdf"]),
        ("size:>0.5gb", &[]),
    ]);
}

#[test]
fn modified_date_conditions() {
    check(&[
        ("dm:today", &["보고서.hwp"]),
        ("dm:오늘", &["보고서.hwp"]),
        ("dm:yesterday", &["보고서_초안.hwpx"]),
        ("dm:thisweek", &["보고서.hwp"]),
        ("dm:지난주", &["보고서_초안.hwpx", "주간 보고.pdf"]),
        ("dm:\"지난 주\" 보고", &["보고서_초안.hwpx", "주간 보고.pdf"]),
        ("file: dm:2026-11-22..2026-11-23", &["주간 보고.pdf", "계약(최종).hwp"]),
        ("dm:>=2026/11/29", &["보고서.hwp", "보고서_초안.hwpx"]),
        ("dm:>2026.11.29", &["보고서.hwp"]),
        ("file: dm:<20261103", &["photo1.jpg"]),
        ("file: dm:<=2026-11-03", &["photo1.jpg", "photo12.jpg"]),
        ("folder: dm:2026-11", &["문서(보관)"]),
        ("datemodified:today", &["보고서.hwp"]),
        ("dm:2025", &[]),
    ]);
}

#[test]
fn unsupported_syntax_is_reported_not_silently_empty() {
    let n = build();
    for q in [
        "regex:보고.*", "content:예산", "보고 case:", "dc:today", "datecreated:2026", "size:huge",
        "size:>", "size:", "dm:내일모레", "dm:", "dm:이번 주", "path:a|b", "path:보고*", "ext:hwp|size:1",
        "(주간 보고|계약)", "<주간|계약> 보고", "보고|size:>1", "runcount:1", "parent:문서", "len:5",
        "attrib:h", "empty:", "dupe:", "!regex:x", "계약; content:x",
    ] {
        let groups = parse_groups(q);
        let r = Searcher::new().search_groups(&n.view(), n.generation(), &groups, &Options::default());
        let message = match r {
            Err(e) => e.to_string(),
            Ok(found) => panic!("{q}: {}건을 안내 없이 돌려줬다", found.total),
        };
        assert!(message.contains("검색 문법"), "{q}: {message}");
    }
    let message = search(&n.view(), &parse("dc:today"), &Options::default()).unwrap_err().to_string();
    assert!(message.contains("생성 날짜") && message.contains("dm:"), "{message}");
}

#[test]
fn quoted_and_plain_input_keeps_old_meaning() {
    check(&[
        ("\"regex:\"", &[]),
        ("(최종)", &["계약(최종).hwp"]),
        ("(보관)", &["문서(보관)"]),
        ("보고서_초안", &["보고서_초안.hwpx"]),
        ("z:\\synthetic\\문서\\보고서", &["보고서.hwp", "보고서_초안.hwpx"]),
    ]);
    // `*`·`?`·`|` 만 있는 낱말은 전처럼 글자 그대로 찾는다.
    for q in ["*", "?", "??", "|"] {
        assert!(!parse(q).is_empty(), "{q}");
        assert_eq!(run_q(&build(), q), Vec::<String>::new(), "{q}");
    }
}

#[test]
fn narrowing_cache_stays_correct_while_typing() {
    let n = build();
    let mut s = Searcher::new();
    let opts = Options { sort: Sort::Name, ..Options::default() };
    for q in ["p", "ph", "photo", "photo*", "photo?", "photo?.jpg", "photo", "photo size:>4mb", "photo", "photo|계약", "photo"] {
        let groups = parse_groups(q);
        let typed = s.search_groups(&n.view(), n.generation(), &groups, &opts).unwrap();
        let fresh = Searcher::new().search_groups(&n.view(), n.generation(), &groups, &opts).unwrap();
        assert_eq!((typed.total, typed.top), (fresh.total, fresh.top), "{q}");
    }
}

#[test]
fn large_parallel_scan_matches_serial() {
    let mut b = Builder::new();
    let v = b.add_volume("Z:\\synthetic", 5);
    for i in 0..60_000u64 {
        let name = format!("report-{i:05}.{}", if i % 3 == 0 { "hwp" } else { "pdf" });
        b.push_meta(v, 100 + i, 5, &name, 32, i * 100, nov(1 + (i % 28) as i64));
    }
    let n = b.finish();
    for q in ["*.hwp", "report-0000?.*", "(00001|00002)", "size:>1mb", "dm:2026-11-03 *.pdf"] {
        let g = parse_groups(q);
        let a = Searcher::new().search_groups(&n.view(), 0, &g, &Options::default()).unwrap();
        let serial = Searcher::new()
            .search_groups(&n.view(), 0, &g, &Options { serial_bytes: usize::MAX, ..Options::default() })
            .unwrap();
        assert!(a.total > 0, "{q}");
        assert_eq!((a.total, a.top), (serial.total, serial.top), "{q}");
    }
}

/// 분해형(NFD) 이름·로마자 대문자·그 밖의 글자도 NFC·소문자로 맞춘다.
#[test]
fn wildcards_normalize_names() {
    let mut b = Builder::new();
    let v = b.add_volume("Z:", 5);
    // NFD "보고.txt"
    let nfd = "\u{1107}\u{1169}\u{1100}\u{1169}.txt";
    b.push(v, 10, 5, nfd, 0);
    b.push(v, 11, 5, "RÉSUMÉ.PDF", 0);
    let n = b.finish();
    assert_eq!(run_q(&n, "보고*"), [nfd]);
    assert_eq!(run_q(&n, "??.txt"), [nfd]);
    assert_eq!(run_q(&n, "r?sum?.pdf"), ["RÉSUMÉ.PDF"]);
    assert_eq!(run_q(&n, "*é.pdf"), ["RÉSUMÉ.PDF"]);
}
