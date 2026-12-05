//! UNIFIED3: 통합 검색 단 규칙(위계/본문 구분, 빈칸 채우기, 폴더 위치, 문법 항목의 단 적용)과 업무 문서 순위 점검.
use ktm::backend::{Answer, Row, unified::{self, Cursor, Session}};
use ktm::tm_state::ResultKind;
use std::sync::atomic::AtomicBool;

#[path = "../examples/unified_rank_eval.rs"]
#[allow(dead_code)]
mod eval;

/// MONGSPLIT5: 합친 단 표시 — 첫 단이 주인, 그 뒤는 서로 다른 아래 단만 순서대로(사양 변경, 예전엔 주인 하나).
fn owner(r: &Row) -> ResultKind {
    let rank = |k: &ResultKind| match k {
        ResultKind::Names => 0,
        ResultKind::Hierarchy => 1,
        ResultKind::Body => 2,
    };
    assert!(r.match_kinds.windows(2).all(|w| rank(&w[0]) < rank(&w[1])), "{:?}", r.match_kinds);
    r.match_kinds[0]
}

fn rows(prefix: &str, n: usize, level: u8) -> Vec<Row> {
    (0..n)
        .map(|i| Row { path: format!(r"Z:\{prefix}\{i}.hwp"), name: format!("{prefix}{i}"), level, ..Row::default() })
        .collect()
}

#[test]
fn hierarchy_tier_keeps_heading_matches_and_body_only_matches_move_to_body() {
    // 본문 색인은 위계 단 질의와 본문 단 질의에 같은 일치 집합을 준다(순서만 다름).
    let mut content = rows("h", 3, 0);
    content.extend(rows("b", 4, unified::BODY_LEVEL));
    content.extend(rows("t", 2, 5));
    let session = unified::collect(80, &AtomicBool::new(false), |kind, _| {
        Ok(Answer { rows: if kind == ResultKind::Names { Vec::new() } else { content.clone() }, ..Answer::default() })
    }, |_| {}).unwrap();
    assert_eq!(session.totals(), [0, 5, 4]);
    let page = session.page(Cursor::default(), 80).unwrap();
    for row in &page.answer.rows {
        let want = if row.level < unified::BODY_LEVEL { ResultKind::Hierarchy } else { ResultKind::Body };
        assert_eq!(owner(row), want, "{}", row.path);
    }
}

#[test]
fn a_page_fills_slots_left_by_short_tiers_in_tier_order() {
    let session = Session::from_complete(vec![
        (ResultKind::Names, Answer { rows: rows("n", 60, 255), ..Answer::default() }),
        (ResultKind::Hierarchy, Answer { rows: rows("h", 449, 0), ..Answer::default() }),
        (ResultKind::Body, Answer::default()),
    ]);
    let first = session.page(Cursor::default(), 80).unwrap();
    assert_eq!(first.answer.rows.len(), 80, "빈 본문 칸은 다른 단으로 채운다");
    let count = |kind| first.answer.rows.iter().filter(|r| owner(r) == kind).count();
    // 단별 몫(20/20/40)을 먼저 주고, 남는 40칸은 파일명 → 위계 순서로 채운다.
    assert_eq!((count(ResultKind::Names), count(ResultKind::Hierarchy)), (60, 20));
    // 단 순서는 그대로다.
    let tiers: Vec<_> = first.answer.rows.iter().map(|r| match r.match_kinds[0] {
        ResultKind::Names => 0, ResultKind::Hierarchy => 1, ResultKind::Body => 2 }).collect();
    assert!(tiers.windows(2).all(|w| w[0] <= w[1]));
    // 작은 상한에서는 전처럼 앞 단부터 준다.
    assert_eq!(session.page(Cursor::default(), 7).unwrap().answer.rows.len(), 7);
    // 모든 쪽을 넘기면 509개가 한 번씩 나온다.
    let (mut cursor, mut seen) = (Cursor::default(), std::collections::HashSet::new());
    loop {
        let page = session.page(cursor, 80).unwrap();
        for row in page.answer.rows {
            assert!(seen.insert(row.path));
        }
        let Some(next) = page.next else { break };
        cursor = next;
    }
    assert_eq!(seen.len(), 509);
}

#[test]
fn folders_lead_the_filename_tier_only_up_to_a_few() {
    let folder = |i: usize| Row { path: format!(r"Z:\예산 {i}"), is_dir: true, ..Row::default() };
    let file = |i: usize| Row { path: format!(r"Z:\자료\예산-{i}.hwp"), ..Row::default() };
    let arranged = unified::arrange_names((0..25).map(folder).collect(), (0..30).map(file).collect(), 20);
    assert_eq!(arranged.len(), 20);
    let leading = arranged.iter().take_while(|r| r.is_dir).count();
    assert_eq!(leading, unified::LEADING_FOLDERS);
    assert!(arranged[leading..].iter().all(|r| !r.is_dir));
    // 전수 조회(top=0): 남은 폴더는 파일 뒤에 모두 온다.
    let all = unified::arrange_names((0..25).map(folder).collect(), (0..30).map(file).collect(), 0);
    assert_eq!(all.len(), 55);
    assert!(all[unified::LEADING_FOLDERS..unified::LEADING_FOLDERS + 30].iter().all(|r| !r.is_dir));
    assert!(all[unified::LEADING_FOLDERS + 30..].iter().all(|r| r.is_dir));
    // 폴더가 적으면 모두 앞에 둔다.
    let few = unified::arrange_names((0..2).map(folder).collect(), (0..3).map(file).collect(), 20);
    assert_eq!(few.iter().map(|r| r.is_dir).collect::<Vec<_>>(), [true, true, false, false, false]);
}

#[test]
fn filename_syntax_items_are_not_read_as_words_by_hierarchy_and_body() {
    let q = |s: &str| unified::content_query(s);
    // 문법이 없으면 그대로.
    assert_eq!(q("예산 집행 -초안").text.as_deref(), Some("예산 집행 -초안"));
    assert!(!q("예산 집행").dropped);
    assert_eq!(q("\"size:1\" 예산").text.as_deref(), Some("\"size:1\" 예산"));
    assert_eq!(q("계약 ext:hwp path:자료").text.as_deref(), Some("계약 ext:hwp path:자료"));
    assert!(q("계약 ext:hwp").note().is_none());
    // 문법 항목은 빼고 나머지 낱말로 찾는다.
    for (input, want) in [
        ("예산 size:>1mb", "예산"),
        ("민원 dm:오늘", "민원"),
        ("민원 dm:\"이번 주\"", "민원"),
        ("(공사|용역) 계약", "계약"),
        ("공사 | 용역 계약", "계약"),
        ("보고* 계약", "계약"),
        ("계약 ext:hwp size:<1mb", "계약 ext:hwp"),
        ("\"공사 계약\" *.hwp", "\"공사 계약\""),
        ("예산; 집행 size:>1kb", "예산; 집행"),
    ] {
        let got = q(input);
        assert_eq!(got.text.as_deref(), Some(want), "{input}");
        assert!(got.dropped, "{input}");
        assert!(got.note().is_some());
    }
    // 낱말이 남지 않으면 위계·본문은 찾지 않는다.
    for input in ["*.hwp", "size:>1mb", "dm:오늘 (a|b)", "-초안 *.hwp", "예산; *.hwp"] {
        let got = q(input);
        assert_eq!(got.text, None, "{input}");
        assert!(got.note().unwrap().contains("파일명"), "{input}");
    }
}

#[cfg(windows)]
#[test]
fn business_corpus_ranking_meets_written_expectations() {
    let root = std::env::temp_dir().join(format!("unified3-rank-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    let pipe = format!(r"\\.\pipe\unified3-rank-test-{}", std::process::id());
    let report = eval::evaluate(&root, &pipe).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert!(report["queries"].as_u64().unwrap() >= 30);
    let pair = |key: &str| (report[key][0].as_u64().unwrap(), report[key][1].as_u64().unwrap());
    let (ok, all) = pair("tier_expectation_met");
    assert_eq!(ok, all, "{}", serde_json::to_string_pretty(&report["cases"]).unwrap());
    // 첫 줄 기대는 이유를 적어 둔 예외 말고는 모두 맞아야 한다.
    let missed: Vec<&str> = report["expected_top_missed"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    let known: Vec<&str> = eval::KNOWN_TOP_DIFFERENCES.iter().map(|(q, _)| *q).collect();
    assert_eq!(missed, known, "{}", serde_json::to_string_pretty(&report["cases"]).unwrap());
    for case in report["cases"].as_array().unwrap() {
        assert!(case["leading_folders"].as_u64().unwrap() <= unified::LEADING_FOLDERS as u64, "{case}");
        assert!(case["errors"].as_array().unwrap().is_empty(), "{case}");
    }
}
