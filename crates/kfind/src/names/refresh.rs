//! RTWATCH1: 색인을 최신으로 유지하는 원천(USN 따라가기·폴더 감시)과 멈췄을 때의 자동 재생성.
//!
//! 재생성 상태 기계(한곳에서 읽힘: `names_status.refresh.state`):
//! - `idle` → (원천 고장) → `waiting`(`retry_in_ms`) → `rebuilding`(옛 색인으로 계속 답함) → `idle`
//! - `rebuilding` → (만들기 실패) → `waiting`(간격 두 배, 상한 30분)
//! - `waiting` → (`names_build` 성공) → `idle`
//! - 아무 상태 → (`shutdown`) → `stopped`(끝). 불가능한 전이: `stopped`에서 나가기, `waiting`·`rebuilding` 중 두 번째 예약.
//!
//! 볼륨마다(`names_status.volumes[].live`·`live_state`):
//! - `usn`: `following` → (읽기 오류) → `failed` → (재생성) → `following`
//! - `watch`: `watching` → (알림 넘침) → `rescan_pending` → `watching`; → (감시 불가) → `unavailable`(간격을 늘려 재시도)
//! - `none`: 갱신 원천 없음(저널 없는 NTFS 등, 이유는 `note`)
//!
//! 잠금 순서: `lifecycle` → (`recovery` | `sources` | `info` | `names`), `recovery` → `info`. `writer` → `names`.
//! 원천 스레드는 `lifecycle`을 잡지 않는다(잡은 쪽이 그 스레드를 합류한다).
use super::{NamesService, State, VolInfo};
use kfind_names::ntfs::{FileMeta, Journal};
use kfind_names::watch::{Lead, RootEvents, Watcher};
use kfind_names::{Change, ChangeKind, LiveTree, Names, Op};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 알림을 모으는 시간: 이만큼 조용하거나 첫 알림 뒤 `BATCH_MAX`가 지나면 반영한다.
const BATCH_QUIET: Duration = Duration::from_millis(300);
const BATCH_MAX: Duration = Duration::from_secs(1);
/// MONGSPLIT5: 1초 넘게 조용하다가 온 첫 알림은 10ms 조용하면(늦어도 50ms) 곧바로 반영한다(새 파일 첫 반영 약 0.3초 →
/// 수십 ms). 그 뒤 1초 안에 이어 오는 알림은 위의 보통 창으로 묶는다(연속 저장·대량 복사 모으기 그대로).
const BATCH_LEAD: Lead = Lead { quiet: Duration::from_millis(10), max: Duration::from_millis(50), idle: BATCH_MAX };
/// 한 번 쓰기 잠금으로 반영하는 변경 수(그 사이사이 질의가 지나간다).
const OPS_PER_LOCK: usize = 4096;

/// 간격 제한: 되풀이할수록 두 배, 상한까지. 성공한 뒤 `reset_after` 동안 탈이 없으면 처음부터.
#[derive(Debug, Clone)]
pub(super) struct Backoff {
    base: Duration,
    max: Duration,
    reset_after: Duration,
    pub(super) attempts: u32,
    ok_since: Option<Instant>,
}

impl Backoff {
    pub(super) fn new(base: Duration, max: Duration, reset_after: Duration) -> Self {
        Backoff { base, max, reset_after, attempts: 0, ok_since: None }
    }

    /// 다음 시도까지 기다릴 시간.
    pub(super) fn next(&mut self, now: Instant) -> Duration {
        if self.ok_since.take().is_some_and(|t| now.saturating_duration_since(t) >= self.reset_after) {
            self.attempts = 0;
        }
        let delay = self.base.saturating_mul(1u32 << self.attempts.min(20)).min(self.max);
        self.attempts = self.attempts.saturating_add(1);
        delay
    }

    pub(super) fn mark_ok(&mut self, now: Instant) {
        self.ok_since = Some(now);
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Timing {
    /// USN 재생성: 첫 간격·상한·처음으로 되돌리는 무사고 시간.
    pub rebuild: (Duration, Duration, Duration),
    /// 알림 넘침 뒤 다시 훑기.
    pub rescan: (Duration, Duration, Duration),
    /// 감시 불가 뿌리 재시도.
    pub retry: (Duration, Duration, Duration),
}

impl Default for Timing {
    fn default() -> Self {
        let s = Duration::from_secs;
        Timing {
            rebuild: (s(2), s(1800), s(600)),
            rescan: (s(2), s(300), s(600)),
            retry: (s(5), s(1800), s(600)),
        }
    }
}

fn backoff(t: (Duration, Duration, Duration)) -> Backoff {
    Backoff::new(t.0, t.1, t.2)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Idle,
    Waiting(Instant),
    Rebuilding,
    Stopped,
}

pub(super) struct Recovery {
    pub phase: Phase,
    /// 원천 한 벌의 번호. 갈아 끼운 뒤에 온 옛 원천의 고장 보고는 버린다.
    pub epoch: u64,
    pub backoff: Backoff,
    pub reason: Option<String>,
    pub rebuilds: u64,
    /// 마지막으로 성공한 만들기의 대상(자동 재생성에 쓴다).
    pub roots: Option<Vec<String>>,
    /// USN 저널로 따라간 적이 있는 드라이브(저널이 없어지면 고장으로 본다).
    pub journaled: HashSet<String>,
}

impl Recovery {
    pub(super) fn new(timing: Timing) -> Self {
        Recovery {
            phase: Phase::Idle,
            epoch: 0,
            backoff: backoff(timing.rebuild),
            reason: None,
            rebuilds: 0,
            roots: None,
            journaled: HashSet::new(),
        }
    }

    pub(super) fn json(&self) -> Value {
        let (state, retry) = match self.phase {
            Phase::Idle => ("idle", None),
            Phase::Waiting(until) => ("waiting", Some(until.saturating_duration_since(Instant::now()).as_millis() as u64)),
            Phase::Rebuilding => ("rebuilding", None),
            Phase::Stopped => ("stopped", None),
        };
        json!({
            "state": state, "retry_in_ms": retry, "attempts": self.backoff.attempts, "rebuilds": self.rebuilds,
            "reason": (self.phase != Phase::Idle).then(|| self.reason.clone()).flatten(),
        })
    }
}

/// 돌고 있는 원천 한 벌.
#[derive(Default)]
pub(super) struct Sources {
    stop: Arc<AtomicBool>,
    pub(super) usn: Vec<JoinHandle<()>>,
    watcher: Option<Arc<Watcher>>,
    applier: Option<JoinHandle<()>>,
    /// 크기·고친 시각 뒤채움(`names/meta.rs`).
    meta: Option<JoinHandle<()>>,
}

/// 만들기 전에 감시를 걸어 둔 순회 뿌리(순회하는 동안의 변경을 놓치지 않게).
pub(super) struct Watched {
    pub vol: u16,
    pub id: usize,
    pub path: String,
    pub error: Option<String>,
}

/// 감시 반영 스레드가 드는 뿌리 하나.
pub(super) struct WatchRoot {
    vol: u16,
    id: usize,
    path: String,
    tree: LiveTree,
    rescan: Backoff,
    pub(super) rescan_due: Option<Instant>,
    retry: Backoff,
    retry_due: Option<Instant>,
}

impl WatchRoot {
    pub(super) fn new(w: &Watched, names: &Names, timing: Timing) -> Self {
        let mut r = WatchRoot {
            vol: w.vol,
            id: w.id,
            path: w.path.clone(),
            tree: LiveTree::from_names(names, w.vol, &w.path),
            rescan: backoff(timing.rescan),
            rescan_due: None,
            retry: backoff(timing.retry),
            retry_due: None,
        };
        if w.error.is_some() {
            let now = Instant::now();
            r.retry_due = Some(now + r.retry.next(now));
        }
        r
    }

    fn schedule_rescan(&mut self, now: Instant) {
        if self.rescan_due.is_none() {
            self.rescan_due = Some(now + self.rescan.next(now));
        }
    }
}

/// 막힌 동기 입출력을 취소해 스레드를 끝낸다. 취소는 그 순간 걸려 있는 입출력에만 듣기 때문에
/// (멈춤 표지를 본 직후 막히면 한 번의 취소는 사라진다) 끝날 때까지 되풀이한다.
pub(super) fn cancel_and_join(h: JoinHandle<()>) {
    use std::os::windows::io::AsRawHandle;
    while !h.is_finished() {
        unsafe { windows_sys::Win32::System::IO::CancelSynchronousIo(h.as_raw_handle() as _) };
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = h.join();
}

impl NamesService {
    /// 지금 원천을 모두 멈추고 합류한다.
    pub(super) fn halt_sources(&self) {
        let s = std::mem::take(&mut *self.sources.lock().unwrap_or_else(|e| e.into_inner()));
        s.stop.store(true, Ordering::SeqCst);
        if let Some(w) = &s.watcher {
            w.close();
        }
        for h in s.usn {
            cancel_and_join(h);
        }
        if let Some(h) = s.applier {
            let _ = h.join();
        }
        if let Some(h) = s.meta {
            cancel_and_join(h);
        }
    }

    /// 새 색인의 원천을 띄운다(`lifecycle`을 쥔 채, 앞 원천을 멈춘 뒤).
    pub(super) fn start_sources(
        self: &Arc<Self>,
        epoch: u64,
        journals: Vec<(u16, char, Journal)>,
        watcher: Option<Watcher>,
        roots: Vec<WatchRoot>,
        meta_vols: Vec<u16>,
    ) {
        let mut s = Sources::default();
        for (vol, letter, j) in journals {
            let (me, stop) = (self.clone(), s.stop.clone());
            let spawned = std::thread::Builder::new()
                .name(format!("usn-{letter}"))
                .spawn(move || me.follow(epoch, vol, letter, j, &stop));
            match spawned {
                Ok(h) => s.usn.push(h),
                Err(e) => self.follower_failed(epoch, vol, format!("usn {letter}: {e}")),
            }
        }
        if let Some(w) = watcher.filter(|_| !roots.is_empty()) {
            let w = Arc::new(w);
            let (me, stop, watcher) = (self.clone(), s.stop.clone(), w.clone());
            match std::thread::Builder::new()
                .name("names-watch".into())
                .spawn(move || me.watch_loop(&watcher, roots, &stop))
            {
                Ok(h) => {
                    s.watcher = Some(w);
                    s.applier = Some(h);
                }
                Err(e) => self.note(format!("watch: {e}")),
            }
        }
        s.meta = self.start_meta(meta_vols, s.stop.clone());
        *self.sources.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    /// 볼륨 하나의 USN 기록을 막힘 읽기로 따라가며 반영한다(새 기록이 없으면 깨지 않음).
    fn follow(self: &Arc<Self>, epoch: u64, vol: u16, letter: char, j: Journal, stop: &AtomicBool) {
        let v = match kfind_names::ntfs::Volume::open(letter) {
            Ok(v) => v,
            Err(e) => return self.follower_failed(epoch, vol, format!("usn {letter}: {e}")),
        };
        let mut next = j.next_usn;
        let mut buf = Vec::new();
        while !stop.load(Ordering::SeqCst) {
            match v.read_usn_frn(vol, &j, next, Some(0), &mut buf) {
                Ok((n, changes, frns)) => {
                    next = n;
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if !changes.is_empty() {
                        // 크기·고친 시각은 색인 잠금 밖에서 읽는다.
                        let metas = v.file_meta(&changes, &frns);
                        self.apply_usn(vol, &changes, &metas, j.id, next);
                    }
                }
                Err(e) => {
                    if !stop.load(Ordering::SeqCst) {
                        self.follower_failed(epoch, vol, format!("usn {letter}: {e}"));
                    }
                    break;
                }
            }
        }
    }

    pub(super) fn follower_failed(self: &Arc<Self>, epoch: u64, vol: u16, reason: String) {
        self.set_live(vol, "failed", Some(reason.clone()));
        self.report_failure(epoch, reason);
    }

    /// 원천 고장 → 간격을 두고 다시 만들기를 예약한다(이미 예약돼 있으면 그대로).
    pub(super) fn report_failure(self: &Arc<Self>, epoch: u64, reason: String) {
        self.note(reason.clone());
        let mut r = self.recovery.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::SeqCst) || r.epoch != epoch {
            return;
        }
        r.reason = Some(reason);
        if r.phase != Phase::Idle {
            return;
        }
        let now = Instant::now();
        r.phase = Phase::Waiting(now + r.backoff.next(now));
        drop(r);
        let me = self.clone();
        if let Err(e) = std::thread::Builder::new().name("names-recover".into()).spawn(move || me.recover(epoch)) {
            self.recovery.lock().unwrap_or_else(|e| e.into_inner()).phase = Phase::Idle;
            self.note(format!("rebuild: {e}"));
        }
    }

    /// 예약된 재생성. 성공하거나(epoch가 오른다) 서비스가 멈추면 끝난다.
    fn recover(self: Arc<Self>, epoch: u64) {
        loop {
            let mut r = self.recovery.lock().unwrap_or_else(|e| e.into_inner());
            if self.closed.load(Ordering::SeqCst) || r.epoch != epoch {
                return;
            }
            let Phase::Waiting(until) = r.phase else { return };
            let now = Instant::now();
            if now < until {
                drop(self.recovery_wake.wait_timeout(r, until - now));
                continue;
            }
            {
                let mut i = self.info.lock().unwrap_or_else(|e| e.into_inner());
                // 손으로 시킨 names_build가 도는 중이면 끝나기를 기다린다.
                if i.state == State::Building {
                    r.phase = Phase::Waiting(now + Duration::from_millis(200));
                    continue;
                }
                i.refreshing = true;
            }
            r.phase = Phase::Rebuilding;
            let roots = r.roots.clone();
            drop(r);
            if self.run_build(roots, true) {
                return;
            }
            let mut r = self.recovery.lock().unwrap_or_else(|e| e.into_inner());
            if self.closed.load(Ordering::SeqCst) || r.epoch != epoch {
                return;
            }
            let now = Instant::now();
            r.phase = Phase::Waiting(now + r.backoff.next(now));
        }
    }

    pub(super) fn set_live(&self, vol: u16, state: &'static str, error: Option<String>) {
        if let Ok(mut i) = self.info.lock() {
            if let Some(v) = i.vols.iter_mut().find(|v| v.vol == vol) {
                v.live_state = state;
                v.live_error = error;
            }
        }
    }

    /// 색인에 변경을 넣는다. 덧붙임이 기본판의 5%나 6만 항목을 넘으면 기본판을 다시 만든다(질의는 계속 옛 것으로).
    fn mutate(&self, f: impl FnOnce(&mut Names)) {
        let _w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let need_compact = {
            let Ok(mut g) = self.names.write() else { return };
            let Some(n) = g.as_mut() else { return };
            f(n);
            // 늘리며 옮긴 배열의 옛 자리는 조용해진 뒤 돌려준다(MONGSPLIT5).
            crate::memtrim::touch();
            n.delta_count() > 60_000 || n.delta_count() * 20 > n.len()
        };
        if need_compact {
            let fresh = match self.names.read() {
                Ok(g) => g.as_ref().map(|n| n.compact()),
                Err(_) => None,
            };
            if let (Some(f), Ok(mut g)) = (fresh, self.names.write()) {
                *g = Some(f);
            }
            crate::memtrim::release_heap();
        }
    }

    /// USN 변경 묶음 반영. `metas`는 변경마다의 크기·고친 시각(모르면 None: 옛 크기와 기록 시각).
    pub(super) fn apply_usn(&self, vol: u16, changes: &[Change], metas: &[Option<FileMeta>], journal_id: u64, next_usn: i64) {
        self.mutate(|n| {
            for (k, c) in changes.iter().enumerate() {
                match metas.get(k).copied().flatten() {
                    Some(m) if c.kind == ChangeKind::Upsert => {
                        n.upsert_meta(vol, c.rec, c.parent, &c.name, c.attrs, m.size, Some(m.mtime));
                    }
                    _ => {
                        n.apply(c);
                    }
                }
            }
            n.set_journal(vol, journal_id, next_usn);
        });
    }

    fn apply_ops(&self, vol: u16, ops: &[Op]) {
        for chunk in ops.chunks(OPS_PER_LOCK) {
            self.mutate(|n| {
                for op in chunk {
                    n.apply_op(vol, op);
                }
            });
        }
    }

    /// 알림 묶음 하나(뿌리 하나) 처리.
    pub(super) fn on_batch(&self, r: &mut WatchRoot, batch: RootEvents, stop: &AtomicBool) {
        if !batch.overflow {
            let applied = r.tree.apply(&self.names, &batch.events, stop);
            if !stop.load(Ordering::SeqCst) {
                self.apply_ops(r.vol, &applied.ops);
            }
            if applied.rescan {
                r.schedule_rescan(Instant::now());
                self.set_live(r.vol, "rescan_pending", None);
            }
        }
        if batch.overflow {
            r.schedule_rescan(Instant::now());
            self.set_live(r.vol, "rescan_pending", Some("change notifications overflowed".into()));
        }
        if let Some(e) = batch.failed {
            let now = Instant::now();
            r.retry_due = Some(now + r.retry.next(now));
            // 뿌리가 지워졌으면 곧바로 비운다(그 밖의 오류는 옛 항목을 둔다).
            r.rescan_due = Some(now);
            self.set_live(r.vol, "unavailable", Some(e));
        }
    }

    /// 때가 된 감시 재시도와 다시 훑기.
    pub(super) fn run_due(&self, watcher: &Watcher, r: &mut WatchRoot, stop: &AtomicBool) {
        let now = Instant::now();
        if r.retry_due.is_some_and(|t| now >= t) {
            match watcher.reopen(r.id, &r.path) {
                Ok(()) => {
                    r.retry_due = None;
                    r.retry.mark_ok(now);
                    r.rescan_due = Some(now);
                    self.set_live(r.vol, "rescan_pending", None);
                }
                Err(e) => {
                    r.retry_due = Some(now + r.retry.next(now));
                    self.set_live(r.vol, "unavailable", Some(e));
                }
            }
        }
        if r.rescan_due.is_some_and(|t| Instant::now() >= t) {
            r.rescan_due = None;
            let ops = r.tree.resync(&self.names, stop);
            if stop.load(Ordering::SeqCst) {
                return;
            }
            self.apply_ops(r.vol, &ops);
            r.rescan.mark_ok(Instant::now());
            if let Ok(mut i) = self.info.lock() {
                if let Some(v) = i.vols.iter_mut().find(|v| v.vol == r.vol) {
                    v.rescans += 1;
                    if r.retry_due.is_none() {
                        v.live_state = "watching";
                        v.live_error = None;
                    }
                }
            }
        }
    }

    fn watch_loop(&self, watcher: &Watcher, mut roots: Vec<WatchRoot>, stop: &AtomicBool) {
        while !stop.load(Ordering::SeqCst) {
            let deadline = roots.iter().flat_map(|r| [r.rescan_due, r.retry_due]).flatten().min();
            let Some(batches) = watcher.wait_lead(Some(BATCH_LEAD), BATCH_QUIET, BATCH_MAX, deadline) else {
                break;
            };
            for batch in batches {
                if let Some(r) = roots.iter_mut().find(|r| r.id == batch.root) {
                    self.on_batch(r, batch, stop);
                }
            }
            for r in &mut roots {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                self.run_due(watcher, r, stop);
            }
        }
    }
}

/// 볼륨 정보의 상태 부분(`names_status.volumes[]`).
pub(super) fn volume_json(v: &VolInfo) -> Value {
    let note = match (v.live, v.live_state, &v.live_error) {
        ("watch", "unavailable", Some(e)) => Some(match &v.note {
            Some(n) => format!("{n}; watch unavailable: {e}"),
            None => format!("watch unavailable: {e}"),
        }),
        _ => v.note.clone(),
    };
    json!({
        "name": v.name, "source": v.source, "entries": v.entries, "ms": v.ms, "note": note,
        "live": v.live, "live_state": v.live_state, "live_error": v.live_error, "rescans": v.rescans,
    })
}
