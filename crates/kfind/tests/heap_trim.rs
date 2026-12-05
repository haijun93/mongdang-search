//! MONGSPLIT5: 쉴 때 힙 돌려주기(`kfind::memtrim`). 파일명 질의를 여러 번 한 뒤 조용해지면, 질의 임시 배열이 남긴 빈 힙
//! 커밋을 돌려줘 전용 메모리가 줄어든다(합성 10만 항목 서비스: 17.4MB → 3초 쉰 뒤 14.4MB).
//! 전용 메모리를 재므로 다른 시험과 섞이지 않게 따로 둔다. 임시 폴더의 합성 파일만 쓴다.
use kfind::names::NamesService;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

fn private() -> usize {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, c.cb) };
    c.PrivateUsage
}

#[test]
fn names_queries_release_their_heap_once_quiet() {
    let t = tempfile::tempdir().unwrap();
    let words = ["보고서", "예산", "계획", "budget", "report", "회의", "결과", "주차장"];
    for d in 0..40 {
        let dir = t.path().join(format!("{} 폴더 {d:02}", words[d % words.len()]));
        std::fs::create_dir(&dir).unwrap();
        for f in 0..500 {
            let name = format!("{} {} {f:03}.hwpx", words[(d + f) % words.len()], words[(f * 7) % words.len()]);
            std::fs::write(dir.join(name), b"").unwrap();
        }
    }
    let svc = NamesService::new("user");
    svc.build_now(Some(vec![t.path().to_string_lossy().into_owned()]));
    // 만들기 직후 돌려주기가 끝나도록 잠깐 둔다.
    std::thread::sleep(Duration::from_secs(3));
    let before = private();
    let cancel = Arc::new(AtomicBool::new(false));
    for i in 0..40 {
        for q in ["보고서", "예산 계획", "*.hwpx", "보고*", "budget", "re"] {
            let r = svc.query(&format!("S-1-5-21-{}", i % 8), q, 1000, Some(if i % 2 == 0 { "name" } else { "relevance" }), false, cancel.clone()).unwrap();
            assert!(r["total"].as_u64().unwrap() > 0 || q == "re");
        }
    }
    let busy = private();
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut now = busy;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
        now = private();
        if now + 256 * 1024 < busy {
            break;
        }
    }
    eprintln!("private: 질의 전 {before} / 질의 직후 {busy} / 쉰 뒤 {now}");
    assert!(now + 256 * 1024 < busy, "질의 뒤 쉬어도 힙을 돌려주지 않음: {busy} -> {now}");
    svc.shutdown();
}
