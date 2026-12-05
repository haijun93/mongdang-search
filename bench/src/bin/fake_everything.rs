//! MONGSPLIT4 시험용 **가짜 Everything**: 비교 도구의 안전 장치(중단·정리)를 실제 Everything 없이 시험한다.
//! `-instance 이름 -config ini -db db -startup` 으로 뜨면 `EVERYTHING_TASKBAR_NOTIFICATION_(이름)` 숨은 창을 만들고
//! 공개 IPC 일부(IS_DB_LOADED·IS_DB_BUSY·EXIT·WM_COPYDATA 질의)에 답한다. 색인 대상은 ini `folders=` 의 첫 폴더(이스케이프 풂).
//! 동작은 환경 변수 `FAKE_EVERYTHING_MODE` 로 고른다:
//! - `ok`: 그 폴더만 보여 준다. 끝날 때 ini 를 그대로 다시 쓴다.
//! - `volumes`: 실제 드라이브를 색인하는 것처럼 항목 수가 계속 는다(경로 없음, 수만).
//! - `outside`: 항목 수는 맞지만 질의 결과에 폴더 밖 경로가 하나 섞인다.
//! - `ini_ignored`: 끝날 때 다시 쓴 ini 에서 볼륨 자동 포함을 1 로 바꿔 쓴다.
//! - `ntfs`: 항목 수는 맞지만 `IS_NTFS_DRIVE_INDEXED`(400)에 E:(4) 를 색인했다고 답한다.
//!
//! 받은 명령줄·IPC 번호는 `FAKE_EVERYTHING_LOG` 파일에 줄로 덧붙인다(다시 훑기 신호를 받았는지 시험).
#[cfg(windows)]
fn main() {
    imp::main()
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod imp {
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    struct State {
        folder: PathBuf,
        mode: String,
        ini: PathBuf,
        ini_text: String,
    }
    static STATE: OnceLock<State> = OnceLock::new();
    static TICKS: AtomicU32 = AtomicU32::new(0);
    static LOG: Mutex<()> = Mutex::new(());

    fn log(line: &str) {
        if let Ok(p) = std::env::var("FAKE_EVERYTHING_LOG") {
            let _g = LOG.lock();
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
                let _ = writeln!(f, "{} {line}", std::process::id());
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain([0]).collect()
    }

    fn unescape(v: &str) -> String {
        let v = v.trim().split("\",\"").next().unwrap_or("").trim_matches('"');
        v.replace("\\\\", "\\")
    }

    fn walk(root: &std::path::Path) -> Vec<(String, String)> {
        let mut out = vec![(
            root.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        )];
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            if let Ok(rd) = std::fs::read_dir(&d) {
                for e in rd.flatten() {
                    out.push((d.to_string_lossy().into_owned(), e.file_name().to_string_lossy().into_owned()));
                    if e.file_type().is_ok_and(|t| t.is_dir()) {
                        stack.push(e.path());
                    }
                }
            }
        }
        out
    }

    fn matches(name: &str, q: &str) -> bool {
        let n = name.to_lowercase();
        q.split_whitespace().all(|t| {
            let t = t.to_lowercase();
            let parts: Vec<&str> = t.split('*').filter(|p| !p.is_empty()).collect();
            parts.iter().all(|p| n.contains(p))
        })
    }

    fn reply(to: HWND, msg_id: u32, total: u32, items: &[(String, String)]) {
        let mut buf: Vec<u8> = Vec::new();
        let n = items.len() as u32;
        for v in [0u32, total, total, 0, n, n, 0] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        let table = buf.len();
        buf.resize(table + items.len() * 12, 0);
        for (i, (dir, name)) in items.iter().enumerate() {
            let name_off = buf.len() as u32;
            for u in name.encode_utf16().chain([0]) {
                buf.extend_from_slice(&u.to_le_bytes());
            }
            let dir_off = buf.len() as u32;
            for u in dir.encode_utf16().chain([0]) {
                buf.extend_from_slice(&u.to_le_bytes());
            }
            let b = table + i * 12;
            buf[b + 4..b + 8].copy_from_slice(&name_off.to_le_bytes());
            buf[b + 8..b + 12].copy_from_slice(&dir_off.to_le_bytes());
        }
        let cds = COPYDATASTRUCT { dwData: msg_id as usize, cbData: buf.len() as u32, lpData: buf.as_mut_ptr().cast() };
        unsafe { SendMessageW(to, WM_COPYDATA, 0, &cds as *const _ as isize) };
    }

    unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let st = STATE.get().unwrap();
        match msg {
            WM_USER => {
                if w != 400 {
                    log(&format!("ipc {w}"));
                }
                return match w {
                    // E:(4) 만 '색인함'이라고 답하는 꼴.
                    400 => isize::from(st.mode == "ntfs" && l == 4),
                    401 => 1,
                    402 => 0,
                    4 => {
                        unsafe { DestroyWindow(h) };
                        1
                    }
                    _ => 0,
                };
            }
            WM_COPYDATA => {
                let cds = unsafe { &*(l as *const COPYDATASTRUCT) };
                if cds.dwData != 2 || cds.cbData < 22 {
                    return 0;
                }
                let b = unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) };
                let u = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
                let (to, id, max) = (u(0) as usize as HWND, u(1), u(4));
                let q: Vec<u16> = b[20..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
                let q = String::from_utf16_lossy(&q);
                log(&format!("query max={max}"));
                let all = walk(&st.folder);
                let mut hits: Vec<(String, String)> = all.into_iter().filter(|(_, n)| q.is_empty() || matches(n, &q)).collect();
                let mut total = hits.len() as u32;
                match st.mode.as_str() {
                    "volumes" => total += 5_000 * TICKS.fetch_add(1, Ordering::Relaxed),
                    "outside" => hits.insert(0, ("C:\\Outside Folder".into(), "secret-real-name.txt".into())),
                    _ => {}
                }
                if std::env::var("FAKE_EVERYTHING_DEBUG").is_ok() {
                    log(&format!("debug folder={} total={total}", st.folder.display()));
                }
                hits.truncate(max as usize);
                reply(to, id, total, &hits);
                return 1;
            }
            WM_DESTROY => {
                let mut text = st.ini_text.clone();
                if st.mode == "ini_ignored" {
                    text = text.replace("auto_include_fixed_volumes=0", "auto_include_fixed_volumes=1");
                }
                let _ = std::fs::write(&st.ini, text);
                unsafe { PostQuitMessage(0) };
                return 0;
            }
            _ => {}
        }
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    pub fn main() {
        std::panic::set_hook(Box::new(|i| log(&format!("panic {i}"))));
        let args: Vec<String> = std::env::args().collect();
        log(&format!("args {}", args[1..].join(" ")));
        let get = |k: &str| args.windows(2).find(|w| w[0] == k).map(|w| w[1].clone());
        let instance = get("-instance").unwrap_or_default();
        let class = if instance.is_empty() { "EVERYTHING_TASKBAR_NOTIFICATION".to_string() } else { format!("EVERYTHING_TASKBAR_NOTIFICATION_({instance})") };
        let cls = wide(&class);
        if args.iter().any(|a| a == "-exit") {
            let w = unsafe { FindWindowW(cls.as_ptr(), std::ptr::null()) };
            if !w.is_null() {
                unsafe { PostMessageW(w, WM_CLOSE, 0, 0) };
            }
            return;
        }
        let ini = PathBuf::from(get("-config").expect("-config"));
        let ini_text = std::fs::read_to_string(&ini).unwrap_or_default();
        let folder = ini_text.lines().find_map(|l| l.strip_prefix("folders=")).map(unescape).unwrap_or_default();
        let mode = std::env::var("FAKE_EVERYTHING_MODE").unwrap_or_else(|_| "ok".into());
        STATE.set(State { folder: PathBuf::from(folder), mode, ini, ini_text }).ok();
        unsafe {
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: GetModuleHandleW(std::ptr::null()), lpszClassName: cls.as_ptr(), ..std::mem::zeroed() };
            RegisterClassW(&wc);
            // 보이지 않는 보통 창(FindWindow 로 찾을 수 있게, 메시지 전용 창이 아님).
            let h = CreateWindowExW(0, cls.as_ptr(), cls.as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), wc.hInstance, std::ptr::null());
            assert!(!h.is_null());
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        log("exit");
    }
}
