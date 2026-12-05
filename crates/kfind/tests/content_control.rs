//! MONGSPLIT3: 본문 일꾼 — HWP·PDF 를 자식 프로세스에서 읽기(해석기 결함 격리), 일시정지·재개, 배터리 모드,
//! 전체 다시 만들기, 폴더별 상태. 임시 폴더의 합성 문서만 쓴다(실제 사용자 문서 없음).
//!
//! 결함 흉내: 디버그 빌드의 자식(`mongdang-index.exe --extract`)은 `MONGDANG_EXTRACT_FAULT` 에 적힌 표지가 경로에 있으면
//! 패닉·끝남·멈춤·메모리 폭주를 한다(제품 빌드에는 없음). 이 시험 바이너리 안의 시험은 모두 같은 값을 쓴다.
use kfind::pipe::{Handler, Request};
use kfind_doctext::synth::{self, HwpOptions, PdfOptions, line, p};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const FAULTS: &str = "고장패닉=panic;고장끝남=abort;고장멈춤=hang;고장메모리=oom";

fn sid() -> String {
    kfind::pipe::current_sid().unwrap()
}

fn wait_for(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) -> Duration {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < limit, "timeout: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
    t.elapsed()
}

fn call(h: &Handler, json: &str) -> Value {
    h.handle(&sid(), kfind::pipe::decode(json.as_bytes()).unwrap()).unwrap()
}

fn status(h: &Handler) -> Value {
    call(h, r#"{"command":"content_status"}"#)
}

fn idle(h: &Handler) -> bool {
    let s = status(h);
    s["state"] == "idle" && s["backlog"] == 0 && s["pending"] == 0
}

fn names(h: &Handler, text: &str) -> Vec<String> {
    match h.handle(&sid(), Request::Query { id: 1, text: text.into(), top: 50 }) {
        Ok(v) => {
            let mut p: Vec<String> = v["hits"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|h| h["path"].as_str())
                .map(|p| Path::new(p).file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            p.sort();
            p.dedup();
            p
        }
        Err(_) => Vec::new(),
    }
}

fn start(root: &Path) -> Handler {
    // SAFETY: 이 시험 바이너리의 모든 시험이 같은 값을 쓴다(경쟁해도 같은 값).
    unsafe { std::env::set_var("MONGDANG_EXTRACT_FAULT", FAULTS) };
    let h = Handler::new(root.to_path_buf());
    h.content().set_extractor_exe(Some(env!("CARGO_BIN_EXE_mongdang-index").into()));
    h.content().battery_override.store(2, Ordering::SeqCst);
    h.start_content(Vec::new()).unwrap();
    h
}

fn set_roots(h: &Handler, dirs: &[&Path]) -> Value {
    let roots: Vec<String> = dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect();
    call(h, &serde_json::json!({"command":"content_roots","roots":roots}).to_string())
}

/// 이 프로세스가 띄운 자식 중 이름이 색인 서비스 실행 파일인 것의 수.
fn child_extractors() -> usize {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
    let me = std::process::id();
    let mut n = 0;
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            if e.th32ParentProcessID == me && name.eq_ignore_ascii_case(mongdang_ids_index_exe()) {
                n += 1;
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        windows_sys::Win32::Foundation::CloseHandle(snap);
    }
    n
}

fn mongdang_ids_index_exe() -> &'static str {
    "mongdang-index.exe"
}

fn skipped_code(s: &Value, file: &str) -> Option<String> {
    s["skipped"].as_array()?.iter().find(|x| x["path"].as_str().is_some_and(|p| p.ends_with(file))).map(|x| x["code"].as_str().unwrap().to_owned())
}

#[test]
fn hwp_and_pdf_are_read_in_a_child_process_and_it_exits_when_idle() {
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let d = docs.path();
    std::fs::write(d.join("하천 정비 계획.hwp"), synth::hwp_plan_document()).unwrap();
    std::fs::write(d.join("가로등 계획.pdf"), synth::pdf_plan_document(&PdfOptions { compress: true, object_stream: true, ..Default::default() })).unwrap();
    std::fs::write(d.join("스캔본.pdf"), synth::pdf(&[vec![]], &PdfOptions::default())).unwrap();
    std::fs::write(d.join("암호.hwp"), synth::hwp(&[vec![p(0, "비밀")]], &HwpOptions { extra_props: 2, ..Default::default() })).unwrap();
    std::fs::write(d.join("배포용.hwp"), synth::hwp(&[vec![p(0, "배포")]], &HwpOptions { extra_props: 4, ..Default::default() })).unwrap();
    let h = start(index.path());
    set_roots(&h, &[d]);
    wait_for("scan", Duration::from_secs(60), || idle(&h) && !names(&h, "제방 보강").is_empty());
    assert_eq!(names(&h, "제방 보강"), ["하천 정비 계획.hwp"]);
    assert_eq!(names(&h, "보행 안전"), ["가로등 계획.pdf"]);
    let s = status(&h);
    assert!(s["extract_isolated"].as_bool().unwrap(), "{s}");
    assert!(s["extract_children"].as_u64().unwrap() >= 1, "{s}");
    assert_eq!(s["extract_crashes"], 0, "{s}");
    assert_eq!(skipped_code(&s, "스캔본.pdf").as_deref(), Some("image_only"), "{s}");
    assert_eq!(skipped_code(&s, "암호.hwp").as_deref(), Some("encrypted"));
    assert_eq!(skipped_code(&s, "배포용.hwp").as_deref(), Some("distribution"));
    let reasons: Vec<&str> = s["skipped"].as_array().unwrap().iter().map(|x| x["reason"].as_str().unwrap()).collect();
    assert!(reasons.contains(&"글자가 없는 그림(스캔) 문서라 본문을 읽지 않았습니다"), "{reasons:?}");
    assert!(reasons.contains(&"배포용(보호) 문서라 본문을 읽지 않았습니다"));
    for f in ["하천 정비 계획.hwp", "가로등 계획.pdf"] {
        assert!(skipped_code(&s, f).is_none());
    }
    // 위계: HWP 개요 1 → 장(1).
    let v = h.handle(&sid(), Request::Query { id: 2, text: "사업 개요".into(), top: 10 }).unwrap();
    assert!(v.to_string().contains("하천 정비 계획.hwp"), "{v}");
    // 저장 → 검색(자식 프로세스 경로).
    let t = Instant::now();
    std::fs::write(d.join("새 회의.hwp"), synth::hwp(&[vec![p(0, "회의 결과"), p(0, "마을버스 노선을 개편한다.")]], &HwpOptions::default())).unwrap();
    wait_for("live hwp", Duration::from_secs(15), || names(&h, "마을버스 노선") == ["새 회의.hwp"]);
    eprintln!("MONGSPLIT3 hwp save->search {:.0}ms", t.elapsed().as_secs_f64() * 1000.0);
    // 쉴 때(마지막 쓰기 5초 뒤) 자식이 끝난다.
    wait_for("child exits when idle", Duration::from_secs(20), || child_extractors() == 0);
    h.content().shutdown();
}

#[test]
fn parser_faults_in_the_child_skip_only_that_document() {
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let d = docs.path();
    let good = |t: &str| synth::hwp(&[vec![p(0, "정상 문서"), p(0, t)]], &HwpOptions::default());
    std::fs::write(d.join("고장패닉.hwp"), good("패닉 문서 본문")).unwrap();
    std::fs::write(d.join("고장끝남.hwp"), good("끝남 문서 본문")).unwrap();
    std::fs::write(d.join("고장멈춤.pdf"), synth::pdf_plan_document(&PdfOptions::default())).unwrap();
    std::fs::write(d.join("고장메모리.hwp"), good("메모리 문서 본문")).unwrap();
    std::fs::write(d.join("멀쩡함 1.hwp"), good("첫째 멀쩡한 본문")).unwrap();
    std::fs::write(d.join("멀쩡함 2.pdf"), synth::pdf(&[vec![line(10.0, "둘째 멀쩡한 본문")]], &PdfOptions::default())).unwrap();
    let h = start(index.path());
    h.content().set_doc_time(Duration::from_secs(2));
    set_roots(&h, &[d]);
    wait_for("scan with faults", Duration::from_secs(90), || idle(&h) && status(&h)["skipped_count"] == 4);
    assert_eq!(names(&h, "첫째 멀쩡한"), ["멀쩡함 1.hwp"]);
    assert_eq!(names(&h, "둘째 멀쩡한"), ["멀쩡함 2.pdf"]);
    let s = status(&h);
    assert_eq!(skipped_code(&s, "고장패닉.hwp").as_deref(), Some("crashed"), "{s}");
    assert_eq!(skipped_code(&s, "고장끝남.hwp").as_deref(), Some("crashed"), "{s}");
    assert_eq!(skipped_code(&s, "고장멈춤.pdf").as_deref(), Some("timeout"), "{s}");
    assert_eq!(skipped_code(&s, "고장메모리.hwp").as_deref(), Some("too_large"), "{s}");
    // 패닉은 자식 안에서 잡혀 자식이 계속 쓰이고, 끝남·멈춤·메모리는 자식을 새로 띄운다.
    assert!(s["extract_crashes"].as_u64().unwrap() >= 3, "{s}");
    assert!(s["extract_children"].as_u64().unwrap() >= 4, "{s}");
    // 서비스는 계속 답한다: 새 문서 저장도 바로 반영된다.
    std::fs::write(d.join("고친 뒤.hwp"), good("고친 뒤 저장한 본문")).unwrap();
    wait_for("live after faults", Duration::from_secs(15), || names(&h, "고친 뒤 저장한") == ["고친 뒤.hwp"]);
    h.content().shutdown();
}

#[test]
fn pause_resume_battery_modes_rebuild_and_folder_status() {
    let index = tempfile::tempdir().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    for i in 0..5 {
        std::fs::write(a.path().join(format!("가 {i}.md")), format!("# 문서 {i}\n\n공영주차장 확충 {i}번 계획이다.\n")).unwrap();
    }
    std::fs::write(b.path().join("나.md"), "# 하천\n\n제방 보강 계획이다.\n").unwrap();
    std::fs::write(b.path().join("깨짐.hwp"), b"not an ole file").unwrap();
    let h = start(index.path());
    set_roots(&h, &[a.path(), b.path()]);
    wait_for("scan", Duration::from_secs(30), || idle(&h) && names(&h, "공영주차장 확충").len() == 5);
    let s = status(&h);
    let info = s["root_info"].as_array().unwrap();
    assert_eq!(info.len(), 2, "{s}");
    assert_eq!((info[0]["docs"].as_u64(), info[0]["skipped"].as_u64()), (Some(5), Some(0)), "{s}");
    assert_eq!((info[1]["docs"].as_u64(), info[1]["skipped"].as_u64()), (Some(1), Some(1)), "{s}");
    assert!(info[0]["updated_ms"].as_i64().unwrap() > 1_700_000_000_000, "{s}");
    assert_eq!(s["battery_mode"], "live_only");
    assert_eq!(s["paused"], false);

    // 일시정지: 저장해도 반영하지 않고(알림은 모아 둠), 재개하면 반영.
    let s = call(&h, r#"{"command":"content_pause","paused":true}"#);
    assert_eq!((s["state"].as_str(), s["pause_reason"].as_str()), (Some("paused"), Some("user")), "{s}");
    std::fs::write(a.path().join("멈춘 동안.md"), "멈춘 동안 저장한 문서다.").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(names(&h, "멈춘 동안 저장한").is_empty(), "일시정지 중에는 반영하지 않는다");
    assert!(status(&h)["pending"].as_u64().unwrap() >= 1);
    // 설정은 파일에 남는다.
    let saved: Value = serde_json::from_slice(&std::fs::read(index.path().join(sid()).join("content_settings.json")).unwrap()).unwrap();
    assert_eq!(saved["paused"], true);
    call(&h, r#"{"command":"content_pause","paused":false}"#);
    wait_for("resume", Duration::from_secs(10), || names(&h, "멈춘 동안 저장한") == ["멈춘 동안.md"]);

    // 배터리 절약(흉내) + live_only(기본): 즉시 반영은 계속, 새 폴더의 밀린 작업은 멈춤.
    let c = tempfile::tempdir().unwrap();
    for i in 0..3 {
        std::fs::write(c.path().join(format!("다 {i}.md")), format!("배터리 시험 밀린 문서 {i}")).unwrap();
    }
    h.content().battery_override.store(1, Ordering::SeqCst);
    set_roots(&h, &[a.path(), b.path(), c.path()]);
    std::fs::write(a.path().join("배터리 중.md"), "배터리 중 저장한 문서다.").unwrap();
    wait_for("live during battery saver", Duration::from_secs(10), || names(&h, "배터리 중 저장한") == ["배터리 중.md"]);
    let s = status(&h);
    assert_eq!((s["state"].as_str(), s["pause_reason"].as_str()), (Some("paused"), Some("battery")), "{s}");
    assert!(names(&h, "배터리 시험 밀린").is_empty());
    // pause_all: 즉시 반영도 멈춤.
    call(&h, r#"{"command":"content_battery","mode":"pause_all"}"#);
    std::fs::write(a.path().join("모두 멈춤.md"), "모두 멈춤 중 저장한 문서다.").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert!(names(&h, "모두 멈춤 중").is_empty());
    // ignore: 배터리 절약 모드를 따르지 않음 → 밀린 작업·모은 알림 모두 반영.
    call(&h, r#"{"command":"content_battery","mode":"ignore"}"#);
    wait_for("battery ignore", Duration::from_secs(15), || names(&h, "배터리 시험 밀린").len() == 3 && names(&h, "모두 멈춤 중").len() == 1);
    assert!(h.handle(&sid(), kfind::pipe::decode(br#"{"command":"content_battery","mode":"zzz"}"#).unwrap()).is_err());
    h.content().battery_override.store(2, Ordering::SeqCst);
    call(&h, r#"{"command":"content_battery","mode":"live_only"}"#);

    // 전체 다시 만들기: 색인을 비우고 다시 채운다(같은 문서 수), 건너뜀 기록도 다시 만든다.
    wait_for("idle before rebuild", Duration::from_secs(15), || idle(&h));
    let before: Vec<u64> = status(&h)["root_info"].as_array().unwrap().iter().map(|r| r["docs"].as_u64().unwrap()).collect();
    let rebuilds = status(&h)["rebuilds"].as_u64().unwrap();
    call(&h, r#"{"command":"content_rebuild"}"#);
    wait_for("rebuild", Duration::from_secs(30), || {
        idle(&h) && status(&h)["root_info"].as_array().unwrap().iter().map(|r| r["docs"].as_u64().unwrap()).collect::<Vec<_>>() == before
    });
    let s = status(&h);
    assert_eq!(s["rebuilds"].as_u64().unwrap(), rebuilds + 1);
    assert_eq!(s["skipped_count"], 1, "{s}");
    assert_eq!(names(&h, "공영주차장 확충").len(), 5);
    h.content().shutdown();

    // 다시 시작해도 설정(배터리 모드)은 남는다.
    let h2 = start(index.path());
    call(&h2, r#"{"command":"content_battery","mode":"pause_all"}"#);
    h2.content().shutdown();
    let h3 = start(index.path());
    wait_for("settings reload", Duration::from_secs(10), || status(&h3)["battery_mode"] == "pause_all");
    h3.content().shutdown();
}
