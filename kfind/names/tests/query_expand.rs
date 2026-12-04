//! SEARCHQ3: 파일명 약어·한자영문 혼용 넓히기와 오타 제안(공용 사례표 tests/fixtures/query_expand_cases.json).
//! 합성 이름만 쓴다.
use std::time::Duration;

use kfind_core::expand::{FEW_RESULTS, Synonyms, append_new, names_plan};
use kfind_names::query::{Sort, search};
use kfind_names::source::attr;
use kfind_names::suggest::{SuggestOptions, suggest};
use kfind_names::{Builder, Names, Options, parse};
use serde_json::Value;

fn table() -> Value {
    serde_json::from_str(include_str!("../../../tests/fixtures/query_expand_cases.json")).unwrap()
}

fn index() -> Names {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    b.push(0, 10, 5, "업무", attr::DIRECTORY);
    for (i, name) in table()["files"].as_array().unwrap().iter().enumerate() {
        b.push(0, 100 + i as u64, 10, name.as_str().unwrap(), 0);
    }
    b.finish()
}

fn names_of(names: &Names, ids: &[u32]) -> Vec<String> {
    let v = names.view();
    ids.iter().map(|&i| v.name_of(i).to_string()).collect()
}

/// ktm·평가기와 같은 순서: 약어 넓힌 질의 → 결과가 적으면 혼용 갈래 질의의 새 결과를 뒤에 붙임.
fn expanded(names: &Names, text: &str) -> Vec<u32> {
    let v = names.view();
    let opts = Options { limit: 1000, sort: Sort::Relevance, ..Default::default() };
    let plan = names_plan(text, Some(Synonyms::builtin()), true);
    let mut top = search(&v, &parse(&plan.text), &opts).unwrap().top;
    if top.len() < FEW_RESULTS {
        if let Some(t) = &plan.variant_text {
            append_new(&mut top, search(&v, &parse(t), &opts).unwrap().top, |&i| i, 0);
        }
    }
    top
}

#[test]
fn shared_names_cases() {
    let n = index();
    for case in table()["names_search"].as_array().unwrap() {
        let q = case[0].as_str().unwrap();
        let mut got = names_of(&n, &expanded(&n, q));
        got.sort();
        let mut want: Vec<String> = case[1].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        want.sort();
        assert_eq!(got, want, "{q}");
    }
}

#[test]
fn original_results_keep_their_order() {
    // 혼용 갈래로 더 찾은 것은 원래 결과 뒤에만 붙는다.
    let n = index();
    let v = n.view();
    let opts = Options { limit: 1000, ..Default::default() };
    let q = "주민참여예산 기본계획안";
    let original = search(&v, &parse(q), &opts).unwrap().top;
    assert_eq!(names_of(&n, &original), vec!["2026년 주민참여예산 기본계획(안).hwpx"]);
    let all = expanded(&n, q);
    assert_eq!(&all[..original.len()], &original[..]);
    assert_eq!(names_of(&n, &all[original.len()..]), vec!["2026년 주민참여예산 기본계획(案).hwpx"]);
    // 약어가 없는 질의는 넓힌 질의 글이 원래 글과 같다(결과·순위 그대로).
    for q in ["공영주차장", "보고서 최종", "예산 ext:hwp", "ㅂㄱㅅ"] {
        assert_eq!(names_plan(q, Some(Synonyms::builtin()), true).text, q);
    }
}

#[test]
fn shared_suggest_cases() {
    let n = index();
    let v = n.view();
    for case in table()["suggest"].as_array().unwrap() {
        let q = case[0].as_str().unwrap();
        let want: Vec<&str> = case[1].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
        let got = suggest(&v, q, &[], &SuggestOptions::default());
        let texts: Vec<&str> = got.items.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, want, "{q}: {got:?}");
        for s in &got.items {
            // 제안을 고르면 결과가 있어야 한다.
            let r = search(&v, &parse(&s.text), &Options::default()).unwrap();
            assert!(r.total > 0, "{q} → {}", s.text);
        }
    }
}

#[test]
fn sentence_queries_fix_only_the_typo_word() {
    // 본문 문장처럼 이름에 없는 낱말이 많아도, 후보가 있는 오타 낱말만 고친다(숫자 낱말은 오타로 보지 않음).
    let n = index();
    let got = suggest(&n.view(), "공영줘차장 대상을 33개소에서 확대", &[], &SuggestOptions::default());
    let texts: Vec<&str> = got.items.iter().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, vec!["공영주차장 대상을 33개소에서 확대"], "{got:?}");
}

#[test]
fn suggestions_rank_closer_and_more_common_first() {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    b.push(0, 10, 5, "업무", attr::DIRECTORY);
    let mut id = 100;
    for (name, copies) in [("공영주차장 계획", 3), ("공영자차장 메모", 5), ("공영주차정 메모", 1)] {
        for k in 0..copies {
            b.push(0, id, 10, &format!("{name} {k}.hwp"), 0);
            id += 1;
        }
    }
    let n = b.finish();
    let got = suggest(&n.view(), "공영줘차장", &[], &SuggestOptions::default());
    let to: Vec<&str> = got.items.iter().map(|s| s.to.as_str()).collect();
    // 줘→주(자모 하나) 가 줘→자(글자 바꿈)보다 가깝다. 최대 3개.
    assert_eq!(to[0], "공영주차장", "{got:?}");
    assert!(to.len() <= 3);
    assert_eq!(got.items[0].count, 3);
}

#[test]
fn suggestions_respect_denied_folders_and_limits() {
    let mut b = Builder::new();
    b.add_volume("C:", 5);
    b.push(0, 10, 5, "공개", attr::DIRECTORY);
    b.push(0, 11, 5, "비공개", attr::DIRECTORY);
    b.push(0, 100, 11, "공영주차장 계획.hwp", 0);
    let n = b.finish();
    let v = n.view();
    let open = suggest(&v, "공영줘차장", &[], &SuggestOptions::default());
    assert_eq!(open.items.len(), 1);
    let hidden_dir = (0..v.len() as u32).find(|&i| v.name_of(i) == "비공개").unwrap();
    let denied = suggest(&v, "공영줘차장", &[hidden_dir], &SuggestOptions::default());
    assert!(denied.items.is_empty(), "제외 폴더 안 이름은 제안하지 않는다: {denied:?}");
    // 시간 상한 0: 곧바로 멈추고 일부만 계산했다고 알린다.
    let zero = suggest(&v, "공영줘차장", &[], &SuggestOptions { time_limit: Duration::ZERO, ..Default::default() });
    assert!(zero.partial && zero.items.is_empty(), "{zero:?}");
    // 후보 확인 상한.
    let capped = suggest(&v, "공영줘차장", &[], &SuggestOptions { max_checks: 0, ..Default::default() });
    assert!(capped.partial && capped.items.is_empty(), "{capped:?}");
    // 여러 묶음(`;`)·문법 안내 질의는 제안하지 않는다.
    assert!(suggest(&v, "공영줘차장; 계획", &[], &SuggestOptions::default()).items.is_empty());
    assert!(suggest(&v, "regex:공영", &[], &SuggestOptions::default()).items.is_empty());
}
