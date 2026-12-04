//! SYMQUERY1: 퀵몽땅검색·통합 검색이 만든 파일명 질의를 실제 파일명 엔진(kfind-names)에 합성 항목으로 확인한다.
//! 기호만 입력하면 그 글자가 든 이름만 나온다.
use kfind_names::Builder;
use kfind_names::query::{Options, Searcher, hits, parse_groups};
use ktm::backend::unified::{folder_names_query, names_query, query_terms, scoped_query};

#[test]
fn symbol_input_survives_the_unified_query_rewrite() {
    let mut builder = Builder::new();
    let vol = builder.add_volume("Z:\\synthetic", 5);
    builder.push_meta(vol, 10, 5, "(보관)", 0x10, 0, 0);
    builder.push_meta(vol, 11, 5, "_", 0x10, 0, 0);
    builder.push_meta(vol, 12, 5, "계약 (최종).hwpx", 0, 32, 0);
    builder.push_meta(vol, 13, 5, "계약_초안.hwp", 0, 32, 0);
    builder.push_meta(vol, 14, 5, "★계약-1.pdf", 0, 32, 0);
    builder.push_meta(vol, 15, 11, "안쪽.txt", 0, 32, 0);
    let names = builder.finish();
    let view = names.view();
    let run = |text: &str| -> Vec<String> {
        let found = Searcher::new()
            .search_groups(&view, names.generation(), &parse_groups(text),
                &Options { limit: 100, ..Options::default() })
            .unwrap();
        let mut out: Vec<String> = hits(&view, &found.top).into_iter().map(|h| h.name).collect();
        out.sort();
        out
    };
    let sorted = |want: &[&str]| {
        let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        want.sort();
        want
    };
    // (입력, 파일, 폴더)
    let cases: &[(&str, &[&str], &[&str])] = &[
        ("(", &["계약 (최종).hwpx"], &["(보관)"]),
        ("_", &["계약_초안.hwp"], &["_"]),
        ("★", &["★계약-1.pdf"], &[]),
        ("-", &["★계약-1.pdf"], &[]),
        ("\"(\"", &["계약 (최종).hwpx"], &["(보관)"]),
        ("계약 _", &["계약_초안.hwp"], &[]),
        ("계약 -(", &["계약_초안.hwp", "★계약-1.pdf"], &[]),
        ("계약 -_", &["계약 (최종).hwpx", "★계약-1.pdf"], &[]),
        ("계약 -", &["계약 (최종).hwpx", "계약_초안.hwp", "★계약-1.pdf"], &[]),
        ("( ext:hwp;hwpx", &["계약 (최종).hwpx"], &[]),
        ("path:_", &["안쪽.txt"], &[]),
        ("_\\안쪽", &["안쪽.txt"], &[]),
        ("계약; ★", &["★계약-1.pdf"], &[]),
    ];
    for &(input, files, folders) in cases {
        let (query, _) = names_query(input, None, None, None);
        assert_eq!(run(&query), sorted(files), "{input} -> {query}");
        // `ext:` 를 넣은 입력은 폴더를 묻지 않는다.
        if let Some(query) = folder_names_query(input, None, None) {
            assert_eq!(run(&query), sorted(folders), "{input} -> {query}");
        }
    }
    // 화면 강조에 쓰는 낱말에 기호가 남는다.
    assert_eq!(query_terms("계약 ★"), ["★", "계약"]);
    assert!(scoped_query("_", None, None, None, ktm::tm_state::MatchMode::AllTerms).contains('_'));
}
