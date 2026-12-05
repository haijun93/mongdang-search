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

/// MONGSPLIT3: `open_deferred` 쓰기 쪽은 주제표를 저장할 때까지 읽지 않고(바뀜을 모아 둠), 저장한 결과는 처음부터
/// 읽어 바로 고친 것과 같다. 읽는 쪽은 주제 기능을 처음 쓸 때 주제표를 읽는다.
#[test]
fn lazily_loaded_topics_match_eager_updates() {
    let root = std::env::temp_dir().join(format!("mongsplit3-topic-lazy-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (eager, lazy) = (root.join("eager"), root.join("lazy"));
    for dir in [&eager, &lazy] {
        let mut w = Writer::create(dir, WriterOptions::default()).unwrap();
        for i in 0..40 {
            add(&mut w, i, &format!("공영주차장 확충 계획 {i}"));
        }
        w.commit().unwrap();
    }
    let ops = |w: &mut Writer| {
        add(w, 100, "하천 정비 사업 보고");
        add(w, 3, "마을버스 노선 개편 계획");
        w.delete_document(5).unwrap();
        add(w, 100, "하천 정비 사업 최종 보고");
        w.commit().unwrap();
    };
    let mut a = Writer::open(&eager, WriterOptions::default()).unwrap();
    ops(&mut a);
    drop(a);
    let mut b = Writer::open_deferred(&lazy, WriterOptions::default()).unwrap();
    assert_eq!(b.topics.total_docs, 0, "열 때 주제표를 읽지 않는다");
    ops(&mut b);
    assert_eq!(b.topics.total_docs, 0, "커밋해도 읽지 않는다(바뀜만 모음)");
    b.save_topics().unwrap();
    assert!(b.topics.total_docs > 0);
    drop(b);
    let ta = std::fs::read(eager.join("topics.bin")).unwrap();
    let tb = std::fs::read(lazy.join("topics.bin")).unwrap();
    let (x, y) = (kfind_core::TopicTable::from_bytes(&ta).unwrap(), kfind_core::TopicTable::from_bytes(&tb).unwrap());
    assert_eq!((x.total_docs, &x.stats, &x.doc_entries), (y.total_docs, &y.stats, &y.doc_entries));
    // 읽는 쪽: 열기·검색은 주제표를 읽지 않고, 주제 기능을 처음 쓸 때 읽는다.
    let index = Index::open(&lazy).unwrap();
    assert!(!index.topics_loaded());
    assert_eq!(index.search("하천 정비", &SearchOptions::default()).unwrap().total_docs, 1);
    assert!(!index.topics_loaded());
    assert!(!index.top_topics(5).is_empty());
    assert!(index.topics_loaded());
    let _ = std::fs::remove_dir_all(&root);
}
