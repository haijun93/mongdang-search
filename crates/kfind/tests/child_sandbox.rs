//! MONGSPLIT4: 추출 자식(`mongdang-index.exe --extract`)의 격리가 **실제로** 걸렸는지 부모 쪽에서 확인한다.
//! - 자식 토큰의 무결성 수준이 낮음(0x1000)인가, 작업 개체 안에 있고 상한(메모리 256MB·프로세스 1개·닫으면 끝냄·예외 시
//!   바로 끝냄)이 걸렸는가.
//! - 기능으로도: 낮은 무결성 자식은 보통 수준 폴더(임시 폴더)에 파일을 쓰지 못하고, 프로세스를 띄우지 못한다
//!   (디버그 빌드 결함 흉내 `write`·`spawn`).
//! 임시 폴더의 합성 HWP 만 쓴다.
#![cfg(windows)]
use kfind_doctext::Limits;
use kfind_doctext::child::{CHILD_MEMORY, Extractor};
use kfind_doctext::synth::{self, HwpOptions, p};
use std::path::PathBuf;

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mongsplit4-sandbox-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn doc(dir: &std::path::Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, synth::hwp(&[vec![p(0, "격리 시험 문서"), p(0, "본문 한 줄")]], &HwpOptions::default())).unwrap();
    path
}

#[test]
fn child_token_is_low_integrity_and_job_limits_are_applied() {
    // SAFETY: 이 시험 바이너리의 모든 시험이 같은 값을 쓴다.
    unsafe { std::env::set_var("MONGDANG_EXTRACT_FAULT", "격리쓰기=write;격리띄우기=spawn") };
    let dir = temp("token");
    let mut x = Extractor::new(env!("CARGO_BIN_EXE_mongdang-index").into());
    assert!(x.sandbox().is_none());
    let paras = x.extract(&doc(&dir, "보통.hwp"), &Limits::default()).unwrap();
    assert_eq!(paras[0].t, "격리 시험 문서");
    let s = x.sandbox().expect("자식이 살아 있어야 함");
    assert_eq!(s.integrity_rid, Some(0x1000), "자식 무결성 수준이 낮음이 아님: {s:?}");
    assert!(s.in_job, "{s:?}");
    assert_eq!(s.memory_limit, CHILD_MEMORY, "{s:?}");
    assert_eq!(s.active_process_limit, 1, "{s:?}");
    assert!(s.kill_on_close && s.die_on_unhandled_exception, "{s:?}");
    // 부모(시험)는 보통 이상 수준이어야 비교가 뜻이 있다.
    assert!(kfind_doctext::child::integrity_rid().is_some_and(|r| r >= 0x2000));

    // 기능 확인 1: 보통 수준 폴더에 쓰기를 시도해도 파일이 생기지 않는다(문서는 그대로 읽힘).
    let w = doc(&dir, "격리쓰기.hwp");
    assert!(x.extract(&w, &Limits::default()).is_ok());
    assert!(!w.with_extension("written").exists(), "낮은 무결성 자식이 보통 수준 폴더에 썼다");
    // 기능 확인 2: 프로세스를 띄우지 못한다(띄우면 자식이 패닉으로 알림 → Crashed).
    let s2 = doc(&dir, "격리띄우기.hwp");
    let r = x.extract(&s2, &Limits::default());
    assert!(r.is_ok(), "자식이 프로세스를 띄웠다: {r:?}");
    assert!(x.child_pid().is_some(), "자식이 끝나면 안 됨(띄우기 실패는 오류가 아님)");
    x.close();
    assert!(x.sandbox().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
