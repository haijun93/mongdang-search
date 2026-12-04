//! MONGSPLIT2: 원본 앱 없이(독립 모드) 한 번의 검색으로 파일명·폴더명·위계·본문이 단 순서대로 나오고, 본문 단에
//! 일치 문장과 위치가 보인다. 색인 서비스(본문 일꾼 + 파일명 색인)를 시험용 파이프·임시 색인 폴더로 띄우고,
//! 화면이 쓰는 경로(`unified::fetch_names` + `Backend`)로 찾는다. 합성 문서만 쓴다.
#[path = "../../kfind/doctext/tests/common/mod.rs"]
#[allow(dead_code)]
mod common;

use ktm::backend::{Answer, Backend, unified};
use ktm::tm_state::ResultKind;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

fn xlsx_with(text: &str) -> Vec<u8> {
    let wb = r#"<workbook xmlns:r="r"><sheets><sheet name="예산" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let rels = r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#;
    let sheet = format!(
        r#"<worksheet><sheetData><row r="1"><c t="inlineStr"><is><t>구분</t></is></c></row><row r="2"><c t="inlineStr"><is><t>{text}</t></is></c><c><v>300</v></c></row></sheetData></worksheet>"#
    );
    common::zip_of(&[
        ("xl/workbook.xml", wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
    ])
}

#[test]
fn one_query_shows_names_folders_hierarchy_and_body_with_sentence_and_location() {
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let d = docs.path();
    std::fs::create_dir(d.join("추진 배경 자료")).unwrap();
    std::fs::write(d.join("추진 배경 메모.txt"), "메모 제목\n짧은 메모 내용이다.\n").unwrap();
    std::fs::write(d.join("주차장 계획.hwpx"), common::plan_document()).unwrap();
    std::fs::write(d.join("회의록.txt"), "회의 기록\n이번 회의에서 사업의 추진 배경을 설명했다.\n").unwrap();
    std::fs::write(d.join("예산표.xlsx"), xlsx_with("추진 배경 검토비")).unwrap();

    let sid = kfind::pipe::current_sid().unwrap();
    let pipe = format!(r"\\.\pipe\mongsplit2-unified-{}", std::process::id());
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let service = {
        let (pipe, root, docs) = (pipe.clone(), index.path().to_path_buf(), d.to_string_lossy().into_owned());
        std::thread::spawn(move || {
            tokio::runtime::Runtime::new().unwrap().block_on(kfind::pipe::run_user_with_content(
                &pipe,
                root,
                stopped,
                vec![docs.clone()],
                Some(vec![docs]),
            ))
        })
    };
    let query = "추진 배경";
    let names = |top: usize| unified::fetch_names(&pipe, query, None, None, None, "relevance", top, true);
    let dir = index.path().join(&sid);
    let t = Instant::now();
    let mut backend = loop {
        assert!(t.elapsed() < Duration::from_secs(60), "service did not index the synthetic folder");
        std::thread::sleep(Duration::from_millis(50));
        let Ok(mut b) = Backend::open_readonly(&dir) else { continue };
        let body = b.search(query, false).map(|r| r.len()).unwrap_or(0);
        if body >= 3 && names(20).is_ok_and(|r| r.len() >= 2) {
            break b;
        }
    };
    let fetch = |kind: ResultKind, top: usize, backend: &mut Backend| -> Result<Answer, String> {
        if kind == ResultKind::Names {
            Ok(Answer {
                rows: names(top)?,
                terms: unified::query_terms(query),
                groups: kfind_core::split_semicolon_groups(query),
                ..Answer::default()
            })
        } else {
            let mode = ktm::tm_state::MatchMode::AllTerms;
            let hierarchy = kind == ResultKind::Hierarchy;
            // 앱과 같이: 0 은 전수 조회.
            if top == 0 {
                backend.search_snapshot(query, hierarchy, None, None, None, mode, None, false)
            } else {
                backend.search_with_scope_ext_limit(query, hierarchy, None, None, None, mode, top, None)
            }
        }
    };
    let session = {
        let b = &mut backend;
        unified::collect_with(80, &AtomicBool::new(false), true, |kind, top| fetch(kind, top, b), |_| {}).unwrap()
    };
    let page = session.page(unified::Cursor::default(), 80).unwrap();
    let mut rows = page.answer.rows;
    backend.fill_snippets(&mut rows, &page.answer.terms);
    let view: Vec<(&str, ResultKind)> = rows.iter().map(|r| (r.name.as_str(), r.match_kinds[0])).collect();
    // 단 순서: 폴더 → 파일 이름 → 위계 → 본문(본문 단 안 순서는 관련도).
    assert_eq!(&view[..3], &[
        ("추진 배경 자료", ResultKind::Names),
        ("추진 배경 메모.txt", ResultKind::Names),
        ("주차장 계획.hwpx", ResultKind::Hierarchy),
    ]);
    let mut body: Vec<_> = view[3..].to_vec();
    body.sort_by_key(|x| x.0);
    assert_eq!(body, [("예산표.xlsx", ResultKind::Body), ("회의록.txt", ResultKind::Body)]);
    let by = |name: &str| rows.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("{name}: {view:?}"));
    assert!(by("추진 배경 자료").is_dir);
    assert_eq!(by("주차장 계획.hwpx").level, 1, "장 제목 위계");
    assert!(by("주차장 계획.hwpx").snippet.contains("추진 배경"), "{:?}", by("주차장 계획.hwpx").snippet);
    let meeting = by("회의록.txt");
    assert!(meeting.snippet.contains("추진 배경"), "본문 일치 문장: {:?}", meeting.snippet);
    assert!(meeting.location.starts_with("문단 2"), "{}", meeting.location);
    let sheet = by("예산표.xlsx");
    assert!(sheet.snippet.contains("추진 배경 검토비"), "{:?}", sheet.snippet);
    assert_eq!(sheet.location, "예산 2행", "시트·행 위치");
    // 다섯 가지가 모두 나왔다(순서는 위에서 단 순서로 확인).
    assert_eq!(rows.len(), 5, "{view:?}");
    drop(backend);
    stop.send(true).unwrap();
    service.join().unwrap().unwrap();
}
