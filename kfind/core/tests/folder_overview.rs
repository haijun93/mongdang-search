//! 색인 전체의 문서 수와 '문서가 직접 들어 있는 폴더'별 문서 수(퀵몽땅검색 사이드바·상태줄용).
mod common;
use common::tmp_dir;
use kfind_core::{DocumentMeta, Index, Sentence, Writer, WriterOptions};

fn add(w: &mut Writer, id: u64, path: &str) {
    w.add_document_with_meta(
        id,
        20260101 + id as i64,
        &DocumentMeta { path: Some(path.into()), file_type: Some("hwp".into()) },
        &[Sentence { para: 0, level: 1, text: "합성 예산 문장" }],
    )
    .expect("add");
}

#[test]
fn overview_counts_live_documents_and_direct_parent_folders() {
    let dir = tmp_dir("folder_overview");
    let mut w = Writer::create(&dir, WriterOptions::default()).expect("create");
    add(&mut w, 1, "총무과/2026/인사.hwp");
    add(&mut w, 2, "총무과/2026/계약/공사.hwp");
    add(&mut w, 3, "총무과/2026/계약/용역.hwp");
    add(&mut w, 4, "복지과/지원.hwp");
    w.commit().expect("commit");
    // 다음 조각에 하나 더, 그리고 하나 지운다(지운 문서는 세지 않는다).
    add(&mut w, 5, "복지과/급식.hwp");
    w.commit().expect("commit 2");
    assert!(w.delete_document(1).expect("delete"));
    w.commit().expect("commit 3");

    let index = Index::open(&dir).expect("open");
    let o = index.folder_overview().expect("overview");
    assert_eq!(o.total_docs, 4);
    let got: Vec<(String, u32)> = o.folders.iter().map(|f| (f.folder.clone(), f.doc_count)).collect();
    // 문서가 직접 든 폴더만, 문서 수 내림차순·이름순. 상위 폴더(총무과, 총무과/2026)는 직접 든 문서가 없다.
    assert_eq!(got, [("복지과".to_string(), 2), ("총무과/2026/계약".to_string(), 2)]);
}

#[test]
fn overview_of_empty_index_is_zero() {
    let dir = tmp_dir("folder_overview_empty");
    let mut w = Writer::create(&dir, WriterOptions::default()).expect("create");
    w.commit().expect("commit");
    let o = Index::open(&dir).expect("open").folder_overview().expect("overview");
    assert_eq!(o.total_docs, 0);
    assert!(o.folders.is_empty());
}
