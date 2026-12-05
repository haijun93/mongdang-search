//! 순회 원천 폴더 감시(RTWATCH1): `ReadDirectoryChangesW` + 완료 포트 하나 + 읽기 스레드 하나.
//! 방식은 `kagent/src/watch.rs`를 따르되, 그쪽은 프로세스에 하나뿐인 전역 감시기이고 알림을 경로별 해시맵에 모아
//! 순서가 사라지므로(이름 바꾸기 짝을 잃음) 따로 둔다.
//!
//! 읽기 스레드는 알림을 받아 쌓고 곧바로 다시 건다(반영이 느려도 커널 버퍼가 넘치지 않게).
//! 반영하는 쪽은 `wait`로 잠깐 모인 묶음을 가져간다. 알림이 없으면 아무도 깨어나지 않는다.
//!
//! 뿌리 하나의 상태: `watching` → (감시 오류) → `failed`(묶음의 `failed`로 알림) → (`reopen` 성공) → `watching`.
use std::collections::BTreeMap;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
    PostQueuedCompletionStatus,
};

/// 네트워크 공유에서도 걸리는 최대 크기(64 KiB).
const BUF_BYTES: usize = 64 * 1024;
/// 뿌리 하나에 쌓아 두는 알림 상한. 넘으면 버리고 다시 훑게 한다.
const MAX_PENDING: usize = 50_000;
const STOP_KEY: usize = usize::MAX;
const COMMAND_KEY: usize = usize::MAX - 1;
const ERROR_NOTIFY_ENUM_DIR: u32 = 1022;

/// 바뀐 항목(뿌리 기준 상대 경로, `\` 구분).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Added(String),
    Removed(String),
    Modified(String),
    /// 같은 폴더 안 이름 바꾸기(옛 이름, 새 이름). 폴더 사이 옮기기는 Removed + Added로 온다.
    Renamed(String, String),
}

/// 뿌리 하나의 알림 묶음.
#[derive(Debug, Default)]
pub struct RootEvents {
    pub root: usize,
    pub events: Vec<Event>,
    /// 알림이 넘쳐 빠진 것이 있다: 뿌리를 다시 훑어야 한다.
    pub overflow: bool,
    /// 감시가 끝났다(이유). `reopen` 전에는 알림이 없다.
    pub failed: Option<String>,
}

/// `\\?\` 꼴(긴 경로 허용). 드라이브만 준 `D:`는 뿌리 폴더 `D:\`가 된다.
pub fn verbatim(path: &str) -> String {
    let p = path.replace('/', "\\");
    let p = p.trim_end_matches('\\');
    let mut out = if p.starts_with("\\\\?\\") {
        p.to_string()
    } else if let Some(unc) = p.strip_prefix("\\\\") {
        format!("\\\\?\\UNC\\{unc}")
    } else {
        format!("\\\\?\\{p}")
    };
    if out.ends_with(':') {
        out.push('\\');
    }
    out
}

#[derive(Default)]
struct Pending {
    roots: BTreeMap<usize, RootEvents>,
    first: Option<Instant>,
    last: Option<Instant>,
    /// 마지막으로 묶음을 돌려준 때(앞 묶음 판단).
    last_batch: Option<Instant>,
    closed: bool,
}

/// 쉬다가 온 첫 알림을 빨리 내보내는 창(`Watcher::wait_lead`).
#[derive(Debug, Clone, Copy)]
pub struct Lead {
    /// 이만큼 조용하면 내보낸다.
    pub quiet: Duration,
    /// 첫 알림 뒤 늦어도 이만큼 지나면 내보낸다.
    pub max: Duration,
    /// 앞 묶음 뒤 이만큼 조용했어야 '쉬다가 온 첫 알림'으로 본다.
    pub idle: Duration,
}

struct Command {
    /// None이면 새 뿌리.
    root: Option<usize>,
    path: String,
    reply: Sender<(usize, Result<(), String>)>,
}

struct Shared {
    pending: Mutex<Pending>,
    wake: Condvar,
    commands: Mutex<Vec<Command>>,
}

impl Shared {
    fn push(&self, root: usize, f: impl FnOnce(&mut RootEvents)) {
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        p.first.get_or_insert(now);
        p.last = Some(now);
        f(p.roots.entry(root).or_insert_with(|| RootEvents {
            root,
            ..Default::default()
        }));
        drop(p);
        self.wake.notify_all();
    }
}

struct Dir {
    overlapped: OVERLAPPED,
    handle: HANDLE,
    buf: Vec<u64>,
    /// 버퍼 경계에서 갈린 이름 바꾸기의 옛 이름.
    old_name: Option<String>,
}

impl Drop for Dir {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

fn arm(dir: &mut Dir) -> Result<(), u32> {
    dir.overlapped = unsafe { std::mem::zeroed() };
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_ATTRIBUTES
        | FILE_NOTIFY_CHANGE_SIZE
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_CREATION;
    let ok = unsafe {
        ReadDirectoryChangesW(
            dir.handle,
            dir.buf.as_mut_ptr() as _,
            BUF_BYTES as u32,
            1,
            filter,
            std::ptr::null_mut(),
            &mut dir.overlapped,
            None,
        )
    };
    if ok == 0 {
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}

fn open(port: HANDLE, key: usize, path: &str) -> Result<Box<Dir>, String> {
    let wide: Vec<u16> = verbatim(path).encode_utf16().chain([0]).collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(format!("open error {}", unsafe { GetLastError() }));
    }
    let mut dir = Box::new(Dir {
        overlapped: unsafe { std::mem::zeroed() },
        handle,
        buf: vec![0u64; BUF_BYTES / 8],
        old_name: None,
    });
    if unsafe { CreateIoCompletionPort(handle, port, key, 0) }.is_null() {
        return Err(format!("port error {}", unsafe { GetLastError() }));
    }
    arm(&mut dir).map_err(|e| format!("watch error {e}"))?;
    Ok(dir)
}

/// FILE_NOTIFY_INFORMATION 묶음 → 알림.
fn parse(raw: &[u8], old_name: &mut Option<String>, out: &mut Vec<Event>) {
    let u32_at = |o: usize| {
        raw.get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mut offset = 0usize;
    loop {
        let (Some(next), Some(action), Some(len)) =
            (u32_at(offset), u32_at(offset + 4), u32_at(offset + 8))
        else {
            break;
        };
        let Some(name) = raw.get(offset + 12..offset + 12 + len as usize) else {
            break;
        };
        let units: Vec<u16> = name
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let path = String::from_utf16_lossy(&units);
        // 짝 없이 남은 옛 이름은 지우기.
        if action != 5 {
            if let Some(old) = old_name.take() {
                out.push(Event::Removed(old));
            }
        }
        match action {
            1 => out.push(Event::Added(path)),
            2 => out.push(Event::Removed(path)),
            4 => *old_name = Some(path),
            5 => out.push(match old_name.take() {
                Some(old) => Event::Renamed(old, path),
                None => Event::Added(path),
            }),
            _ => {
                let e = Event::Modified(path);
                // 이어 쓰는 파일의 같은 알림은 하나로.
                if out.last() != Some(&e) {
                    out.push(e);
                }
            }
        }
        if next == 0 {
            break;
        }
        offset += next as usize;
    }
}

fn reader(port: HANDLE, shared: Arc<Shared>) {
    let mut dirs: Vec<Option<Box<Dir>>> = Vec::new();
    loop {
        let mut bytes = 0u32;
        let mut key = 0usize;
        let mut ov: *mut OVERLAPPED = std::ptr::null_mut();
        let ok = unsafe { GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ov, u32::MAX) };
        let error = if ok == 0 { unsafe { GetLastError() } } else { 0 };
        if ok == 0 && ov.is_null() {
            break; // 포트 자체의 오류
        }
        if key == STOP_KEY {
            break;
        }
        if key == COMMAND_KEY {
            let commands = std::mem::take(&mut *shared.commands.lock().unwrap_or_else(|e| e.into_inner()));
            for c in commands {
                let id = c.root.unwrap_or(dirs.len());
                if id >= dirs.len() {
                    dirs.resize_with(id + 1, || None);
                }
                // 이미 감시 중이면 그대로 둔다(걸려 있는 읽기의 버퍼를 버리지 않는다).
                let result = if dirs[id].is_some() {
                    Ok(())
                } else {
                    open(port, id, &c.path).map(|d| dirs[id] = Some(d))
                };
                let _ = c.reply.send((id, result));
            }
            continue;
        }
        let Some(Some(dir)) = dirs.get_mut(key) else {
            continue;
        };
        if ok == 0 && error != ERROR_NOTIFY_ENUM_DIR {
            dirs[key] = None;
            shared.push(key, |r| r.failed = Some(format!("watch error {error}")));
            continue;
        }
        let mut events = Vec::new();
        let overflow = bytes == 0 || ok == 0;
        if overflow {
            dir.old_name = None;
        } else {
            let raw = unsafe {
                std::slice::from_raw_parts(dir.buf.as_ptr() as *const u8, (bytes as usize).min(BUF_BYTES))
            };
            parse(raw, &mut dir.old_name, &mut events);
        }
        let rearm = arm(dir);
        shared.push(key, |r| {
            if overflow || r.events.len() + events.len() > MAX_PENDING {
                r.overflow = true;
                r.events = Vec::new();
            } else if !r.overflow {
                r.events.append(&mut events);
            }
            if let Err(e) = rearm {
                r.failed = Some(format!("watch error {e}"));
            }
        });
        if rearm.is_err() {
            dirs[key] = None;
        }
    }
    // 걸려 있는 읽기를 취소하고 완료를 모두 받은 뒤에야 버퍼를 놓는다(커널이 쓰는 중인 메모리를 풀지 않게).
    // 남아 있는 뿌리마다 걸린 읽기가 정확히 하나다(취소에 실패하면 이미 끝나 완료가 줄에 있다).
    let mut waiting = 0;
    for d in dirs.iter().flatten() {
        unsafe { CancelIoEx(d.handle, &d.overlapped) };
        waiting += 1;
    }
    while waiting > 0 {
        let mut bytes = 0u32;
        let mut key = 0usize;
        let mut ov: *mut OVERLAPPED = std::ptr::null_mut();
        let ok = unsafe { GetQueuedCompletionStatus(port, &mut bytes, &mut key, &mut ov, 2000) };
        if ok == 0 && ov.is_null() {
            break;
        }
        if !ov.is_null() && key < dirs.len() {
            dirs[key] = None;
            waiting -= 1;
        }
    }
    // 완료를 받지 못한 버퍼는 풀지 않고 남긴다.
    for d in dirs.into_iter().flatten() {
        std::mem::forget(d);
    }
}

/// 여러 뿌리를 감시하는 감시기. 버리면 읽기 스레드를 멈추고 합류한다.
pub struct Watcher {
    port: usize,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watcher {
    pub fn new() -> std::io::Result<Watcher> {
        let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        if port.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let shared = Arc::new(Shared {
            pending: Mutex::new(Pending::default()),
            wake: Condvar::new(),
            commands: Mutex::new(Vec::new()),
        });
        let (s, p) = (shared.clone(), port as usize);
        let thread = std::thread::Builder::new()
            .name("names-watch-read".into())
            .spawn(move || reader(p as HANDLE, s));
        match thread {
            Ok(thread) => Ok(Watcher {
                port: port as usize,
                shared,
                thread: Some(thread),
            }),
            Err(e) => {
                unsafe { CloseHandle(port) };
                Err(e)
            }
        }
    }

    fn command(&self, root: Option<usize>, path: &str) -> (usize, Result<(), String>) {
        let (reply, answer) = channel();
        self.shared
            .commands
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Command {
                root,
                path: path.to_string(),
                reply,
            });
        unsafe { PostQueuedCompletionStatus(self.port as HANDLE, 0, COMMAND_KEY, std::ptr::null()) };
        answer
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or((root.unwrap_or(usize::MAX), Err("watch thread not answering".into())))
    }

    /// 뿌리를 더하고 번호를 돌려준다. 돌아왔을 때는 이미 감시 중이다(그 뒤의 변경은 놓치지 않는다).
    /// 감시할 수 없어도 번호는 주어지며 `reopen`으로 다시 시도한다.
    pub fn add(&self, path: &str) -> (usize, Result<(), String>) {
        self.command(None, path)
    }

    pub fn reopen(&self, root: usize, path: &str) -> Result<(), String> {
        self.command(Some(root), path).1
    }

    /// 알림이 올 때까지 기다린다. `quiet` 동안 조용하거나 첫 알림 뒤 `max`가 지나면 묶음을 돌려준다.
    /// `deadline`이 지나면 빈 목록, `close` 뒤에는 None.
    pub fn wait(&self, quiet: Duration, max: Duration, deadline: Option<Instant>) -> Option<Vec<RootEvents>> {
        self.wait_lead(None, quiet, max, deadline)
    }

    /// `wait` 에 '앞 묶음'을 더한 것(MONGSPLIT5): 앞 묶음을 돌려준 뒤 `lead.idle` 넘게 조용하다가 온 첫 알림은
    /// `lead.quiet` 동안 조용하거나 `lead.max` 가 지나면 곧바로 돌려준다(새 파일 하나가 바로 검색에 나오게).
    /// 그 뒤 `lead.idle` 안에 이어 오는 알림은 보통 창(`quiet`·`max`)으로 모은다(연속 저장·대량 복사는 그대로 묶음).
    pub fn wait_lead(&self, lead: Option<Lead>, quiet: Duration, max: Duration, deadline: Option<Instant>) -> Option<Vec<RootEvents>> {
        let mut p = self.shared.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if p.closed {
                return None;
            }
            let now = Instant::now();
            let leading = |f: Instant, last_batch: Option<Instant>| {
                lead.filter(|l| last_batch.is_none_or(|b| f.saturating_duration_since(b) >= l.idle))
            };
            let ready = p.first.zip(p.last).map(|(f, l)| match leading(f, p.last_batch) {
                Some(ld) => (l + ld.quiet).min(f + ld.max),
                None => (l + quiet).min(f + max),
            });
            if ready.is_some_and(|t| now >= t) {
                p.first = None;
                p.last = None;
                p.last_batch = Some(now);
                return Some(std::mem::take(&mut p.roots).into_values().collect());
            }
            if deadline.is_some_and(|d| now >= d) {
                return Some(Vec::new());
            }
            p = match ready.into_iter().chain(deadline).min() {
                Some(t) => {
                    self.shared
                        .wake
                        .wait_timeout(p, t - now)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
                None => self.shared.wake.wait(p).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }

    /// `wait`를 깨워 끝내게 한다(다른 스레드에서 부른다).
    pub fn close(&self) {
        self.shared.pending.lock().unwrap_or_else(|e| e.into_inner()).closed = true;
        self.shared.wake.notify_all();
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.close();
        unsafe { PostQueuedCompletionStatus(self.port as HANDLE, 0, STOP_KEY, std::ptr::null()) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        unsafe { CloseHandle(self.port as HANDLE) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(records: &[(u32, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, (action, name)) in records.iter().enumerate() {
            let units: Vec<u8> = name.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            let size = (12 + units.len()).div_ceil(4) * 4;
            let next = if i + 1 == records.len() { 0 } else { size as u32 };
            out.extend_from_slice(&next.to_le_bytes());
            out.extend_from_slice(&action.to_le_bytes());
            out.extend_from_slice(&(units.len() as u32).to_le_bytes());
            out.extend_from_slice(&units);
            out.resize(out.len().div_ceil(4) * 4, 0);
        }
        out
    }

    #[test]
    fn pairs_renames_across_buffers_and_keeps_order() {
        let (mut old, mut out) = (None, Vec::new());
        parse(&raw(&[(1, "가.txt"), (3, "가.txt"), (3, "가.txt"), (4, "옛")]), &mut old, &mut out);
        parse(&raw(&[(5, "새"), (4, "짝없음"), (2, "b"), (5, "홀로")]), &mut old, &mut out);
        use Event::*;
        assert_eq!(
            out,
            vec![
                Added("가.txt".into()),
                Modified("가.txt".into()),
                Renamed("옛".into(), "새".into()),
                Removed("짝없음".into()),
                Removed("b".into()),
                Added("홀로".into()),
            ]
        );
    }

    /// MONGSPLIT5: 쉬다가 온 첫 알림은 앞 묶음으로 곧바로(보통 창 300ms 를 기다리지 않음), 이어 오는 알림은 보통 창으로 묶는다.
    #[test]
    fn first_event_after_idle_is_delivered_early_and_bursts_still_coalesce() {
        let t = tempfile::tempdir().unwrap();
        let w = Watcher::new().unwrap();
        let (_, ok) = w.add(&t.path().to_string_lossy());
        ok.unwrap();
        let lead = Some(Lead {
            quiet: Duration::from_millis(10),
            max: Duration::from_millis(50),
            idle: Duration::from_secs(1),
        });
        let (quiet, max) = (Duration::from_millis(300), Duration::from_secs(1));
        let started = Instant::now();
        std::fs::write(t.path().join("첫파일.txt"), b"x").unwrap();
        let first = w.wait_lead(lead, quiet, max, Some(Instant::now() + Duration::from_secs(5))).unwrap();
        let took = started.elapsed();
        assert!(first[0].events.contains(&Event::Added("첫파일.txt".into())), "{first:?}");
        assert!(took < Duration::from_millis(200), "앞 묶음이 늦음: {took:?}");
        // 곧이어 40ms 마다 10번 저장: 보통 창으로 묶여 두 묶음 이하.
        let writer = std::thread::spawn({
            let dir = t.path().to_path_buf();
            move || {
                for i in 0..10 {
                    std::fs::write(dir.join(format!("연속{i}.txt")), b"x").unwrap();
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
        });
        let mut batches = 0;
        let mut seen = 0;
        while seen < 10 {
            let b = w.wait_lead(lead, quiet, max, Some(Instant::now() + Duration::from_secs(5))).unwrap();
            assert!(!b.is_empty(), "알림이 오지 않음");
            batches += 1;
            seen += b.iter().flat_map(|r| &r.events).filter(|e| matches!(e, Event::Added(_))).count();
        }
        writer.join().unwrap();
        assert!(batches <= 2, "연속 저장이 {batches}묶음으로 쪼개짐");
    }

    #[test]
    fn verbatim_paths() {
        assert_eq!(verbatim("D:"), r"\\?\D:\");
        assert_eq!(verbatim("D:/a/b/"), r"\\?\D:\a\b");
        assert_eq!(verbatim(r"\\server\share\x"), r"\\?\UNC\server\share\x");
        assert_eq!(verbatim(r"\\?\C:\x"), r"\\?\C:\x");
    }

    #[test]
    fn watches_real_folder_reports_failure_and_stops() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("sub")).unwrap();
        let w = Watcher::new().unwrap();
        let (id, ok) = w.add(&t.path().to_string_lossy());
        ok.unwrap();
        std::fs::write(t.path().join("sub").join("보고서.hwpx"), b"x").unwrap();
        let wait = || {
            w.wait(
                Duration::from_millis(100),
                Duration::from_secs(1),
                Some(Instant::now() + Duration::from_secs(5)),
            )
            .unwrap()
        };
        let batch = wait();
        assert_eq!(batch[0].root, id);
        assert!(batch[0].events.contains(&Event::Added("sub\\보고서.hwpx".into())), "{batch:?}");
        // 없는 폴더는 번호는 받되 감시 불가.
        let missing = t.path().join("없음");
        let (other, e) = w.add(&missing.to_string_lossy());
        assert_ne!(other, id);
        assert!(e.unwrap_err().contains("open error"));
        std::fs::create_dir(&missing).unwrap();
        w.reopen(other, &missing.to_string_lossy()).unwrap();
        // 닫으면 기다리던 쪽이 끝난다.
        std::thread::scope(|s| {
            let h = s.spawn(|| while w.wait(Duration::from_millis(10), Duration::from_secs(1), None).is_some() {});
            std::thread::sleep(Duration::from_millis(50));
            w.close();
            h.join().unwrap();
        });
    }
}
