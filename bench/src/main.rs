//! MONGSPLIT3: Everything 비교 도구. 같은 합성 폴더를 (1) **따로 이름 붙인 Everything 인스턴스**(임시 폴더에 복사한
//! 실행 파일, 임시 설정·DB, 폴더 색인만)와 (2) 몽땅검색 색인 서비스(`mongdang-index.exe --user`, 시험용 파이프·임시 색인
//! 폴더)에 색인시키고 잰다: 색인 시간, 질의 응답(첫 결과 100개까지) 시간·결과 수, 새 파일 반영 시간, 메모리.
//!
//! 사용자 Everything 은 건드리지 않는다: 설치 폴더의 실행 파일을 읽어 복사만 하고, 다른 인스턴스 이름(`-instance`)·
//! 다른 설정 파일(`-config`)·다른 DB(`-db`)로 띄우며, NTFS 볼륨 자동 포함을 끈 설정으로 합성 폴더만 색인한다. 끝나면
//! 그 인스턴스만 끝낸다(`-instance 이름 -exit`). 만약 그 인스턴스가 합성 폴더 밖 항목을 색인하면 측정을 멈춘다.
//!
//! everything-compare <빈 작업 폴더> --everything <Everything.exe> --index-exe <mongdang-index.exe> [--files N] [--reps R]
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const INSTANCE: &str = "mongsplit3-bench";

const WORDS: &[&str] = &[
    "보고서", "예산", "집행", "계획", "추진", "사업", "주차장", "공영", "확충", "도로", "하천", "정비", "민원", "회의", "결과",
    "점검", "안전", "시설", "관리", "주민", "의견", "교통", "버스", "노선", "환경", "복지", "청년", "일자리", "문화", "축제",
    "budget", "plan", "report", "meeting", "draft", "final", "review", "minutes", "summary", "data",
];
const EXTS: &[&str] = &["hwp", "hwpx", "pdf", "docx", "xlsx", "txt", "jpg", "png", "pptx", "md"];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn pick<'a>(&mut self, v: &[&'a str]) -> &'a str {
        v[self.next() as usize % v.len()]
    }
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn p50(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

/// 합성 폴더: 폴더 `files / 100` 개, 파일 `files` 개(빈 파일). 이름은 낱말 2~4개 + 번호 + 확장자.
fn make_tree(root: &Path, files: usize) -> usize {
    let mut rng = Rng(0x5EED_1234);
    let dirs = (files / 100).max(1);
    let mut made = 0;
    for d in 0..dirs {
        let dir = root.join(format!("{} {} {d:04}", rng.pick(WORDS), rng.pick(WORDS)));
        std::fs::create_dir_all(&dir).unwrap();
        made += 1;
        for f in 0..files / dirs {
            let n = 2 + rng.next() as usize % 3;
            let name: Vec<&str> = (0..n).map(|_| rng.pick(WORDS)).collect();
            let file = dir.join(format!("{} {f:03}.{}", name.join(" "), rng.pick(EXTS)));
            std::fs::write(file, b"").unwrap();
            made += 1;
        }
    }
    made
}

// ------------------------------------------------------------ Everything IPC(공개 SDK 의 WM_COPYDATA 규약)

mod everything {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WM_IPC: u32 = WM_USER;
    const IS_DB_LOADED: usize = 401;
    const IS_DB_BUSY: usize = 402;
    const COPYDATAQUERYW: usize = 2;
    const REPLY_ID: u32 = 0x4D53_3342;

    thread_local! {
        static REPLY: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_COPYDATA {
            let cds = unsafe { &*(l as *const COPYDATASTRUCT) };
            if cds.dwData == REPLY_ID as usize {
                let bytes = unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) }.to_vec();
                REPLY.with(|r| *r.borrow_mut() = Some(bytes));
                return 1;
            }
        }
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    pub struct Ipc {
        me: HWND,
        class: Vec<u16>,
    }

    impl Ipc {
        pub fn new(instance: &str) -> Ipc {
            unsafe {
                let cls = wide("MongSplit3BenchReply");
                let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: GetModuleHandleW(std::ptr::null()), lpszClassName: cls.as_ptr(), ..std::mem::zeroed() };
                RegisterClassW(&wc);
                let me = CreateWindowExW(0, cls.as_ptr(), cls.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), wc.hInstance, std::ptr::null());
                Ipc { me, class: wide(&format!("EVERYTHING_TASKBAR_NOTIFICATION_({instance})")) }
            }
        }

        pub fn window(&self) -> HWND {
            unsafe { FindWindowW(self.class.as_ptr(), std::ptr::null()) }
        }

        pub fn ready(&self) -> bool {
            let w = self.window();
            !w.is_null() && unsafe { SendMessageW(w, WM_IPC, IS_DB_LOADED, 0) == 1 && SendMessageW(w, WM_IPC, IS_DB_BUSY, 0) == 0 }
        }

        /// 검색 → (전체 항목 수, 받은 항목 수, 걸린 ms). 이름·경로 일부를 함께 돌려준다(확인용).
        pub fn query(&self, text: &str, max: u32) -> Option<(u32, u32, f64, Vec<String>)> {
            let w = self.window();
            if w.is_null() {
                return None;
            }
            let q: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let mut buf: Vec<u8> = Vec::with_capacity(20 + q.len() * 2);
            for v in [self.me as usize as u32, REPLY_ID, 0u32, 0, max] {
                buf.extend_from_slice(&v.to_le_bytes());
            }
            for u in &q {
                buf.extend_from_slice(&u.to_le_bytes());
            }
            let cds = COPYDATASTRUCT { dwData: COPYDATAQUERYW, cbData: buf.len() as u32, lpData: buf.as_mut_ptr().cast() };
            REPLY.with(|r| *r.borrow_mut() = None);
            let t = Instant::now();
            let ok = unsafe { SendMessageW(w, WM_COPYDATA, self.me as usize, &cds as *const _ as isize) };
            if ok == 0 {
                return None;
            }
            // 답은 우리 창으로 WM_COPYDATA 가 온다.
            let deadline = t + Duration::from_secs(30);
            loop {
                if let Some(r) = REPLY.with(|r| r.borrow_mut().take()) {
                    let ms = t.elapsed().as_secs_f64() * 1000.0;
                    let u = |i: usize| u32::from_le_bytes(r[i * 4..i * 4 + 4].try_into().unwrap());
                    let (tot, num) = (u(2), u(5));
                    let mut names = Vec::new();
                    for i in 0..num.min(50) as usize {
                        let base = 28 + i * 12;
                        let off = |o: usize| u32::from_le_bytes(r[base + o..base + o + 4].try_into().unwrap()) as usize;
                        let read = |at: usize| {
                            let mut v = Vec::new();
                            let mut k = at;
                            while k + 1 < r.len() {
                                let c = u16::from_le_bytes([r[k], r[k + 1]]);
                                if c == 0 {
                                    break;
                                }
                                v.push(c);
                                k += 2;
                            }
                            String::from_utf16_lossy(&v)
                        };
                        names.push(format!("{}\\{}", read(off(8)), read(off(4))));
                    }
                    return Some((tot, num, ms, names));
                }
                if Instant::now() > deadline {
                    return None;
                }
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 5, QS_ALLINPUT);
                }
            }
        }
    }
}

// ------------------------------------------------------------ 몽땅검색 파이프

fn pipe_call(name: &str, req: &Value) -> Option<Value> {
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(name).ok()?;
    let body = serde_json::to_vec(req).ok()?;
    f.write_all(&(body.len() as u32).to_le_bytes()).ok()?;
    f.write_all(&body).ok()?;
    let mut len = [0u8; 4];
    f.read_exact(&mut len).ok()?;
    let mut out = vec![0u8; u32::from_le_bytes(len) as usize];
    f.read_exact(&mut out).ok()?;
    let v: Value = serde_json::from_slice(&out).ok()?;
    (v["ok"] == true).then(|| v["result"].clone())
}

/// 프로세스 메모리(작업 집합 MB, 전용 MB).
fn memory(pid: u32) -> Option<(f64, f64)> {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = GetProcessMemoryInfo(h, &mut c as *mut _ as *mut _, c.cb);
        windows_sys::Win32::Foundation::CloseHandle(h);
        (ok != 0).then(|| (c.WorkingSetSize as f64 / 1048576.0, c.PrivateUsage as f64 / 1048576.0))
    }
}

fn wait<T>(limit: Duration, mut f: impl FnMut() -> Option<T>) -> Option<(T, f64)> {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return Some((v, t.elapsed().as_secs_f64() * 1000.0));
        }
        if t.elapsed() > limit {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Windows 경로 꼴(\)로: 파일명 색인 훑기는 / 섞인 경로를 읽지 못한다.
    let work = PathBuf::from(args.get(1).expect("작업 폴더").replace('/', "\\"));
    let everything_src = PathBuf::from(arg(&args, "--everything").expect("--everything <Everything.exe>"));
    let index_exe = PathBuf::from(arg(&args, "--index-exe").expect("--index-exe <mongdang-index.exe>"));
    let files: usize = arg(&args, "--files").and_then(|v| v.parse().ok()).unwrap_or(100_000);
    let limit_s: u64 = arg(&args, "--limit-s").and_then(|v| v.parse().ok()).unwrap_or(600);
    let reps: usize = arg(&args, "--reps").and_then(|v| v.parse().ok()).unwrap_or(15);
    if work.exists() && std::fs::read_dir(&work).map(|mut d| d.next().is_some()).unwrap_or(true) {
        panic!("빈 작업 폴더를 주세요: {}", work.display());
    }
    let tree = work.join("names");
    let t = Instant::now();
    let items = make_tree(&tree, files);
    println!("tree items={items} make_s={:.1}", t.elapsed().as_secs_f64());

    if !args.iter().any(|a| a == "--with-everything") {
        println!("Everything 비교는 --with-everything 을 줄 때만 한다(MONGSPLIT3: 폴더만 색인하는 설정이 이 환경에서 지켜지지 않아 멈춤). 몽땅검색만 잰다.");
        mongdang_only(&work, &tree, &index_exe, items, reps);
        return;
    }
    // ---- Everything(따로 이름 붙인 인스턴스, 복사한 실행 파일, 임시 설정·DB)
    let edir = work.join("everything");
    std::fs::create_dir_all(&edir).unwrap();
    let exe = edir.join("Everything.exe");
    std::fs::copy(&everything_src, &exe).unwrap();
    let ini = edir.join("bench.ini");
    std::fs::write(
        &ini,
        format!(
            "[Everything]\r\napp_data=0\r\nrun_as_admin=0\r\nallow_multiple_instances=1\r\ncheck_for_updates_on_startup=0\r\n\
             show_tray_icon=0\r\nrun_in_background=1\r\nauto_include_fixed_volumes=0\r\nauto_include_removable_volumes=0\r\n\
             auto_include_fixed_refs_volumes=0\r\nauto_include_removable_refs_volumes=0\r\nntfs_volume_guids=\r\nntfs_volume_paths=\r\n\
             ntfs_volume_includes=\r\nrefs_volume_guids=\r\nrefs_volume_includes=\r\nfolders=\"{}\"\r\nfolder_monitor_changes=1\r\n",
            tree.display()
        ),
    )
    .unwrap();
    let db = edir.join("bench.db");
    let ipc = everything::Ipc::new(INSTANCE);
    assert!(ipc.window().is_null(), "같은 이름의 시험 인스턴스가 이미 떠 있다");
    let t = Instant::now();
    let ev = Kill(
        Command::new(&exe)
            .args(["-instance", INSTANCE, "-config"])
            .arg(&ini)
            .arg("-db")
            .arg(&db)
            .arg("-startup")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let ev_pid = ev.0.id();
    let mut last_note = Instant::now();
    let mut outside = false;
    let loaded = wait(Duration::from_secs(limit_s), || {
        let ready = ipc.ready();
        // 안전 장치: 합성 폴더 밖 항목이 하나라도 보이면 바로 멈춘다(실제 드라이브를 색인하지 않게).
        if ready {
            let tree_l = tree.to_string_lossy().to_lowercase();
            if let Some((_, _, _, sample)) = ipc.query("", 50) {
                if sample.iter().any(|p| !p.to_lowercase().starts_with(&tree_l)) {
                    outside = true;
                    return Some(0);
                }
            }
        }
        let tot = if ready { ipc.query("", 0).map(|r| r.0) } else { None };
        if last_note.elapsed() > Duration::from_secs(2) {
            let sample = if ready { ipc.query("", 3).map(|r| r.3).unwrap_or_default() } else { Vec::new() };
            eprintln!("everything: window={} ready={ready} items={tot:?} sample={sample:?}", !ipc.window().is_null());
            last_note = Instant::now();
        }
        tot.filter(|&t| t as usize >= items)
    });
    let ev_index_ms = t.elapsed().as_secs_f64() * 1000.0;
    if outside {
        eprintln!("Everything 시험 인스턴스가 합성 폴더 밖 항목을 보였다: 바로 끝내고 Everything 칸을 비운다");
        drop(ev);
        let _ = std::fs::remove_dir_all(&edir);
        return;
    }
    let mut out = Vec::new();
    match loaded {
        Some((tot, _)) => {
            println!("everything index_ms={ev_index_ms:.0} items={tot}");
            if tot as usize > items + 10 {
                eprintln!("Everything 시험 인스턴스가 합성 폴더 밖까지 색인했다({tot} > {items}): 측정을 멈춘다");
                stop_everything(&exe, ev);
                return;
            }
        }
        None => {
            println!("everything index: 시간 안에 끝나지 않음(또는 IPC 실패) — 칸을 비운다");
        }
    }
    let queries = ["보고서", "예산 계획", "*.hwpx", "보고*", "budget", "주차장 확충 0", "없는낱말"];
    let mut ev_rows = Vec::new();
    if loaded.is_some() {
        for q in queries {
            let mut ts = Vec::new();
            let mut total = 0;
            for _ in 0..reps {
                if let Some((tot, _, ms, _)) = ipc.query(q, 100) {
                    ts.push(ms);
                    total = tot;
                }
            }
            if !ts.is_empty() {
                ev_rows.push((q, total, p50(&mut ts)));
            }
        }
    }
    let ev_mem = memory(ev_pid);

    // ---- 몽땅검색 색인 서비스(시험용 파이프·임시 색인 폴더, 사용자 폴더 자동 색인 안 함)
    let pipe = format!(r"\\.\pipe\mongsplit3-bench-{}", std::process::id());
    let t = Instant::now();
    let svc = Kill(
        Command::new(&index_exe)
            .args(["--user", "--no-auto-names", "--pipe-name", &pipe, "--index-root"])
            .arg(work.join("mongdang-index"))
            .env("DOCFIT_FORBID_REAL_DATA", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let svc_pid = svc.0.id();
    wait(Duration::from_secs(30), || pipe_call(&pipe, &json!({"command":"names_status"}))).expect("색인 서비스 연결");
    pipe_call(&pipe, &json!({"command":"names_build","roots":[tree.to_string_lossy()]})).expect("names_build");
    let built = wait(Duration::from_secs(600), || {
        let s = pipe_call(&pipe, &json!({"command":"names_status"}))?;
        (s["state"] == "ready" && s["entries"].as_u64()? as usize >= items).then(|| s["entries"].as_u64().unwrap())
    });
    let md_index_ms = t.elapsed().as_secs_f64() * 1000.0;
    if let Some((n, _)) = built {
        println!("mongdang index_ms={md_index_ms:.0} entries={n}");
    }
    let mut md_rows = Vec::new();
    for q in queries {
        let mut ts = Vec::new();
        let mut total = 0;
        for i in 0..reps {
            let t = Instant::now();
            if let Some(r) = pipe_call(&pipe, &json!({"command":"names_query","id":i,"text":q,"limit":100})) {
                ts.push(t.elapsed().as_secs_f64() * 1000.0);
                total = r["total"].as_u64().unwrap_or(0);
            }
        }
        if !ts.is_empty() {
            md_rows.push((q, total, p50(&mut ts)));
        }
    }
    let md_mem = memory(svc_pid);

    // ---- 새 파일 반영(만들기 → 두 도구에서 찾힘), 3회
    let mut ev_new = Vec::new();
    let mut md_new = Vec::new();
    for k in 0..3 {
        let name = format!("반영시험{k}x{}", std::process::id());
        let path = tree.join(format!("{name}.hwpx"));
        let t0 = Instant::now();
        std::fs::write(&path, b"").unwrap();
        let mut ev_done = loaded.is_none();
        let mut md_done = false;
        while !(ev_done && md_done) && t0.elapsed() < Duration::from_secs(20) {
            if !ev_done && ipc.query(&name, 1).is_some_and(|r| r.0 >= 1) {
                ev_new.push(t0.elapsed().as_secs_f64() * 1000.0);
                ev_done = true;
            }
            if !md_done && pipe_call(&pipe, &json!({"command":"names_query","id":99,"text":name,"limit":1})).is_some_and(|r| r["total"].as_u64() >= Some(1)) {
                md_new.push(t0.elapsed().as_secs_f64() * 1000.0);
                md_done = true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    out.push("| 지표 | 몽땅검색 | Everything(따로 띄운 인스턴스) |".to_string());
    out.push("|---|---|---|".to_string());
    out.push(format!(
        "| 색인 시간(합성 {items}개) | {} | {} |",
        built.map_or("(실패)".into(), |_| format!("{md_index_ms:.0}ms")),
        loaded.map_or("".into(), |_| format!("{ev_index_ms:.0}ms"))
    ));
    for q in queries {
        let m = md_rows.iter().find(|r| r.0 == q);
        let e = ev_rows.iter().find(|r| r.0 == q);
        out.push(format!(
            "| 질의 `{q}` p50(결과 수) | {} | {} |",
            m.map_or(String::new(), |r| format!("{:.2}ms ({})", r.2, r.1)),
            e.map_or(String::new(), |r| format!("{:.2}ms ({})", r.2, r.1))
        ));
    }
    let fmt = |v: &[f64]| if v.is_empty() { String::new() } else { v.iter().map(|x| format!("{x:.0}")).collect::<Vec<_>>().join(" · ") + "ms" };
    out.push(format!("| 새 파일 반영(3회) | {} | {} |", fmt(&md_new), fmt(&ev_new)));
    let mf = |m: Option<(f64, f64)>| m.map_or(String::new(), |(ws, p)| format!("작업 집합 {ws:.1}MB · 전용 {p:.1}MB"));
    out.push(format!("| 메모리(질의 뒤) | {} | {} |", mf(md_mem), mf(ev_mem)));
    println!("{}", out.join("\n"));
    if let Some((_, _, _, names)) = ipc.query("보고서", 3) {
        println!("everything sample: {names:?}");
    }
    drop(svc);
    stop_everything(&exe, ev);
}

fn stop_everything(exe: &Path, ev: Kill) {
    let _ = Command::new(exe).args(["-instance", INSTANCE, "-exit"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    std::thread::sleep(Duration::from_millis(500));
    drop(ev);
}

/// 몽땅검색 색인 서비스만 잰다(색인 시간·질의 p50·새 파일 반영·메모리).
fn mongdang_only(work: &Path, tree: &Path, index_exe: &Path, items: usize, reps: usize) {
    let pipe = format!(r"\\.\pipe\mongsplit3-bench-{}", std::process::id());
    let t = Instant::now();
    let svc = Kill(
        Command::new(index_exe)
            .args(["--user", "--no-auto-names", "--pipe-name", &pipe, "--index-root"])
            .arg(work.join("mongdang-index"))
            .env("DOCFIT_FORBID_REAL_DATA", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait(Duration::from_secs(30), || pipe_call(&pipe, &json!({"command":"names_status"}))).expect("색인 서비스 연결");
    let t_build = Instant::now();
    pipe_call(&pipe, &json!({"command":"names_build","roots":[tree.to_string_lossy()]})).expect("names_build");
    let mut note = Instant::now();
    let built = wait(Duration::from_secs(600), || {
        let s = pipe_call(&pipe, &json!({"command":"names_status"}));
        if note.elapsed() > Duration::from_secs(3) {
            eprintln!("names_status: {}", s.as_ref().map(|v| format!("state={} entries={} error={}", v["state"], v["entries"], v["last_error"])).unwrap_or("연결 안 됨".into()));
            note = Instant::now();
        }
        let s = s?;
        (s["state"] == "ready" && s["entries"].as_u64()? as usize >= items).then(|| s["entries"].as_u64().unwrap())
    });
    println!("mongdang start_to_ready_ms={:.0} build_ms={:.0} entries={:?}", t.elapsed().as_secs_f64() * 1000.0, t_build.elapsed().as_secs_f64() * 1000.0, built.map(|b| b.0));
    for q in ["보고서", "예산 계획", "*.hwpx", "보고*", "budget", "주차장 확충 0", "없는낱말"] {
        let mut ts = Vec::new();
        let mut total = 0;
        for i in 0..reps {
            let t = Instant::now();
            if let Some(r) = pipe_call(&pipe, &json!({"command":"names_query","id":i,"text":q,"limit":100})) {
                ts.push(t.elapsed().as_secs_f64() * 1000.0);
                total = r["total"].as_u64().unwrap_or(0);
            }
        }
        if !ts.is_empty() {
            println!("query `{q}` total={total} pipe_p50_ms={:.2}", p50(&mut ts));
        }
    }
    let mut news = Vec::new();
    for k in 0..3 {
        let name = format!("반영시험{k}x{}", std::process::id());
        let t0 = Instant::now();
        std::fs::write(tree.join(format!("{name}.hwpx")), b"").unwrap();
        if wait(Duration::from_secs(20), || {
            pipe_call(&pipe, &json!({"command":"names_query","id":9,"text":name,"limit":1})).filter(|r| r["total"].as_u64() >= Some(1))
        })
        .is_some()
        {
            news.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
    println!("new_file_ms={news:.0?}");
    if let Some((ws, p)) = memory(svc.0.id()) {
        println!("memory ws_mb={ws:.1} private_mb={p:.1}");
    }
}
