//! MONGSPLIT2: 본문 일꾼. 등록 폴더의 문서를 색인 서비스가 스스로 읽어(`kfind-doctext`) 본문·위계 색인에 넣고,
//! 폴더 감시(파일명 색인과 같은 `kfind_names::watch::Watcher`)로 저장 직후 그 파일만 다시 색인한다.
//!
//! 흐름(스레드 둘 + 감시기 읽기 스레드 하나, 모두 막힘 대기 → 쉴 때 CPU 0%):
//! - 감시 다리(`content-watch`): `Watcher::wait` 로 모인 알림 묶음을 일꾼에게 보낸다.
//! - 일꾼(`content-worker`, `THREAD_MODE_BACKGROUND_BEGIN`: 낮은 CPU·입출력 우선순위):
//!   1. 즉시 반영(live): 알림 경로마다 마지막 알림 + [`DEBOUNCE`] 뒤에 한 번(연속 저장은 하나로). 잠긴 파일은
//!      간격을 늘려 다시([`LOCK_RETRY`], 최대 30초). 임시 파일(`~$`·`~`·`.tmp`·점 이름)·점 폴더는 무시.
//!   2. 밀린 작업(backlog): 시작·폴더 등록·알림 넘침 때 폴더를 훑어 **크기·수정 시각이 바뀐 문서만** 최근 것부터
//!      다시 읽는다. 지워진 문서는 색인에서 뺀다. 배터리 절약 모드이면 멈춘다(즉시 반영은 계속).
//!      즉시 반영 알림이 오면 묶음을 끊고 먼저 처리한다.
//!   3. 커밋: 묶음마다 한 번(즉시 반영은 보통 문서 1개).
//! - 온라인 전용(OneDrive) 파일은 열지 않는다(내려받지 않음, 개수만 센다).
//! - 못 읽은 문서는 건너뛰고 이유(쉬운 말)를 `content_status.skipped` 에 둔다. 같은 크기·수정 시각이면 다시 읽지 않는다
//!   (`content_skipped.json`). 잠김은 다시 시도한다.
//! - 색인 파일이 깨졌으면(열기·쓰기 `Corrupt`, 문서 표 손상) 색인을 새로 만들고 등록 폴더를 다시 훑는다.
//!
//! 상태 기계(`content_status.state`): `idle` ↔ `indexing`(즉시 반영·밀린 작업) ↔ `paused`(배터리 절약, 밀린 작업만
//! 멈춤) → `stopped`(서비스 멈춤). 등록 폴더 저장: 사용자 색인 폴더의 `content_roots.json`.
//!
//! MONGSPLIT3:
//! - HWP·PDF(이진 형식)는 자식 프로세스(`mongdang-index.exe --extract`, [`kfind_doctext::child`])에서 읽는다. 해석기가
//!   패닉·무한 반복·메모리 폭주를 해도 그 문서만 건너뛰고(이유: 멈춤·너무 큼·시간 초과) 서비스는 계속 돈다.
//!   쉴 때 자식을 끝낸다. 자식 실행 파일을 못 찾으면(라이브러리로 쓰는 시험 등) 같은 상한으로 프로세스 안에서 읽는다.
//! - 사용자 설정(`content_settings.json`): 일시정지(즉시 반영·밀린 작업 모두 멈춤, 알림은 모아 둠), 배터리 절약 모드
//!   동작(`live_only` 기본: 저장한 파일 하나의 즉시 반영은 계속, 밀린 작업만 멈춤 / `pause_all` / `ignore`),
//!   폴더별 마지막 갱신 시각. 전체 다시 만들기(`content_rebuild`)는 색인을 비우고 등록 폴더를 다시 훑는다.
use crate::Result;
use crate::doctable::{DocMeta, LevelSrc};
use crate::pipe::{ContentDoc, Handler};
use kfind_doctext::child::Extractor;
use kfind_doctext::{Error as DocError, Format, Limits};
use kfind_names::watch::{Event, RootEvents, Watcher};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 같은 파일의 알림을 모으는 시간(마지막 알림 뒤).
pub const DEBOUNCE: Duration = Duration::from_millis(250);
/// 감시기 묶음: 이만큼 조용하면 넘긴다(최대 1초).
const WATCH_QUIET: Duration = Duration::from_millis(100);
const WATCH_MAX: Duration = Duration::from_secs(1);
/// 잠긴 파일 다시 읽기 간격(두 배씩)과 포기 시간.
pub const LOCK_RETRY: (Duration, Duration, Duration) =
    (Duration::from_millis(500), Duration::from_secs(8), Duration::from_secs(30));
/// 밀린 작업 묶음 하나의 문서 수·시간.
const CHUNK_DOCS: usize = 400;
const CHUNK_TIME: Duration = Duration::from_secs(2);
/// 사용자 하나의 등록 폴더 수.
pub const MAX_ROOTS: usize = 64;
/// 건너뛴 문서 기록 수 상한.
const MAX_SKIPPED: usize = 10_000;
/// 배터리 절약 중 다시 확인하는 간격.
const BATTERY_POLL: Duration = Duration::from_secs(30);
/// 감시 불가 뿌리 다시 걸기 간격.
const REWATCH: Duration = Duration::from_secs(30);
/// 마지막 쓰기 뒤 이만큼 조용하면 합치기·쓰기 쪽 닫기·힙 정리로 상주 메모리를 줄인다.
pub const IDLE_RELEASE: Duration = Duration::from_secs(5);
/// 글 파일(TXT·MD) 크기 상한.
const MAX_TEXT_FILE: u64 = 32 << 20;

pub const ROOTS_FILE: &str = "content_roots.json";
/// MONGSPLIT3: 사용자 설정(일시정지·배터리 모드·폴더별 마지막 갱신).
pub const SETTINGS_FILE: &str = "content_settings.json";
pub const SKIPPED_FILE: &str = "content_skipped.json";
/// 문서 열쇠 머리(앱이 `ingest` 로 보낸 문서와 섞이지 않게).
pub const KEY_PREFIX: &str = "fs:";

/// 임시·숨김 파일 이름(색인하지 않음).
pub fn ignored_name(name: &str) -> bool {
    let l = name.to_lowercase();
    l.starts_with('~') || l.starts_with('.') || l.ends_with(".tmp") || l.ends_with(".temp") || l.ends_with('~')
}

/// 들어가지 않는 폴더 이름.
pub fn ignored_dir(name: &str) -> bool {
    let l = name.to_lowercase();
    l.starts_with('.')
        || l.starts_with('~')
        || matches!(l.as_str(), "$recycle.bin" | "system volume information" | "node_modules" | "appdata" | "__pycache__")
}

/// 문서 열쇠(대소문자 무시 파일 시스템: 소문자).
pub fn doc_key(path: &Path) -> String {
    format!("{KEY_PREFIX}{}", path.to_string_lossy().to_lowercase())
}

fn dir_prefix(path: &Path) -> String {
    let mut k = doc_key(path);
    if !k.ends_with('\\') {
        k.push('\\');
    }
    k
}

/// FILETIME(1601년부터 100ns) → 유닉스 밀리초.
fn unix_ms(filetime: i64) -> i64 {
    filetime / 10_000 - 11_644_473_600_000
}

/// 유닉스 밀리초 → `YYYY-MM-DD`(UTC).
fn ymd(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    // Howard Hinnant civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// 파일 상태(크기·수정 시각·속성).
#[derive(Clone, Copy, Debug)]
struct Stat {
    size: u64,
    mtime: i64,
    attrs: u32,
}

fn stat(meta: &std::fs::Metadata) -> Stat {
    use std::os::windows::fs::MetadataExt;
    Stat { size: meta.len(), mtime: meta.last_write_time() as i64, attrs: meta.file_attributes() }
}

const ATTR_REPARSE: u32 = 0x400;
/// 클라우드 자리 표시 폴더 속성(이런 재분석 지점 폴더는 들어간다).
const ATTR_CLOUD_DIR: u32 = 0x0004_0000 | 0x0008_0000 | 0x0010_0000 | 0x0040_0000;

/// 배터리 절약 모드일 때 본문 일꾼이 하는 일(사용자가 고름).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatteryMode {
    /// 저장한 파일 하나의 즉시 반영은 계속하고 밀린 작업(처음 색인·다시 훑기)만 멈춘다(기본).
    #[default]
    LiveOnly,
    /// 즉시 반영도 멈춘다(알림은 모아 두었다가 전원이 돌아오면 반영).
    PauseAll,
    /// 배터리 절약 모드를 따르지 않는다.
    Ignore,
}

impl BatteryMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "live_only" => Some(BatteryMode::LiveOnly),
            "pause_all" => Some(BatteryMode::PauseAll),
            "ignore" => Some(BatteryMode::Ignore),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            BatteryMode::LiveOnly => "live_only",
            BatteryMode::PauseAll => "pause_all",
            BatteryMode::Ignore => "ignore",
        }
    }
}

/// 사용자 하나의 본문 색인 설정(`content_settings.json`).
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    /// 사용자가 일시정지했다(즉시 반영·밀린 작업 모두 멈춤).
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub battery: BatteryMode,
    /// 등록 폴더 → 마지막으로 문서를 색인에 넣은 시각(유닉스 밀리초).
    #[serde(default)]
    pub root_updated: BTreeMap<String, i64>,
}

/// 설정 바꾸기(파이프 `content_pause`·`content_battery`·`content_rebuild`).
#[derive(Clone, Copy, Debug)]
pub enum Control {
    Pause(bool),
    Battery(BatteryMode),
    Rebuild,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// 건너뛴 문서 하나.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Skip {
    pub code: String,
    pub reason: String,
    pub size: u64,
    pub mtime: i64,
}

#[derive(Default)]
struct Status {
    state: &'static str,
    roots: BTreeMap<String, Vec<String>>,
    indexed: u64,
    removed: u64,
    cloud_only: u64,
    backlog: usize,
    pending: usize,
    scans: u64,
    rebuilds: u64,
    batches: u64,
    last_batch_ms: f64,
    last_error: Option<String>,
    watch_errors: Vec<String>,
}

enum Msg {
    Watch(Vec<RootEvents>),
    Roots { sid: String, roots: Vec<String>, done: Sender<()> },
    Control { sid: String, op: Control, done: Sender<()> },
    Stop,
}

/// 본문 일꾼(색인 서비스가 하나 든다).
pub struct Content {
    tx: Mutex<Option<Sender<Msg>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    status: Mutex<Status>,
    skipped: Mutex<HashMap<String, BTreeMap<String, Skip>>>,
    /// 즉시 반영 알림이 기다리는 중(밀린 작업 묶음을 끊는다).
    live_waiting: Arc<AtomicBool>,
    /// 배터리 절약 판정: 0 실제 값, 1 켜짐으로 봄, 2 꺼짐으로 봄(시험용).
    pub battery_override: AtomicU8,
    /// 사용자별 설정.
    settings: Mutex<HashMap<String, Settings>>,
    /// 이진 문서 추출 자식 실행 파일(None 이면 프로세스 안에서 읽음).
    extractor_exe: Mutex<Option<PathBuf>>,
    extract_spawned: AtomicU64,
    extract_crashes: AtomicU64,
    /// 문서 하나 읽기 시간 상한(밀리초, 기본 30초; 시험은 줄인다).
    doc_time_ms: AtomicU64,
}

impl Default for Content {
    fn default() -> Self {
        Content {
            tx: Mutex::new(None),
            thread: Mutex::new(None),
            status: Mutex::new(Status { state: "stopped", ..Default::default() }),
            skipped: Mutex::new(HashMap::new()),
            live_waiting: Arc::new(AtomicBool::new(false)),
            battery_override: AtomicU8::new(0),
            settings: Mutex::new(HashMap::new()),
            extractor_exe: Mutex::new(default_extractor_exe()),
            extract_spawned: AtomicU64::new(0),
            extract_crashes: AtomicU64::new(0),
            doc_time_ms: AtomicU64::new(30_000),
        }
    }
}

/// 배터리 절약 모드가 켜져 있는가(`SYSTEM_POWER_STATUS.SystemStatusFlag`).
pub fn battery_saver_on() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    unsafe { GetSystemPowerStatus(&mut s) != 0 && s.SystemStatusFlag == 1 }
}

/// 기본 자식 추출 실행 파일: 지금 실행 파일이 색인 서비스면 그것, 아니면 같은 폴더의 색인 서비스(있으면).
fn default_extractor_exe() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let index_exe = mongdang_ids::INDEX_EXE;
    if me.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(index_exe)) {
        return Some(me);
    }
    let sibling = me.parent()?.join(index_exe);
    sibling.is_file().then_some(sibling)
}

impl Content {
    /// 이진 문서 추출 자식 실행 파일을 정한다(None: 프로세스 안에서 읽음). 일꾼이 다음 문서부터 쓴다.
    pub fn set_extractor_exe(&self, exe: Option<PathBuf>) {
        if let Ok(mut e) = self.extractor_exe.lock() {
            *e = exe;
        }
    }

    /// 문서 하나 읽기 시간 상한(다음 문서부터).
    pub fn set_doc_time(&self, d: Duration) {
        self.doc_time_ms.store(d.as_millis().max(1) as u64, Ordering::Relaxed);
    }

    pub fn extractor_exe(&self) -> Option<PathBuf> {
        self.extractor_exe.lock().ok().and_then(|e| e.clone())
    }

    /// 사용자 설정(없으면 기본).
    pub fn settings(&self, sid: &str) -> Settings {
        self.settings.lock().ok().and_then(|m| m.get(sid).cloned()).unwrap_or_default()
    }

    /// 밀린 작업을 멈출 사용자인가(일시정지, 또는 배터리 절약 중이고 배터리 모드가 따르기).
    fn backlog_blocked(&self, sid: &str, battery: bool) -> bool {
        let s = self.settings.lock().ok();
        let st = s.as_ref().and_then(|m| m.get(sid));
        st.is_some_and(|x| x.paused) || (battery && st.is_none_or(|x| x.battery != BatteryMode::Ignore))
    }

    /// 즉시 반영도 멈출 사용자인가(일시정지, 또는 배터리 절약 중이고 모드가 `pause_all`).
    fn live_blocked(&self, sid: &str, battery: bool) -> bool {
        let s = self.settings.lock().ok();
        let st = s.as_ref().and_then(|m| m.get(sid));
        st.is_some_and(|x| x.paused || (battery && x.battery == BatteryMode::PauseAll))
    }

    /// 설정 바꾸기(일꾼이 반영할 때까지 기다림, 최대 30초: 다시 만들기는 색인을 비운다).
    pub fn control(&self, sid: &str, op: Control) -> Result<()> {
        let tx = self.tx.lock().map_err(|_| "content poisoned")?.clone().ok_or("content worker not running")?;
        let (done, wait) = channel();
        tx.send(Msg::Control { sid: sid.to_owned(), op, done }).map_err(|_| "content worker stopped")?;
        self.live_waiting.store(true, Ordering::SeqCst);
        wait.recv_timeout(Duration::from_secs(30)).map_err(|_| "content worker busy")?;
        Ok(())
    }

    /// 건너뛴 문서 중 `prefix`(문서 열쇠 머리) 아래 수.
    pub(crate) fn skipped_under(&self, sid: &str, prefix: &str) -> usize {
        self.skipped
            .lock()
            .ok()
            .and_then(|m| m.get(sid).map(|s| s.range(prefix.to_owned()..).take_while(|(k, _)| k.starts_with(prefix)).count()))
            .unwrap_or(0)
    }

    fn battery_saver(&self) -> bool {
        match self.battery_override.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            _ => battery_saver_on(),
        }
    }

    fn set_state(&self, state: &'static str) {
        if let Ok(mut s) = self.status.lock() {
            if s.state != "stopped" || state == "idle" {
                s.state = state;
            }
        }
    }

    fn note(&self, e: String) {
        if let Ok(mut s) = self.status.lock() {
            s.last_error = Some(e);
        }
    }

    pub fn running(&self) -> bool {
        self.tx.lock().map(|t| t.is_some()).unwrap_or(false)
    }

    /// 일꾼을 띄운다(이미 돌면 아무것도 안 함). `initial`: 시작 때 정할 (SID, 폴더). 저장된 폴더도 읽는다.
    pub fn start(self: &Arc<Self>, handler: Handler, initial: Vec<(String, Vec<String>)>) -> Result<()> {
        let mut tx_slot = self.tx.lock().map_err(|_| "content poisoned")?;
        if tx_slot.is_some() {
            return Ok(());
        }
        let (tx, rx) = channel();
        let me = self.clone();
        let tx2 = tx.clone();
        let thread = std::thread::Builder::new().name("content-worker".into()).spawn(move || {
            lower_priority();
            let mut w = Worker::new(handler, me.clone(), tx2);
            w.load_saved(initial);
            w.run(rx);
            me.set_state("stopped");
            if let Ok(mut s) = me.status.lock() {
                s.state = "stopped";
            }
        })?;
        *tx_slot = Some(tx);
        *self.thread.lock().map_err(|_| "content poisoned")? = Some(thread);
        if let Ok(mut s) = self.status.lock() {
            s.state = "idle";
        }
        Ok(())
    }

    /// 사용자 하나의 등록 폴더를 바꾼다(저장하고 다시 훑는다). 일꾼이 반영할 때까지 기다린다(최대 10초).
    pub fn set_roots(&self, sid: &str, roots: Vec<String>) -> Result<()> {
        let tx = self.tx.lock().map_err(|_| "content poisoned")?.clone().ok_or("content worker not running")?;
        let (done, wait) = channel();
        tx.send(Msg::Roots { sid: sid.to_owned(), roots, done }).map_err(|_| "content worker stopped")?;
        self.live_waiting.store(true, Ordering::SeqCst);
        wait.recv_timeout(Duration::from_secs(10)).map_err(|_| "content worker busy")?;
        Ok(())
    }

    /// 멈추고 합류한다.
    pub fn shutdown(&self) {
        if let Some(tx) = self.tx.lock().ok().and_then(|mut t| t.take()) {
            let _ = tx.send(Msg::Stop);
            self.live_waiting.store(true, Ordering::SeqCst);
        }
        if let Some(h) = self.thread.lock().ok().and_then(|mut t| t.take()) {
            let _ = h.join();
        }
    }

    pub fn status_json(&self, sid: Option<&str>) -> Value {
        let s = match self.status.lock() {
            Ok(s) => s,
            Err(_) => return json!({"state":"failed","last_error":"status poisoned"}),
        };
        let skipped = self.skipped.lock().ok();
        let mine: Vec<Value> = skipped
            .as_ref()
            .and_then(|m| sid.and_then(|sid| m.get(sid)))
            .map(|m| {
                m.iter()
                    .take(200)
                    .map(|(k, v)| json!({"key":k,"path":k.strip_prefix(KEY_PREFIX).unwrap_or(k),"code":v.code,"reason":v.reason}))
                    .collect()
            })
            .unwrap_or_default();
        let skipped_count = skipped.as_ref().and_then(|m| sid.and_then(|sid| m.get(sid))).map_or(0, BTreeMap::len);
        let roots = sid.and_then(|sid| s.roots.get(sid)).cloned().unwrap_or_default();
        let settings = sid.map(|sid| self.settings(sid)).unwrap_or_default();
        let battery = self.battery_saver();
        let pause_reason = if settings.paused {
            Some("user")
        } else if battery && settings.battery != BatteryMode::Ignore && s.state == "paused" {
            Some("battery")
        } else {
            None
        };
        let state = if settings.paused { "paused" } else { s.state };
        let formats: Vec<&str> = Format::ALL.iter().map(|f| f.name()).collect();
        json!({
            "state": state, "roots": roots,
            "paused": settings.paused, "pause_reason": pause_reason, "battery_mode": settings.battery.name(),
            "battery_saver": battery, "root_updated": settings.root_updated,
            "extract_children": self.extract_spawned.load(Ordering::Relaxed),
            "extract_crashes": self.extract_crashes.load(Ordering::Relaxed),
            "extract_isolated": self.extractor_exe().is_some(), "indexed": s.indexed, "removed": s.removed, "cloud_only": s.cloud_only,
            "backlog": s.backlog, "pending": s.pending, "scans": s.scans, "rebuilds": s.rebuilds, "batches": s.batches,
            "last_batch_ms": s.last_batch_ms, "last_error": s.last_error, "watch_errors": s.watch_errors,
            "skipped": mine, "skipped_count": skipped_count,
            "formats": formats,
        })
    }
}

/// 일꾼 스레드 기본 우선순위: 보통보다 낮게(즉시 반영은 이 우선순위로 바로 처리).
fn lower_priority() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}

/// 밀린 작업(훑기·묶음 읽기) 동안만 배경 모드(가장 낮은 CPU·입출력·메모리 우선순위). 배경 모드는 다른 입출력이
/// 많으면 몇 초씩 밀리므로 즉시 반영에는 쓰지 않는다.
struct Background;

impl Background {
    fn begin() -> Self {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
        Background
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_END};
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END) };
    }
}

struct Root {
    sid: String,
    path: PathBuf,
    watch: Option<usize>,
    watch_error: Option<String>,
}

struct Pending {
    sid: String,
    due: Instant,
    /// 폴더 '바뀜'(자식이 바뀔 때마다 옴)은 훑지 않는다. 더함·이름 바꿈만 훑는다.
    scan_dir: bool,
}

struct Retry {
    sid: String,
    due: Instant,
    delay: Duration,
    first: Instant,
}

/// 다시 읽을 문서.
struct Job {
    sid: String,
    path: PathBuf,
    stat: Stat,
}

struct Worker {
    handler: Handler,
    content: Arc<Content>,
    tx: Sender<Msg>,
    watcher: Option<Arc<Watcher>>,
    bridge: Option<std::thread::JoinHandle<()>>,
    roots: Vec<Root>,
    pending: HashMap<PathBuf, Pending>,
    retry: HashMap<PathBuf, Retry>,
    scans: VecDeque<(String, PathBuf)>,
    backlog: VecDeque<Job>,
    rewatch_due: Option<Instant>,
    limits: Limits,
    /// 마지막으로 쓴 뒤 정리할 사용자와 그 시각.
    release: HashSet<String>,
    release_due: Option<Instant>,
    /// 이진 문서 추출 자식(필요할 때 띄우고 쉴 때 끝냄).
    extractor: Option<Extractor>,
    /// 저장할 설정이 바뀐 사용자.
    settings_dirty: HashSet<String>,
}

impl Worker {
    fn new(handler: Handler, content: Arc<Content>, tx: Sender<Msg>) -> Self {
        Worker {
            handler,
            content,
            tx,
            watcher: None,
            bridge: None,
            roots: Vec::new(),
            pending: HashMap::new(),
            retry: HashMap::new(),
            scans: VecDeque::new(),
            backlog: VecDeque::new(),
            rewatch_due: None,
            limits: Limits { max_total_bytes: 128 << 20, ..Limits::default() },
            release: HashSet::new(),
            release_due: None,
            extractor: None,
            settings_dirty: HashSet::new(),
        }
    }

    fn load_settings(&self, sid: &str) {
        let path = self.handler.root().join(sid).join(SETTINGS_FILE);
        let st: Settings = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if let Ok(mut m) = self.content.settings.lock() {
            m.insert(sid.to_owned(), st);
        }
    }

    fn save_settings(&mut self) {
        for sid in std::mem::take(&mut self.settings_dirty) {
            let st = self.content.settings(&sid);
            let dir = self.handler.root().join(&sid);
            if !dir.is_dir() {
                continue;
            }
            if let Ok(bytes) = serde_json::to_vec(&st) {
                let tmp = dir.join(format!("{SETTINGS_FILE}.tmp"));
                if std::fs::write(&tmp, bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, dir.join(SETTINGS_FILE));
                }
            }
        }
    }

    fn edit_settings(&mut self, sid: &str, f: impl FnOnce(&mut Settings)) {
        if let Ok(mut m) = self.content.settings.lock() {
            f(m.entry(sid.to_owned()).or_default());
        }
        self.settings_dirty.insert(sid.to_owned());
    }

    fn on_control(&mut self, sid: &str, op: Control) {
        match op {
            Control::Pause(p) => self.edit_settings(sid, |s| s.paused = p),
            Control::Battery(b) => self.edit_settings(sid, |s| s.battery = b),
            Control::Rebuild => {
                if let Err(e) = self.handler.content_reset(sid) {
                    self.content.note(format!("content rebuild: {e}"));
                }
                if let Ok(mut s) = self.content.status.lock() {
                    s.rebuilds += 1;
                }
                if let Ok(mut m) = self.content.skipped.lock() {
                    m.insert(sid.to_owned(), BTreeMap::new());
                }
                self.save_skipped(sid);
                self.edit_settings(sid, |s| s.root_updated.clear());
                self.backlog.retain(|j| j.sid != sid);
                self.retry.retain(|_, r| r.sid != sid);
                self.scans.retain(|(s, _)| s != sid);
                for r in self.roots.iter().filter(|r| r.sid == sid) {
                    self.scans.push_back((sid.to_owned(), r.path.clone()));
                }
            }
        }
        self.save_settings();
    }

    /// 저장된 등록 폴더(사용자 색인 폴더마다 `content_roots.json`)와 시작 인자.
    fn load_saved(&mut self, initial: Vec<(String, Vec<String>)>) {
        let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Ok(rd) = std::fs::read_dir(self.handler.root()) {
            for e in rd.flatten() {
                let sid = e.file_name().to_string_lossy().into_owned();
                if let Ok(text) = std::fs::read_to_string(e.path().join(ROOTS_FILE)) {
                    if let Ok(v) = serde_json::from_str::<Value>(&text) {
                        let roots: Vec<String> =
                            v["roots"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_owned)).collect();
                        all.insert(sid, roots);
                    }
                }
            }
        }
        for (sid, roots) in initial {
            if let Err(e) = save_roots(&self.handler.root().join(&sid), &roots) {
                self.content.note(format!("content roots: {e}"));
            }
            all.insert(sid, roots);
        }
        for (sid, roots) in all {
            self.load_settings(&sid);
            self.load_skipped(&sid);
            self.check_index(&sid);
            self.apply_roots(&sid, roots, false);
        }
        self.rewatch();
    }

    fn load_skipped(&self, sid: &str) {
        let path = self.handler.root().join(sid).join(SKIPPED_FILE);
        let map: BTreeMap<String, Skip> =
            std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        if let Ok(mut m) = self.content.skipped.lock() {
            m.insert(sid.to_owned(), map);
        }
    }

    fn save_skipped(&self, sid: &str) {
        let Ok(m) = self.content.skipped.lock() else { return };
        let Some(map) = m.get(sid) else { return };
        let dir = self.handler.root().join(sid);
        if !dir.is_dir() {
            return;
        }
        if let Ok(bytes) = serde_json::to_vec(map) {
            let tmp = dir.join(format!("{SKIPPED_FILE}.tmp"));
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join(SKIPPED_FILE));
            }
        }
    }

    /// 색인이 깨졌으면 새로 만든다(그 뒤 등록 폴더 훑기가 다시 채운다).
    fn check_index(&mut self, sid: &str) {
        match self.handler.content_check(sid) {
            Ok(false) => {}
            Ok(true) => {
                if let Ok(mut s) = self.content.status.lock() {
                    s.rebuilds += 1;
                    s.last_error = Some("색인 파일이 깨져 새로 만들었습니다".into());
                }
                if let Ok(mut m) = self.content.skipped.lock() {
                    m.insert(sid.to_owned(), BTreeMap::new());
                }
            }
            Err(e) => self.content.note(format!("content index: {e}")),
        }
    }

    /// 등록 폴더를 바꾼다: 빠진 폴더의 문서를 색인에서 빼고, 모든 폴더를 다시 훑는다(바뀐 것만 읽음).
    fn apply_roots(&mut self, sid: &str, roots: Vec<String>, persist: bool) {
        let roots: Vec<PathBuf> = roots.iter().map(|r| norm_root(r)).collect();
        let old: Vec<PathBuf> = self.roots.iter().filter(|r| r.sid == sid).map(|r| r.path.clone()).collect();
        self.roots.retain(|r| r.sid != sid);
        for r in &roots {
            self.roots.push(Root { sid: sid.to_owned(), path: r.clone(), watch: None, watch_error: None });
        }
        if persist {
            if let Err(e) = save_roots(&self.handler.root().join(sid), &roots.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>()) {
                self.content.note(format!("content roots: {e}"));
            }
        }
        // 빠진 폴더(남은 폴더 밖)의 문서를 뺀다.
        let gone: Vec<&PathBuf> = old.iter().filter(|o| !roots.iter().any(|r| under(o, r))).collect();
        if !gone.is_empty() {
            let mut removes = Vec::new();
            for g in gone {
                removes.extend(self.handler.content_keys_under(sid, &dir_prefix(g)).unwrap_or_default().into_keys());
            }
            self.apply(sid, Vec::new(), removes);
        }
        self.scans.retain(|(s, _)| s != sid);
        self.backlog.retain(|j| j.sid != sid);
        for r in &roots {
            self.scans.push_back((sid.to_owned(), r.clone()));
        }
        if let Ok(mut s) = self.content.status.lock() {
            s.roots.insert(sid.to_owned(), roots.iter().map(|p| p.to_string_lossy().into_owned()).collect());
        }
    }

    /// 감시기를 새로 만들어 모든 뿌리를 건다(뿌리 목록이 바뀔 때·감시 불가 뿌리를 다시 걸 때).
    fn rewatch(&mut self) {
        if let Some(w) = self.watcher.take() {
            w.close();
        }
        if let Some(h) = self.bridge.take() {
            let _ = h.join();
        }
        self.rewatch_due = None;
        if self.roots.is_empty() {
            return;
        }
        let watcher = match Watcher::new() {
            Ok(w) => Arc::new(w),
            Err(e) => {
                self.content.note(format!("watch: {e}"));
                self.rewatch_due = Some(Instant::now() + REWATCH);
                return;
            }
        };
        let mut errors = Vec::new();
        for r in &mut self.roots {
            let (id, result) = watcher.add(&r.path.to_string_lossy());
            r.watch = Some(id);
            r.watch_error = result.err();
            if let Some(e) = &r.watch_error {
                errors.push(format!("{}: {e}", r.path.display()));
            }
        }
        if !errors.is_empty() {
            self.rewatch_due = Some(Instant::now() + REWATCH);
        }
        if let Ok(mut s) = self.content.status.lock() {
            s.watch_errors = errors;
        }
        let (tx, w2, flag) = (self.tx.clone(), watcher.clone(), self.content.live_waiting.clone());
        self.bridge = std::thread::Builder::new()
            .name("content-watch".into())
            .spawn(move || {
                while let Some(batches) = w2.wait(WATCH_QUIET, WATCH_MAX, None) {
                    if batches.is_empty() {
                        continue;
                    }
                    flag.store(true, Ordering::SeqCst);
                    if tx.send(Msg::Watch(batches)).is_err() {
                        break;
                    }
                }
            })
            .ok();
        self.watcher = Some(watcher);
    }

    fn run(&mut self, rx: Receiver<Msg>) {
        loop {
            let battery = self.content.battery_saver();
            let runnable = self.next_scan(battery).is_some() || self.next_job(battery).is_some();
            let blocked_bg = (!self.scans.is_empty() || !self.backlog.is_empty()) && !runnable;
            let c = &self.content;
            let live_due: Option<Instant> = self
                .pending
                .values()
                .filter(|p| !c.live_blocked(&p.sid, battery))
                .map(|p| p.due)
                .chain(self.retry.values().filter(|r| !c.live_blocked(&r.sid, battery)).map(|r| r.due))
                .min();
            let blocked_live = self.pending.values().any(|p| c.live_blocked(&p.sid, battery))
                || self.retry.values().any(|r| c.live_blocked(&r.sid, battery));
            let next = live_due.into_iter().chain(self.rewatch_due).chain(self.release_due).min();
            // 멈춘 일이 있으면 전원 상태가 바뀌었는지 가끔 본다(일시정지 풀기는 메시지로 깨움).
            let poll = (blocked_bg || blocked_live).then_some(BATTERY_POLL);
            let wait = match (runnable, next, poll) {
                (true, _, _) => Some(Duration::ZERO),
                (false, Some(t), p) => Some(t.saturating_duration_since(Instant::now()).min(p.unwrap_or(Duration::MAX))),
                (false, None, p) => p,
            };
            let state = if runnable || live_due.is_some() {
                "indexing"
            } else if blocked_bg || blocked_live {
                "paused"
            } else {
                "idle"
            };
            self.publish(state);
            let first = match wait {
                None => rx.recv().ok(),
                Some(d) if d.is_zero() => rx.try_recv().ok(),
                Some(d) => match rx.recv_timeout(d) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
            };
            self.content.live_waiting.store(false, Ordering::SeqCst);
            let mut msgs: Vec<Msg> = first.into_iter().collect();
            msgs.extend(rx.try_iter());
            for m in msgs {
                match m {
                    Msg::Stop => {
                        self.stop();
                        return;
                    }
                    Msg::Watch(batches) => self.on_watch(batches),
                    Msg::Control { sid, op, done } => {
                        self.on_control(&sid, op);
                        let _ = done.send(());
                    }
                    Msg::Roots { sid, roots, done } => {
                        if !self.handler.root().join(&sid).is_dir() {
                            let _ = std::fs::create_dir_all(self.handler.root().join(&sid));
                        }
                        if !self.content.skipped.lock().map(|m| m.contains_key(&sid)).unwrap_or(true) {
                            self.load_skipped(&sid);
                            self.load_settings(&sid);
                        }
                        self.check_index(&sid);
                        self.apply_roots(&sid, roots, true);
                        self.rewatch();
                        let _ = done.send(());
                    }
                }
            }
            if self.rewatch_due.is_some_and(|t| Instant::now() >= t) {
                self.rewatch();
                // 다시 건 뿌리는 그동안의 변경을 놓쳤을 수 있다.
                for r in &self.roots {
                    if r.watch_error.is_none() && !self.scans.iter().any(|(s, p)| s == &r.sid && p == &r.path) {
                        self.scans.push_back((r.sid.clone(), r.path.clone()));
                    }
                }
            }
            let battery = self.content.battery_saver();
            self.live(battery);
            self.release_if_quiet(battery);
            if !self.content.live_waiting.load(Ordering::SeqCst) {
                if let Some(i) = self.next_scan(battery) {
                    let _bg = Background::begin();
                    if let Some((sid, dir)) = self.scans.remove(i) {
                        self.scan(&sid, &dir);
                    }
                } else if self.next_job(battery).is_some() {
                    let _bg = Background::begin();
                    self.chunk(battery);
                }
            }
        }
    }

    /// 밀린 훑기 중 지금 할 수 있는 첫 번째.
    fn next_scan(&self, battery: bool) -> Option<usize> {
        self.scans.iter().position(|(sid, _)| !self.content.backlog_blocked(sid, battery))
    }

    /// 밀린 문서 중 지금 읽을 수 있는 첫 번째.
    fn next_job(&self, battery: bool) -> Option<usize> {
        self.backlog.iter().position(|j| !self.content.backlog_blocked(&j.sid, battery))
    }

    /// 쓰기가 끝나고 [`IDLE_RELEASE`] 동안 할 일이 없으면 상주 메모리를 돌려준다(한 번만 깨어남). 멈춘(일시정지·
    /// 배터리) 일만 남았으면 쉬는 것으로 본다. 추출 자식도 끝낸다.
    fn release_if_quiet(&mut self, battery: bool) {
        let c = &self.content;
        let busy = self.next_scan(battery).is_some()
            || self.next_job(battery).is_some()
            || self.pending.values().any(|p| !c.live_blocked(&p.sid, battery))
            || self.retry.values().any(|r| !c.live_blocked(&r.sid, battery));
        if busy || self.release_due.is_none_or(|t| Instant::now() < t) {
            return;
        }
        self.release_due = None;
        if let Some(x) = self.extractor.as_mut() {
            x.close();
        }
        self.save_settings();
        for sid in std::mem::take(&mut self.release) {
            if let Err(e) = self.handler.content_idle(&sid) {
                self.content.note(format!("content idle: {e}"));
            }
        }
        self.shrink();
        trim_memory();
    }

    /// MONGSPLIT4: 처음 색인 때 커진 대기열·표의 빈 자리를 돌려준다(3만 문서 대기열은 비어도 수 MB 를 쥐고 있었다).
    fn shrink(&mut self) {
        self.pending.shrink_to_fit();
        self.retry.shrink_to_fit();
        self.scans.shrink_to_fit();
        self.backlog.shrink_to_fit();
        self.release.shrink_to_fit();
        self.settings_dirty.shrink_to_fit();
    }

    fn stop(&mut self) {
        if let Some(mut x) = self.extractor.take() {
            x.close();
        }
        self.save_settings();
        if let Some(w) = self.watcher.take() {
            w.close();
        }
        if let Some(h) = self.bridge.take() {
            let _ = h.join();
        }
    }

    fn publish(&self, state: &'static str) {
        if let Ok(mut s) = self.content.status.lock() {
            if s.state != "stopped" {
                s.state = state;
            }
            s.backlog = self.backlog.len() + self.scans.len();
            s.pending = self.pending.len() + self.retry.len();
        }
    }

    fn root_of(&self, watch: usize) -> Option<&Root> {
        self.roots.iter().find(|r| r.watch == Some(watch))
    }

    fn on_watch(&mut self, batches: Vec<RootEvents>) {
        let now = Instant::now();
        for b in batches {
            let Some(root) = self.root_of(b.root) else { continue };
            let (sid, base) = (root.sid.clone(), root.path.clone());
            if b.overflow {
                if !self.scans.iter().any(|(s, p)| s == &sid && p == &base) {
                    self.scans.push_back((sid.clone(), base.clone()));
                }
            }
            if let Some(e) = b.failed {
                self.content.note(format!("watch {}: {e}", base.display()));
                self.rewatch_due.get_or_insert(now + REWATCH);
            }
            for ev in b.events {
                let (paths, scan_dir): (Vec<&str>, bool) = match &ev {
                    Event::Added(p) => (vec![p], true),
                    Event::Removed(p) => (vec![p], false),
                    Event::Modified(p) => (vec![p], false),
                    Event::Renamed(a, b) => (vec![a, b], true),
                };
                for rel in paths {
                    if rel_ignored(rel) {
                        continue;
                    }
                    let path = base.join(rel);
                    let e = self.pending.entry(path).or_insert(Pending { sid: sid.clone(), due: now, scan_dir: false });
                    e.due = now + DEBOUNCE;
                    e.scan_dir |= scan_dir;
                }
            }
        }
    }

    /// 때가 된 즉시 반영·다시 시도(멈춘 사용자의 알림은 그대로 모아 둔다).
    fn live(&mut self, battery: bool) {
        let now = Instant::now();
        let mut due: Vec<(PathBuf, String, bool)> = Vec::new();
        let content = self.content.clone();
        self.pending.retain(|p, x| {
            if x.due <= now && !content.live_blocked(&x.sid, battery) {
                due.push((p.clone(), x.sid.clone(), x.scan_dir));
                false
            } else {
                true
            }
        });
        let retry_due: Vec<PathBuf> =
            self.retry.iter().filter(|(_, r)| r.due <= now && !content.live_blocked(&r.sid, battery)).map(|(p, _)| p.clone()).collect();
        for p in retry_due {
            if let Some(r) = self.retry.get(&p) {
                if !due.iter().any(|d| d.0 == p) {
                    due.push((p.clone(), r.sid.clone(), false));
                }
            }
        }
        if due.is_empty() {
            return;
        }
        let started = Instant::now();
        let mut by_sid: BTreeMap<String, (Vec<ContentDoc>, Vec<String>)> = BTreeMap::new();
        for (path, sid, scan_dir) in due {
            let entry = by_sid.entry(sid.clone()).or_default();
            match std::fs::metadata(&path) {
                Ok(m) if m.is_dir() => {
                    self.retry.remove(&path);
                    if scan_dir && !self.scans.iter().any(|(s, p)| s == &sid && p == &path) {
                        self.scans.push_back((sid, path));
                    }
                }
                Ok(m) => {
                    let st = stat(&m);
                    if let Some(doc) = self.read(&sid, &path, st, true) {
                        entry.0.push(doc);
                    }
                }
                Err(_) => {
                    // 지워짐·이름 바뀜: 그 파일과(폴더였으면) 그 아래 문서를 뺀다.
                    self.retry.remove(&path);
                    self.forget_skip(&sid, &doc_key(&path));
                    entry.1.push(doc_key(&path));
                    entry.1.extend(self.handler.content_keys_under(&sid, &dir_prefix(&path)).unwrap_or_default().into_keys());
                }
            }
        }
        for (sid, (puts, removes)) in by_sid {
            self.apply(&sid, puts, removes);
        }
        self.record_batch(started);
    }

    fn record_batch(&self, started: Instant) {
        if let Ok(mut s) = self.content.status.lock() {
            s.batches += 1;
            s.last_batch_ms = started.elapsed().as_secs_f64() * 1000.0;
        }
    }

    fn forget_skip(&self, sid: &str, key: &str) {
        let changed = self.content.skipped.lock().ok().and_then(|mut m| m.get_mut(sid).map(|s| s.remove(key).is_some())).unwrap_or(false);
        if changed {
            self.save_skipped(sid);
        }
    }

    fn skip(&self, sid: &str, path: &Path, st: Stat, e: &DocError) {
        let key = doc_key(path);
        let s = Skip { code: e.code().into(), reason: e.reason(), size: st.size, mtime: st.mtime };
        let changed = self
            .content
            .skipped
            .lock()
            .ok()
            .map(|mut m| {
                let map = m.entry(sid.to_owned()).or_default();
                if map.len() >= MAX_SKIPPED && !map.contains_key(&key) {
                    return false;
                }
                map.insert(key, s.clone()) != Some(s)
            })
            .unwrap_or(false);
        if changed {
            self.save_skipped(sid);
        }
    }

    /// 문서 하나를 읽는다. 읽지 못하면 이유를 남기고 None(잠김은 `retry_locked` 이면 다시 시도 예약).
    fn read(&mut self, sid: &str, path: &Path, st: Stat, retry_locked: bool) -> Option<ContentDoc> {
        let name = path.file_name()?.to_string_lossy().into_owned();
        let format = Format::from_path(path)?;
        if ignored_name(&name) {
            return None;
        }
        if kfind_doctext::is_cloud_only(st.attrs) {
            if let Ok(mut s) = self.content.status.lock() {
                s.cloud_only += 1;
            }
            return None;
        }
        let key = doc_key(path);
        if key.len() > 1024 {
            return None;
        }
        self.limits.time = Duration::from_millis(self.content.doc_time_ms.load(Ordering::Relaxed));
        let result = if matches!(format, Format::Txt | Format::Md | Format::Csv) && st.size > MAX_TEXT_FILE {
            Err(DocError::TooLarge("글 파일 크기"))
        } else if format.binary() {
            self.extract_binary(path)
        } else {
            kfind_doctext::extract_path(path, &self.limits)
        };
        match result {
            Ok(paras) => {
                self.retry.remove(path);
                self.forget_skip(sid, &key);
                let date = unix_ms(st.mtime);
                let meta = DocMeta {
                    path: path.to_string_lossy().into_owned(),
                    size: st.size,
                    mtime: st.mtime,
                    date,
                    ref_date: Some(ymd(date)),
                    scopes: vec!["tm".into()],
                    level_src: LevelSrc::Rs,
                    level_rule: 1,
                    meta_rule: crate::pipe::META_RULE_VERSION,
                };
                let paras = paras.into_iter().map(|p| crate::ingest::Para { p: p.p, lv: p.lv, t: p.t }).collect();
                Some(ContentDoc { key, meta, paras })
            }
            Err(e) if e.retryable() && retry_locked => {
                let now = Instant::now();
                let r = self.retry.entry(path.to_path_buf()).or_insert(Retry { sid: sid.to_owned(), due: now, delay: LOCK_RETRY.0 / 2, first: now });
                if now.duration_since(r.first) >= LOCK_RETRY.2 {
                    self.retry.remove(path);
                    self.skip(sid, path, st, &e);
                } else {
                    r.delay = (r.delay * 2).min(LOCK_RETRY.1);
                    r.due = now + r.delay;
                }
                None
            }
            Err(e) => {
                self.retry.remove(path);
                self.skip(sid, path, st, &e);
                None
            }
        }
    }

    /// HWP·PDF: 자식 프로세스에서 읽는다(실행 파일이 없으면 프로세스 안에서).
    fn extract_binary(&mut self, path: &Path) -> std::result::Result<Vec<kfind_doctext::Para>, DocError> {
        let exe = self.content.extractor_exe();
        let Some(exe) = exe else {
            self.extractor = None;
            return kfind_doctext::extract_path(path, &self.limits);
        };
        if self.extractor.as_ref().is_none_or(|x| x.exe() != exe) {
            self.extractor = Some(Extractor::new(exe));
        }
        // 쉴 때 자식을 끝내도록 정리 시각을 잡는다(건너뛴 문서만 있어 쓰기가 없어도).
        self.release_due = Some(Instant::now() + IDLE_RELEASE);
        let x = self.extractor.as_mut().unwrap();
        let (spawned, crashes) = (x.spawned, x.crashes);
        let r = x.extract(path, &self.limits);
        self.content.extract_spawned.fetch_add(x.spawned - spawned, Ordering::Relaxed);
        self.content.extract_crashes.fetch_add(x.crashes - crashes, Ordering::Relaxed);
        r
    }

    /// 넣기·빼기를 한 번에 커밋한다. 색인이 깨져 있으면 새로 만들고 다시 훑게 한다.
    fn apply(&mut self, sid: &str, puts: Vec<ContentDoc>, removes: Vec<String>) {
        if puts.is_empty() && removes.is_empty() {
            return;
        }
        let (n_put, n_rm) = (puts.len() as u64, removes.len() as u64);
        // 폴더별 마지막 갱신 시각.
        if !puts.is_empty() {
            let touched: Vec<String> = self
                .roots
                .iter()
                .filter(|r| r.sid == sid && puts.iter().any(|d| d.key.starts_with(&dir_prefix(&r.path))))
                .map(|r| r.path.to_string_lossy().into_owned())
                .collect();
            if !touched.is_empty() {
                let now = now_ms();
                self.edit_settings(sid, |s| {
                    for t in touched {
                        s.root_updated.insert(t, now);
                    }
                });
            }
        }
        // 즉시 반영(문서 몇 개)은 합치기를 미뤄 저장 → 검색 시간을 짧게 둔다(쉴 때 합친다).
        let merge = puts.len() + removes.len() > 16;
        self.release.insert(sid.to_owned());
        self.release_due = Some(Instant::now() + IDLE_RELEASE);
        match self.handler.content_apply(sid, puts, removes, merge) {
            Ok(removed) => {
                if let Ok(mut s) = self.content.status.lock() {
                    s.indexed += n_put;
                    s.removed += removed.min(n_rm);
                }
            }
            Err(e) => {
                self.content.note(format!("content write: {e}"));
                if self.handler.content_check(sid).unwrap_or(false) {
                    if let Ok(mut s) = self.content.status.lock() {
                        s.rebuilds += 1;
                    }
                    for r in self.roots.iter().filter(|r| r.sid == sid) {
                        self.scans.push_back((sid.to_owned(), r.path.clone()));
                    }
                }
            }
        }
    }

    /// 폴더 하나를 훑어 바뀐 문서를 밀린 작업에 넣고, 없어진 문서를 뺀다.
    fn scan(&mut self, sid: &str, dir: &Path) {
        if let Ok(mut s) = self.content.status.lock() {
            s.scans += 1;
        }
        let known = self.handler.content_keys_under(sid, &dir_prefix(dir)).unwrap_or_default();
        let skipped: HashMap<String, Skip> = self
            .content
            .skipped
            .lock()
            .ok()
            .and_then(|m| m.get(sid).map(|s| s.range(dir_prefix(dir)..).take_while(|(k, _)| k.starts_with(&dir_prefix(dir))).map(|(k, v)| (k.clone(), v.clone())).collect()))
            .unwrap_or_default();
        let mut seen: HashSet<String> = HashSet::new();
        let mut jobs = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let Ok(m) = e.metadata() else { continue };
                let st = stat(&m);
                if m.is_dir() {
                    // 연결 지점(junction·심볼릭 링크)은 따라가지 않는다. 클라우드 자리 표시 폴더는 들어간다.
                    if ignored_dir(&name) || (st.attrs & ATTR_REPARSE != 0 && st.attrs & ATTR_CLOUD_DIR == 0) {
                        continue;
                    }
                    stack.push(e.path());
                    continue;
                }
                let path = e.path();
                if ignored_name(&name) || Format::from_path(&path).is_none() {
                    continue;
                }
                let key = doc_key(&path);
                seen.insert(key.clone());
                if kfind_doctext::is_cloud_only(st.attrs) {
                    if let Ok(mut s) = self.content.status.lock() {
                        s.cloud_only += 1;
                    }
                    continue;
                }
                if known.get(&key).is_some_and(|&(size, mtime)| size == st.size && mtime == st.mtime) {
                    continue;
                }
                if skipped.get(&key).is_some_and(|s| s.size == st.size && s.mtime == st.mtime && s.code != "locked") {
                    continue;
                }
                jobs.push(Job { sid: sid.to_owned(), path, stat: st });
            }
        }
        // 최근 고친 문서부터.
        jobs.sort_by(|a, b| b.stat.mtime.cmp(&a.stat.mtime));
        let queued: HashSet<PathBuf> = self.backlog.iter().map(|j| j.path.clone()).collect();
        self.backlog.extend(jobs.into_iter().filter(|j| !queued.contains(&j.path)));
        let gone: Vec<String> = known.into_keys().filter(|k| !seen.contains(k)).collect();
        // 없어진 문서의 '건너뜀' 기록도 정리한다.
        let stale_skips: Vec<String> = skipped.into_keys().filter(|k| !seen.contains(k)).collect();
        if !stale_skips.is_empty() {
            if let Ok(mut m) = self.content.skipped.lock() {
                if let Some(s) = m.get_mut(sid) {
                    for k in &stale_skips {
                        s.remove(k);
                    }
                }
            }
            self.save_skipped(sid);
        }
        self.apply(sid, Vec::new(), gone);
    }

    /// 밀린 작업 한 묶음(문서 수·시간 상한, 즉시 반영 알림이 오면 끊는다). 사용자마다 한 번 커밋.
    fn chunk(&mut self, battery: bool) {
        let started = Instant::now();
        let mut by_sid: BTreeMap<String, Vec<ContentDoc>> = BTreeMap::new();
        let mut n = 0;
        while let Some(job) = self.next_job(battery).and_then(|i| self.backlog.remove(i)) {
            // 그사이 또 바뀌었으면 새 상태로 읽는다. 없어졌으면 건너뛴다(훑기·알림이 뺀다).
            let Ok(m) = std::fs::metadata(&job.path) else { continue };
            let st = stat(&m);
            let _ = job.stat;
            if let Some(doc) = self.read(&job.sid, &job.path, st, true) {
                by_sid.entry(job.sid.clone()).or_default().push(doc);
            }
            n += 1;
            if n >= CHUNK_DOCS || started.elapsed() >= CHUNK_TIME || self.content.live_waiting.load(Ordering::SeqCst) {
                break;
            }
        }
        for (sid, puts) in by_sid {
            self.apply(&sid, puts, Vec::new());
        }
        self.record_batch(started);
    }
}

/// 힙의 빈 덩어리를 돌려주고 작업 집합을 줄인다(쉴 때 한 번). MONGSPLIT4: 힙에 '자원 최적화'(Windows 8.1+)를 요청해
/// 빈 페이지의 커밋을 풀게 한다(전용 메모리 줄이기, 실패해도 무시).
fn trim_memory() {
    use windows_sys::Win32::System::Memory::{GetProcessHeap, HeapCompact, HeapOptimizeResources, HeapSetInformation};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    #[repr(C)]
    struct OptimizeInfo {
        version: u32,
        flags: u32,
    }
    unsafe {
        let heap = GetProcessHeap();
        HeapCompact(heap, 0);
        let mut info = OptimizeInfo { version: 1, flags: 0 };
        HeapSetInformation(heap, HeapOptimizeResources, &mut info as *mut _ as *mut _, std::mem::size_of::<OptimizeInfo>());
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// 뿌리 기준 상대 경로에 무시할 폴더·파일 이름이 있는가.
fn rel_ignored(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('\\').filter(|p| !p.is_empty()).collect();
    let Some((last, dirs)) = parts.split_last() else { return true };
    dirs.iter().any(|d| ignored_dir(d)) || (ignored_name(last) && Format::from_path(Path::new(last)).is_some())
}

/// `C:\x\` → `C:\x`(드라이브 뿌리는 `C:\` 그대로).
fn norm_root(r: &str) -> PathBuf {
    let t = r.trim_end_matches(['\\', '/']);
    if t.ends_with(':') { PathBuf::from(format!("{t}\\")) } else { PathBuf::from(t) }
}

/// `child` 가 `parent` 와 같거나 그 아래인가(대소문자 무시).
fn under(child: &Path, parent: &Path) -> bool {
    let c = child.to_string_lossy().to_lowercase();
    let p = parent.to_string_lossy().to_lowercase();
    let p = p.trim_end_matches('\\');
    c == p || c.starts_with(&format!("{p}\\"))
}

fn save_roots(dir: &Path, roots: &[String]) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{ROOTS_FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(&json!({"roots": roots}))?)?;
    std::fs::rename(&tmp, dir.join(ROOTS_FILE))?;
    Ok(())
}

/// 등록 폴더 검사: 절대 경로·있는 폴더, 개수 상한. `allowed_under` 가 있으면 그 아래만(서비스 모드: 그 사용자 프로필).
pub fn validate_roots(roots: &[String], allowed_under: Option<&Path>) -> Result<Vec<String>> {
    if roots.len() > MAX_ROOTS {
        return Err(format!("too many content roots (max {MAX_ROOTS})").into());
    }
    let mut out: Vec<String> = Vec::new();
    for r in roots {
        let p = Path::new(r);
        if r.len() > 1024 || !p.is_absolute() || r.chars().any(char::is_control) {
            return Err(format!("invalid content root: {r}").into());
        }
        if !p.is_dir() {
            return Err(format!("content root is not a folder: {r}").into());
        }
        if let Some(base) = allowed_under {
            if !under(p, base) {
                return Err(format!("content root must be inside the user's profile: {r}").into());
            }
        }
        if !out.iter().any(|o| o.eq_ignore_ascii_case(r)) {
            out.push(r.clone());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_and_hidden_names_are_ignored() {
        for n in ["~$보고서.hwpx", "~보고서.hwpx", ".~lock.a.docx#", "a.tmp", "b.TEMP", "c.hwpx~", ".hidden.md"] {
            assert!(ignored_name(n), "{n}");
        }
        for n in ["보고서.hwpx", "a~b.docx", "2026 계획.md"] {
            assert!(!ignored_name(n), "{n}");
        }
        for d in [".git", "node_modules", "$RECYCLE.BIN", "AppData"] {
            assert!(ignored_dir(d), "{d}");
        }
        assert!(rel_ignored(r"sub\~$a.docx") && rel_ignored(r".git\x.md") && !rel_ignored(r"sub\a.docx"));
        // 확장자 없는 폴더 이름 알림(`~tmp` 폴더 자체)은 폴더 규칙만 본다.
        assert!(!rel_ignored(r"sub\새 폴더"));
    }

    #[test]
    fn dates_and_keys() {
        // 2026-12-05 00:00:00 UTC = 1_796_428_800_000 ms.
        assert_eq!(ymd(1_796_428_800_000), "2026-12-05");
        assert_eq!(ymd(1_796_428_800_000 - 1), "2026-12-04");
        assert_eq!(ymd(0), "1970-01-01");
        assert_eq!(unix_ms(116_444_736_000_000_000), 0);
        assert_eq!(doc_key(Path::new(r"C:\A\보고.HWPX")), r"fs:c:\a\보고.hwpx");
        assert_eq!(dir_prefix(Path::new(r"C:\A")), r"fs:c:\a\");
        assert!(under(Path::new(r"C:\a\B"), Path::new(r"c:\A")) && !under(Path::new(r"C:\ab"), Path::new(r"C:\a")));
    }

    #[test]
    fn roots_are_validated() {
        let d = tempfile::tempdir().unwrap();
        let ok = d.path().to_string_lossy().into_owned();
        assert_eq!(validate_roots(&[ok.clone(), ok.to_uppercase()], None).unwrap().len(), 1);
        assert!(validate_roots(&["relative".into()], None).is_err());
        assert!(validate_roots(&[d.path().join("없음").to_string_lossy().into_owned()], None).is_err());
        let other = tempfile::tempdir().unwrap();
        assert!(validate_roots(&[ok.clone()], Some(other.path())).is_err());
        assert!(validate_roots(&[ok], Some(d.path())).is_ok());
    }
}
