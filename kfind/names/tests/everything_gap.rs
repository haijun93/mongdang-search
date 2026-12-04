//! KFINV1: Everything 과 건수가 갈리는 의도된 차이를 합성 자료로 고정한다(`docs/KFINV1_RESULT_2026-11-29.md`).
//! 비교 기준 `literal` 은 "이름에 낱말이 글자 그대로(대소문자만 무시) 모두 들어 있다"는 Everything 기본 검색의
//! 단순화다. **Everything 을 실행해 확인한 것이 아니다.** 이 시험은 우리 쪽 동작이 바뀌면 알려 주는 것이 목적이다.
use kfind_names::query::{parse_groups, search};
use kfind_names::source::attr;
use kfind_names::{Builder, Names, Options, Searcher};

const FILES: &[&str] = &[
    "예산_집행.hwp",
    "예산집행.hwp",
    "예산 집행.hwp",
    "예산-집행.hwp",
    // NFD(맥에서 온 이름): "보고"
    "\u{1107}\u{1169}\u{1100}\u{1169}.txt",
    "보고 (최종).txt",
    "보고 초안.txt",
    "설계 -초안.txt",
];

/// C:\work\<FILES>, 그리고 제외 대상 두 곳에 같은 이름 하나씩. 돌려주는 두 번째 값은 제외 폴더 번호.
fn index() -> (Names, Vec<u32>) {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    b.push(0, 10, 5, "work", attr::DIRECTORY);
    b.push(0, 11, 5, "$Recycle.Bin", attr::DIRECTORY);
    b.push(0, 12, 5, "Users", attr::DIRECTORY);
    b.push(0, 13, 12, "other", attr::DIRECTORY);
    for (i, name) in FILES.iter().enumerate() {
        b.push(0, 100 + i as u64, 10, name, 0);
    }
    b.push(0, 200, 11, "지운 견적.txt", 0);
    b.push(0, 201, 13, "남의 견적.txt", 0);
    b.push(0, 202, 10, "내 견적.txt", attr::HIDDEN);
    let names = b.finish();
    let v = names.view();
    let deny = ["C:\\$Recycle.Bin", "C:\\Users\\other"].map(|p| v.find_dir(p).unwrap()).to_vec();
    (names, deny)
}

fn ours(names: &Names, text: &str, deny: Vec<u32>) -> usize {
    let opts = Options { deny, ..Default::default() };
    Searcher::new()
        .search_groups(&names.view(), names.generation(), &parse_groups(text), &opts)
        .unwrap()
        .total
}

fn literal(names: &Names, text: &str) -> usize {
    let v = names.view();
    let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
    (0..v.len() as u32)
        .filter(|&i| {
            let n = v.name_of(i).to_lowercase();
            words.iter().all(|w| n.contains(w))
        })
        .count()
}

fn pair(names: &Names, text: &str) -> (usize, usize) {
    (ours(names, text, Vec::new()), literal(names, text))
}

#[test]
fn query_interpretation_differences() {
    let (n, _) = index();
    // (몽땅검색, 글자 그대로)
    assert_eq!(pair(&n, "예산_집행"), (4, 1), "구분 기호를 빼고 비교");
    assert_eq!(pair(&n, "예산집행"), (4, 1), "붙여 쓴 말이 띄어 쓴 이름도 찾음");
    assert_eq!(pair(&n, "보고"), (3, 2), "NFD 이름을 NFC 로 맞춤");
    assert_eq!(pair(&n, "보고 ("), (1, 1), "기호뿐인 낱말은 그 글자를 이름에서 찾음(SYMQUERY1)");
    assert_eq!(pair(&n, "설계 -초안"), (0, 1), "앞의 - 는 제외 연산자");
    assert_eq!(pair(&n, "보고;초안"), (1, 0), "; 는 묶음 교집합");
}

/// 낱말이 모두 기호여도 전 항목이 아니라 그 글자가 든 이름만 나온다(SYMQUERY1, 승인 2026-11-29).
#[test]
fn symbol_only_query_matches_the_literal_characters() {
    let (n, _) = index();
    // (입력, 글자 그대로 비교할 낱말). `. -` 의 홀로 선 `-` 는 다른 낱말이 있어 입력 중인 연산자로 본다.
    for (text, words) in [("(", "("), ("_", "_"), ("★", "★"), (". -", ".")] {
        assert_eq!(ours(&n, text, Vec::new()), literal(&n, words), "{text}");
    }
    assert_eq!(literal(&n, "("), 1);
    assert_eq!(literal(&n, "★"), 0);
}

#[test]
fn scope_differences() {
    let (n, deny) = index();
    let q = "견적";
    assert_eq!(literal(&n, q), 3);
    // 서비스는 요청자에게 휴지통·다른 사용자 프로필을 보이지 않는다. 숨김 항목은 기본으로 포함한다.
    assert_eq!(ours(&n, q, deny), 1);
    assert_eq!(ours(&n, q, Vec::new()), 3);
    let opts = Options { hidden: false, ..Default::default() };
    assert_eq!(search(&n.view(), &kfind_names::parse(q), &opts).unwrap().total, 2);
}

/// `a\b` 는 "조상 폴더 중 하나가 a 를 품고 이름이 b 를 품음"이다(이어진 경로 글자가 아님).
#[test]
fn path_terms_match_any_ancestor() {
    let (n, _) = index();
    assert_eq!(ours(&n, "Users\\견적", Vec::new()), 1);
    assert_eq!(ours(&n, "C:\\견적", Vec::new()), 3);
}
