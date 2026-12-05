//! MONGSPLIT2: 주제표(`topics.bin`) 저장 미루기. 미룬 동안 커밋은 주제표를 다시 쓰지 않고(검색은 됨), `save_topics`·
//! 쓰기 쪽을 버릴 때 저장한다. 읽는 쪽 `reload` 는 주제표 파일이 그대로면 다시 읽지 않는다.
use kfind_core::{DocumentMeta, Index, SearchOptions, Sentence, Writer, WriterOptions};

fn stamp(dir: &std::path::Path) -> (u64, std::time::SystemTime) {
    let m = std::fs::metadata(dir.join("topics.bin")).unwrap();
    (m.len(), m.modified().unwrap())
}

fn add(w: &mut Writer, id: u64, text: &str) {
    let meta = DocumentMeta { path: Some(format!(r"C:\합성\문서{id}.hwpx")), file_type: Some("hwpx".into()) };
    w.add_document_with_meta(id, 20261205, &meta, &[Sentence { para: 0, level: 8, text }]).unwrap();
}

#[test]
fn deferred_topics_are_saved_later_and_reload_still_finds_new_documents() {
    let dir = std::env::temp_dir().join(format!("mongsplit2-topic-defer-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut w = Writer::create(&dir, WriterOptions::default()).unwrap();
    add(&mut w, 1, "공영주차장 확충 계획");
    w.commit().unwrap();
    let first = stamp(&dir);
    let mut index = Index::open(&dir).unwrap();
    w.set_defer_topics(true);
    std::thread::sleep(std::time::Duration::from_millis(30));
    add(&mut w, 2, "하천 정비 사업 보고");
    w.commit().unwrap();
    assert_eq!(stamp(&dir), first, "미룬 동안 커밋은 주제표를 다시 쓰지 않는다");
    assert!(index.reload().unwrap());
    assert_eq!(index.search("하천 정비", &SearchOptions::default()).unwrap().total_docs, 1, "검색은 바로 된다");
    w.save_topics().unwrap();
    let saved = stamp(&dir);
    assert_ne!(saved, first, "save_topics 가 저장한다");
    // 바뀐 것이 없으면 다시 쓰지 않는다.
    w.save_topics().unwrap();
    assert_eq!(stamp(&dir), saved);
    // 버릴 때 미룬 변경을 저장한다.
    add(&mut w, 3, "마을버스 노선 개편");
    w.commit().unwrap();
    assert_eq!(stamp(&dir), saved);
    drop(w);
    assert_ne!(stamp(&dir), saved, "버릴 때 저장");
    assert!(index.reload().unwrap());
    assert_eq!(index.search("노선 개편", &SearchOptions::default()).unwrap().total_docs, 1);
    drop(index);
    let _ = std::fs::remove_dir_all(&dir);
}
