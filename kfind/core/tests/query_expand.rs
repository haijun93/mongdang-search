//! SEARCHQ3: 약어 사전·한자영문 혼용 갈래·오타 거리(공용 사례표 tests/fixtures/query_expand_cases.json).
use kfind_core::expand::{
    Abbreviation, ExpandKind, Synonyms, abbreviation_expansions, expansion_note, or_text, parse_abbreviation_entry,
    parse_abbreviations, replace_word, substituted_texts, typo_cost, variant_expansions, variants_of,
};
use serde_json::Value;

fn table() -> Value {
    serde_json::from_str(include_str!("../../../tests/fixtures/query_expand_cases.json")).unwrap()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

#[test]
fn abbreviations_become_or_groups_and_other_words_stay() {
    let syn = Synonyms::builtin();
    for case in table()["or_text"].as_array().unwrap() {
        let (q, want) = (case[0].as_str().unwrap(), case[1].as_str().unwrap());
        assert_eq!(or_text(q, &abbreviation_expansions(q, syn)), want, "{q}");
    }
}

#[test]
fn variant_table() {
    for case in table()["variants"].as_array().unwrap() {
        let word = case[0].as_str().unwrap();
        let want = strs(&case[1]);
        let got = variants_of(word);
        for w in &want {
            assert!(got.contains(w), "{word}: {got:?}에 {w} 없음");
        }
        if want.is_empty() {
            assert!(got.is_empty(), "{word}: {got:?}");
        }
    }
}

#[test]
fn typo_distance_cases() {
    for case in table()["typo"].as_array().unwrap() {
        let (a, b, ok) = (case[0].as_str().unwrap(), case[1].as_str().unwrap(), case[2].as_bool().unwrap());
        assert_eq!(typo_cost(a, b).is_some(), ok, "{a} → {b}: {:?}", typo_cost(a, b));
    }
    // 자모 하나 차이·이웃 글쇠가 아무 글자 바꿈보다 가깝다.
    assert!(typo_cost("소해천", "소하천").unwrap() < typo_cost("소해천", "소가천").unwrap());
    assert!(typo_cost("공영줘차장", "공영주차장").unwrap() < typo_cost("공영줘차장", "공영버차장").unwrap());
}

#[test]
fn user_entries_and_bad_lines() {
    assert_eq!(parse_abbreviation_entry("기재부=기획재정부"), Some(Abbreviation::new("기재부", "기획재정부")));
    assert_eq!(parse_abbreviation_entry(" 문체부 → 문화체육관광부 "), Some(Abbreviation::new("문체부", "문화체육관광부")));
    assert_eq!(parse_abbreviation_entry("시설공단\t시설관리 공단"), Some(Abbreviation::new("시설공단", "시설관리공단")));
    for bad in ["", "기재부", "=기획재정부", "기재부=", "a=A", "a=b=c"] {
        assert_eq!(parse_abbreviation_entry(bad), None, "{bad}");
    }
    let (list, bad) = parse_abbreviations("\u{feff}# 주석\n시설공단\t시설관리공단\n\n잘못된 줄\nX\tY\tZ\n");
    assert_eq!(list, vec![Abbreviation::new("시설공단", "시설관리공단")]);
    assert_eq!(bad, vec![4, 5]);
    let user = Synonyms::with_user(&list);
    assert_eq!(user.alternatives("시설공단"), vec!["시설관리공단"]);
    assert_eq!(user.alternatives("시설관리공단"), vec!["시설공단"]);
    assert_eq!(user.alternatives("기재부"), vec!["기획재정부"], "내장 목록도 그대로");
    assert!(Synonyms::builtin().alternatives("시설공단").is_empty());
}

#[test]
fn body_texts_and_notes() {
    let syn = Synonyms::builtin();
    let q = "행안부 합동평가 대응 결과는 10월 중";
    let e = abbreviation_expansions(q, syn);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0].kind, ExpandKind::Abbreviation);
    assert_eq!(substituted_texts(q, &e, 4), vec!["행정안전부 합동평가 대응 결과는 10월 중"]);
    assert_eq!(expansion_note(&e).unwrap(), "행안부 → 행정안전부도 함께 찾았어요");
    let two = abbreviation_expansions("기재부 국토부 협의", syn);
    assert_eq!(substituted_texts("기재부 국토부 협의", &two, 4), vec![
        "기획재정부 국토교통부 협의",
        "기획재정부 국토부 협의",
        "기재부 국토교통부 협의",
    ]);
    assert!(abbreviation_expansions("예산 집행 계획", syn).is_empty());
    let v = variant_expansions("마을버스 기본계획안");
    assert_eq!(v.iter().map(|e| e.word.as_str()).collect::<Vec<_>>(), vec!["마을버스", "기본계획안"]);
    assert!(v.iter().all(|e| e.kind == ExpandKind::Variant));
}

#[test]
fn replace_word_only_touches_plain_words() {
    assert_eq!(replace_word("공영줘차장 회의 ext:hwp", "공영줘차장", "공영주차장").unwrap(), "공영주차장 회의 ext:hwp");
    assert_eq!(replace_word("문화춱제  결과", "문화춱제", "문화축제").unwrap(), "문화축제  결과");
    assert_eq!(replace_word("\"공영줘차장\"", "공영줘차장", "공영주차장"), None);
    assert_eq!(replace_word("예산", "결산", "결과"), None);
}
