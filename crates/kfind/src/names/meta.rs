//! RTMETA1: MFT로 만든 색인의 크기·고친 시각 뒤채움. 이름 검색은 색인을 연 때부터 되고, 그 뒤 배경 스레드가
//! 폴더 목록을 하나씩 읽어 채운다(파일은 열지 않는다). 모르는 값만 채우므로 USN이 먼저 적은 값은 남는다.
//!
//! 상태 기계(한곳에서 읽힘: `names_status.meta.state`):
//! - `none`(뒤채울 볼륨 없음) → (MFT 볼륨이 든 색인을 갈아 끼움) → `pending` → `filling` → `done`
//! - `pending`·`filling` → (서비스 멈춤·색인 갈아 끼우기) → `stopped`(갈아 끼운 색인은 `pending`부터 다시)
//! - 불가능한 전이: `done`·`stopped`에서 같은 색인의 `filling`으로 돌아가기.
//!
//! 잠금: 목록 읽기는 잠금 밖. 반영만 `writer` → `names`(기본판 다시 만들기와 겹치지 않게).
use super::NamesService;
use kfind_names::EntryMeta;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Instant;

/// 이만큼 모이면 쓰기 잠금 한 번으로 반영한다.
const ITEMS_PER_LOCK: usize = 4096;

#[derive(Debug, Clone)]
pub(super) struct Progress {
    state: &'static str,
    dirs: usize,
    dirs_done: usize,
    filled: usize,
    /// 목록을 읽지 못한 폴더(권한 없음·그 사이 사라짐).
    errors: usize,
    ms: f64,
}

impl Default for Progress {
    fn default() -> Self {
        Progress { state: "none", dirs: 0, dirs_done: 0, filled: 0, errors: 0, ms: 0.0 }
    }
}

impl Progress {
    pub(super) fn json(&self) -> Value {
        json!({
            "state": self.state, "dirs": self.dirs, "dirs_done": self.dirs_done,
            "filled": self.filled, "errors": self.errors, "ms": self.ms,
        })
    }
}

impl NamesService {
    fn meta_progress(&self, f: impl FnOnce(&mut Progress)) {
        f(&mut self.meta.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// 새 색인의 뒤채움 스레드를 띄운다(앞 원천을 멈춘 뒤).
    pub(super) fn start_meta(self: &Arc<Self>, vols: Vec<u16>, stop: Arc<AtomicBool>) -> Option<JoinHandle<()>> {
        let state = if vols.is_empty() { "none" } else { "pending" };
        self.meta_progress(|p| *p = Progress { state, ..Default::default() });
        if vols.is_empty() {
            return None;
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("names-meta".into())
            .spawn(move || {
                // 질의·USN 반영보다 뒤로 미룬다.
                unsafe {
                    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                me.fill_meta_now(&vols, &stop);
            })
            .map_err(|e| self.note(format!("meta: {e}")))
            .ok()
    }

    /// 지금 스레드에서 뒤채운다.
    pub(super) fn fill_meta_now(&self, vols: &[u16], stop: &AtomicBool) {
        let started = Instant::now();
        let jobs: Vec<(u16, u64)> = match self.names.read() {
            Ok(g) => g.as_ref().map_or_else(Vec::new, |n| {
                vols.iter().flat_map(|&v| n.meta_dirs(v).into_iter().map(move |rec| (v, rec))).collect()
            }),
            Err(_) => Vec::new(),
        };
        self.meta_progress(|p| *p = Progress { state: "filling", dirs: jobs.len(), ..Default::default() });
        let mut buf = Vec::new();
        let mut items: Vec<EntryMeta> = Vec::new();
        // (볼륨, 폴더 레코드, `items` 안의 끝 위치)
        let mut batch: Vec<(u16, u64, usize)> = Vec::new();
        let (mut done, mut filled, mut errors) = (0, 0, 0);
        for &(vol, rec) in &jobs {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let path = self.names.read().ok().and_then(|g| g.as_ref().and_then(|n| n.dir_path_of(vol, rec)));
            if let Some(path) = path {
                let before = items.len();
                if kfind_names::meta::list_dir(&path, Some(rec), &mut buf, &mut items).is_err() {
                    items.truncate(before);
                    errors += 1;
                } else {
                    batch.push((vol, rec, items.len()));
                }
            }
            done += 1;
            if items.len() >= ITEMS_PER_LOCK {
                filled += self.apply_meta(&mut batch, &mut items);
                self.meta_progress(|p| (p.dirs_done, p.filled, p.errors, p.ms) = (done, filled, errors, started.elapsed().as_secs_f64() * 1000.0));
            }
        }
        filled += self.apply_meta(&mut batch, &mut items);
        // 다 채운 뒤 한 번만 세대를 올려, 세대로 결과를 다시 받는 쪽이 새 값을 보게 한다.
        if filled > 0 {
            if let Ok(mut g) = self.names.write() {
                if let Some(n) = g.as_mut() {
                    n.continue_generation(n.generation());
                }
            }
        }
        let state = if stop.load(Ordering::SeqCst) { "stopped" } else { "done" };
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        self.meta_progress(|p| *p = Progress { state, dirs: jobs.len(), dirs_done: done, filled, errors, ms });
    }

    fn apply_meta(&self, batch: &mut Vec<(u16, u64, usize)>, items: &mut Vec<EntryMeta>) -> usize {
        let _w = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let mut filled = 0;
        if let Ok(mut g) = self.names.write() {
            if let Some(n) = g.as_mut() {
                let mut from = 0;
                for &(vol, rec, end) in batch.iter() {
                    filled += n.fill_meta(vol, rec, &items[from..end]);
                    from = end;
                }
            }
        }
        batch.clear();
        items.clear();
        filled
    }
}

#[cfg(test)]
mod tests {
    use super::super::State;
    use super::*;
    use kfind_names::source::attr;
    use kfind_names::{Builder, Names};
    use serde_json::{Value, json};
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    const SID: &str = "S-1-5-21-999-999-999-1001";

    fn service(mode: &'static str, names: Names) -> Arc<NamesService> {
        let svc = NamesService::new(mode);
        *svc.names.write().unwrap() = Some(names);
        svc.info.lock().unwrap().state = State::Ready;
        svc
    }

    /// MFT 열거처럼 이름만 든 색인(레코드 번호는 실제 파일 참조 번호). 파일은 크기가 서로 달라야 한다.
    fn names_only(root: &Path, sub: &str, files: &[&str]) -> Names {
        let root_text = root.to_str().unwrap();
        let mut b = Builder::new();
        let root_rec = kfind_names::meta::dir_rec(root_text).unwrap();
        let vol = b.add_volume(root_text, root_rec);
        let dir = root.join(sub);
        let dir_rec = kfind_names::meta::dir_rec(dir.to_str().unwrap()).unwrap();
        b.push(vol, dir_rec, root_rec, sub, attr::DIRECTORY);
        let mut listed = Vec::new();
        kfind_names::meta::list_dir(dir.to_str().unwrap(), Some(dir_rec), &mut Vec::new(), &mut listed).unwrap();
        assert_eq!(listed.len(), files.len());
        for name in files {
            let size = std::fs::metadata(dir.join(name)).unwrap().len();
            let rec = listed.iter().find(|m| m.size == size).unwrap().rec;
            b.push(vol, rec, dir_rec, name, 0x20);
        }
        b.finish()
    }

    fn query(svc: &NamesService, text: &str) -> Value {
        svc.query(SID, text, 100, Some("size"), true, Default::default()).unwrap()
    }

    #[test]
    fn backfill_fills_sizes_after_names_are_searchable() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("자료")).unwrap();
        std::fs::write(t.path().join("자료").join("합성_큰.bin"), vec![0u8; 400]).unwrap();
        std::fs::write(t.path().join("자료").join("합성_작은.bin"), vec![0u8; 4]).unwrap();
        let svc = service("user", names_only(t.path(), "자료", &["합성_큰.bin", "합성_작은.bin"]));
        let before = query(&svc, "합성");
        assert_eq!(before["total"], 2);
        assert!(before["items"][0]["size"].is_null());
        assert_eq!(svc.status().unwrap()["meta"]["state"], "none");

        // 멈춤 표지가 있으면 채우지 않는다.
        let stop = AtomicBool::new(true);
        svc.fill_meta_now(&[0], &stop);
        assert!(query(&svc, "합성")["items"][0]["size"].is_null());
        assert_eq!(svc.status().unwrap()["meta"]["state"], "stopped");

        stop.store(false, Ordering::SeqCst);
        svc.fill_meta_now(&[0], &stop);
        let after = query(&svc, "합성");
        let got: Vec<(&str, Option<u64>)> = after["items"].as_array().unwrap().iter()
            .map(|i| (i["name"].as_str().unwrap(), i["size"].as_u64()))
            .collect();
        assert_eq!(got, [("합성_큰.bin", Some(400)), ("합성_작은.bin", Some(4))]);
        assert!(after["generation"].as_u64() > before["generation"].as_u64());
        let meta = svc.status().unwrap()["meta"].clone();
        assert_eq!(
            (&meta["state"], &meta["dirs"], &meta["dirs_done"], &meta["filled"], &meta["errors"]),
            (&json!("done"), &json!(2), &json!(2), &json!(3), &json!(0))
        );
        assert!(svc.status().unwrap()["features"].as_array().unwrap().contains(&json!("meta_backfill")));
    }

    #[test]
    fn unreadable_folders_are_counted_and_skipped() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("자료")).unwrap();
        std::fs::write(t.path().join("자료").join("합성.bin"), vec![0u8; 8]).unwrap();
        let svc = service("user", names_only(t.path(), "자료", &["합성.bin"]));
        std::fs::remove_dir_all(t.path().join("자료")).unwrap();
        svc.fill_meta_now(&[0], &AtomicBool::new(false));
        let meta = svc.status().unwrap()["meta"].clone();
        assert_eq!((&meta["state"], &meta["errors"]), (&json!("done"), &json!(1)));
        assert!(query(&svc, "합성.bin")["items"][0]["size"].is_null());
    }

    /// 색인을 갈아 끼울 때 부르는 길(`start_sources`)로 배경 스레드가 돌고, 멈춤이 합류한다.
    #[test]
    fn sources_run_the_backfill_and_shutdown_joins_it() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("자료")).unwrap();
        std::fs::write(t.path().join("자료").join("합성.bin"), vec![0u8; 8]).unwrap();
        let svc = service("user", names_only(t.path(), "자료", &["합성.bin"]));
        svc.start_sources(0, Vec::new(), None, Vec::new(), vec![0]);
        let started = std::time::Instant::now();
        while svc.status().unwrap()["meta"]["state"] != "done" {
            assert!(started.elapsed().as_secs() < 10, "{}", svc.status().unwrap());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(query(&svc, "합성.bin")["items"][0]["size"], 8);
        // 뒤채울 볼륨이 없는 색인으로 갈아 끼우면 `none`.
        svc.halt_sources();
        svc.start_sources(0, Vec::new(), None, Vec::new(), Vec::new());
        assert_eq!(svc.status().unwrap()["meta"]["state"], "none");
        svc.shutdown();
    }

    /// 크기를 채우므로 파일 목록 명령도 질의와 같은 SID 제외를 지켜야 한다.
    #[test]
    fn names_list_excludes_other_users_profiles() {
        let mut b = Builder::new();
        let vol = b.add_volume("C:", 5);
        b.push(vol, 10, 5, "Users", attr::DIRECTORY);
        b.push(vol, 11, 10, "someone-else", attr::DIRECTORY);
        b.push(vol, 12, 11, "deep", attr::DIRECTORY);
        b.push_meta(vol, 13, 12, "other-private.hwpx", 0x20, 123, 100);
        b.push(vol, 20, 10, "Public", attr::DIRECTORY);
        b.push_meta(vol, 21, 20, "shared.hwpx", 0x20, 5, 100);
        b.push_meta(vol, 30, 5, "outside.hwpx", 0x20, 7, 100);
        let svc = service("service", b.finish());
        let r = svc.list_for(SID, &["hwpx".into()], &[], &[], 0, 100).unwrap();
        let mut got: Vec<&str> = r["items"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
        got.sort();
        assert_eq!(got, ["outside.hwpx", "shared.hwpx"]);
        assert_eq!(r["done"], true);
    }

    fn usage() -> (f64, usize) {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        unsafe {
            let mut t: [FILETIME; 4] = std::mem::zeroed();
            let [a, b, c, d] = &mut t;
            GetProcessTimes(GetCurrentProcess(), a, b, c, d);
            let ms = |f: &FILETIME| (((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64) as f64 / 1e4;
            let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as *mut PROCESS_MEMORY_COUNTERS, std::mem::size_of_val(&m) as u32);
            (ms(c) + ms(d), m.PrivateUsage)
        }
    }

    fn frn(path: &Path) -> u64 {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        let f = std::fs::OpenOptions::new().access_mode(0x80).custom_flags(0x0200_0000).open(path).unwrap();
        let mut d: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        assert_ne!(unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut d) }, 0);
        ((d.nFileIndexHigh as u64) << 32) | d.nFileIndexLow as u64
    }

    /// 측정(합성 파일만): `RTMETA_FILES=100000 cargo test --release --lib measure_backfill -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn measure_backfill() {
        use std::time::{Duration, Instant};
        let count: usize = std::env::var("RTMETA_FILES").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000);
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_str().unwrap().to_string();
        let mut b = Builder::new();
        let root_rec = frn(t.path());
        let vol = b.add_volume(&root, root_rec);
        let (mut frns, mut dirs) = (Vec::new(), 0);
        let setup = Instant::now();
        let mut group = (std::path::PathBuf::new(), 0);
        let mut dir = (std::path::PathBuf::new(), 0);
        for i in 0..count {
            if i % 5000 == 0 {
                let p = t.path().join(format!("group_{:04}", i / 5000));
                std::fs::create_dir(&p).unwrap();
                group = (p.clone(), frn(&p));
                b.push(vol, group.1, root_rec, p.file_name().unwrap().to_str().unwrap(), attr::DIRECTORY);
                dirs += 1;
            }
            if i % 50 == 0 {
                let p = group.0.join(format!("folder_{:06}", i / 50));
                std::fs::create_dir(&p).unwrap();
                dir = (p.clone(), frn(&p));
                b.push(vol, dir.1, group.1, p.file_name().unwrap().to_str().unwrap(), attr::DIRECTORY);
                dirs += 1;
            }
            let name = format!("합성_업무자료_{i:07}.dat");
            let p = dir.0.join(&name);
            std::fs::write(&p, &b"0123456"[..i % 8]).unwrap();
            let r = frn(&p);
            frns.push(r);
            b.push(vol, r, dir.1, &name, 0x20);
        }
        let names = b.finish();
        eprintln!("files {count}, folders {dirs}, setup {:.1} s, index heap {} B", setup.elapsed().as_secs_f64(), names.heap_bytes());

        // 1) 폴더 목록 뒤채움(제품 스레드 그대로).
        for run in 1..=3 {
            let svc = service("user", names.clone());
            let (cpu0, mem0) = usage();
            let started = Instant::now();
            let h = svc.start_meta(vec![0], Arc::new(AtomicBool::new(false))).unwrap();
            let mut peak = mem0;
            while !h.is_finished() {
                peak = peak.max(usage().1);
                std::thread::sleep(Duration::from_millis(5));
            }
            h.join().unwrap();
            let wall = started.elapsed().as_secs_f64() * 1000.0;
            let (cpu1, mem1) = usage();
            let meta = svc.status().unwrap()["meta"].clone();
            assert_eq!(meta["filled"].as_u64(), Some((count + dirs) as u64), "{meta}");
            assert_eq!(svc.names.read().unwrap().as_ref().unwrap().heap_bytes(), names.heap_bytes());
            eprintln!("backfill run {run}: {wall:.0} ms, cpu {:.0} ms, private before {} peak {} after {}", cpu1 - cpu0, mem0, peak, mem1);
        }

        // 2) 뒤채우는 동안의 이름 질의.
        let ask = |svc: &NamesService| {
            let t = Instant::now();
            let r = svc.query(SID, "업무자료 000", 100, Some("size"), true, Default::default()).unwrap();
            assert!(r["total"].as_u64().unwrap() > 0);
            t.elapsed().as_secs_f64() * 1000.0
        };
        let summary = |mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            format!("n {} p50 {:.2} max {:.2} ms", v.len(), v[v.len() / 2], v[v.len() - 1])
        };
        let svc = service("user", names.clone());
        eprintln!("query idle: {}", summary((0..50).map(|_| ask(&svc)).collect()));
        let started = Instant::now();
        let h = svc.start_meta(vec![0], Arc::new(AtomicBool::new(false))).unwrap();
        let mut during = Vec::new();
        while !h.is_finished() {
            during.push(ask(&svc));
            std::thread::sleep(Duration::from_millis(5));
        }
        h.join().unwrap();
        eprintln!("query during backfill: {} (backfill {:.0} ms)", summary(during), started.elapsed().as_secs_f64() * 1000.0);

        // 3) 비교: 파일마다 참조 번호로 열기.
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        let hint = std::fs::OpenOptions::new().read(true).custom_flags(0x0200_0000).open(t.path()).unwrap();
        let (cpu0, _) = usage();
        let started = Instant::now();
        for &r in &frns {
            assert!(kfind_names::ntfs::stat_by_id(hint.as_raw_handle() as _, r).is_some());
        }
        eprintln!("open by id: {:.0} ms, cpu {:.0} ms", started.elapsed().as_secs_f64() * 1000.0, usage().0 - cpu0);

        // 4) 참고: FindFirstFileExW 병렬 순회로 처음부터 만들기.
        let (cpu0, _) = usage();
        let started = Instant::now();
        let mut b = Builder::new();
        kfind_names::walk::index_tree(&mut b, &root);
        eprintln!("walk: {:.0} ms, cpu {:.0} ms", started.elapsed().as_secs_f64() * 1000.0, usage().0 - cpu0);
    }
}
