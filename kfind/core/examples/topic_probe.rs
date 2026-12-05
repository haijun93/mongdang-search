//! MONGSPLIT4 측정: 주제표(`topics.bin`) 읽기·저장 비용(메모리 매핑 형식이 필요한지 판단용).
//! `topic_probe <색인 폴더 사본> [반복]` — 읽기 시간·읽은 뒤 늘어난 전용 메모리·저장(다른 임시 폴더에) 시간을 적는다.
//! 원본 폴더에는 쓰지 않는다.
use kfind_core::TopicTable;
use std::path::PathBuf;
use std::time::Instant;

fn private_mb() -> f64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, c.cb);
        c.PrivateUsage as f64 / 1048576.0
    }
    #[cfg(not(windows))]
    0.0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(&args[0]);
    let reps: usize = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(3);
    let size = std::fs::metadata(dir.join("topics.bin")).map(|m| m.len()).unwrap_or(0);
    let out = std::env::temp_dir().join(format!("mongsplit4-topic-probe-{}", std::process::id()));
    std::fs::create_dir_all(&out).unwrap();
    println!("topics.bin {:.1}MB", size as f64 / 1048576.0);
    for _ in 0..reps {
        let m0 = private_mb();
        let t = Instant::now();
        let mut table = TopicTable::load(&dir).expect("주제표 읽기");
        let load_ms = t.elapsed().as_secs_f64() * 1000.0;
        let m1 = private_mb();
        let t = Instant::now();
        table.save(&out).expect("저장");
        let save_ms = t.elapsed().as_secs_f64() * 1000.0;
        drop(table);
        println!("load_ms={load_ms:.0} private_delta_mb={:.1} save_ms={save_ms:.0}", m1 - m0);
    }
    let _ = std::fs::remove_dir_all(&out);
}
