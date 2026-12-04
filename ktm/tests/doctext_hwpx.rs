//! MONGSPLIT1 D: 원본 앱 없이 합성 HWPX 의 본문·위계를 Rust 로 뽑아(`kfind-doctext`) 색인하고, 몽땅검색 화면이 쓰는
//! 검색 경로(`ktm::backend::Backend`)로 찾는다. 임시 폴더의 합성 문서만 쓴다.
#[path = "../../kfind/doctext/tests/common/mod.rs"]
mod common;

use kfind_core::{Writer, WriterOptions};
use serde_json::json;

#[test]
fn standalone_body_and_hierarchy_search_from_hwpx() {
    let root = std::env::temp_dir().join(format!("mongsplit1-ktm-doctext-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let docs = root.join("문서");
    let index = root.join("index");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::create_dir_all(&index).unwrap();
    let files = [
        (1u64, "2026 공영주차장 확충 기본계획.hwpx", common::plan_document()),
        (2, "마을버스 회의 결과.hwpx", common::meeting_document()),
    ];
    let mut writer = Writer::open(&index, WriterOptions::default()).unwrap();
    let mut table = String::new();
    for (id, name, bytes) in &files {
        let path = docs.join(name);
        std::fs::write(&path, bytes).unwrap();
        let paras = kfind_doctext::extract_hwpx_path(&path).unwrap();
        kfind_doctext::add_to_index(&mut writer, *id, 20261201, &paras).unwrap();
        let path = path.to_string_lossy().replace('/', "\\");
        table.push_str(&format!("{}\n", json!({"op":"put","key":id.to_string(),"id":id,"meta":{"path":path}})));
    }
    writer.commit().unwrap();
    drop(writer);
    std::fs::write(index.join("doctable.jsonl"), table).unwrap();

    let mut backend = ktm::backend::Backend::open(&index).unwrap();
    // 위계 순: 장 제목(위계 1)에서 찾은 문서.
    let rows = backend.search("추진 배경", true).unwrap();
    assert_eq!(rows.iter().map(|r| (r.name.as_str(), r.level)).collect::<Vec<_>>(),
        vec![("2026 공영주차장 확충 기본계획.hwpx", 1)]);
    // 문서 제목(위계 0)과 본문(8).
    let rows = backend.search("노선 개편", true).unwrap();
    assert_eq!(rows.iter().map(|r| (r.name.as_str(), r.level)).collect::<Vec<_>>(), vec![("마을버스 회의 결과.hwpx", 0)]);
    let rows = backend.search("대상지", false).unwrap();
    assert_eq!(rows.iter().map(|r| (r.name.as_str(), r.level)).collect::<Vec<_>>(),
        vec![("2026 공영주차장 확충 기본계획.hwpx", kfind_doctext::BODY_LEVEL)]);
    // 두 섹션째의 □ 항목과 표 칸도 찾는다.
    assert_eq!(backend.search("재원 확보", true).unwrap()[0].level, 4);
    assert_eq!(backend.search("면수", false).unwrap()[0].level, kfind_doctext::BODY_LEVEL);
    drop(backend);
    let _ = std::fs::remove_dir_all(&root);
}
