//! SYMQUERY1: 비교형에서 모두 지워지는 낱말(`(`·`_`·`★`)은 그 글자가 이름에 그대로 든 것만 찾는다
//! (대소문자 무시, NFC). 합성 이름만 쓴다.
use kfind_names::query::{Sort, parse_groups, search};
use kfind_names::source::attr;
use kfind_names::{Builder, Names, Options, Searcher, parse};

/// NFD(맥에서 온 이름): "보고(2).txt" — 자모가 풀려 있다.
const NFD: &str = "\u{1107}\u{1169}\u{1100}\u{1169}(2).txt";

const FILES: &[&str] = &[
    "예산_집행.hwp",
    "예산 집행 (최종).hwp",
    "예산집행.pdf",
    "★중요 보고.txt",
    "보고 초안.txt",
    "설계-도면.dwg",
    "느낌! 메모.txt",
    "〈초안〉.txt",
    NFD,
    // 대소문자가 있는 기호(Ⓐ/ⓐ)
    "Ⓐ안.txt",
    // 결합 문자: NFC 로 "≠" 가 된다.
    "a=\u{0338}b.txt",
];

fn index() -> Names {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    b.push(0, 10, 5, "work", attr::DIRECTORY);
    b.push(0, 11, 5, "(보관)", attr::DIRECTORY);
    b.push(0, 12, 5, "★", attr::DIRECTORY);
    for (i, name) in FILES.iter().enumerate() {
        b.push(0, 100 + i as u64, 10, name, 0);
    }
    b.push(0, 200, 11, "지난 보고.txt", 0);
    b.push(0, 201, 12, "별 보고.txt", 0);
    b.finish()
}

fn found_in(names: &Names, text: &str) -> Vec<String> {
    let v = names.view();
    let opts = Options { limit: 1000, sort: Sort::Path, ..Default::default() };
    let r = Searcher::new().search_groups(&v, names.generation(), &parse_groups(text), &opts).unwrap();
    assert_eq!(r.total, r.top.len(), "{text}");
    let mut out: Vec<String> = r.top.iter().map(|&i| v.name_of(i).to_string()).collect();
    out.sort();
    out
}

fn expect(names: &Names, text: &str, want: &[&str]) {
    let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(found_in(names, text), want, "{text}");
}

#[test]
fn symbol_words_match_the_characters_in_names() {
    let n = index();
    expect(&n, "(", &["예산 집행 (최종).hwp", "(보관)", NFD]);
    expect(&n, "_", &["예산_집행.hwp"]);
    expect(&n, "★", &["★", "★중요 보고.txt"]);
    expect(&n, "\"(\"", &["예산 집행 (최종).hwp", "(보관)", NFD]);
    expect(&n, "〈", &["〈초안〉.txt"]);
    // NFC: 호환 분해되는 꺾쇠(U+2329)는 U+3008 과 같다.
    expect(&n, "\u{2329}", &["〈초안〉.txt"]);
    expect(&n, "≠", &["a=\u{0338}b.txt"]);
    expect(&n, "=", &[]);
    expect(&n, "ⓐ", &["Ⓐ안.txt"]);
    expect(&n, "Ⓐ", &["Ⓐ안.txt"]);
    expect(&n, "♣", &[]);
    // 낱말이 여럿이면 모두(AND).
    expect(&n, "( )", &["예산 집행 (최종).hwp", "(보관)", NFD]);
    expect(&n, "( _", &[]);
    // 따옴표로 묶은 기호는 이어진 글자 그대로.
    expect(&n, "\") (\"", &[]);
}

#[test]
fn symbol_words_combine_with_normal_words_and_filters() {
    let n = index();
    expect(&n, "보고 (", &[NFD]);
    expect(&n, "( 보고", &[NFD]);
    expect(&n, "예산 _", &["예산_집행.hwp"]);
    expect(&n, "( ext:hwp", &["예산 집행 (최종).hwp"]);
    expect(&n, "( ext:hwp;txt", &["예산 집행 (최종).hwp", NFD]);
    expect(&n, "( folder:", &["(보관)"]);
    expect(&n, "★ file:", &["★중요 보고.txt"]);
}

#[test]
fn excluded_symbol_words() {
    let n = index();
    expect(&n, "예산 -(", &["예산_집행.hwp", "예산집행.pdf"]);
    expect(&n, "예산 !_", &["예산 집행 (최종).hwp", "예산집행.pdf"]);
    expect(&n, "예산 -\"( \"", &["예산_집행.hwp", "예산 집행 (최종).hwp", "예산집행.pdf"]);
    expect(&n, "★ -중요", &["★"]);
    assert_eq!(found_in(&n, "-★").len(), n.len() - 2);
}

/// `-`·`!` 하나만 있는 낱말: 다른 이름 낱말·제외 낱말이 있으면 입력 중인 제외 연산자로 보고 무시하고,
/// 없으면 그 글자를 찾는다.
#[test]
fn lone_operator_characters() {
    let n = index();
    expect(&n, "-", &["설계-도면.dwg"]);
    expect(&n, "!", &["느낌! 메모.txt"]);
    expect(&n, "- ext:dwg", &["설계-도면.dwg"]);
    expect(&n, "- ext:txt", &[]);
    assert_eq!(found_in(&n, "예산 -"), found_in(&n, "예산"));
    assert_eq!(found_in(&n, "( !"), found_in(&n, "("));
    assert_eq!(found_in(&n, "-초안 -"), found_in(&n, "-초안"));
}

#[test]
fn symbol_path_conditions() {
    let n = index();
    expect(&n, "path:(", &["지난 보고.txt"]);
    expect(&n, "(\\보고", &["지난 보고.txt"]);
    expect(&n, "path:★", &["별 보고.txt"]);
    expect(&n, "★\\보고", &["별 보고.txt"]);
    expect(&n, "C:\\(\\보고", &["지난 보고.txt"]);
    expect(&n, "work\\(", &["예산 집행 (최종).hwp", NFD]);
    expect(&n, "path:★ path:( 보고", &[]);
    expect(&n, "보관\\★", &[]);
    // `.`·`..`·`?` 는 경로 표기라 조건이 아니다.
    for (typed, plain) in [
        (".\\보고", "보고"),
        ("..\\보고", "보고"),
        ("path:.\\work 보고", "work\\보고"),
        (r"\\?\C:\보고", r"C:\보고"),
    ] {
        assert_eq!(found_in(&n, typed), found_in(&n, plain), "{typed}");
    }
}

#[test]
fn semicolon_groups_intersect_symbol_words() {
    let n = index();
    expect(&n, "(; 예산", &["예산 집행 (최종).hwp"]);
    expect(&n, "예산; _", &["예산_집행.hwp"]);
    expect(&n, "(; ext:txt", &[NFD]);
    expect(&n, "★; 보고; -초안", &["★중요 보고.txt"]);
    expect(&n, "(; _", &[]);
}

/// 일반 낱말의 일치·순위는 기호 낱말이 있어도 그대로다.
#[test]
fn normal_ranking_is_unchanged_by_symbol_words() {
    let n = index();
    let v = n.view();
    for sort in [Sort::Relevance, Sort::Name, Sort::Path] {
        let opts = Options { limit: 100, sort, ..Default::default() };
        let plain = search(&v, &parse("예산"), &opts).unwrap().top;
        let with = search(&v, &parse("예산 _"), &opts).unwrap().top;
        let want: Vec<u32> = plain.into_iter().filter(|&i| v.name_of(i).contains('_')).collect();
        assert_eq!(with, want, "{sort:?}");
    }
}

/// 입력을 이어 칠 때 앞 결과를 재사용해도 새 질의기와 같은 결과.
#[test]
fn incremental_typing_equals_fresh_search() {
    let n = index();
    let v = n.view();
    let opts = Options { limit: 1000, ..Default::default() };
    for seq in [
        &["(", "( ", "( 예", "( 예산"][..],
        &["-", "-초", "-초안", "-초안 -"],
        &["예산", "예산 -", "예산 -(", "예산 -(최"],
        &["_", "_ 예산", "예산"],
        &["(", "((", "("],
        &["★", "★ ★중", "★중"],
        &["path:(", "path:( 보", "path:★ 보"],
    ] {
        let mut s = Searcher::new();
        for text in seq {
            let q = parse(text);
            let got = s.search(&v, n.generation(), &q, &opts).unwrap();
            let want = search(&v, &q, &opts).unwrap();
            assert_eq!((got.total, got.top), (want.total, want.top), "{seq:?} @ {text}");
        }
    }
}

/// 덧붙인(변경분) 항목과 제외 폴더에도 같은 규칙.
#[test]
fn delta_entries_and_denied_folders() {
    let mut n = index();
    assert!(n.upsert(0, 300, 11, "새 (사본).txt", 0));
    assert!(n.upsert(0, 301, 10, "(새 폴더)", attr::DIRECTORY));
    assert!(n.upsert(0, 302, 301, "안쪽 보고.txt", 0));
    expect(&n, "( ext:txt", &["새 (사본).txt", NFD]);
    expect(&n, "path:( 보고", &["지난 보고.txt", "안쪽 보고.txt"]);
    let v = n.view();
    let opts = Options { deny: vec![v.find_dir("C:\\(보관)").unwrap()], ..Default::default() };
    assert_eq!(search(&v, &parse("path:( 보고"), &opts).unwrap().total, 1);
    assert_eq!(search(&v, &parse("★"), &opts).unwrap().total, 2);
}

/// 보이지 않는 문자·빈 따옴표만 있는 낱말은 조건이 아니다. 구분자 `;`·`\` 만 입력한 것은 전과 같다.
#[test]
fn invisible_words_and_bare_separators_add_no_condition() {
    let n = index();
    assert_eq!(found_in(&n, "보고 \u{200b}"), found_in(&n, "보고"));
    assert_eq!(found_in(&n, "보고 \u{feff} \"\" \" \""), found_in(&n, "보고"));
    for text in [";", "\\", "/"] {
        assert_eq!(found_in(&n, text).len(), n.len(), "{text}");
    }
}

/// 원래 이름 덩어리를 훑을 때 이웃한 두 이름에 걸친 글자는 일치가 아니다.
#[test]
fn adjacent_names_do_not_join() {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    for (i, name) in ["a(", ")b", "((", "c", "d=", "\u{338}e", "f=g", "()"].iter().enumerate() {
        b.push(0, 10 + i as u64, 5, name, 0);
    }
    let n = b.finish();
    expect(&n, "()", &["()"]);
    expect(&n, "(", &["a(", "((", "()"]);
    expect(&n, "((", &["(("]);
    expect(&n, "=", &["d=", "f=g"]);
}

/// 여러 기호를 섞은 이름 전체에 대해 "NFC·소문자 이름에 들어 있다"와 같다.
#[test]
fn matches_reference_over_mixed_names() {
    const PARTS: &[&str] = &[
        "(", ")", "_", "-", "=", "<", ">", ";", "`", "\u{338}", "\u{301}", "★", "※", "·", "\u{387}", "〈", "\u{2329}",
        "「", "（", "≠", "Ⓐ", "ⓐ", "a", "가", "\u{1100}\u{1161}", ".", " ", "😀",
        "…", "’", "←", "→", "㈜",
    ];
    let mut seed = 0x2026_1129u64;
    let mut next = move |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    let mut names = Vec::new();
    for i in 0..3000u64 {
        let name: String = (0..1 + next(6)).map(|_| PARTS[next(PARTS.len())]).collect();
        b.push(0, 10 + i, 5, &name, 0);
        names.push(name);
    }
    let n = b.finish();
    let v = n.view();
    let form = |s: &str| kfind_core::nfc(s).to_lowercase();
    let opts = Options { serial_bytes: 0, ..Default::default() };
    let words = ["(", "()", "_", ")-", "=", "<(", ";", "`", "★", "※", "·", "〈", "\u{2329}", "「", "（", "≠", "Ⓐ", "😀", "\u{301}", "…", "’", "←", "→", "㈜"];
    for word in words {
        // 따옴표로 감싸 연산자 해석을 피하고, 홀로 선 `-` 규칙과도 겹치지 않게 한다.
        let q = parse(&format!("\"{word}\""));
        assert!(q.words.is_empty() && q.symbols == [form(word)], "{word:?}");
        let want = names.iter().filter(|x| form(x).contains(&form(word))).count();
        assert_eq!(search(&v, &q, &opts).unwrap().total, want, "{word:?}");
    }
}

/// 큰 구간 병렬 경로에서도 같은 개수.
#[test]
fn parallel_scan_counts_match_reference() {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    for i in 0..60_000u64 {
        let name = match i % 6 {
            0 => format!("보고 ({i}).txt"),
            1 => format!("memo_{i}.txt"),
            2 => format!("★{i}.hwp"),
            3 => format!("\u{1107}\u{1169}\u{1100}\u{1169}({i}).txt"),
            4 => format!("★★{i}"),
            _ => format!("plain {i}.pdf"),
        };
        b.push(0, 10 + i, 5, &name, 0);
    }
    let n = b.finish();
    let v = n.view();
    let opts = Options { serial_bytes: 0, ..Default::default() };
    for (text, want) in [("(", 20_000), ("_", 10_000), ("★", 20_000), ("★★", 10_000), ("( 보고", 20_000)] {
        assert_eq!(search(&v, &parse(text), &opts).unwrap().total, want, "{text}");
    }
}
