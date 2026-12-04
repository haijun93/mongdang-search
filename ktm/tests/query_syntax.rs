//! QSYNTAX1: 퀵몽땅검색·통합 검색의 질의 재작성이 확장 문법의 뜻을 바꾸지 않는지 실제 파일명 엔진(합성 항목)으로
//! 확인하고, 옛 색인 서비스의 답을 확장 문법 결과로 쓰지 않는지 본다.
use kfind_names::query::{Options, Searcher, hits, parse_groups, parse_groups_at};
use kfind_names::{Builder, Names};
use ktm::backend::unified::{folder_names_query, names_query, query_terms};

fn build() -> Names {
    let mut b = Builder::new();
    let vol = b.add_volume("Z:\\synthetic", 5);
    let time = 134_000_000_000_000_000;
    b.push_meta(vol, 10, 5, "보고 자료", 0x10, 0, time);
    b.push_meta(vol, 11, 10, "보고서.hwp", 32, 2 << 20, time);
    b.push_meta(vol, 12, 10, "보고서_초안.hwpx", 32, 100, time);
    b.push_meta(vol, 13, 10, "주간.pdf", 32, 3 << 20, time);
    b.push_meta(vol, 14, 10, "임시 보고.tmp", 32, 5, time);
    b.finish()
}

fn run(names: &Names, text: &str) -> Vec<String> {
    let found = Searcher::new()
        .search_groups(&names.view(), names.generation(), &parse_groups(text), &Options::default())
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    let mut out: Vec<String> = hits(&names.view(), &found.top).into_iter().map(|h| h.name).collect();
    out.sort();
    out
}

#[test]
fn unified_rewrite_keeps_the_extended_syntax() {
    let names = build();
    let cases: &[(&str, Option<&str>, &[&str])] = &[
        ("*.hwp", None, &["보고서.hwp"]),
        ("보고* -*.tmp", None, &["보고서.hwp", "보고서_초안.hwpx"]),
        ("(주간|초안)", None, &["보고서_초안.hwpx", "주간.pdf"]),
        ("보고 -(초안|임시)", None, &["보고서.hwp"]),
        ("size:>1mb", None, &["보고서.hwp", "주간.pdf"]),
        ("size:>1mb ext:hwp;pdf -주간", None, &["보고서.hwp"]),
        ("size:>1mb “보고”", None, &["보고서.hwp"]),
        ("size:<1kb path:\"보고 자료\"", None, &["보고서_초안.hwpx", "임시 보고.tmp"]),
        ("(주간|초안) after:2000-01-01", None, &["보고서_초안.hwpx", "주간.pdf"]),
        ("dm:>=\"2000-01\" 보고?", Some("hwp"), &[]),
        ("dm:>=2000 *.hwp", Some("hwp"), &["보고서.hwp"]),
        ("(주간|초안); size:>1mb", None, &["주간.pdf"]),
    ];
    for &(input, ext, want) in cases {
        let (query, _) = names_query(input, None, None, ext);
        let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(run(&names, &query), want, "{input} -> {query}");
    }
    // 날짜 낱말은 파일명에서 빼고 날짜 거름으로 넘긴다.
    assert_eq!(names_query("*.hwp after:2026-01-02", None, None, None).1, Some((20260102, 99991231)));
    // 지원하지 않는 문법은 재작성 뒤에도 남아 안내가 나온다.
    let (query, _) = names_query("content:예산", None, None, None);
    assert!(parse_groups(&query)[0].error.is_some(), "{query}");
}

#[test]
fn folder_query_and_highlight_terms() {
    let names = build();
    let query = folder_names_query("보고*", None, None).unwrap();
    assert_eq!(run(&names, &query), ["보고 자료"], "{query}");
    // 폴더는 크기를 몰라 `size:` 질의에서는 묻지 않는다.
    assert_eq!(folder_names_query("보고 size:>1", None, None), None);
    assert_eq!(query_terms("보고* (초안|주간) size:>1mb dm:오늘"), ["보고", "주간", "초안"]);
}

/// 옛 서비스의 답(`syntax` 없음)은 확장 문법 결과로 쓰지 않는다.
#[test]
fn old_service_answers_are_not_used_for_the_extended_syntax() {
    let old = r#"{"ok":true,"result":{"items":[],"total":0,"complete":true}}"#.as_bytes();
    let new = r#"{"ok":true,"result":{"items":[],"total":0,"complete":true,"syntax":2}}"#.as_bytes();
    for query in ["*.hwp", "(a|b)", "size:>1mb", "dm:today"] {
        let error = ktm::backend::decode_names_snapshot(old, query, false).expect_err(query);
        assert!(error.contains("예전 버전"), "{query}: {error}");
        assert!(ktm::backend::decode_names_snapshot(new, query, false).is_ok(), "{query}");
    }
    assert!(ktm::backend::decode_names_snapshot(old, "보고 ext:hwp", false).is_ok());
}

/// 서비스에 보내기 전에 안내한다(파이프가 없어도 같은 안내).
#[test]
fn unsupported_syntax_is_reported_before_asking_the_service() {
    let pipe = r"\\.\pipe\qsyntax1-test-no-such-pipe";
    for query in ["content:x", "dc:today", "size:huge"] {
        let error = ktm::backend::pipe_names_limit(pipe, query, "relevance", 10).expect_err(query);
        assert!(error.starts_with("검색 문법: "), "{query}: {error}");
        let error = ktm::backend::pipe_names_snapshot(pipe, query, "relevance", false).expect_err(query);
        assert!(error.starts_with("검색 문법: "), "{query}: {error}");
    }
    for query in ["*.hwp; 보고", "(a|b)", "size:>1mb"] {
        let error = ktm::backend::pipe_names_related(pipe, query, 10).expect_err(query);
        assert!(error.starts_with("검색 문법: "), "{query}: {error}");
    }
}

/// 앱 '이름 찾기'(Python, tests/test_name_query_syntax.py)와 같은 사례표.
#[test]
fn shared_cases_match_the_app_syntax() {
    let table: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/name_query_cases.json")).unwrap();
    let mut b = Builder::new();
    let vol = b.add_volume("Z:\\synthetic", 5);
    for (i, f) in table["files"].as_array().unwrap().iter().enumerate() {
        // 2026-11-01 은 1970-01-01 뒤 20758일. 정오(UTC)라 한국 시각으로도 같은 날짜다.
        let day = 20758 + f["day"].as_i64().unwrap() - 1;
        let time = (day * 86_400 + 43_200) * 10_000_000 + 116_444_736_000_000_000;
        b.push_meta(vol, 10 + i as u64, 5, f["name"].as_str().unwrap(), 32, f["size"].as_u64().unwrap(), time);
    }
    let names = b.finish();
    let today: Vec<i64> = table["today"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect();
    let today = (today[0], today[1] as u32, today[2] as u32);
    let ask = |text: &str| {
        Searcher::new().search_groups(&names.view(), 0, &parse_groups_at(text, today), &Options::default())
    };
    for case in table["cases"].as_array().unwrap() {
        let query = case[0].as_str().unwrap();
        let found = ask(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        let mut got: Vec<String> = hits(&names.view(), &found.top).into_iter().map(|h| h.name).collect();
        got.sort();
        let mut want: Vec<&str> = case[1].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        want.sort();
        assert_eq!(got, want, "{query}");
    }
    for query in table["errors"].as_array().unwrap() {
        let query = query.as_str().unwrap();
        let error = ask(query).expect_err(query).to_string();
        assert!(error.starts_with("검색 문법: "), "{query}: {error}");
        assert!(ktm::backend::pipe_names_limit(r"\\.\pipe\qsyntax1-test-no-such-pipe", query, "name", 1)
            .expect_err(query).starts_with("검색 문법: "), "{query}");
    }
}

/// SEARCHQ2: 초성 검색·조사 대체 검색 사례표(`korean`). 앱 '이름 찾기'(Python)도 같은 표를 통과해야 한다.
#[test]
fn shared_korean_cases_match_the_app() {
    let table: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/name_query_cases.json")).unwrap();
    let korean = &table["korean"];
    let mut b = Builder::new();
    let vol = b.add_volume("Z:\\synthetic", 5);
    for (i, f) in korean["files"].as_array().unwrap().iter().enumerate() {
        let day = 20758 + f["day"].as_i64().unwrap() - 1;
        let time = (day * 86_400 + 43_200) * 10_000_000 + 116_444_736_000_000_000;
        b.push_meta(vol, 10 + i as u64, 5, f["name"].as_str().unwrap(), 32, f["size"].as_u64().unwrap(), time);
    }
    let names = b.finish();
    for case in korean["cases"].as_array().unwrap() {
        let query = case[0].as_str().unwrap();
        let found = Searcher::new()
            .search_groups(&names.view(), 0, &parse_groups_at(query, (2026, 11, 30)), &Options::default())
            .unwrap_or_else(|e| panic!("{query}: {e}"));
        let mut got: Vec<String> = hits(&names.view(), &found.top).into_iter().map(|h| h.name).collect();
        got.sort();
        let mut want: Vec<&str> = case[1].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        want.sort();
        assert_eq!(got, want, "{query}");
    }
}
