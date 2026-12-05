//! MONGSPLIT5: 사용자 모드 경로 표(`LiveTree`)의 전용 메모리를 디스크 없이 합성 색인(메모리 안)으로 잰다.
//! 330만 항목처럼 디스크에 만들기 어려운 크기용. 폴더 `N/100`, 파일 N(이름 생성기는 `everything-compare` 와 같은 낱말).
//!
//! cargo run --release -p kfind-names --example live_tree_scale -- [항목 수]
#[cfg(windows)]
fn main() {
    use kfind_names::{Builder, LiveTree};
    use std::time::Instant;
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    fn private_mb() -> f64 {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, c.cb) };
        c.PrivateUsage as f64 / 1048576.0
    }
    const WORDS: &[&str] = &[
        "보고서", "예산", "집행", "계획", "추진", "사업", "주차장", "공영", "확충", "도로", "하천", "정비", "민원", "회의", "결과",
        "점검", "안전", "시설", "관리", "주민", "의견", "교통", "버스", "노선", "환경", "복지", "청년", "일자리", "문화", "축제",
        "budget", "plan", "report", "meeting", "draft", "final", "review", "minutes", "summary", "data",
    ];
    const EXTS: &[&str] = &["hwp", "hwpx", "pdf", "docx", "xlsx", "txt", "jpg", "png", "pptx", "md"];
    let files: usize = std::env::args().nth(1).and_then(|v| v.parse().ok()).unwrap_or(100_000);
    let mut s = 0x5EED_1234u64;
    let mut next = || {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (s >> 33) as usize
    };
    let mut b = Builder::new();
    let vol = b.add_volume("X:", 0);
    let dirs = (files / 100).max(1);
    let mut rec = 1u64;
    for d in 0..dirs {
        let dir_rec = rec;
        rec += 1;
        let name = format!("{} {} {d:04}", WORDS[next() % WORDS.len()], WORDS[next() % WORDS.len()]);
        b.push_meta(vol, dir_rec, 0, &name, 0x10, u64::MAX, 1);
        for f in 0..files / dirs {
            let n = 2 + next() % 3;
            let parts: Vec<&str> = (0..n).map(|_| WORDS[next() % WORDS.len()]).collect();
            let ext = EXTS[next() % EXTS.len()];
            b.push_meta(vol, rec, dir_rec, &format!("{} {f:03}.{ext}", parts.join(" ")), 0x20, 0, 1);
            rec += 1;
        }
    }
    let names = b.finish();
    let p0 = private_mb();
    let t = Instant::now();
    let tree = LiveTree::from_names(&names, 0, "X:");
    println!(
        "entries={} live_tree.len={} build_ms={:.0} private +{:.1}MB ({:.1} B/항목)",
        names.len(),
        tree.len(),
        t.elapsed().as_secs_f64() * 1000.0,
        private_mb() - p0,
        (private_mb() - p0) * 1048576.0 / names.len() as f64
    );
}

#[cfg(not(windows))]
fn main() {}
