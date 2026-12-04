//! SEARCHQ1: 파일명 초성 검색(`ㅂㄱㅅ` → 보고서)과 조사 대체 검색(원래 질의가 0건일 때만 조사를 뗀 줄기로).
//! 합성 이름만 쓴다.
use kfind_names::query::{Sort, parse_groups, search};
use kfind_names::source::attr;
use kfind_names::{Builder, Names, Options, Searcher, parse};

const FILES: &[&str] = &[
    "보고서_최종.hwp",
    "2026 업무 보고서(수정본).hwpx",
    "보건소 계획.hwp",
    "회의록.hwp",
    "ㅂㄱㅅ 메모.txt",
    "예산 집행 현황표.xlsx",
    "아동급식 기본계획(안).hwpx",
    "아동급식의 이해.pdf",
    "report.txt",
];

fn index() -> Names {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    b.push(0, 10, 5, "업무", attr::DIRECTORY);
    for (i, name) in FILES.iter().enumerate() {
        b.push(0, 100 + i as u64, 10, name, 0);
    }
    b.finish()
}

fn found(names: &Names, text: &str) -> Vec<String> {
    let v = names.view();
    let opts = Options { limit: 1000, sort: Sort::Path, ..Default::default() };
    let r = Searcher::new().search_groups(&v, names.generation(), &parse_groups(text), &opts).unwrap();
    assert_eq!(r.total, r.top.len(), "{text}");
    let one = search(&v, &parse(text), &opts).unwrap();
    assert_eq!(one.top, r.top, "{text}: search 와 Searcher 가 같아야 한다");
    let mut out: Vec<String> = r.top.iter().map(|&i| v.name_of(i).to_string()).collect();
    out.sort();
    out
}

fn sorted(xs: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = xs.iter().map(|s| s.to_string()).collect();
    v.sort();
    v
}

#[test]
fn initials_match_syllables_and_literal_jamo() {
    let n = index();
    assert_eq!(
        found(&n, "ㅂㄱㅅ"),
        sorted(&["2026 업무 보고서(수정본).hwpx", "ㅂㄱㅅ 메모.txt", "보건소 계획.hwp", "보고서_최종.hwp"])
    );
    assert_eq!(found(&n, "ㅎㅇㄹ"), sorted(&["회의록.hwp"]));
    assert_eq!(found(&n, "ㅎㅎㅍ"), sorted(&["예산 집행 현황표.xlsx"]));
}

#[test]
fn initials_mix_with_syllables_and_other_words() {
    let n = index();
    // 입력 중인 꼴: 완성 음절은 그대로, 자음은 초성으로.
    assert_eq!(found(&n, "보고ㅅ"), sorted(&["2026 업무 보고서(수정본).hwpx", "보고서_최종.hwp"]));
    assert_eq!(found(&n, "ㅂㄱㅅ 최종"), sorted(&["보고서_최종.hwp"]));
    assert_eq!(found(&n, "ㅂㄱㅅ ext:hwp"), sorted(&["보건소 계획.hwp", "보고서_최종.hwp"]));
    // 초성 낱말 둘(AND).
    assert_eq!(found(&n, "ㅇㅅ ㅈㅎ"), sorted(&["예산 집행 현황표.xlsx"]));
}

#[test]
fn single_jamo_stays_literal() {
    let n = index();
    // 자음 하나는 너무 넓어 초성으로 보지 않는다(이름에 그 글자가 그대로 든 것만).
    assert_eq!(found(&n, "ㅂ"), sorted(&["ㅂㄱㅅ 메모.txt"]));
}

#[test]
fn initials_narrowing_matches_fresh_search() {
    let n = index();
    let v = n.view();
    let opts = Options { limit: 1000, sort: Sort::Path, ..Default::default() };
    let mut s = Searcher::new();
    for text in ["ㅂ", "ㅂㄱ", "ㅂㄱㅅ", "ㅂㄱㅅ ㅊ", "ㅂㄱㅅ ㅊㅈ", "보", "보고", "보고ㅅ", "보고서"] {
        let narrowed = s.search(&v, n.generation(), &parse(text), &opts).unwrap();
        let fresh = search(&v, &parse(text), &opts).unwrap();
        assert_eq!((narrowed.total, &narrowed.top), (fresh.total, &fresh.top), "{text}");
    }
}

#[test]
fn particle_fallback_only_when_nothing_matches() {
    let n = index();
    // "아동급식의"는 이름에 그대로 있으므로 조사를 떼지 않는다(기존 결과 그대로).
    assert_eq!(found(&n, "아동급식의"), sorted(&["아동급식의 이해.pdf"]));
    // "아동급식을"은 0건 → 줄기 "아동급식"으로 다시 찾는다.
    assert_eq!(found(&n, "아동급식을 기본계획"), sorted(&["아동급식 기본계획(안).hwpx"]));
    assert_eq!(found(&n, "보고서의 최종"), sorted(&["보고서_최종.hwp"]));
    // 줄기가 1글자면 떼지 않는다("회의" → "회"가 되지 않음).
    assert_eq!(found(&n, "회의"), sorted(&["회의록.hwp"]));
    assert!(found(&n, "예의").is_empty());
    // 줄기로도 없으면 0건 그대로.
    assert!(found(&n, "없는말을").is_empty());
}

#[test]
fn particle_fallback_then_typing_more_is_fresh() {
    let n = index();
    let v = n.view();
    let opts = Options { limit: 1000, sort: Sort::Path, ..Default::default() };
    let mut s = Searcher::new();
    for text in ["보고서를", "보고서를 최", "보고서를 최종", "보고서를 최종본"] {
        let narrowed = s.search(&v, n.generation(), &parse(text), &opts).unwrap();
        let fresh = search(&v, &parse(text), &opts).unwrap();
        assert_eq!((narrowed.total, &narrowed.top), (fresh.total, &fresh.top), "{text}");
    }
}
