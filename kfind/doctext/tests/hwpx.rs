//! MONGSPLIT1 D: 합성 HWPX 에서 본문·위계 문단을 뽑고 kfind-core 색인에서 찾는다(원본 앱 없이).
mod common;
use common::*;
use kfind_doctext::{BODY_LEVEL, Error, Para, add_to_index, extract_hwpx};
use std::io::Cursor;

fn levels(paras: &[Para]) -> Vec<(u8, &str)> {
    paras.iter().map(|p| (p.lv, p.t.as_str())).collect()
}

#[test]
fn hwpx_paragraphs_and_hierarchy() {
    let paras = extract_hwpx(Cursor::new(plan_document())).unwrap();
    assert_eq!(
        levels(&paras),
        vec![
            (0, "2026년 공영주차장 확충 기본계획"),
            (1, "Ⅰ. 추진 배경"),
            (2, "1. 현황"),
            (3, "가. 주차 수요"),
            (4, "□ 원도심 주차난 해소 필요"),
            (5, "○ 공영주차장 33개소 운영 중"),
            (6, "- 평일 점유율 95% 이상"),
            (7, "* 2026년 10월 기준"),
            (BODY_LEVEL, "주민 의견을 모아 대상지를 정한다. 사업비는 추경에 반영한다."),
            (BODY_LEVEL, "구분"),
            (BODY_LEVEL, "개소"),
            (BODY_LEVEL, "면수 &amp; 비고"),
            (1, "Ⅱ. 추진 계획"),
            (4, "□ 단계별 확충 & 재원 확보"),
        ]
    );
    // 문단 번호는 문서 전체에서 0부터 이어진다(섹션을 넘어도).
    assert!(paras.iter().enumerate().all(|(i, p)| p.p == i as u32));
    let meeting = extract_hwpx(Cursor::new(meeting_document())).unwrap();
    assert_eq!(meeting[0].lv, 0);
    assert_eq!(meeting[1].lv, BODY_LEVEL);
}

#[test]
fn not_hwpx_and_broken_inputs_are_errors() {
    assert!(matches!(extract_hwpx(Cursor::new(b"not a zip".to_vec())), Err(Error::Zip(_))));
    let empty = hwpx(&[]);
    assert!(matches!(extract_hwpx(Cursor::new(empty)), Err(Error::NotHwpx)));
    let broken = hwpx(&[section("<hp:p><hp:run><hp:t>끝나지 않은").replace("</hs:sec>", "</hp:t></hs:sec>")]);
    assert!(matches!(extract_hwpx(Cursor::new(broken)), Err(Error::Xml(_))), "어긋난 태그");
}

#[test]
fn extracted_paragraphs_are_searchable_with_hierarchy() {
    use kfind_core::{Index, SearchOptions, Writer, WriterOptions};
    let dir = std::env::temp_dir().join(format!("mongsplit1-doctext-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut writer = Writer::open(&dir, WriterOptions::default()).unwrap();
    let plan = extract_hwpx(Cursor::new(plan_document())).unwrap();
    let meeting = extract_hwpx(Cursor::new(meeting_document())).unwrap();
    add_to_index(&mut writer, 1, 20261201, &plan).unwrap();
    add_to_index(&mut writer, 2, 20261202, &meeting).unwrap();
    writer.commit().unwrap();
    drop(writer);
    let index = Index::open(&dir).unwrap();
    let found = index.search("추진 배경", &SearchOptions::default()).unwrap();
    assert_eq!(found.hits.iter().map(|h| h.doc_id).collect::<Vec<_>>(), vec![1]);
    assert_eq!(found.hits[0].level, 1, "장 제목에서 찾음");
    let found = index.search("노선 개편", &SearchOptions::default()).unwrap();
    assert_eq!(found.hits.iter().map(|h| (h.doc_id, h.level)).collect::<Vec<_>>(), vec![(2, 0)], "문서 제목");
    let found = index.search("대상지", &SearchOptions::default()).unwrap();
    assert_eq!(found.hits.iter().map(|h| (h.doc_id, h.level)).collect::<Vec<_>>(), vec![(1, BODY_LEVEL)]);
    drop(index);
    let _ = std::fs::remove_dir_all(&dir);
}
