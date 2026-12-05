//! MONGSPLIT5: 주제표 바뀜 일지(`topics.log`). 바닥 파일(`topics.bin`)이 크면 늦게 읽기 쓰기 쪽의 `save_topics` 는
//! 바닥 파일을 읽지도 다시 쓰지도 않고 바뀐 문서만 일지에 덧붙인다. 읽는 쪽은 바닥 + 일지를 읽어 처음부터 고친 것과
//! 같은 표를 얻고, 일지가 커지면 한 번 합친다. 쓰다 만 끝·옛 바닥의 일지는 버린다.
use kfind_core::{DocumentMeta, Index, JOURNAL_COMPACT_DIVISOR, JOURNAL_MIN_BASE, Sentence, TOPICS_LOG_NAME, TopicTable, Writer, WriterOptions};
use std::path::{Path, PathBuf};

const WORDS: &[&str] = &[
    "공영주차장", "하천정비", "도시재생", "청년일자리", "마을버스", "노선개편", "복지시설", "안전점검", "문화축제", "환경정화",
    "교통안전", "주민참여", "예산편성", "재난대응", "스마트도시", "공공도서관", "체육시설", "보건소", "어린이집", "경로당",
    "상수도", "하수처리", "녹지조성", "자전거도로", "전통시장", "소상공인", "일자리센터", "평생학습", "관광안내", "지역축제",
];

fn add(w: &mut Writer, id: u64, salt: u64) {
    let pick = |k: u64| WORDS[((id.wrapping_mul(2654435761) ^ salt).wrapping_add(k * 7919) % WORDS.len() as u64) as usize];
    let title = format!("{} {} 추진 계획 {id}", pick(1), pick(2));
    let body: Vec<String> = (0..24).map(|k| format!("{} {} 관련 {} 세부 내용 {}번 항목 {}", pick(k + 3), pick(k + 4), pick(k + 5), k, id % 97)).collect();
    let mut s = vec![Sentence { para: 0, level: 0, text: &title }];
    s.extend(body.iter().enumerate().map(|(k, t)| Sentence { para: k as u32 + 1, level: 8, text: t }));
    let meta = DocumentMeta { path: Some(format!(r"C:\합성\{}\문서{id}.hwpx", pick(9))), file_type: Some("hwpx".into()) };
    w.add_document_with_meta(id, 20260000 + (id % 365) as i64, &meta, &s).unwrap();
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let name = e.file_name();
        if name.to_string_lossy().contains("lock") {
            continue;
        }
        std::fs::copy(e.path(), to.join(name)).unwrap();
    }
}

fn stamp(dir: &Path) -> (u64, std::time::SystemTime) {
    let m = std::fs::metadata(dir.join("topics.bin")).unwrap();
    (m.len(), m.modified().unwrap())
}

fn same(a: &TopicTable, b: &TopicTable) {
    assert_eq!(a.total_docs, b.total_docs);
    assert_eq!(a.stats, b.stats);
    assert_eq!(a.doc_entries, b.doc_entries);
}

/// 같은 바뀜을 (바닥 + 일지) 쪽과 (통째로 읽고 고쳐 저장) 쪽에 적용한다.
fn edit(w: &mut Writer, round: u64) {
    add(w, 900_000 + round, 1);
    add(w, 3 + round, 99 + round);
    w.delete_document(5 + round * 11).unwrap();
    add(w, 900_000 + round, 2);
    w.commit().unwrap();
}

fn base_index(root: &Path) -> PathBuf {
    let dir = root.join("base");
    let mut w = Writer::create(&dir, WriterOptions::default()).unwrap();
    let mut id = 0;
    while id < 200_000 {
        for _ in 0..500 {
            add(&mut w, id, 0);
            id += 1;
        }
        w.commit().unwrap();
        w.save_topics().unwrap();
        if std::fs::metadata(dir.join("topics.bin")).map(|m| m.len()).unwrap_or(0) >= JOURNAL_MIN_BASE + (JOURNAL_MIN_BASE >> 3) {
            break;
        }
    }
    drop(w);
    dir
}

#[test]
fn journal_appends_without_rewriting_and_matches_eager_updates() {
    let root = std::env::temp_dir().join(format!("mongsplit5-topic-journal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let base = base_index(&root);
    let (journal, eager) = (root.join("journal"), root.join("eager"));
    copy_dir(&base, &journal);
    copy_dir(&base, &eager);
    let base_size = stamp(&journal).0;
    assert!(base_size >= JOURNAL_MIN_BASE);

    // 읽는 쪽은 바뀌기 전 주제표를 먼저 읽어 둔다.
    let mut reader = Index::open(&journal).unwrap();
    assert!(reader.autocomplete("특별하천", 5).is_empty());

    for round in 0..3 {
        let before = stamp(&journal);
        let mut w = Writer::open_deferred(&journal, WriterOptions::default()).unwrap();
        edit(&mut w, round);
        w.save_topics().unwrap();
        assert_eq!(w.topics.total_docs, 0, "일지에 덧붙일 때는 바닥 주제표를 읽지 않는다");
        drop(w);
        assert_eq!(stamp(&journal), before, "바닥 파일을 다시 쓰지 않는다");
        assert!(journal.join(TOPICS_LOG_NAME).is_file());

        let mut e = Writer::open(&eager, WriterOptions::default()).unwrap();
        edit(&mut e, round);
        drop(e);
        same(&TopicTable::load(&journal).unwrap(), &TopicTable::load(&eager).unwrap());
    }

    // 읽는 쪽: 일지가 바뀌면 reload 뒤 새 낱말이 주제 기능에 보인다.
    let mut w = Writer::open_deferred(&journal, WriterOptions::default()).unwrap();
    let title = "특별하천정비 추진 계획";
    let meta = DocumentMeta { path: Some(r"C:\합성\특별\특별하천정비.hwpx".into()), file_type: Some("hwpx".into()) };
    w.add_document_with_meta(990_001, 20261205, &meta, &[Sentence { para: 0, level: 0, text: title }]).unwrap();
    w.commit().unwrap();
    w.save_topics().unwrap();
    drop(w);
    assert!(reader.reload().unwrap());
    assert!(!reader.autocomplete("특별하천", 5).is_empty(), "일지의 바뀜이 읽는 쪽에 보인다");

    // 쓰다 만 끝(깨진 기록)은 버리고, 다음 덧붙이기는 그 앞에서 잇는다.
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(journal.join(TOPICS_LOG_NAME)).unwrap();
        f.write_all(&[200, 0, 0, 0, 1, 2, 3]).unwrap();
    }
    let mut e = Writer::open(&eager, WriterOptions::default()).unwrap();
    e.add_document_with_meta(990_001, 20261205, &meta, &[Sentence { para: 0, level: 0, text: title }]).unwrap();
    e.commit().unwrap();
    drop(e);
    same(&TopicTable::load(&journal).unwrap(), &TopicTable::load(&eager).unwrap());
    let mut w = Writer::open_deferred(&journal, WriterOptions::default()).unwrap();
    edit(&mut w, 7);
    drop(w);
    let mut e = Writer::open(&eager, WriterOptions::default()).unwrap();
    edit(&mut e, 7);
    drop(e);
    same(&TopicTable::load(&journal).unwrap(), &TopicTable::load(&eager).unwrap());

    // 일지가 바닥의 1/4 을 넘게 되면 한 번 합친다(바닥을 다시 쓰고 일지를 지운다).
    let log_before = std::fs::read(journal.join(TOPICS_LOG_NAME)).unwrap();
    let mut rounds = 0u64;
    loop {
        let before = stamp(&journal);
        let mut w = Writer::open_deferred(&journal, WriterOptions::default()).unwrap();
        for k in 0..400 {
            add(&mut w, 10 + k, 1000 + rounds);
        }
        w.commit().unwrap();
        w.save_topics().unwrap();
        drop(w);
        let mut e = Writer::open(&eager, WriterOptions::default()).unwrap();
        for k in 0..400 {
            add(&mut e, 10 + k, 1000 + rounds);
        }
        e.commit().unwrap();
        drop(e);
        rounds += 1;
        if stamp(&journal) != before {
            assert!(!journal.join(TOPICS_LOG_NAME).exists(), "합친 뒤 일지를 지운다");
            break;
        }
        let log = std::fs::metadata(journal.join(TOPICS_LOG_NAME)).unwrap().len();
        assert!(log <= base_size / JOURNAL_COMPACT_DIVISOR, "일지 {log} 가 상한을 넘음");
        assert!(rounds < 200, "합치지 않음");
    }
    same(&TopicTable::load(&journal).unwrap(), &TopicTable::load(&eager).unwrap());

    // 옛 바닥의 일지(합치기 직후 지우기 전에 멈춘 경우)는 읽지 않는다.
    std::fs::write(journal.join(TOPICS_LOG_NAME), &log_before).unwrap();
    same(&TopicTable::load(&journal).unwrap(), &TopicTable::load(&eager).unwrap());
    drop(reader);
    let _ = std::fs::remove_dir_all(&root);
}

/// 악성·깨진 일지: 길이 거짓말·잘못된 종류·잘린 글자·무작위 바이트로도 읽기가 멈추거나 패닉하지 않는다.
#[test]
fn corrupt_journal_is_ignored_safely() {
    let root = std::env::temp_dir().join(format!("mongsplit5-topic-journal-bad-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let base = base_index(&root);
    let reference = TopicTable::load(&base).unwrap();
    let bin = std::fs::read(base.join("topics.bin")).unwrap();
    let hash = &bin[bin.len() - 8..];
    let mut head = b"KFTOPLG\x1a".to_vec();
    head.extend_from_slice(hash);
    let mut cases: Vec<Vec<u8>> = vec![
        vec![],
        b"KFTOPLG\x1a".to_vec(),
        [head.clone(), vec![0xff, 0xff, 0xff, 0x7f]].concat(),
        [head.clone(), 9u32.to_le_bytes().to_vec(), vec![9; 9], vec![0; 8]].concat(),
    ];
    let mut s = 0x9e37_79b9u64;
    for _ in 0..200 {
        let mut c = head.clone();
        for _ in 0..(s % 300) {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            c.push((s >> 40) as u8);
        }
        cases.push(c);
    }
    for c in cases {
        std::fs::write(base.join(TOPICS_LOG_NAME), &c).unwrap();
        same(&TopicTable::load(&base).unwrap(), &reference);
    }
    let _ = std::fs::remove_dir_all(&root);
}
