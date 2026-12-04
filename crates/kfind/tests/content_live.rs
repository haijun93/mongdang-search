//! MONGSPLIT2: 본문 일꾼(등록 폴더 → 추출 → 색인, 폴더 감시 즉시 반영). 임시 폴더의 합성 문서만 쓴다.
#[path = "../../../kfind/doctext/tests/common/mod.rs"]
#[allow(dead_code)]
mod common;

use kfind::pipe::{Handler, Request};
use serde_json::Value;
use std::path::Path;
use std::time::{Duration, Instant};

const SID: &str = "S-1-5-21-77";

fn wait_for(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) -> Duration {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < limit, "timeout: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
    t.elapsed()
}

fn paths(h: &Handler, text: &str) -> Vec<String> {
    match h.handle(SID, Request::Query { id: 1, text: text.into(), top: 50 }) {
        Ok(v) => {
            let mut p: Vec<String> = v["hits"]
                .as_array()
                .unwrap()
                .iter()
                // 지운 직후 앞 세대 색인으로 찾은 문서는 문서 표에 없어 path 가 null 이다(파이프 규약). 결과에서 뺀다.
                .filter_map(|h| h["path"].as_str())
                .map(|p| Path::new(p).file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            p.sort();
            p
        }
        Err(_) => Vec::new(),
    }
}

fn status(h: &Handler) -> Value {
    h.handle(SID, kfind::pipe::decode(br#"{"command":"content_status"}"#).unwrap()).unwrap()
}

fn idle(h: &Handler) -> bool {
    let s = status(h);
    s["state"] == "idle" && s["backlog"] == 0 && s["pending"] == 0
}

fn start(root: &Path) -> Handler {
    let h = Handler::new(root.to_path_buf());
    h.start_content(Vec::new()).unwrap();
    h
}

#[test]
fn scan_then_live_save_modify_rename_delete() {
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let d = docs.path();
    std::fs::write(d.join("공영주차장 계획.hwpx"), common::plan_document()).unwrap();
    std::fs::create_dir(d.join("하위")).unwrap();
    std::fs::write(d.join("하위").join("하천 보고.docx"), common::docx()).unwrap();
    std::fs::write(d.join("안내.md"), "# 신청 안내\n\n본인 확인 서류를 낸다.\n").unwrap();
    std::fs::write(d.join("~$하천 보고.docx"), common::docx()).unwrap();
    std::fs::write(d.join("깨진 문서.hwpx"), b"PK\x03\x04 not really").unwrap();
    std::fs::create_dir(d.join(".git")).unwrap();
    std::fs::write(d.join(".git").join("숨은.md"), "숨은 폴더 문서 내용").unwrap();
    let h = start(index.path());
    h.set_content_roots(SID, vec![d.to_string_lossy().into_owned()]).unwrap();
    wait_for("initial scan", Duration::from_secs(30), || idle(&h) && !paths(&h, "추진 배경").is_empty());
    assert_eq!(paths(&h, "추진 배경"), ["공영주차장 계획.hwpx"]);
    assert_eq!(paths(&h, "제방 보강"), ["하천 보고.docx"], "임시 파일 ~$ 는 색인하지 않는다");
    assert_eq!(paths(&h, "본인 확인"), ["안내.md"]);
    assert!(paths(&h, "숨은 폴더").is_empty());
    let s = status(&h);
    let skipped = s["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{s}");
    assert!(skipped[0]["path"].as_str().unwrap().ends_with("깨진 문서.hwpx"));
    assert_eq!(skipped[0]["code"], "broken");
    assert_eq!(skipped[0]["reason"], "문서 파일이 깨져 있어 읽지 못했습니다");
    // 위계: 장 제목.
    let r = h.handle(SID, Request::Query { id: 2, text: "추진 배경".into(), top: 5 }).unwrap();
    assert_eq!(r["hits"][0]["level"], 1);

    // 새 문서 저장 → 본문 검색에 나올 때까지.
    let started = Instant::now();
    std::fs::write(d.join("새 회의.hwpx"), common::meeting_document()).unwrap();
    wait_for("live add", Duration::from_secs(5), || paths(&h, "노선 개편") == ["새 회의.hwpx"]);
    eprintln!("MONGSPLIT2 live_add_ms={}", started.elapsed().as_millis());
    // 같은 파일을 여러 번 이어 저장해도 한 번에 모아 읽는다.
    let before = status(&h)["indexed"].as_u64().unwrap();
    for _ in 0..5 {
        std::fs::write(d.join("새 회의.hwpx"), common::meeting_document()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_for("coalesced", Duration::from_secs(5), || idle(&h) && status(&h)["indexed"].as_u64().unwrap() > before);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(status(&h)["indexed"].as_u64().unwrap(), before + 1, "연속 저장 5번 → 한 번 읽기");
    // 내용 바꾸기.
    let started = Instant::now();
    std::fs::write(d.join("공영주차장 계획.hwpx"), common::meeting_document()).unwrap();
    wait_for("live modify", Duration::from_secs(5), || paths(&h, "추진 배경").is_empty());
    eprintln!("MONGSPLIT2 live_modify_ms={}", started.elapsed().as_millis());
    assert_eq!(paths(&h, "노선 개편"), ["공영주차장 계획.hwpx", "새 회의.hwpx"]);
    // 이름 바꾸기·폴더 이름 바꾸기·지우기.
    std::fs::rename(d.join("새 회의.hwpx"), d.join("바뀐 회의.hwpx")).unwrap();
    wait_for("rename", Duration::from_secs(5), || paths(&h, "노선 개편") == ["공영주차장 계획.hwpx", "바뀐 회의.hwpx"]);
    std::fs::rename(d.join("하위"), d.join("옮긴 폴더")).unwrap();
    wait_for("dir rename", Duration::from_secs(5), || {
        let r = h.handle(SID, Request::Query { id: 3, text: "제방 보강".into(), top: 5 }).unwrap();
        r["hits"][0]["path"].as_str().is_some_and(|p| p.contains("옮긴 폴더"))
    });
    std::fs::remove_file(d.join("바뀐 회의.hwpx")).unwrap();
    wait_for("delete", Duration::from_secs(5), || paths(&h, "노선 개편") == ["공영주차장 계획.hwpx"]);
    std::fs::remove_dir_all(d.join("옮긴 폴더")).unwrap();
    wait_for("dir delete", Duration::from_secs(5), || paths(&h, "제방 보강").is_empty());
    // 임시 파일은 저장해도 색인하지 않는다.
    std::fs::write(d.join("~$임시.docx"), common::docx()).unwrap();
    std::thread::sleep(Duration::from_millis(1200));
    assert!(paths(&h, "제방 보강").is_empty());
    // 깨진 문서를 고치면 건너뜀 기록이 없어진다.
    std::fs::write(d.join("깨진 문서.hwpx"), common::plan_document()).unwrap();
    wait_for("fixed", Duration::from_secs(5), || paths(&h, "추진 배경") == ["깨진 문서.hwpx"]);
    assert_eq!(status(&h)["skipped_count"], 0);
    h.content().shutdown();
    assert_eq!(status(&h)["state"], "stopped");
}

#[test]
fn locked_file_is_read_after_it_is_released() {
    use std::os::windows::fs::OpenOptionsExt;
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let path = docs.path().join("편집 중.hwpx");
    std::fs::write(&path, common::plan_document()).unwrap();
    // 한/글처럼 공유 없이 연다(다른 프로그램은 읽지 못함).
    let lock = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path).unwrap();
    let h = start(index.path());
    h.set_content_roots(SID, vec![docs.path().to_string_lossy().into_owned()]).unwrap();
    wait_for("retry scheduled", Duration::from_secs(10), || status(&h)["pending"].as_u64() == Some(1));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(paths(&h, "추진 배경").is_empty());
    assert_eq!(status(&h)["skipped_count"], 0, "잠김은 건너뜀이 아니라 다시 시도");
    drop(lock);
    wait_for("read after unlock", Duration::from_secs(15), || paths(&h, "추진 배경") == ["편집 중.hwpx"]);
    h.content().shutdown();
}

#[test]
fn restart_reads_only_changed_files_and_corrupt_index_is_rebuilt() {
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    for i in 0..20 {
        std::fs::write(docs.path().join(format!("계획 {i}.hwpx")), common::plan_document()).unwrap();
    }
    let h = start(index.path());
    h.set_content_roots(SID, vec![docs.path().to_string_lossy().into_owned()]).unwrap();
    wait_for("first", Duration::from_secs(30), || idle(&h) && paths(&h, "추진 배경").len() == 20);
    assert_eq!(status(&h)["indexed"], 20);
    h.content().shutdown();
    drop(h);
    // 꺼진 동안 하나 바꾸고 하나 지운다.
    std::fs::write(docs.path().join("계획 3.hwpx"), common::meeting_document()).unwrap();
    std::fs::remove_file(docs.path().join("계획 4.hwpx")).unwrap();
    let h = start(index.path());
    wait_for("incremental", Duration::from_secs(30), || idle(&h) && status(&h)["scans"].as_u64() >= Some(1) && paths(&h, "노선 개편").len() == 1);
    let s = status(&h);
    assert_eq!(s["indexed"], 1, "바뀐 문서 하나만 다시 읽음: {s}");
    assert_eq!(s["removed"], 1, "{s}");
    assert_eq!(paths(&h, "추진 배경").len(), 18);
    assert_eq!(s["roots"][0].as_str().unwrap().to_lowercase(), docs.path().to_string_lossy().to_lowercase(), "저장된 등록 폴더");
    h.content().shutdown();
    drop(h);
    // 색인 목록 파일을 망가뜨린다 → 다음 시작에서 새로 만들고 다시 채운다.
    let manifest = index.path().join(SID).join("MANIFEST.kfm");
    let mut bytes = std::fs::read(&manifest).unwrap();
    let n = bytes.len();
    bytes[n / 2] ^= 0xFF;
    std::fs::write(&manifest, bytes).unwrap();
    let h = start(index.path());
    wait_for("rebuilt", Duration::from_secs(30), || idle(&h) && paths(&h, "추진 배경").len() == 18);
    let s = status(&h);
    assert_eq!(s["rebuilds"], 1, "{s}");
    assert_eq!(s["indexed"], 19, "{s}");
    h.content().shutdown();
}

#[test]
fn cloud_only_files_are_not_opened() {
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_OFFLINE, SetFileAttributesW};
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let cloud = docs.path().join("온라인 전용.hwpx");
    std::fs::write(&cloud, common::plan_document()).unwrap();
    let wide: Vec<u16> = cloud.to_string_lossy().encode_utf16().chain([0]).collect();
    assert_ne!(unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_OFFLINE) }, 0);
    std::fs::write(docs.path().join("내 PC.hwpx"), common::meeting_document()).unwrap();
    let h = start(index.path());
    h.set_content_roots(SID, vec![docs.path().to_string_lossy().into_owned()]).unwrap();
    wait_for("scan", Duration::from_secs(20), || idle(&h) && paths(&h, "노선 개편").len() == 1);
    assert!(paths(&h, "추진 배경").is_empty());
    let s = status(&h);
    assert!(s["cloud_only"].as_u64().unwrap() >= 1, "{s}");
    assert_eq!(s["skipped_count"], 0);
    h.content().shutdown();
    unsafe { SetFileAttributesW(wide.as_ptr(), 0x80) };
}

#[test]
fn battery_saver_pauses_the_backlog() {
    use std::sync::atomic::Ordering;
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    std::fs::write(docs.path().join("계획.hwpx"), common::plan_document()).unwrap();
    let h = start(index.path());
    h.content().battery_override.store(1, Ordering::SeqCst);
    h.set_content_roots(SID, vec![docs.path().to_string_lossy().into_owned()]).unwrap();
    wait_for("paused", Duration::from_secs(5), || status(&h)["state"] == "paused");
    std::thread::sleep(Duration::from_millis(800));
    assert!(paths(&h, "추진 배경").is_empty(), "배터리 절약 중에는 밀린 작업을 하지 않는다");
    h.content().battery_override.store(2, Ordering::SeqCst);
    // 다시 확인하는 간격(30초)을 기다리지 않도록 알림 하나로 깨운다.
    std::fs::write(docs.path().join("깨우기.txt"), "깨우는 글").unwrap();
    wait_for("resumed", Duration::from_secs(10), || paths(&h, "추진 배경") == ["계획.hwpx"]);
    h.content().shutdown();
}

#[test]
fn pipe_content_roots_are_checked() {
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let h = start(index.path());
    let me = kfind::pipe::current_sid().unwrap();
    let body = serde_json::to_vec(&serde_json::json!({"command":"content_roots","roots":[docs.path()]})).unwrap();
    let r = h.handle(&me, kfind::pipe::decode(&body).unwrap()).unwrap();
    assert_eq!(r["roots"].as_array().unwrap().len(), 1);
    // 다른 사용자는 사용자 모드 서비스의 등록 폴더를 정할 수 없다.
    assert!(h.handle("S-1-5-21-1-2-3", kfind::pipe::decode(&body).unwrap()).is_err());
    // 상대 경로·없는 폴더는 거절.
    let bad = serde_json::to_vec(&serde_json::json!({"command":"content_roots","roots":["상대 경로"]})).unwrap();
    assert!(h.handle(&me, kfind::pipe::decode(&bad).unwrap()).is_err());
    assert!(index.path().join(&me).join("content_roots.json").is_file());
    h.content().shutdown();
}
