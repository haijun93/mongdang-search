//! MONGSPLIT4: 따로 띄운 Everything 인스턴스를 **합성 폴더만** 색인하게 가두는 장치와 공개 IPC(WM_COPYDATA) 질의.
//!
//! MONGSPLIT3 결함(따로 띄운 인스턴스가 실제 드라이브 이름을 색인)을 막는 장치:
//! ① 설정 파일: 폴더 경로의 `\` 를 `\\` 로 이스케이프, 볼륨 자동 포함(NTFS·ReFS, 고정·이동식) 끔, NTFS/ReFS 볼륨 목록·
//!    파일 목록 비움, 서비스 파이프 이름을 **없는 이름**으로(사용자 Everything 서비스에 붙지 않게; 명령줄
//!    `-service-pipe-name` 은 이 판에서 Everything 이 바로 끝나므로 ini 로만). 미리 보기 실행(작은 합성 폴더)을 정상 종료시켜
//!    Everything 이 스스로 다시 쓴 ini 를 읽어 적용 여부를 확인한다([`verify_rewritten_ini`]).
//! ② 색인을 기다리는 동안 **경로 없이 항목 수만** 본다(`max_results=0`). 합성 폴더를 직접 훑은 항목 수(+뿌리 1 + 이 도구가
//!    만든 파일 수)를 넘는 즉시 그 인스턴스만 끝내고 임시 폴더를 지우고 멈춘다. 전용 메모리 상한도 같은 방식.
//! ③ 모든 질의 결과의 경로가 합성 폴더 아래인지 확인하고, 벗어나면 멈춘다. 이 검사 전에는 경로를 기록·표시하지 않는다
//!    ([`Ipc::query`] 는 검사를 통과한 결과만 돌려준다).
//! ④ '다시 훑기' 신호(`-rescan-all`, IPC 405·406)를 보내지 않는다. 이 모듈에는 그 번호가 없다.
//! ⑤ 사용자 Everything 은 건드리지 않는다: 다른 인스턴스 이름의 창만 찾고, 메시지를 보내기 전마다 그 창의 프로세스가
//!    **우리가 띄운 자식 PID** 인지 확인한다. 끝낼 때도 그 PID 만(정상 종료 IPC → 안 되면 그 핸들로 강제 종료).
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_IPC: u32 = WM_USER;
const IPC_EXIT: usize = 4;
const IS_NTFS_DRIVE_INDEXED: usize = 400;
const IS_DB_LOADED: usize = 401;
const IS_DB_BUSY: usize = 402;
const COPYDATAQUERYW: usize = 2;
const REPLY_ID: u32 = 0x4D53_3442;

/// 멈춘 이유. 경로를 담지 않는다(③: 범위 밖 경로를 기록·표시하지 않음).
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// 항목 수가 상한을 넘었다(실제 드라이브 등 범위 밖 색인 의심).
    TooMany { seen: u32, ceiling: u32 },
    /// 질의 결과에 합성 폴더 밖 경로가 있었다(개수만).
    Outside { outside: u32 },
    /// 전용 메모리가 상한을 넘었다.
    Memory { mb: u32, cap_mb: u32 },
    /// 창이 우리 자식 프로세스의 것이 아니다.
    ForeignWindow,
    /// 정상 종료 뒤 다시 쓴 ini 에서 설정이 지켜지지 않았다(키 이름 목록).
    IniNotApplied(Vec<String>),
    /// 인스턴스가 NTFS 볼륨을 색인했다고 답했다(드라이브 번호 0 = A:).
    VolumeIndexed(u8),
    /// 같은 이름의 인스턴스가 이미 떠 있다.
    AlreadyRunning,
    /// 시간 안에 준비되지 않았다.
    Timeout,
    /// 자식이 먼저 끝났다.
    Exited,
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::TooMany { seen, ceiling } => write!(f, "항목 수 {seen} 가 합성 폴더 상한 {ceiling} 를 넘음"),
            Stop::Outside { outside } => write!(f, "질의 결과에 합성 폴더 밖 항목 {outside}개(경로는 적지 않음)"),
            Stop::Memory { mb, cap_mb } => write!(f, "전용 메모리 {mb}MB 가 상한 {cap_mb}MB 를 넘음"),
            Stop::ForeignWindow => write!(f, "인스턴스 창이 우리가 띄운 프로세스의 것이 아님"),
            Stop::IniNotApplied(k) => write!(f, "다시 쓴 설정에서 지켜지지 않은 키: {}", k.join(", ")),
            Stop::VolumeIndexed(d) => write!(f, "인스턴스가 {}: 드라이브를 색인했다고 답함", (b'A' + d) as char),
            Stop::AlreadyRunning => write!(f, "같은 이름의 시험 인스턴스가 이미 떠 있음"),
            Stop::Timeout => write!(f, "시간 안에 준비되지 않음"),
            Stop::Exited => write!(f, "인스턴스가 먼저 끝남"),
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// ini 목록 값 안의 경로: `\` → `\\`, 따옴표로 감싼다.
pub fn ini_escape(p: &Path) -> String {
    format!("\"{}\"", p.to_string_lossy().replace('\\', "\\\\"))
}

/// [`ini_escape`] 의 반대(첫 값만).
pub fn ini_unescape(v: &str) -> String {
    let v = v.trim();
    let v = v.split("\",\"").next().unwrap_or(v).trim_matches('"');
    let mut out = String::new();
    let mut it = v.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' && it.peek() == Some(&'\\') {
            it.next();
        }
        out.push(c);
    }
    out
}

/// 반드시 이 값이어야 하는 키(다시 쓴 ini 확인 대상). 값 `""` 는 '비어 있음'.
pub fn locked_keys(pipe: &str) -> Vec<(&'static str, String)> {
    let mut v: Vec<(&'static str, String)> = vec![
        ("run_as_admin", "0".into()),
        ("auto_include_fixed_volumes", "0".into()),
        ("auto_include_removable_volumes", "0".into()),
        ("auto_include_fixed_refs_volumes", "0".into()),
        ("auto_include_removable_refs_volumes", "0".into()),
        ("service_pipe_name", pipe.into()),
    ];
    for k in EMPTY_LISTS {
        v.push((k, String::new()));
    }
    v
}

const EMPTY_LISTS: &[&str] = &[
    "ntfs_volume_guids",
    "ntfs_volume_paths",
    "ntfs_volume_roots",
    "ntfs_volume_includes",
    "ntfs_volume_load_recent_changes",
    "ntfs_volume_include_onlys",
    "ntfs_volume_monitors",
    "refs_volume_guids",
    "refs_volume_paths",
    "refs_volume_roots",
    "refs_volume_includes",
    "refs_volume_load_recent_changes",
    "refs_volume_include_onlys",
    "refs_volume_monitors",
    "filelists",
    "filelist_monitor_changes",
];

/// 합성 폴더 하나만 색인하는 설정 파일 내용.
pub fn ini_text(folder: &Path, pipe: &str) -> String {
    let mut s = String::from("[Everything]\r\napp_data=0\r\ncheck_for_updates_on_startup=0\r\nshow_tray_icon=0\r\nrun_in_background=1\r\n");
    for (k, v) in locked_keys(pipe) {
        s.push_str(&format!("{k}={v}\r\n"));
    }
    s.push_str(&format!("folders={}\r\nfolder_monitor_changes=1\r\n", ini_escape(folder)));
    s
}

fn ini_get<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then_some(v.trim_end_matches(['\r', '\n']))
    })
}

/// 정상 종료한 Everything 이 다시 쓴 ini 에서 잠근 키와 폴더 목록이 그대로인지. 어긋난 키 이름을 돌려준다.
pub fn verify_rewritten_ini(text: &str, folder: &Path, pipe: &str) -> Vec<String> {
    let mut bad = Vec::new();
    for (k, want) in locked_keys(pipe) {
        match ini_get(text, k) {
            Some(v) if v.trim() == want || (want.is_empty() && v.trim().is_empty()) => {}
            // 목록 키는 Everything 판에 따라 아예 안 쓸 수 있다: 없으면 비어 있는 것으로 본다(볼륨 자동 포함은 꼭 있어야 함).
            None if want.is_empty() => {}
            _ => bad.push(k.to_string()),
        }
    }
    match ini_get(text, "folders") {
        Some(v) if v.contains("\",\"") => bad.push("folders(여러 개)".into()),
        Some(v) if ini_unescape(v).eq_ignore_ascii_case(&folder.to_string_lossy()) => {}
        _ => bad.push("folders".into()),
    }
    bad
}

/// 합성 폴더를 직접 훑은 항목 수(파일 + 폴더, 뿌리 제외).
pub fn walk_count(root: &Path) -> u32 {
    let mut n = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                n += 1;
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(e.path());
                }
            }
        }
    }
    n
}

/// `full` 이 `root` 자신이거나 그 아래인지(대소문자 무시, 경계 확인).
pub fn under(root: &str, full: &str) -> bool {
    let r = root.trim_end_matches('\\').to_lowercase();
    let f = full.to_lowercase();
    f == r || (f.starts_with(&r) && f[r.len()..].starts_with('\\'))
}

// ------------------------------------------------------------ IPC

thread_local! {
    static REPLY: std::cell::RefCell<Option<Vec<u8>>> = const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA {
        let cds = unsafe { &*(l as *const COPYDATASTRUCT) };
        if cds.dwData == REPLY_ID as usize && !cds.lpData.is_null() {
            let bytes = unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) }.to_vec();
            REPLY.with(|r| *r.borrow_mut() = Some(bytes));
            return 1;
        }
    }
    unsafe { DefWindowProcW(h, msg, w, l) }
}

/// 검사를 통과한 질의 결과.
pub struct Answer {
    pub total: u32,
    pub received: u32,
    pub ms: f64,
    /// 합성 폴더 아래 경로(검사 뒤에만 채워짐).
    pub paths: Vec<String>,
}

pub struct Ipc {
    me: HWND,
    class: Vec<u16>,
    /// 메시지를 보내도 되는 유일한 프로세스(우리가 띄운 자식).
    pub owner_pid: u32,
    /// 결과 경로가 이 아래여야 한다.
    pub root: String,
}

impl Ipc {
    pub fn new(instance: &str, root: &Path) -> Ipc {
        unsafe {
            let cls = wide("MongSplit4BenchReply");
            let wc = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: GetModuleHandleW(std::ptr::null()), lpszClassName: cls.as_ptr(), ..std::mem::zeroed() };
            RegisterClassW(&wc);
            let me = CreateWindowExW(0, cls.as_ptr(), cls.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), wc.hInstance, std::ptr::null());
            Ipc { me, class: wide(&format!("EVERYTHING_TASKBAR_NOTIFICATION_({instance})")), owner_pid: 0, root: root.to_string_lossy().into_owned() }
        }
    }

    /// 이 인스턴스 이름의 창(아무 프로세스나). 이미 떠 있는지 볼 때만 쓴다.
    pub fn any_window(&self) -> bool {
        !unsafe { FindWindowW(self.class.as_ptr(), std::ptr::null()) }.is_null()
    }

    /// 우리 자식의 창. 다른 프로세스의 창이면 `Err(ForeignWindow)`.
    fn window(&self) -> Result<Option<HWND>, Stop> {
        let w = unsafe { FindWindowW(self.class.as_ptr(), std::ptr::null()) };
        if w.is_null() {
            return Ok(None);
        }
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(w, &mut pid) };
        if pid != self.owner_pid || pid == 0 {
            return Err(Stop::ForeignWindow);
        }
        Ok(Some(w))
    }

    fn send(&self, w: HWND, msg: u32, wp: usize, lp: isize) -> Option<isize> {
        let mut out: usize = 0;
        // SMTO_BLOCK 은 쓰지 않는다: 엔진은 답을 우리 창에 보낸 메시지(WM_COPYDATA)로 돌려주므로 기다리는 동안 받아야 한다.
        let ok = unsafe { SendMessageTimeoutW(w, msg, wp, lp, SMTO_NORMAL | SMTO_ABORTIFHUNG, 3000, &mut out) };
        (ok != 0).then_some(out as isize)
    }

    pub fn ready(&self) -> Result<bool, Stop> {
        let Some(w) = self.window()? else { return Ok(false) };
        Ok(self.send(w, WM_IPC, IS_DB_LOADED, 0) == Some(1) && self.send(w, WM_IPC, IS_DB_BUSY, 0) == Some(0))
    }

    /// ② 볼륨 색인 여부(경로 없이): 드라이브 A: ~ Z: 마다 `IS_NTFS_DRIVE_INDEXED`. 하나라도 켜져 있으면 Err.
    pub fn no_volume_indexed(&self) -> Result<(), Stop> {
        let Some(w) = self.window()? else { return Ok(()) };
        for d in 0..26u8 {
            if self.send(w, WM_IPC, IS_NTFS_DRIVE_INDEXED, d as isize).is_some_and(|r| r != 0) {
                return Err(Stop::VolumeIndexed(d));
            }
        }
        Ok(())
    }

    /// ② 항목 수만(경로 없이: max_results=0 이라 답에 항목이 없다).
    pub fn count(&self) -> Result<Option<u32>, Stop> {
        Ok(self.raw("", 0)?.map(|(tot, _, _, _)| tot))
    }

    /// ③ 질의. 받은 모든 항목의 경로가 합성 폴더 아래인지 확인한 뒤에만 경로를 돌려준다.
    pub fn query(&self, text: &str, max: u32) -> Result<Option<Answer>, Stop> {
        let Some((total, num, ms, r)) = self.raw(text, max)? else { return Ok(None) };
        let mut outside = 0;
        let mut paths = Vec::with_capacity(num as usize);
        for i in 0..num as usize {
            let full = item_path(&r, i);
            match full {
                Some(p) if under(&self.root, &p) => paths.push(p),
                _ => outside += 1,
            }
        }
        if outside > 0 {
            // 범위 밖 경로는 여기서 버린다(기록·표시하지 않음).
            drop(paths);
            return Err(Stop::Outside { outside });
        }
        Ok(Some(Answer { total, received: num, ms, paths }))
    }

    fn raw(&self, text: &str, max: u32) -> Result<Option<(u32, u32, f64, Vec<u8>)>, Stop> {
        let Some(w) = self.window()? else { return Ok(None) };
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
        if self.send(w, WM_COPYDATA, self.me as usize, &cds as *const _ as isize).unwrap_or(0) == 0 {
            return Ok(None);
        }
        let deadline = t + Duration::from_secs(30);
        loop {
            if let Some(r) = REPLY.with(|r| r.borrow_mut().take()) {
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                if r.len() < 28 {
                    return Ok(None);
                }
                let u = |i: usize| u32::from_le_bytes(r[i * 4..i * 4 + 4].try_into().unwrap());
                let (tot, num) = (u(2), u(5));
                if 28 + num as usize * 12 > r.len() {
                    return Ok(None);
                }
                return Ok(Some((tot, num, ms, r)));
            }
            if Instant::now() > deadline {
                return Ok(None);
            }
            pump(5);
        }
    }

    /// 정상 종료 요청(우리 자식의 창에만).
    pub fn request_exit(&self) -> Result<bool, Stop> {
        let Some(w) = self.window()? else { return Ok(false) };
        Ok(self.send(w, WM_IPC, IPC_EXIT, 0).is_some())
    }
}

fn pump(ms: u32) {
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        MsgWaitForMultipleObjects(0, std::ptr::null(), 0, ms, QS_ALLINPUT);
    }
}

/// 답의 i 번째 항목 전체 경로(폴더\이름). 범위를 벗어난 위치면 None.
fn item_path(r: &[u8], i: usize) -> Option<String> {
    let base = 28 + i * 12;
    let off = |o: usize| r.get(base + o..base + o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let read = |at: usize| -> Option<String> {
        if at >= r.len() {
            return None;
        }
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
        Some(String::from_utf16_lossy(&v))
    };
    let name = read(off(4)?)?;
    let dir = read(off(8)?)?;
    Some(if dir.is_empty() { name } else { format!("{dir}\\{name}") })
}

/// 프로세스 메모리(작업 집합 MB, 전용 MB).
pub fn memory(pid: u32) -> Option<(f64, f64)> {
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

// ------------------------------------------------------------ 가둔 인스턴스

/// 작업 폴더에 복사한 Everything 으로 띄운 인스턴스 하나. 떨어뜨리면(또는 멈추면) 그 PID 만 끝내고 임시 폴더를 지운다.
pub struct Guarded {
    child: Option<Child>,
    pub ipc: Ipc,
    pub dir: PathBuf,
    pub ini: PathBuf,
    pub folder: PathBuf,
    pub pipe: String,
    /// 직접 훑은 항목 수 + 뿌리 1 + 이 도구가 만든 항목 수.
    pub ceiling: u32,
    pub mem_cap_mb: u32,
}

impl Guarded {
    /// `dir`(새로 만듦)에 실행 파일을 복사하고 `folder` 만 색인하는 설정으로 띄운다.
    pub fn launch(src_exe: &Path, dir: &Path, instance: &str, folder: &Path, mem_cap_mb: u32) -> Result<Guarded, Stop> {
        let mut ipc = Ipc::new(instance, folder);
        if ipc.any_window() {
            return Err(Stop::AlreadyRunning);
        }
        std::fs::create_dir_all(dir).expect("Everything 임시 폴더");
        let exe = dir.join("Everything.exe");
        std::fs::copy(src_exe, &exe).expect("Everything 복사");
        let pipe = format!("mongsplit4-no-such-pipe-{}-{}", std::process::id(), instance);
        let ini = dir.join("bench.ini");
        std::fs::write(&ini, ini_text(folder, &pipe)).expect("설정 쓰기");
        let appdata = dir.join("appdata");
        std::fs::create_dir_all(&appdata).ok();
        let ceiling = walk_count(folder) + 1;
        let child = Command::new(&exe)
            .args(["-instance", instance, "-config"])
            .arg(&ini)
            .arg("-db")
            .arg(dir.join("bench.db"))
            .arg("-startup")
            // 혹시라도 설정을 사용자 폴더에 쓰지 않게(가짜 APPDATA·LOCALAPPDATA).
            .env("APPDATA", &appdata)
            .env("LOCALAPPDATA", &appdata)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("Everything 띄우기");
        ipc.owner_pid = child.id();
        Ok(Guarded { child: Some(child), ipc, dir: dir.to_path_buf(), ini, folder: folder.to_path_buf(), pipe, ceiling, mem_cap_mb })
    }

    pub fn pid(&self) -> u32 {
        self.ipc.owner_pid
    }

    fn alive(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    /// ② 경로 없이 항목 수·메모리만 확인. 상한을 넘으면 Err.
    pub fn check(&mut self) -> Result<Option<u32>, Stop> {
        if !self.alive() {
            return Err(Stop::Exited);
        }
        if let Some((_, p)) = memory(self.pid()) {
            if p as u32 > self.mem_cap_mb {
                return Err(Stop::Memory { mb: p as u32, cap_mb: self.mem_cap_mb });
            }
        }
        self.ipc.no_volume_indexed()?;
        let n = self.ipc.count()?;
        if let Some(n) = n {
            if n > self.ceiling {
                return Err(Stop::TooMany { seen: n, ceiling: self.ceiling });
            }
        }
        Ok(n)
    }

    /// 색인이 끝날 때까지(항목 수가 `want` 이상 + 준비) 20ms 마다 확인. 걸린 ms.
    pub fn wait_indexed(&mut self, want: u32, limit: Duration) -> Result<f64, Stop> {
        let t = Instant::now();
        loop {
            let n = self.check()?;
            if n.is_some_and(|n| n >= want) && self.ipc.ready()? {
                return Ok(t.elapsed().as_secs_f64() * 1000.0);
            }
            if t.elapsed() > limit {
                return Err(Stop::Timeout);
            }
            pump(20);
        }
    }

    /// 질의(③ 검사 포함) + 항목 수 상한 확인.
    pub fn query(&mut self, text: &str, max: u32) -> Result<Option<Answer>, Stop> {
        self.check()?;
        self.ipc.query(text, max)
    }

    /// 정상 종료(우리 창에 종료 IPC) → 10초 안에 안 끝나면 그 핸들로 강제 종료. 정상 종료했으면 true.
    pub fn exit_gracefully(&mut self) -> bool {
        let asked = self.ipc.request_exit().unwrap_or(false);
        let t = Instant::now();
        while asked && t.elapsed() < Duration::from_secs(10) {
            if !self.alive() {
                self.child = None;
                return true;
            }
            pump(50);
        }
        self.kill();
        false
    }

    pub fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    /// 다시 쓴 ini 를 읽어 확인(정상 종료 뒤에).
    pub fn verify_ini(&self) -> Result<(), Stop> {
        let text = std::fs::read_to_string(&self.ini).unwrap_or_default();
        let bad = verify_rewritten_ini(&text, &self.folder, &self.pipe);
        if bad.is_empty() { Ok(()) } else { Err(Stop::IniNotApplied(bad)) }
    }
}

impl Drop for Guarded {
    fn drop(&mut self) {
        self.kill();
        // 실행 파일 잠금이 풀릴 때까지 잠깐 다시 시도.
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_roundtrip_and_verify() {
        let p = Path::new(r"E:\work\names");
        assert_eq!(ini_escape(p), r#""E:\\work\\names""#);
        assert_eq!(ini_unescape(r#""E:\\work\\names""#), r"E:\work\names");
        let text = ini_text(p, "nopipe");
        assert!(text.contains(r#"folders="E:\\work\\names""#));
        assert!(verify_rewritten_ini(&text, p, "nopipe").is_empty());
        let bad = text.replace("auto_include_fixed_volumes=0", "auto_include_fixed_volumes=1");
        assert_eq!(verify_rewritten_ini(&bad, p, "nopipe"), vec!["auto_include_fixed_volumes"]);
        let bad = text.replace("ntfs_volume_paths=", "ntfs_volume_paths=\"C:\"");
        assert_eq!(verify_rewritten_ini(&bad, p, "nopipe"), vec!["ntfs_volume_paths"]);
        let bad = text.replace("service_pipe_name=nopipe", "service_pipe_name=");
        assert_eq!(verify_rewritten_ini(&bad, p, "nopipe"), vec!["service_pipe_name"]);
        let bad = text.replace(r#"folders="E:\\work\\names""#, r#"folders="E:\\work\\names","E:""#);
        assert_eq!(verify_rewritten_ini(&bad, p, "nopipe"), vec!["folders(여러 개)"]);
    }

    #[test]
    fn under_checks_boundary() {
        assert!(under(r"E:\w\names", r"E:\w\names"));
        assert!(under(r"E:\w\names", r"e:\W\Names\a\b.txt"));
        assert!(!under(r"E:\w\names", r"E:\w\names2\a.txt"));
        assert!(!under(r"E:\w\names", r"E:\w\a.txt"));
        assert!(!under(r"E:\w\names", r"C:\secret.txt"));
    }
}
