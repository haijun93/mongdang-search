//! FN1: 드라이브 전체 파일명 색인(서비스 쪽). `kfind-names` 엔진을 들고 파이프 명령
//! `names_build`·`names_query`·`names_status`에 답한다.
//!
//! 상태 기계(한곳에서 읽힘: `names_status.state`):
//! - `empty` → (`names_build` 또는 서비스 시작) → `building` → `ready` | `failed`
//! - `ready` → (`names_build`) → `building`(그동안 옛 색인으로 계속 답함) → `ready` | `failed`(옛 색인 유지)
//! - `ready`에서 USN 따라가기가 멈추면(저널 잘림 등) 스스로 다시 만든다. 그동안 `state`는 `ready` 그대로이고
//!   옛 색인으로 답하며 진행은 `refresh`에 보인다(상태 기계·간격 제한은 `names/refresh.rs`).
//! - 불가능한 전이: `building`·자동 재생성 중 `names_build`(거절), `empty`에서 `names_query`(오류 `names index unavailable`).
//!
//! 서비스 모드(SYSTEM): 고정 드라이브마다 NTFS면 MFT 열거 + USN 따라가기, 아니면(또는 볼륨을 못 열면) 디렉터리 순회.
//! 결과에서 다른 사용자 프로필·`$Recycle.Bin`·`System Volume Information`을 뺀다(TM1 §1-5, IS1 Q9).
//! 사용자 모드: `roots`(조사 폴더)만 디렉터리 순회, 제외 없음(그 사용자가 열 수 있는 것만 보임).
//! MFT로 만든 볼륨은 크기·고친 시각이 비어 있어, 색인을 연 뒤 배경에서 폴더 목록으로 뒤채운다(`names/meta.rs`).
//! 디렉터리 순회 원천은 `ReadDirectoryChangesW` 감시로 갱신한다.
mod meta;
mod refresh;

use crate::Result;
use refresh::{Recovery, Sources, Timing, WatchRoot, Watched};
use kfind_names::ntfs::Journal;
use kfind_names::watch::Watcher;
use kfind_names::query::hits;
use kfind_names::query::parse_groups;
use kfind_names::{Builder, Names, Options, Searcher, Sort};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Instant;

pub const MAX_LIMIT: usize = 1000;
/// 한 질의의 `;` 묶음 최대 개수.
pub const MAX_GROUPS: usize = 8;

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Empty,
    Building,
    Ready,
    Failed(String),
}

impl State {
    fn name(&self) -> &'static str {
        match self {
            State::Empty => "empty",
            State::Building => "building",
            State::Ready => "ready",
            State::Failed(_) => "failed",
        }
    }
}

#[derive(Debug, Clone, Default)]
struct VolInfo {
    vol: u16,
    name: String,
    source: &'static str,
    entries: usize,
    ms: f64,
    note: Option<String>,
    /// 갱신 원천(`usn`·`watch`·`none`)과 그 상태(`names/refresh.rs`).
    live: &'static str,
    live_state: &'static str,
    live_error: Option<String>,
    rescans: u64,
}

struct Info {
    state: State,
    /// 자동 재생성이 만들기를 돌리는 중(`state`는 `ready` 그대로).
    refreshing: bool,
    build_ms: f64,
    vols: Vec<VolInfo>,
    last_error: Option<String>,
}

/// 만들기 한 번의 결과.
struct Collected {
    names: Names,
    vols: Vec<VolInfo>,
    journals: Vec<(u16, char, Journal)>,
    watcher: Option<Watcher>,
    watched: Vec<Watched>,
    /// 크기·고친 시각을 뒤채울 볼륨(MFT로 만든 것).
    meta_vols: Vec<u16>,
}

pub struct NamesService {
    mode: &'static str,
    names: RwLock<Option<Names>>,
    info: Mutex<Info>,
    searchers: Mutex<HashMap<String, Searcher>>,
    deny: Mutex<HashMap<String, (u64, Vec<u32>)>>,
    /// USN·감시 반영과 기본판 다시 만들기를 한 번에 하나만.
    writer: Mutex<()>,
    /// 색인 갈아 끼우기·원천 시작/멈춤을 한 번에 하나만.
    lifecycle: Mutex<()>,
    sources: Mutex<Sources>,
    recovery: Mutex<Recovery>,
    recovery_wake: Condvar,
    closed: AtomicBool,
    timing: Mutex<Timing>,
    meta: Mutex<meta::Progress>,
}

fn sort_of(s: Option<&str>) -> Result<Sort> {
    let s = s.unwrap_or("relevance");
    // relevance·name·path, Q-F2 size(큰 것 먼저)·date(최근 먼저).
    Sort::parse(s).ok_or_else(|| format!("unknown sort {s}").into())
}

/// 서비스 없이 사용자 모드로 돌 때 파일명 색인을 자동으로 만들 기본 폴더(실제로 있는 절대 경로만, 중복 없이).
/// 사용자 폴더의 바탕 화면·문서·다운로드(한글 이름 포함)와 OneDrive로 옮겨진 같은 폴더들.
pub fn default_user_roots(
    home: Option<&std::path::Path>,
    onedrive: &[std::path::PathBuf],
) -> Vec<String> {
    let mut bases: Vec<std::path::PathBuf> = Vec::new();
    if let Some(h) = home {
        bases.push(h.to_path_buf());
    }
    bases.extend(onedrive.iter().cloned());
    let mut out: Vec<String> = Vec::new();
    for base in bases {
        for name in ["Desktop", "Documents", "Downloads", "바탕 화면", "문서", "다운로드"] {
            let path = base.join(name);
            if !path.is_absolute() || !path.is_dir() {
                continue;
            }
            let text = path.to_string_lossy().into_owned();
            if !out.iter().any(|p| p.eq_ignore_ascii_case(&text)) {
                out.push(text);
            }
        }
    }
    out.truncate(64);
    out
}

/// 실행 환경(USERPROFILE·OneDrive)에서 기본 폴더 목록을 읽는다.
pub fn default_user_roots_from_env() -> Vec<String> {
    let home = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
    let onedrive: Vec<std::path::PathBuf> = ["OneDrive", "OneDriveCommercial", "OneDriveConsumer"]
        .iter()
        .filter_map(|k| std::env::var_os(k).map(std::path::PathBuf::from))
        .collect();
    default_user_roots(home.as_deref(), &onedrive)
}

impl NamesService {
    pub fn new(mode: &'static str) -> Arc<Self> {
        Arc::new(NamesService {
            mode,
            names: RwLock::new(None),
            info: Mutex::new(Info { state: State::Empty, refreshing: false, build_ms: 0.0, vols: Vec::new(), last_error: None }),
            searchers: Mutex::new(HashMap::new()),
            deny: Mutex::new(HashMap::new()),
            writer: Mutex::new(()),
            lifecycle: Mutex::new(()),
            sources: Mutex::new(Sources::default()),
            recovery: Mutex::new(Recovery::new(Timing::default())),
            recovery_wake: Condvar::new(),
            closed: AtomicBool::new(false),
            timing: Mutex::new(Timing::default()),
            meta: Mutex::new(meta::Progress::default()),
        })
    }

    pub fn state(&self) -> State {
        self.info.lock().map(|i| i.state.clone()).unwrap_or(State::Failed("poisoned".into()))
    }

    /// 색인을 (다시) 만든다. 배경 스레드로 돌고 곧바로 돌아온다.
    pub fn build(self: &Arc<Self>, roots: Option<Vec<String>>) -> Result<Value> {
        if self.mode != "service" && roots.as_ref().is_none_or(|r| r.is_empty()) {
            return Err("user mode needs roots".into());
        }
        if self.mode == "service" && roots.is_some() {
            return Err("service mode indexes all fixed drives (no roots)".into());
        }
        if let Some(r) = &roots {
            if r.len() > 64 || r.iter().any(|p| p.len() > 1024 || !std::path::Path::new(p).is_absolute()) {
                return Err("invalid roots".into());
            }
        }
        if self.closed.load(Ordering::SeqCst) {
            return Err("names service stopped".into());
        }
        {
            let mut i = self.info.lock().map_err(|_| "names info poisoned")?;
            if i.state == State::Building || i.refreshing {
                return Err("names build already running".into());
            }
            i.state = State::Building;
        }
        let me = self.clone();
        std::thread::Builder::new().name("names-build".into()).spawn(move || me.build_now(roots))?;
        Ok(json!({"state":"building"}))
    }

    /// 지금 스레드에서 만든다(시험·서비스 시작용).
    pub fn build_now(self: &Arc<Self>, roots: Option<Vec<String>>) {
        self.run_build(roots, false);
    }

    /// 만들고 갈아 끼운다. `auto`는 원천 고장에 따른 자동 재생성. 성공하면 true.
    fn run_build(self: &Arc<Self>, roots: Option<Vec<String>>, auto: bool) -> bool {
        let started = Instant::now();
        // 잠금 순서: names → info 를 동시에 쥐지 않는다(질의·상태·변경 반영과 교착 없음).
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.collect(roots.clone())));
        match r {
            Ok(Ok(c)) => {
                let Collected { mut names, vols, journals, watcher, watched, meta_vols } = c;
                let timing = *self.timing.lock().unwrap_or_else(|e| e.into_inner());
                let trees: Vec<WatchRoot> = watched.iter().map(|w| WatchRoot::new(w, &names, timing)).collect();
                let _life = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
                if self.closed.load(Ordering::SeqCst) {
                    return true;
                }
                self.halt_sources();
                let (epoch, lost) = {
                    let mut r = self.recovery.lock().unwrap_or_else(|e| e.into_inner());
                    r.epoch += 1;
                    r.phase = refresh::Phase::Idle;
                    r.backoff.mark_ok(Instant::now());
                    r.rebuilds += u64::from(auto);
                    r.roots = roots;
                    // 저널로 따라가던 드라이브의 저널이 없어졌으면 계속 고장으로 본다.
                    let lost: Vec<String> = vols
                        .iter()
                        .filter(|v| v.source == "mft" && v.live == "none" && r.journaled.contains(&v.name))
                        .map(|v| v.name.clone())
                        .collect();
                    r.journaled.extend(vols.iter().filter(|v| v.live == "usn").map(|v| v.name.clone()));
                    (r.epoch, lost)
                };
                self.recovery_wake.notify_all();
                if let Ok(mut g) = self.names.write() {
                    if let Some(old) = g.as_ref() {
                        names.continue_generation(old.generation());
                    }
                    *g = Some(names);
                }
                if let Ok(mut d) = self.deny.lock() {
                    d.clear();
                }
                {
                    let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
                    info.build_ms = started.elapsed().as_secs_f64() * 1000.0;
                    info.vols = vols;
                    info.state = State::Ready;
                    info.refreshing = false;
                    info.last_error = None;
                }
                // 만들기 임시 배열·옛 색인이 남긴 빈 힙을 돌려준다(MONGSPLIT5).
                crate::memtrim::release_heap();
                self.start_sources(epoch, journals, watcher, trees, meta_vols);
                if !lost.is_empty() {
                    self.report_failure(epoch, format!("usn journal unavailable: {}", lost.join(", ")));
                }
                true
            }
            other => {
                let msg = match other {
                    Ok(Err(e)) => e.to_string(),
                    _ => "names build panic isolated".to_string(),
                };
                let have = self.names.read().map(|g| g.is_some()).unwrap_or(false);
                let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
                info.last_error = Some(msg.clone());
                info.state = if have { State::Ready } else { State::Failed(msg) };
                info.refreshing = false;
                false
            }
        }
    }

    fn collect(&self, roots: Option<Vec<String>>) -> Result<Collected> {
        let mut b = Builder::new();
        let mut vols: Vec<VolInfo> = Vec::new();
        let mut journals = Vec::new();
        let mut watcher: Option<Watcher> = None;
        let mut watched: Vec<Watched> = Vec::new();
        // 순회 하나: 감시를 먼저 걸고 훑는다(훑는 동안의 변경은 쌓였다가 반영된다).
        let mut walk = |b: &mut Builder, root: &str| {
            if watcher.is_none() {
                watcher = Watcher::new().ok();
            }
            let (id, error) = match &watcher {
                Some(w) => {
                    let (id, r) = w.add(root);
                    (Some(id), r.err())
                }
                None => (None, Some("watcher unavailable".to_string())),
            };
            let st = kfind_names::walk::index_tree(b, root);
            let vol = b.volume_count() - 1;
            if let Some(id) = id {
                watched.push(Watched { vol, id, path: root.to_string(), error: error.clone() });
            }
            let info = VolInfo {
                vol,
                source: "walk",
                live: "watch",
                live_state: if error.is_some() { "unavailable" } else { "watching" },
                live_error: error,
                ..Default::default()
            };
            (st, info)
        };
        match roots {
            Some(roots) => {
                for r in roots {
                    let t = Instant::now();
                    let before = b.len();
                    let (st, info) = walk(&mut b, &r);
                    vols.push(VolInfo {
                        name: r,
                        entries: b.len() - before,
                        ms: t.elapsed().as_secs_f64() * 1000.0,
                        note: (st.errors > 0).then(|| format!("{} folders unreadable", st.errors)),
                        ..info
                    });
                }
            }
            None => {
                for (letter, fs) in kfind_names::ntfs::fixed_drives() {
                    let t = Instant::now();
                    let before = b.len();
                    let mut note = None;
                    let mut info = None;
                    if fs == "NTFS" {
                        match kfind_names::ntfs::index_volume(&mut b, letter) {
                            Ok((vol, j, _)) => {
                                let live = if let Some(j) = j {
                                    journals.push((vol, letter, j));
                                    ("usn", "following")
                                } else {
                                    note = Some("no USN journal".into());
                                    ("none", "none")
                                };
                                info = Some(VolInfo { vol, source: "mft", live: live.0, live_state: live.1, ..Default::default() });
                            }
                            Err(e) => note = Some(format!("mft: {e}")),
                        }
                    }
                    let info = match info {
                        Some(i) => i,
                        None => {
                            let (st, i) = walk(&mut b, &format!("{letter}:"));
                            if st.errors > 0 {
                                note = Some(format!("{}; {} folders unreadable", note.unwrap_or_default(), st.errors));
                            }
                            i
                        }
                    };
                    vols.push(VolInfo { name: format!("{letter}:"), entries: b.len() - before, ms: t.elapsed().as_secs_f64() * 1000.0, note, ..info });
                }
            }
        }
        // 하나도 읽지 못한 색인을 ready로 두면 모든 질의가 오류 없이 0건이 된다(QMSBUG1).
        // 읽을 수 있는데 비어 있는 대상(오류 note 없음)은 실패가 아니다.
        if vols.iter().all(|v| v.entries == 0) && (vols.is_empty() || vols.iter().any(|v| v.note.is_some())) {
            let notes: Vec<String> = vols
                .iter()
                .filter_map(|v| v.note.as_ref().map(|n| format!("{}: {n}", v.name)))
                .collect();
            return Err(format!("names build indexed nothing ({})", notes.join("; ")).into());
        }
        let mut names = b.finish();
        for (vol, _, j) in &journals {
            names.set_journal(*vol, j.id, j.next_usn);
        }
        let meta_vols = vols.iter().filter(|v| v.source == "mft").map(|v| v.vol).collect();
        Ok(Collected { names, vols, journals, watcher, watched, meta_vols })
    }

    fn note(&self, e: String) {
        if let Ok(mut i) = self.info.lock() {
            i.last_error = Some(e);
        }
    }

    /// 서비스 멈춤: 원천을 모두 멈추고 합류한다. 예약·진행 중인 재생성은 버린다(끝). 다시 만들 수 없다.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        // 갈아 끼우는 중이면 끝나기를 기다린 뒤에 `stopped`를 적는다(`idle`로 덮이지 않게).
        let _life = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        self.recovery.lock().unwrap_or_else(|e| e.into_inner()).phase = refresh::Phase::Stopped;
        self.recovery_wake.notify_all();
        self.halt_sources();
    }

    /// 그 SID가 보면 안 되는 폴더(다른 사용자 프로필·휴지통·시스템 볼륨 정보). 사용자 모드는 없음.
    fn deny_for(&self, sid: &str, names: &Names) -> Vec<u32> {
        if self.mode != "service" {
            return Vec::new();
        }
        let generation = names.generation();
        if let Ok(c) = self.deny.lock() {
            if let Some((g, d)) = c.get(sid) {
                if *g == generation {
                    return d.clone();
                }
            }
        }
        let v = names.view();
        let mut deny = Vec::new();
        for vol in names.volumes() {
            for d in ["$Recycle.Bin", "System Volume Information"] {
                if let Some(id) = v.find_dir(&format!("{}\\{d}", vol.name)) {
                    deny.push(id);
                }
            }
        }
        let own = profile_path(sid);
        // 프로필이 들어 있는 폴더(보통 `C:\Users`)의 다른 하위 폴더를 뺀다. 프로필을 모르면 모두 뺀다.
        let users = own
            .as_deref()
            .and_then(|p| p.rsplit_once('\\').map(|(a, _)| a.to_string()))
            .unwrap_or_else(|| "C:\\Users".into());
        let own_name = own.as_deref().and_then(|p| p.rsplit('\\').next()).map(|s| s.to_lowercase());
        if let Some(u) = v.find_dir(&users) {
            for c in v.children(u) {
                let n = v.name_of(c).to_lowercase();
                let shared = matches!(n.as_str(), "public" | "default" | "default user" | "all users");
                if !shared && Some(&n) != own_name.as_ref() && v.flags[c as usize] & kfind_names::flag::DIR != 0 {
                    deny.push(c);
                }
            }
        }
        if let Ok(mut c) = self.deny.lock() {
            if c.len() > 64 {
                c.clear();
            }
            c.insert(sid.to_string(), (generation, deny.clone()));
        }
        deny
    }

    pub fn query(&self, sid: &str, text: &str, limit: usize, sort: Option<&str>, hidden: bool, cancel: Arc<AtomicBool>) -> Result<Value> {
        self.query_inner(sid, text, limit.min(MAX_LIMIT), sort, hidden, cancel)
    }

    fn query_inner(&self, sid: &str, text: &str, limit: usize, sort: Option<&str>, hidden: bool, cancel: Arc<AtomicBool>) -> Result<Value> {
        let started = Instant::now();
        if text.len() > 4096 {
            return Err("query too long".into());
        }
        let sort = sort_of(sort)?;
        let g = self.names.read().map_err(|_| "names poisoned")?;
        let Some(names) = g.as_ref() else {
            drop(g);
            return Err(format!("names index unavailable ({})", self.state().name()).into());
        };
        // `;` 로 나눈 묶음은 교집합(묶음 하나면 예전 단일 질의와 같다).
        let q = parse_groups(text);
        if q.len() > MAX_GROUPS {
            return Err("too many groups".into());
        }
        // 지원하지 않는 문법은 0건 대신 안내를 돌려준다(QSYNTAX1).
        if let Some(e) = q.iter().find_map(|g| g.error.clone()) {
            return Err(e.into());
        }
        let deny = self.deny_for(sid, names);
        let opts = Options { limit, sort, deny, hidden, cancel: Some(cancel), ..Default::default() };
        let v = names.view();
        let r = {
            let mut ss = self.searchers.lock().map_err(|_| "searchers poisoned")?;
            if ss.len() > 64 && !ss.contains_key(sid) {
                ss.clear();
            }
            let s = ss.entry(sid.to_string()).or_insert_with(Searcher::new);
            s.search_groups(&v, names.generation(), &q, &opts).map_err(|e| e.to_string())?
        };
        let search_ms = started.elapsed().as_secs_f64() * 1000.0;
        // 질의 임시 배열이 남긴 빈 힙은 조용해진 뒤 돌려준다(MONGSPLIT5).
        crate::memtrim::touch();
        let items: Vec<Value> = hits(&v, &r.top).into_iter().map(|h| json!({"name":h.name,"dir":h.dir,"is_dir":h.is_dir,"size":h.size,"mtime":h.mtime})).collect();
        Ok(json!({
            "generation": names.generation(), "total": r.total, "items": items, "narrowed": r.narrowed,
            // 화면은 이 값이 없으면(옛 서비스) 확장 문법의 답을 쓰지 않는다.
            "syntax": kfind_core::name_syntax::SYNTAX_VERSION,
            "search_ms": search_ms, "ms": started.elapsed().as_secs_f64() * 1000.0
        }))
    }

    /// SEARCHQ3: 0건 질의의 오타 제안. 질의와 같은 제외 폴더(SID)·문법 안내를 쓰고, 30ms·확인 이름 수 상한 안에서 답한다.
    pub fn suggest(&self, sid: &str, text: &str, limit: usize, cancel: Arc<AtomicBool>) -> Result<Value> {
        let started = Instant::now();
        if text.len() > 4096 {
            return Err("query too long".into());
        }
        if !(1..=3).contains(&limit) {
            return Err("limit must be 1..3".into());
        }
        if let Some(e) = parse_groups(text).iter().find_map(|g| g.error.clone()) {
            return Err(e.into());
        }
        let g = self.names.read().map_err(|_| "names poisoned")?;
        let Some(names) = g.as_ref() else {
            drop(g);
            return Err(format!("names index unavailable ({})", self.state().name()).into());
        };
        let deny = self.deny_for(sid, names);
        let opts = kfind_names::suggest::SuggestOptions { max: limit, cancel: Some(cancel), ..Default::default() };
        let s = kfind_names::suggest::suggest(&names.view(), text, &deny, &opts);
        let items: Vec<Value> = s.items.iter().map(|x| json!({"text":x.text,"from":x.from,"to":x.to,"count":x.count})).collect();
        Ok(json!({"generation": names.generation(), "suggestions": items, "partial": s.partial,
            "ms": started.elapsed().as_secs_f64() * 1000.0}))
    }

    /// Separate optional command; the existing names_query contract is unchanged.
    pub fn query_related(&self, sid: &str, text: &str, limit: usize, cancel: Arc<AtomicBool>) -> Result<Value> {
        self.related_inner(sid, text, limit.min(MAX_LIMIT), cancel)
    }

    fn related_inner(&self, sid: &str, text: &str, limit: usize, cancel: Arc<AtomicBool>) -> Result<Value> {
        if kfind_core::name_syntax::uses_name_syntax(text) {
            return Err(kfind_core::name_syntax::name_syntax_error(text)
                .unwrap_or_else(|| kfind_core::name_syntax::RELATED_UNSUPPORTED.to_owned())
                .into());
        }
        let groups=kfind_core::related_query::parse_related_query(text).map_err(|e|e.to_string())?;
        let g=self.names.read().map_err(|_|"names poisoned")?;
        let names=g.as_ref().ok_or("names index unavailable")?;
        let opts=Options { limit,deny:self.deny_for(sid,names),cancel:Some(cancel),..Default::default() };
        let v=names.view();
        let r=kfind_names::query::search_related(&v,text,&opts).map_err(|e|e.to_string())?;
        let items: Vec<Value>=hits(&v,&r.top).into_iter().map(|h|json!({
            "name":h.name,"dir":h.dir,"is_dir":h.is_dir,"size":h.size,"mtime":h.mtime,
            "group_matches":groups.iter().enumerate().map(|(i,g)|json!({"group_index":i,"query":g.query,"match_count":1,"filename":true})).collect::<Vec<_>>()
        })).collect();
        Ok(json!({"generation":names.generation(),"total":r.total,"items":items,"narrowed":false,"related_groups":true}))
    }

    /// UNIFIED2 전수 응답. 기존 명령의 상한은 유지한다. SID 제외 규칙도 공유한다.
    pub fn snapshot(&self, sid: &str, text: &str, related: bool, sort: Option<&str>, cancel: Arc<AtomicBool>) -> Result<Value> {
        let mut result = if related {
            self.related_inner(sid, text, usize::MAX, cancel)?
        } else {
            self.query_inner(sid, text, usize::MAX, sort, true, cancel)?
        };
        if result["total"].as_u64() != result["items"].as_array().map(|r| r.len() as u64) {
            return Err("incomplete names snapshot".into());
        }
        result["complete"] = json!(true);
        Ok(result)
    }

    /// `list`에 요청한 SID의 제외 폴더(다른 사용자 프로필 등)를 적용한 것. 파이프는 이것을 쓴다.
    pub fn list_for(&self, sid: &str, extensions: &[String], roots: &[String], exclude: &[String], offset: usize, limit: usize) -> Result<Value> {
        self.list_inner(Some(sid), extensions, roots, exclude, offset, limit)
    }

    /// Cursor-paged file-list query (offset/next are raw index positions) used by the document and photo views.
    pub fn list(&self, extensions: &[String], roots: &[String], exclude: &[String], offset: usize, limit: usize) -> Result<Value> {
        self.list_inner(None, extensions, roots, exclude, offset, limit)
    }

    fn list_inner(&self, sid: Option<&str>, extensions: &[String], roots: &[String], exclude: &[String], offset: usize, limit: usize) -> Result<Value> {
        use kfind_names::flag::{DELETED, DIR, CLOUD_ONLY};
        if self.state().name() != "ready" {
            return Err(format!("names index unavailable ({})", self.state().name()).into());
        }
        if extensions.is_empty() || extensions.len() > 64 || exclude.len() > 4096 || roots.len() > 128 || limit == 0 || limit > 10_000 {
            return Err("invalid names_list filters".into());
        }
        let extensions: std::collections::HashSet<String> = extensions.iter()
            .map(|value| value.trim_start_matches('.').to_lowercase())
            .filter(|value| !value.is_empty() && value.len() <= 16 && value.bytes().all(|b| b.is_ascii_alphanumeric()))
            .collect();
        if extensions.is_empty() { return Err("invalid names_list extensions".into()); }
        let excluded: Vec<String> = exclude.iter().map(|p| normalized_path(p)).collect();
        let included: Vec<String> = roots.iter().map(|p| normalized_path(p)).collect();
        let g = self.names.read().map_err(|_| "names poisoned")?;
        let Some(names) = g.as_ref() else {
            return Err(format!("names index unavailable ({})", self.state().name()).into());
        };
        let view = names.view();
        let deny: std::collections::HashSet<u32> = sid.map(|s| self.deny_for(s, names)).unwrap_or_default().into_iter().collect();

        // 빠른 확장자 필터: view.exts 에서 등록된 확장자 ID 중 일치하는 항목을 미리 마킹
        let mut ext_matched = vec![false; view.exts.len()];
        for ext in &extensions {
            let fold_b = kfind_core::fold(ext).into_bytes();
            if let Some(id) = view.exts.find(&fold_b) {
                if (id as usize) < ext_matched.len() {
                    ext_matched[id as usize] = true;
                }
            }
        }

        let reserved = ["windows", "program files", "program files (x86)", "programdata", "$recycle.bin",
            "system volume information", "appdata", "node_modules", ".git", ".svn", ".hg", "venv", ".venv"];
        let mut items = Vec::new();
        let mut cursor = offset.min(names.len());
        let mut done = true;
        for raw_id in offset.min(names.len())..names.len() {
            cursor = raw_id + 1;
            let id = raw_id as u32;
            if view.flags[id as usize] & (DIR | DELETED) != 0 { continue; }

            // 대상 확장자 후보만 문자열을 검사한다. offset/next로 앞 페이지를 다시 훑지 않는다.
            let ext_id = view.ext[id as usize];
            if ext_id != u16::MAX {
                if !ext_matched.get(ext_id as usize).copied().unwrap_or(false) {
                    continue;
                }
            }

            // 2단계: 매칭된 확장자 후보만 파일명 및 세부 조건 검사
            let name = view.name_of(id);
            if name.starts_with('.') || name.to_lowercase().contains("#ieeee") { continue; }
            let Some((_, ext_raw)) = name.rsplit_once('.') else { continue };
            let ext_lower = ext_raw.to_lowercase();
            if !extensions.contains(&ext_lower) {
                continue;
            }

            if !deny.is_empty() && view.ancestors(id).any(|a| deny.contains(&a)) { continue; }

            let path = view.full_path(id);
            let canonical = normalized_path(&path);
            if !included.is_empty() && !included.iter().any(|root| canonical == *root || canonical.starts_with(&format!("{root}\\"))) { continue; }
            if excluded.iter().any(|root| canonical == *root || canonical.starts_with(&format!("{root}\\"))) { continue; }
            if canonical.split('\\').any(|part| reserved.contains(&part)) { continue; }

            // 3단계: 색인에 이미 있는 size, mtime, cloud 메타데이터 함께 반환 (하위 호환)
            let raw_size = view.size[id as usize];
            let size = if raw_size == u64::MAX { 0 } else { raw_size };
            let raw_mtime = view.mtime[id as usize];
            let (mtime_sec, mtime_ns) = if raw_mtime == i64::MIN {
                (0.0, 0i128)
            } else {
                let ns = (raw_mtime as i128 - 116_444_736_000_000_000i128) * 100;
                (ns as f64 / 1e9, ns)
            };
            let cloud = (view.flags[id as usize] & CLOUD_ONLY) != 0;

            items.push(json!({
                "path": path,
                "name": name,
                "ext": ext_lower,
                "size": size,
                "mtime": mtime_sec,
                "mtime_ns": i64::try_from(mtime_ns).unwrap_or(0),
                "cloud": cloud,
            }));
            if items.len() == limit { done = cursor >= names.len(); break; }
        }
        Ok(json!({"state":"ready","next":cursor,"done":done,"items":items}))
    }

    pub fn status(&self) -> Result<Value> {
        let (entries, generation, heap, delta) = {
            let g = self.names.read().map_err(|_| "names poisoned")?;
            g.as_ref().map(|n| (n.len(), n.generation(), n.heap_bytes(), n.delta_count())).unwrap_or((0, 0, 0, 0))
        };
        let followers = self.sources.lock().map_err(|_| "names sources poisoned")?.usn.iter().filter(|h| !h.is_finished()).count();
        let recovery = self.recovery.lock().map_err(|_| "names recovery poisoned")?.json();
        let meta = self.meta.lock().map_err(|_| "names meta poisoned")?.json();
        let i = self.info.lock().map_err(|_| "names info poisoned")?;
        let vols: Vec<Value> = i.vols.iter().map(refresh::volume_json).collect();
        Ok(json!({
            "state": i.state.name(), "mode": self.mode, "entries": entries, "generation": generation,
            "heap_bytes": heap, "delta": delta, "build_ms": i.build_ms, "volumes": vols,
            "usn_followers": followers, "last_error": i.last_error, "refresh": recovery, "meta": meta,
            "failed": match &i.state { State::Failed(e) => Some(e.clone()), _ => None },
            "version": 2,
            "features": ["names_list", "metadata_v2", "live_refresh", "meta_backfill", "name_syntax_2"],
            "commands": ["names_build", "names_query", "names_related", "names_snapshot", "names_list", "names_status"],
        }))
    }
}

fn normalized_path(value: &str) -> String {
    value.replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

/// SID의 프로필 경로(`ProfileList\<SID>\ProfileImagePath`).
#[cfg(windows)]
pub(crate) fn profile_path(sid: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW};
    let key: Vec<u16> = format!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\{sid}").encode_utf16().chain([0]).collect();
    let val: Vec<u16> = "ProfileImagePath".encode_utf16().chain([0]).collect();
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            val.as_ptr(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut _,
            &mut size,
        )
    };
    if rc != 0 {
        return None;
    }
    let l = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..l]);
    if s.starts_with('%') { None } else { Some(s.trim_end_matches('\\').to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kfind_names::Builder;
    use std::sync::Arc;
    use std::time::Instant;

    fn make_test_service(entries_count: usize) -> Arc<NamesService> {
        let mut b = Builder::new();
        let vol = b.add_volume("C:", 5);

        // 기본 폴더 트리: C:\Users\user\Documents 및 C:\Windows 등
        b.push(vol, 10, 5, "Users", 0x10);
        b.push(vol, 11, 10, "user", 0x10);
        b.push(vol, 12, 11, "Documents", 0x10);
        b.push(vol, 13, 11, "Pictures", 0x10);
        b.push(vol, 14, 5, "Windows", 0x10); // 예약 폴더

        // 1. 특정 테스트 문서 (메타데이터 포함)
        // 합성 기준 시각: Unix 1732600000.5초.
        let test_mtime_ticks: i64 = 133_770_736_005_000_000;
        b.push_meta(vol, 100, 12, "보고서.hwpx", 0x20, 10240, test_mtime_ticks);
        b.push_meta(vol, 101, 12, "예산.xlsx", 0x20, 20480, test_mtime_ticks);
        b.push_meta(vol, 102, 13, "사진1.jpg", 0x20, 307200, test_mtime_ticks);
        // 클라우드/리파스 파일 (0x400)
        b.push_meta(vol, 103, 13, "클라우드사진.png", 0x20 | 0x400 | 0x1000, 409600, test_mtime_ticks);
        b.push_meta(vol, 107, 13, "local-reparse.png", 0x20 | 0x400, 123, test_mtime_ticks);
        // 예약 폴더 파일 (제외 대상)
        b.push_meta(vol, 104, 14, "system.pdf", 0x20, 512, test_mtime_ticks);
        b.push(vol, 105, 12, "unknown.hwpx", 0x20);
        b.push_meta(vol, 106, 12, "folded.h-wpx", 0x20, 1, test_mtime_ticks);

        // 2. 대량 더미 파일 생성 (확장자 다양성: txt, dll, log, tmp 등과 간헐적 docx/hwp)
        let exts = ["txt", "dll", "log", "tmp", "dat", "ini", "sys", "bin", "hwpx", "jpg"];
        for i in 0..entries_count {
            let ext = exts[i % exts.len()];
            let name = format!("file_{i}.{ext}");
            let is_cloud = (i % 20) == 0;
            let attrs = 0x20 | (if is_cloud { 0x400 | 0x1000 } else { 0 });
            let size = ((i * 137) % 1_000_000) as u64;
            let mtime = test_mtime_ticks + (i as i64 * 10_000_000);
            b.push_meta(vol, 1000 + i as u64, 12, &name, attrs, size, mtime);
        }

        let names = b.finish();
        let svc = NamesService::new("user");
        {
            let mut g = svc.names.write().unwrap();
            *g = Some(names);
        }
        {
            let mut info = svc.info.lock().unwrap();
            info.state = State::Ready;
        }
        svc
    }

    #[test]
    fn test_names_list_metadata_and_filtering() {
        let svc = make_test_service(50);
        let exts = vec!["hwpx".to_string(), "jpg".to_string(), "png".to_string()];
        let roots = vec!["C:\\Users\\user".to_string()];
        let exclude = vec![];

        let result = svc.list(&exts, &roots, &exclude, 0, 100).expect("list");
        assert_eq!(result["state"], "ready");
        let items = result["items"].as_array().expect("items array");

        // "보고서.hwpx", "사진1.jpg", "클라우드사진.png" 및 더미 중 hwpx, jpg 포함
        assert!(!items.is_empty());

        let report = items.iter().find(|it| it["name"] == "보고서.hwpx").expect("보고서.hwpx");
        assert_eq!(report["size"], 10240);
        assert_eq!(report["ext"], "hwpx");
        assert_eq!(report["cloud"], false);
        let mtime_sec = report["mtime"].as_f64().expect("mtime f64");
        assert_eq!(mtime_sec, 1732600000.5);
        assert_eq!(report["mtime_ns"], 1732600000500000000i64);

        let cloud_pic = items.iter().find(|it| it["name"] == "클라우드사진.png").expect("클라우드사진.png");
        assert_eq!(cloud_pic["cloud"], true);
        assert_eq!(cloud_pic["size"], 409600);
        let local = items.iter().find(|it| it["name"] == "local-reparse.png").unwrap();
        assert_eq!(local["cloud"], false);

        // Windows 폴더의 system.pdf 는 roots 및 예약 폴더에 의해 걸러져야 함
        assert!(items.iter().all(|it| it["name"] != "system.pdf" && it["name"] != "folded.h-wpx"));
        let unknown = items.iter().find(|it| it["name"] == "unknown.hwpx").unwrap();
        assert_eq!(unknown["size"], 0);
        assert_eq!(unknown["mtime_ns"], 0);
    }

    #[test]
    fn test_names_list_cursor_pagination() {
        let svc = make_test_service(100);
        let exts = vec!["hwpx".to_string(), "jpg".to_string()];
        let roots = vec!["C:\\Users".to_string()];
        let exclude = vec![];

        // limit = 5 로 페이지 순회
        let mut offset = 0;
        let mut total_collected = 0;
        let mut collected = Vec::new();
        let mut pages = 0;

        loop {
            let res = svc.list(&exts, &roots, &exclude, offset, 5).expect("list page");
            let items = res["items"].as_array().expect("items");
            let next = res["next"].as_u64().expect("next") as usize;
            let done = res["done"].as_bool().expect("done");

            total_collected += items.len();
            collected.extend(items.iter().cloned());
            pages += 1;
            assert!(next >= offset);

            if done {
                break;
            }
            offset = next;
        }

        assert!(pages > 1, "pagination happened across multiple pages");
        let full = svc.list(&exts, &roots, &exclude, 0, 1000).unwrap();
        assert_eq!(total_collected, full["items"].as_array().unwrap().len());
        assert_eq!(collected, *full["items"].as_array().unwrap());
    }

    fn legacy_list(svc: &NamesService, extensions: &[String], roots: &[String], exclude: &[String], offset: usize, limit: usize) -> Result<Value> {
        use kfind_names::flag::{DELETED, DIR};
        if svc.state().name() != "ready" {
            return Err(format!("names index unavailable ({})", svc.state().name()).into());
        }
        if extensions.is_empty() || extensions.len() > 64 || exclude.len() > 4096 || roots.len() > 128 || limit == 0 || limit > 10_000 {
            return Err("invalid names_list filters".into());
        }
        let extensions: std::collections::HashSet<String> = extensions.iter()
            .map(|value| value.trim_start_matches('.').to_lowercase())
            .filter(|value| !value.is_empty() && value.len() <= 16 && value.bytes().all(|b| b.is_ascii_alphanumeric()))
            .collect();
        if extensions.is_empty() { return Err("invalid names_list extensions".into()); }
        let excluded: Vec<String> = exclude.iter().map(|p| normalized_path(p)).collect();
        let included: Vec<String> = roots.iter().map(|p| normalized_path(p)).collect();
        let g = svc.names.read().map_err(|_| "names poisoned")?;
        let Some(names) = g.as_ref() else {
            return Err(format!("names index unavailable ({})", svc.state().name()).into());
        };
        let view = names.view();
        let mut items = Vec::new();
        let mut cursor = offset.min(names.len());
        let mut done = true;
        for raw_id in offset.min(names.len())..names.len() {
            cursor = raw_id + 1;
            let id = raw_id as u32;
            if view.flags[id as usize] & (DIR | DELETED) != 0 { continue; }
            let name = view.name_of(id);
            if name.starts_with('.') || name.to_lowercase().contains("#ieeee") { continue; }
            let Some((_, ext)) = name.rsplit_once('.') else { continue };
            if !extensions.contains(&ext.to_lowercase()) { continue; }
            let path = view.full_path(id);
            let canonical = normalized_path(&path);
            if !included.is_empty() && !included.iter().any(|root| canonical == *root || canonical.starts_with(&format!("{root}\\"))) { continue; }
            if excluded.iter().any(|root| canonical == *root || canonical.starts_with(&format!("{root}\\"))) { continue; }
            let reserved = ["windows", "program files", "program files (x86)", "programdata", "$recycle.bin",
                "system volume information", "appdata", "node_modules", ".git", ".svn", ".hg", "venv", ".venv"];
            if canonical.split('\\').any(|part| reserved.contains(&part)) { continue; }
            items.push(json!({"path":path,"name":name}));
            if items.len() == limit { done = cursor >= names.len(); break; }
        }
        Ok(json!({"state":"ready","next":cursor,"done":done,"items":items}))
    }

    #[test]
    #[ignore = "합성 전후 측정은 잠금 해제 후 명시적으로 실행"]
    fn benchmark_names_list_before_after() {
        let mut b = Builder::new();
        let vol = b.add_volume("C:", 5);
        b.push(vol, 10, 5, "Synthetic", 0x10);
        for i in 0..400_000u64 {
            let ext = match i % 100 { 0 => "hwpx", 1 => "jpg", _ => "log" };
            b.push_meta(vol, 100+i, 10, &format!("item_{i:08}.{ext}"), 0x20, i, 134_086_608_000_000_000);
        }
        let svc = NamesService::new("user");
        *svc.names.write().unwrap() = Some(b.finish());
        svc.info.lock().unwrap().state = State::Ready;
        let exts = vec!["hwpx".into(), "jpg".into()];
        let roots = vec!["C:\\Synthetic".into()];
        let collect = |legacy: bool| {
            let start = Instant::now();
            let mut cursor = 0;
            let mut pages = 0;
            let mut rows = Vec::new();
            loop {
                let r = if legacy { legacy_list(&svc, &exts, &roots, &[], cursor, 5000) }
                        else { svc.list(&exts, &roots, &[], cursor, 5000) }.unwrap();
                rows.extend(r["items"].as_array().unwrap().iter().cloned());
                pages += 1;
                cursor = r["next"].as_u64().unwrap() as usize;
                if r["done"] == true { break; }
            }
            (rows, pages, start.elapsed().as_secs_f64() * 1000.0)
        };
        let (before, bp, bm) = collect(true);
        let (after, ap, am) = collect(false);
        assert_eq!(before.len(), 8000);
        assert_eq!(before.len(), after.len());
        for (b, a) in before.iter().zip(&after) {
            assert_eq!(b["path"], a["path"]);
            assert_eq!(b["name"], a["name"]);
        }
        eprintln!("SVCCHECK1 synthetic=400000 matches={} before_pages={bp} after_pages={ap} before_ms={bm:.3} after_ms={am:.3} identical_paths=true", after.len());
    }

    #[test]
    fn name_syntax_is_versioned_and_never_silently_empty() {
        let svc = make_test_service(0);
        let cancel = || Arc::new(AtomicBool::new(false));
        let ask = |text: &str| svc.query("s", text, 10, None, false, cancel());
        // 크기를 모르는 unknown.hwpx 는 size: 결과에서 빠진다.
        let r = ask("*.hwpx size:>1kb").unwrap();
        assert_eq!((r["total"].as_u64(), r["items"][0]["name"].as_str()), (Some(1), Some("보고서.hwpx")));
        // 화면은 이 값이 없는 옛 서비스의 답을 확장 문법 결과로 쓰지 않는다.
        assert_eq!(r["syntax"].as_u64(), Some(kfind_core::name_syntax::SYNTAX_VERSION));
        assert_eq!(ask("보고서").unwrap()["syntax"].as_u64(), Some(2));
        assert_eq!(svc.snapshot("s", "(보고|예산)", false, None, cancel()).unwrap()["syntax"].as_u64(), Some(2));
        assert!(ask("content:x").unwrap_err().to_string().starts_with("검색 문법: "));
        assert!(ask("예산; dc:today").unwrap_err().to_string().contains("dm:"));
        // 연관 검색은 이 문법을 낱말로 읽으므로 0건 대신 안내한다.
        for text in ["*.hwpx; 보고", "(보고|예산)", "size:>1; 보고", "regex:x"] {
            let e = svc.query_related("s", text, 10, cancel()).unwrap_err().to_string();
            assert!(e.starts_with("검색 문법: "), "{text}: {e}");
            assert!(svc.snapshot("s", text, true, None, cancel()).is_err(), "{text}");
        }
        assert_eq!(svc.query_related("s", "보고; hwpx", 10, cancel()).unwrap()["total"].as_u64(), Some(1));
        assert!(svc.status().unwrap()["features"].as_array().unwrap().iter().any(|f| f == "name_syntax_2"));
    }

    #[test]
    fn test_names_status_reports_version_and_features() {
        let svc = make_test_service(1);
        let status = svc.status().expect("status");
        assert_eq!(status["version"], 2);
        let features = status["features"].as_array().expect("features");
        assert!(features.iter().any(|f| f == "names_list"));
        let commands = status["commands"].as_array().expect("commands");
        assert!(commands.iter().any(|c| c == "names_list"));
    }

    use refresh::{Backoff, Phase};
    use std::time::Duration;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
        let t = Instant::now();
        while !ok() {
            assert!(t.elapsed() < Duration::from_secs(10), "timeout: {what}");
            std::thread::sleep(MS(5));
        }
    }

    fn built(root: &std::path::Path, rebuild_base: Duration) -> Arc<NamesService> {
        let svc = NamesService::new("user");
        let timing = Timing { rebuild: (rebuild_base, rebuild_base * 4, Duration::from_secs(600)), ..Default::default() };
        *svc.timing.lock().unwrap() = timing;
        *svc.recovery.lock().unwrap() = Recovery::new(timing);
        svc.build_now(Some(vec![root.to_string_lossy().into_owned()]));
        assert_eq!(svc.state(), State::Ready);
        svc
    }

    fn total(svc: &NamesService, text: &str) -> u64 {
        svc.query("S-1-5-21-7", text, 100, None, false, Arc::new(AtomicBool::new(false))).unwrap()["total"].as_u64().unwrap()
    }

    fn refresh_of(svc: &NamesService) -> Value {
        svc.status().unwrap()["refresh"].clone()
    }

    fn fail(svc: &Arc<NamesService>, why: &str) {
        let epoch = svc.recovery.lock().unwrap().epoch;
        svc.report_failure(epoch, why.into());
    }

    #[test]
    fn backoff_doubles_to_a_cap_and_resets_only_after_a_quiet_period() {
        let mut b = Backoff::new(MS(100), MS(500), MS(10_000));
        let t0 = Instant::now();
        let delays: Vec<u128> = (0..5).map(|_| b.next(t0).as_millis()).collect();
        assert_eq!(delays, vec![100, 200, 400, 500, 500]);
        // 성공 직후 또 고장: 간격은 줄지 않는다.
        b.mark_ok(t0);
        assert_eq!(b.next(t0 + MS(9_999)), MS(500));
        b.mark_ok(t0);
        assert_eq!(b.next(t0 + MS(10_000)), MS(100));
        // 아주 여러 번이어도 넘치지 않는다.
        for _ in 0..100 {
            assert!(b.next(t0) <= MS(500));
        }
    }

    #[test]
    fn a_failed_follower_rebuilds_itself_and_the_old_index_keeps_answering() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("합성대장.hwpx"), b"x").unwrap();
        let svc = built(data.path(), MS(30));
        let generation = svc.status().unwrap()["generation"].as_u64().unwrap();
        assert_eq!(refresh_of(&svc)["state"], "idle");
        {
            // 갈아 끼우기 직전에 붙들어 두면 '다시 만드는 중'을 볼 수 있다.
            let _hold = svc.lifecycle.lock().unwrap();
            fail(&svc, "usn Z: rescan needed: journal entries deleted");
            // 같은 고장이 겹쳐 와도 예약은 하나.
            fail(&svc, "usn Z: rescan needed: journal entries deleted");
            wait_for("rebuilding", || refresh_of(&svc)["state"] == "rebuilding");
            let s = svc.status().unwrap();
            assert_eq!(s["state"], "ready", "{s}");
            assert_eq!(s["refresh"]["attempts"], 1);
            assert!(s["refresh"]["reason"].as_str().unwrap().contains("journal entries deleted"));
            assert!(s["last_error"].as_str().unwrap().contains("usn Z"));
            assert_eq!(total(&svc, "합성대장"), 1);
            assert!(svc.build(Some(vec![data.path().to_string_lossy().into_owned()])).unwrap_err().to_string().contains("already running"));
        }
        wait_for("rebuilt", || refresh_of(&svc)["rebuilds"] == 1 && refresh_of(&svc)["state"] == "idle");
        let s = svc.status().unwrap();
        assert!(s["last_error"].is_null(), "{s}");
        assert!(s["generation"].as_u64().unwrap() > generation, "{s}");
        assert_eq!(total(&svc, "합성대장"), 1);
        svc.shutdown();
    }

    #[test]
    fn failing_rebuilds_are_spaced_out_and_shutdown_ends_them() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("합성대장.hwpx"), b"x").unwrap();
        let svc = built(data.path(), MS(40));
        // 다시 만들 대상이 읽히지 않게 한다.
        svc.recovery.lock().unwrap().roots = Some(vec![data.path().join("없는폴더").to_string_lossy().into_owned()]);
        let started = Instant::now();
        fail(&svc, "usn Z: rescan needed: journal not active");
        wait_for("4th attempt", || refresh_of(&svc)["attempts"].as_u64() >= Some(4));
        // 40 + 80 + 160 ms(상한 160)를 기다린 뒤에야 네 번째 예약.
        assert!(started.elapsed() >= MS(280), "{:?}", started.elapsed());
        let s = svc.status().unwrap();
        assert_eq!(s["state"], "ready", "{s}");
        assert_eq!(s["refresh"]["rebuilds"], 0);
        assert!(s["last_error"].as_str().unwrap().contains("indexed nothing"), "{s}");
        assert_eq!(total(&svc, "합성대장"), 1, "옛 색인으로 답한다");
        std::thread::sleep(MS(500));
        let attempts = refresh_of(&svc)["attempts"].as_u64().unwrap();
        assert!(attempts <= 9, "상한 간격 160ms: {attempts}");

        let t = Instant::now();
        svc.shutdown();
        assert!(t.elapsed() < Duration::from_secs(2));
        assert_eq!(refresh_of(&svc)["state"], "stopped");
        std::thread::sleep(MS(400));
        assert_eq!(refresh_of(&svc)["state"], "stopped");
        assert_eq!(svc.recovery.lock().unwrap().phase, Phase::Stopped);
        assert!(svc.build(Some(vec![data.path().to_string_lossy().into_owned()])).is_err());
    }

    #[test]
    fn shutdown_while_waiting_returns_at_once() {
        let data = tempfile::tempdir().unwrap();
        let svc = built(data.path(), Duration::from_secs(60));
        fail(&svc, "usn Z: io");
        assert_eq!(refresh_of(&svc)["state"], "waiting");
        assert!(refresh_of(&svc)["retry_in_ms"].as_u64().unwrap() > 50_000);
        let t = Instant::now();
        svc.shutdown();
        assert!(t.elapsed() < Duration::from_secs(2));
        wait_for("recover thread exits", || Arc::strong_count(&svc) == 1);
    }

    /// 멈춤 표지를 본 뒤에야 막히는 읽기(취소 한 번으로는 못 깨우는 순서)도 합류된다.
    #[test]
    fn halting_cancels_a_read_that_blocks_after_the_first_cancel() {
        use std::io::Read;
        let (mut reader, writer) = std::io::pipe().unwrap();
        let h = std::thread::spawn(move || {
            std::thread::sleep(MS(100));
            let mut b = [0u8; 1];
            assert!(reader.read(&mut b).is_err());
        });
        let t = Instant::now();
        refresh::cancel_and_join(h);
        assert!(t.elapsed() < Duration::from_secs(5));
        drop(writer);
    }

    #[test]
    fn usn_changes_carry_size_and_time() {
        use kfind_names::ntfs::FileMeta;
        use kfind_names::{Change, ChangeKind};
        let svc = make_test_service(0);
        let change = |name: &str| Change { vol: 0, rec: 100, parent: 12, name: name.into(), attrs: 0x20, kind: ChangeKind::Upsert, time: 7 };
        svc.apply_usn(0, &[change("보고서.hwpx")], &[Some(FileMeta { size: Some(999), mtime: 134_000_000_000_000_000 })], 1, 2);
        let item = |text: &str| svc.query("s", text, 1, None, false, Arc::new(AtomicBool::new(false))).unwrap()["items"][0].clone();
        assert_eq!((item("보고서.hwpx")["size"].as_u64(), item("보고서.hwpx")["mtime"].as_i64()), (Some(999), Some(134_000_000_000_000_000)));
        // 크기를 못 읽으면(이미 지워짐 등) 옛 크기를 두고 기록 시각을 쓴다.
        svc.apply_usn(0, &[change("새이름.hwpx")], &[None], 1, 3);
        assert_eq!((item("새이름")["size"].as_u64(), item("새이름")["mtime"].as_i64()), (Some(999), Some(7)));
    }

    #[test]
    fn overflow_rescans_are_rate_limited() {
        use kfind_names::watch::RootEvents;
        let data = tempfile::tempdir().unwrap();
        let svc = NamesService::new("user");
        let mut b = Builder::new();
        kfind_names::walk::index_tree(&mut b, &data.path().to_string_lossy());
        let names = b.finish();
        let watched = Watched { vol: 0, id: 0, path: data.path().to_string_lossy().into_owned(), error: None };
        let mut root = WatchRoot::new(&watched, &names, Timing::default());
        let stop = AtomicBool::new(false);
        let overflow = |svc: &NamesService, root: &mut WatchRoot| {
            svc.on_batch(root, RootEvents { overflow: true, ..Default::default() }, &stop);
            root.rescan_due.unwrap()
        };
        let first = overflow(&svc, &mut root);
        assert!(first >= Instant::now() + Duration::from_secs(1));
        // 기다리는 동안 또 넘쳐도 예약은 그대로(밀리지도 겹치지도 않음).
        assert_eq!(overflow(&svc, &mut root), first);
        // 때가 되면 뿌리를 다시 훑어 놓친 변경을 반영한다(감시 알림 없이).
        *svc.names.write().unwrap() = Some(names);
        svc.info.lock().unwrap().state = State::Ready;
        std::fs::write(data.path().join("놓친파일.txt"), b"").unwrap();
        let watcher = Watcher::new().unwrap();
        svc.run_due(&watcher, &mut root, &stop);
        assert_eq!(total(&svc, "놓친파일"), 0, "예약 시각 전에는 훑지 않는다");
        std::thread::sleep(first.saturating_duration_since(Instant::now()) + MS(20));
        svc.run_due(&watcher, &mut root, &stop);
        assert_eq!((total(&svc, "놓친파일"), root.rescan_due), (1, None));
        // 훑고 나서 곧 또 넘치면 더 오래 기다린다.
        assert!(overflow(&svc, &mut root) >= Instant::now() + Duration::from_secs(3));
    }

    #[test]
    fn default_user_roots_keep_only_existing_unique_known_folders() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("Desktop")).unwrap();
        std::fs::create_dir_all(home.path().join("문서")).unwrap();
        std::fs::create_dir_all(home.path().join("Pictures")).unwrap();
        let onedrive = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(onedrive.path().join("Documents")).unwrap();
        std::fs::create_dir_all(onedrive.path().join("Desktop")).unwrap();
        let roots = default_user_roots(Some(home.path()), &[onedrive.path().to_path_buf(), home.path().to_path_buf()]);
        let names: Vec<String> = roots
            .iter()
            .map(|r| std::path::Path::new(r).file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["Desktop", "문서", "Desktop", "Documents"]);
        // 같은 경로를 두 번 넘겨도 한 번만, 없는 폴더(Downloads·Pictures)는 빠진다.
        assert_eq!(roots.len(), 4);
        assert!(default_user_roots(None, &[]).is_empty());
        assert!(default_user_roots(Some(std::path::Path::new("relative-home")), &[]).is_empty());
    }
}
