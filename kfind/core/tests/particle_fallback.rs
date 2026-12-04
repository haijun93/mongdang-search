//! SEARCHQ1: 본문 조사 대체 검색. 검색어가 어떤 문장에도 맞지 않을 때만 낱말 끝 조사를 뗀 줄기로 다시 찾는다.
//! 원래 질의에 맞는 문장이 하나라도 있으면 결과·낱말이 그대로다. 합성 문장만 쓴다.
use kfind_core::{Index, SearchOptions, Sentence, Writer, WriterOptions};

fn build(name: &str, docs: &[&[&str]]) -> Index {
    let dir = std::env::temp_dir().join(format!("kfind-searchq1-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut w = Writer::create(&dir, WriterOptions::default()).unwrap();
    for (i, sents) in docs.iter().enumerate() {
        let s: Vec<Sentence> = sents.iter().enumerate().map(|(p, t)| Sentence { para: p as u32, level: 8, text: t }).collect();
        w.add_document(i as u64 + 1, 20260101, &s).unwrap();
    }
    w.commit().unwrap();
    drop(w);
    Index::open(&dir).unwrap()
}

fn docs_of(index: &Index, q: &str) -> (Vec<u64>, Vec<String>) {
    let opts = SearchOptions { top: 0, ..SearchOptions::default() };
    let r = index.search(q, &opts).unwrap();
    let c = index.count(q, &opts).unwrap();
    assert_eq!((c.total_docs, c.total_sentences), (r.total_docs, r.total_sentences), "{q}: count 와 search 가 같아야 한다");
    let g = index.search_groups(q, &opts).unwrap();
    assert_eq!(g.hits.iter().map(|h| h.doc_id).collect::<Vec<_>>(), r.hits.iter().map(|h| h.doc_id).collect::<Vec<_>>(), "{q}: groups");
    let mut ids: Vec<u64> = r.hits.iter().map(|h| h.doc_id).collect();
    ids.sort();
    (ids, r.words.iter().map(|w| w.text.clone()).collect())
}

fn corpus(name: &str) -> Index {
    build(
        name,
        &[
            &["주민참여예산 편성 계획을 세운다."],
            &["예산을 추가로 확보할 예정임."],
            &["무더위쉼터 대상을 12개소에서 20개소로 확대한다."],
            &["무더위쉼터를 이용하는 주민의 만족도는 높다."],
        ],
    )
}

#[test]
fn stripped_when_nothing_matches() {
    let index = corpus("strip");
    // "예산의" 는 어디에도 없다 → "예산" + "편성".
    assert_eq!(docs_of(&index, "예산의 편성"), (vec![1], vec!["예산".into(), "편성".into()]));
    // "무더위쉼터를 … 확대" 는 한 문장에 함께 없다 → 조사 뗀 줄기들로.
    assert_eq!(docs_of(&index, "무더위쉼터를 20개소로 확대").0, vec![3]);
}

#[test]
fn unchanged_when_original_matches() {
    let index = corpus("keep");
    // "예산을" 은 문서 2 에 그대로 있다 → 그대로(문서 1 의 "예산"은 더하지 않음).
    assert_eq!(docs_of(&index, "예산을"), (vec![2], vec!["예산을".into()]));
    assert_eq!(docs_of(&index, "무더위쉼터를"), (vec![4], vec!["무더위쉼터를".into()]));
}

#[test]
fn strip_particle_rules() {
    use kfind_core::strip_particle;
    assert_eq!(strip_particle("예산을"), Some("예산"));
    assert_eq!(strip_particle("쉼터를"), Some("쉼터"));
    // 받침 규칙에 맞지 않는 꼴은 조사로 보지 않는다.
    assert_eq!(strip_particle("예산를"), None);
    assert_eq!(strip_particle("쉼터을"), None);
    assert_eq!(strip_particle("20개소로"), Some("20개소"));
    assert_eq!(strip_particle("서울로"), Some("서울"));
    assert_eq!(strip_particle("기관으로"), Some("기관"));
    assert_eq!(strip_particle("현장에서는"), Some("현장"));
    // 줄기가 1글자, 끝이 한글 음절이 아님, 조사가 없음.
    assert_eq!(strip_particle("회의"), None);
    assert_eq!(strip_particle("2026의"), None);
    assert_eq!(strip_particle("보고서"), None);
}

#[test]
fn unchanged_when_stem_also_misses_or_too_short() {
    let index = corpus("miss");
    // 줄기로도 없으면 원래 낱말 그대로 0건.
    assert_eq!(docs_of(&index, "없는말을"), (vec![], vec!["없는말을".into()]));
    // 줄기가 1글자가 되면 떼지 않는다.
    assert_eq!(docs_of(&index, "주의"), (vec![], vec!["주의".into()]));
}

/// SEARCHQ2: 앱 본문·위계 탭이 쓰는 진입점(관련도·위계 순, 묶음, 개수, 일치 문장, 날짜별 개수, 날짜 범위)이
/// 조사를 뗀 해석에서도 같은 문서·개수를 낸다.
#[test]
fn every_entry_point_agrees_on_the_relaxed_query() {
    use kfind_core::{DateInterval, Order};
    let index = corpus("agree");
    let all = SearchOptions { top: 0, ..SearchOptions::default() };
    for q in ["예산; 편성", "예산의 편성", "무더위쉼터를 20개소로 확대", "쉼터를", "예산의; 편성을"] {
        let r = index.search_groups(q, &all).unwrap();
        assert!(r.total_docs > 0, "{q}: 조사를 떼고 찾아야 한다");
        let mut ids: Vec<u64> = r.hits.iter().map(|h| h.doc_id).collect();
        ids.sort();
        let h = index.search_groups_by(q, &all, Order::Hierarchy).unwrap();
        let mut hier: Vec<u64> = h.hits.iter().map(|h| h.doc_id).collect();
        hier.sort();
        assert_eq!(hier, ids, "{q}: 위계 순도 같은 문서");
        assert_eq!(h.words.iter().map(|w| &w.text).collect::<Vec<_>>(), r.words.iter().map(|w| &w.text).collect::<Vec<_>>(), "{q}");
        let c = index.count_groups(q, &all).unwrap();
        assert_eq!((c.total_docs, c.total_sentences), (r.total_docs, r.total_sentences), "{q}: 개수");
        let by_date: u32 = index.count_by_date_histogram(q, &all, DateInterval::Month).unwrap().iter().map(|d| d.doc_count).sum();
        assert_eq!(by_date as usize, r.total_docs, "{q}: 날짜별 개수 합");
        if !q.contains(';') {
            assert_eq!(index.match_sentences(q, &all).unwrap().len() as u64, r.total_sentences, "{q}: 일치 문장");
        }
        // 날짜 범위로 모두 걸러져도 조사 해석은 범위 전 기준이라 결과·개수가 함께 0이다.
        let later = SearchOptions { start_date: Some(20270101), ..all.clone() };
        let (r2, c2) = (index.search_groups(q, &later).unwrap(), index.count_groups(q, &later).unwrap());
        assert_eq!((r2.total_docs, c2.total_docs), (0, 0), "{q}: 범위 밖");
    }
}
