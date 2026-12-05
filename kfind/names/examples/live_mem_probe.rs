//! MONGSPLIT5: 사용자 모드(폴더 순회 + 감시) 파일명 색인의 전용 메모리를 단계별로 잰다.
//! 합성 폴더(파일 N + 폴더 N/100, `everything-compare` 와 같은 이름 생성기)를 만들거나 이미 있는 폴더를 쓴다.
//!
//! cargo run --release -p kfind-names --example live_mem_probe -- <빈 폴더 또는 합성 폴더> [파일 수]
#[cfg(windows)]
fn main() {
    use kfind_names::{Builder, LiveTree, Options, Searcher, Sort, parse, walk};
    use std::path::Path;
    use std::time::Instant;
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    unsafe extern "system" {
        fn GetProcessHeap() -> *mut core::ffi::c_void;
        fn HeapCompact(h: *mut core::ffi::c_void, flags: u32) -> usize;
        fn HeapSetInformation(h: *mut core::ffi::c_void, class: i32, info: *mut core::ffi::c_void, len: usize) -> i32;
    }
    fn trim() {
        #[repr(C)]
        struct Opt {
            version: u32,
            flags: u32,
        }
        unsafe {
            let h = GetProcessHeap();
            HeapCompact(h, 0);
            let mut o = Opt { version: 1, flags: 0 };
            HeapSetInformation(h, 3, &mut o as *mut _ as *mut _, 8);
        }
    }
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
    fn make_tree(root: &Path, files: usize) {
        let mut s = 0x5EED_1234u64;
        let mut next = || {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as usize
        };
        let dirs = (files / 100).max(1);
        for d in 0..dirs {
            let dir = root.join(format!("{} {} {d:04}", WORDS[next() % WORDS.len()], WORDS[next() % WORDS.len()]));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..files / dirs {
                let n = 2 + next() % 3;
                let name: Vec<&str> = (0..n).map(|_| WORDS[next() % WORDS.len()]).collect();
                let ext = EXTS[next() % EXTS.len()];
                std::fs::write(dir.join(format!("{} {f:03}.{ext}", name.join(" "))), b"").unwrap();
            }
        }
    }

    let args: Vec<String> = std::env::args().collect();
    let root = args.get(1).expect("폴더").replace('/', "\\");
    if let Some(n) = args.get(2).and_then(|v| v.parse().ok()) {
        if std::fs::read_dir(&root).map(|mut d| d.next().is_none()).unwrap_or(true) {
            make_tree(Path::new(&root), n);
        }
    }
    let p0 = private_mb();
    let t = Instant::now();
    let mut b = Builder::new();
    walk::index_tree(&mut b, &root);
    let p_walk = private_mb();
    let mut names = b.finish();
    let p_built = private_mb();
    trim();
    let p_trim = private_mb();
    println!("heap trim after build: {p_built:.1} -> {p_trim:.1}MB");
    let heap = names.heap_bytes();
    println!(
        "entries={} walk+finish_ms={:.0} heap_bytes={} ({:.1} B/항목) private: 시작 {p0:.1} / 순회 뒤 {p_walk:.1} / 만든 뒤 {p_built:.1}MB",
        names.len(),
        t.elapsed().as_secs_f64() * 1000.0,
        heap,
        heap as f64 / names.len() as f64
    );
    println!("heap_breakdown={:?}", names.heap_breakdown());
    let t = Instant::now();
    let tree = LiveTree::from_names(&names, 0, &root);
    let p_tree = private_mb();
    println!(
        "live_tree entries={} heap_bytes={} build_ms={:.1} private 뒤 {p_tree:.1}MB (+{:.1}MB)",
        tree.len(),
        tree.heap_bytes(),
        t.elapsed().as_secs_f64() * 1000.0,
        p_tree - p_built
    );
    let view = names.view();
    let mut searcher = Searcher::new();
    let mut times = Vec::new();
    let mut totals = Vec::new();
    for q in ["보고서", "예산 계획", "*.hwpx", "보고*", "budget", "주차장 확충 0", "없는낱말"] {
        let mut v = Vec::new();
        let mut total = 0;
        for _ in 0..15 {
            let opts = Options { limit: 1, sort: Sort::Relevance, ..Default::default() };
            let t = Instant::now();
            let r = searcher.search(&view, names.generation() + v.len() as u64 + 1, &parse(q), &opts).unwrap();
            v.push(t.elapsed().as_secs_f64() * 1000.0);
            total = r.total;
        }
        v.sort_by(f64::total_cmp);
        times.push(format!("{q}={:.3}ms", v[7]));
        totals.push(total);
    }
    println!("query p50 {} totals={totals:?} private 뒤 {:.1}MB", times.join(" "), private_mb());
    drop(view);
    let before = private_mb();
    let root_rec = names.volumes()[0].root_rec;
    for k in 0..3u64 {
        let r = names.volumes()[0].recmap.len() as u64; names.upsert_meta(0, r, root_rec, &format!("반영시험{k}.hwpx"), 0x20, Some(0), Some(1));
    }
    println!("upsert 3: private {before:.1} -> {:.1}MB heap_bytes={}", private_mb(), names.heap_bytes());
    drop(tree);
}

#[cfg(not(windows))]
fn main() {}
