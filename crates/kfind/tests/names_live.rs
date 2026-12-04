//! RTWATCH1: 디렉터리 순회 원천(사용자 모드)이 만들기·지우기·이름 바꾸기·크기 변경을 따라가는지.
//! 임시 폴더에 만든 합성 파일만 쓴다. 파이프·설치된 서비스는 건드리지 않는다.
use kfind::pipe::{Handler, decode};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

const SID: &str = "S-1-5-21-7";
/// "몇 초 안에" 합격 기준.
const LIMIT: Duration = Duration::from_secs(5);

struct Live {
    h: Handler,
    _idx: tempfile::TempDir,
}

impl Live {
    fn start(roots: &[&Path]) -> Live {
        let idx = tempfile::tempdir().unwrap();
        let h = Handler::new(idx.path().to_path_buf());
        let me = Live { h, _idx: idx };
        let roots: Vec<String> = roots.iter().map(|r| r.to_string_lossy().into_owned()).collect();
        me.call(json!({"command":"names_build","roots":roots}));
        let t = Instant::now();
        while me.status()["state"] == "building" {
            assert!(t.elapsed() < Duration::from_secs(30), "build timeout");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(me.status()["state"], "ready", "{}", me.status());
        me
    }

    fn call(&self, v: Value) -> Value {
        self.h.handle(SID, decode(&serde_json::to_vec(&v).unwrap()).unwrap()).unwrap()
    }

    fn status(&self) -> Value {
        self.call(json!({"command":"names_status"}))
    }

    fn items(&self, text: &str) -> Vec<Value> {
        self.call(json!({"command":"names_query","id":1,"text":text,"limit":1000}))["items"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// 질의 결과의 (폴더 끝 두 마디를 뺀 root 기준) 상대 경로 목록(정렬).
    fn paths(&self, text: &str, root: &Path) -> Vec<String> {
        let root = root.to_string_lossy().into_owned();
        let mut v: Vec<String> = self
            .items(text)
            .iter()
            .map(|i| {
                let full = format!("{}\\{}", i["dir"].as_str().unwrap(), i["name"].as_str().unwrap());
                full.strip_prefix(&root).unwrap_or(&full).trim_start_matches('\\').to_string()
            })
            .collect();
        v.sort();
        v
    }

    /// `want`가 될 때까지 기다리고 걸린 시간을 돌려준다.
    fn expect(&self, text: &str, root: &Path, want: &[&str]) -> Duration {
        let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        want.sort();
        let t = Instant::now();
        loop {
            let got = self.paths(text, root);
            if got == want {
                return t.elapsed();
            }
            assert!(t.elapsed() < LIMIT, "query {text:?}: want {want:?}, got {got:?}; status {}", self.status());
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn files_and_folders_are_reflected_within_seconds() {
    let data = tempfile::tempdir().unwrap();
    let r = data.path();
    std::fs::create_dir_all(r.join("업무")).unwrap();
    std::fs::write(r.join("업무").join("기존_문서.txt"), b"a").unwrap();
    let live = Live::start(&[r]);

    // 만들기(한글 이름)
    std::fs::write(r.join("업무").join("합성보고서.hwpx"), vec![0u8; 10]).unwrap();
    let t = live.expect("합성보고서", r, &["업무\\합성보고서.hwpx"]);
    eprintln!("reflect create: {} ms", t.as_millis());

    // 크기·고친 시각
    let before = live.items("합성보고서")[0]["mtime"].as_i64().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    std::fs::write(r.join("업무").join("합성보고서.hwpx"), vec![0u8; 5000]).unwrap();
    let start = Instant::now();
    loop {
        let i = live.items("합성보고서");
        if i[0]["size"].as_u64() == Some(5000) && i[0]["mtime"].as_i64().unwrap() > before {
            break;
        }
        assert!(start.elapsed() < LIMIT, "size not updated: {i:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!("reflect size: {} ms", start.elapsed().as_millis());

    // 파일 이름 바꾸기
    std::fs::rename(r.join("업무").join("합성보고서.hwpx"), r.join("업무").join("합성결재본.hwpx")).unwrap();
    let t = live.expect("합성", r, &["업무\\합성결재본.hwpx"]);
    eprintln!("reflect rename: {} ms", t.as_millis());
    assert_eq!(live.items("합성결재본")[0]["size"], 5000);

    // 대소문자만 바꾸기
    std::fs::write(r.join("casefile.txt"), b"").unwrap();
    live.expect("casefile", r, &["casefile.txt"]);
    std::fs::rename(r.join("casefile.txt"), r.join("CaseFile.txt")).unwrap();
    live.expect("casefile", r, &["CaseFile.txt"]);

    // 폴더 이름 바꾸기: 하위 경로가 따라간다
    std::fs::create_dir_all(r.join("업무").join("깊은폴더")).unwrap();
    std::fs::write(r.join("업무").join("깊은폴더").join("속파일.pdf"), b"x").unwrap();
    live.expect("속파일", r, &["업무\\깊은폴더\\속파일.pdf"]);
    std::fs::rename(r.join("업무"), r.join("업무_보관")).unwrap();
    let t = live.expect("속파일", r, &["업무_보관\\깊은폴더\\속파일.pdf"]);
    eprintln!("reflect folder rename: {} ms", t.as_millis());
    live.expect("기존_문서", r, &["업무_보관\\기존_문서.txt"]);
    // 바꾼 폴더 안의 새 파일
    std::fs::write(r.join("업무_보관").join("깊은폴더").join("나중파일.txt"), b"").unwrap();
    live.expect("나중파일", r, &["업무_보관\\깊은폴더\\나중파일.txt"]);
    live.expect("path:업무_보관 ext:pdf", r, &["업무_보관\\깊은폴더\\속파일.pdf"]);

    // 폴더를 감시 범위 밖으로 옮기기(하위도 사라짐) → 다시 들여오기(하위도 생김)
    let outside = tempfile::tempdir().unwrap();
    std::fs::rename(r.join("업무_보관"), outside.path().join("나간폴더")).unwrap();
    live.expect("속파일", r, &[]);
    live.expect("나중파일", r, &[]);
    live.expect("기존_문서", r, &[]);
    std::fs::rename(outside.path().join("나간폴더"), r.join("돌아온폴더")).unwrap();
    live.expect("속파일", r, &["돌아온폴더\\깊은폴더\\속파일.pdf"]);
    live.expect("기존_문서", r, &["돌아온폴더\\기존_문서.txt"]);

    // 지우기(파일, 폴더 통째로)
    std::fs::remove_file(r.join("CaseFile.txt")).unwrap();
    let t = live.expect("casefile", r, &[]);
    eprintln!("reflect delete: {} ms", t.as_millis());
    std::fs::remove_dir_all(r.join("돌아온폴더")).unwrap();
    live.expect("속파일", r, &[]);
    live.expect("깊은폴더", r, &[]);
}

/// 뿌리 폴더가 지워지면 항목을 비우고 note 에 남기며, 다시 생기면 간격을 두고 감시를 다시 건다.
#[test]
fn a_removed_root_is_noted_and_watched_again_when_it_returns() {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("감시뿌리");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("처음파일.txt"), b"").unwrap();
    let live = Live::start(&[&root]);
    let volume = |live: &Live| live.status()["volumes"][0].clone();
    assert_eq!((volume(&live)["live"].as_str(), volume(&live)["live_state"].as_str()), (Some("watch"), Some("watching")));

    std::fs::remove_dir_all(&root).unwrap();
    live.expect("처음파일", &root, &[]);
    let t = Instant::now();
    while volume(&live)["live_state"] != "unavailable" {
        assert!(t.elapsed() < LIMIT, "{}", live.status());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(volume(&live)["note"].as_str().unwrap().contains("watch unavailable"), "{}", live.status());

    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("돌아온파일.txt"), b"").unwrap();
    // 첫 재시도는 5초 뒤.
    let t = Instant::now();
    while live.paths("돌아온파일", &root) != ["돌아온파일.txt"] || volume(&live)["live_state"] != "watching" {
        assert!(t.elapsed() < Duration::from_secs(25), "{}", live.status());
        std::thread::sleep(Duration::from_millis(100));
    }
    std::fs::write(root.join("그다음파일.txt"), b"").unwrap();
    live.expect("그다음파일", &root, &["그다음파일.txt"]);
}

/// 대량 복사 때의 반영 시간·CPU·메모리 측정(합성 빈 파일). `--release -- --ignored --nocapture`.
#[test]
#[ignore = "측정용: release 에서 따로 실행"]
fn measure_bulk_copy() {
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes};
    use windows_sys::Win32::Foundation::FILETIME;

    let ticks = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e4;
    let cpu_ms = |thread: bool| unsafe {
        let mut t: [FILETIME; 4] = std::mem::zeroed();
        let p = t.as_mut_ptr();
        if thread {
            GetThreadTimes(GetCurrentThread(), p, p.add(1), p.add(2), p.add(3));
        } else {
            GetProcessTimes(GetCurrentProcess(), p, p.add(1), p.add(2), p.add(3));
        }
        ticks(t[2]) + ticks(t[3])
    };
    let memory = || unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, std::mem::size_of_val(&c) as u32);
        let mib = |b: usize| b as f64 / (1024.0 * 1024.0);
        (mib(c.PrivateUsage), mib(c.PeakWorkingSetSize), mib(c.PeakPagefileUsage))
    };

    let base: usize = std::env::var("RTWATCH_BASE").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000);
    let copies = 5_000usize;
    let source = tempfile::tempdir().unwrap();
    for i in 0..copies {
        std::fs::write(source.path().join(format!("합성자료_{i:05}.txt")), [0u8; 1024]).unwrap();
    }
    let data = tempfile::tempdir().unwrap();
    for i in 0..base {
        let dir = data.path().join(format!("기존폴더_{:03}", i / 200));
        if i % 200 == 0 {
            std::fs::create_dir(&dir).unwrap();
        }
        std::fs::write(dir.join(format!("기존파일_{i:06}.dat")), b"").unwrap();
    }
    let before_build = memory().0;
    let live = Live::start(&[data.path()]);
    let total = |text: &str| {
        live.call(json!({"command":"names_query","id":1,"text":text,"limit":1}))["total"].as_u64().unwrap() as usize
    };
    println!(
        "base files={base} build_ms={:.1} private_MiB index+watch={:.1}",
        live.status()["build_ms"].as_f64().unwrap(),
        memory().0 - before_build
    );
    // 가만히 있을 때의 CPU.
    let idle = cpu_ms(false);
    std::thread::sleep(Duration::from_secs(5));
    println!("idle 5s cpu_ms={:.1}", cpu_ms(false) - idle);

    for round in ["copy", "rename_folder", "delete"] {
        let target = data.path().join("복사대상");
        let private = memory().0;
        let (process, own) = (cpu_ms(false), cpu_ms(true));
        let t = Instant::now();
        let want = match round {
            "copy" => {
                std::fs::create_dir(&target).unwrap();
                for e in std::fs::read_dir(source.path()).unwrap() {
                    let e = e.unwrap();
                    std::fs::copy(e.path(), target.join(e.file_name())).unwrap();
                }
                ("합성자료 ext:txt", copies)
            }
            "rename_folder" => {
                std::fs::rename(&target, data.path().join("이름바꾼폴더")).unwrap();
                ("합성자료 path:이름바꾼폴더", copies)
            }
            _ => {
                std::fs::remove_dir_all(data.path().join("이름바꾼폴더")).unwrap();
                ("합성자료", 0)
            }
        };
        let work_ms = t.elapsed().as_secs_f64() * 1000.0;
        // 파일 조작 중에는 질의하지 않는다(병렬 질의의 CPU 가 감시 몫에 섞이지 않게).
        let mut queries = Vec::new();
        loop {
            let q = Instant::now();
            let n = total(want.0);
            queries.push(q.elapsed().as_secs_f64() * 1000.0);
            if n == want.1 {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(120), "{round}: {n}; {}", live.status());
            std::thread::sleep(Duration::from_millis(20));
        }
        let all_ms = t.elapsed().as_secs_f64() * 1000.0;
        let s = live.status();
        queries.sort_by(f64::total_cmp);
        // 프로세스 CPU 에서 이 스레드(파일 조작)를 뺀 것 = 감시·반영 + 조작 뒤 확인 질의의 병렬 스레드.
        println!(
            "{round}: file_ops_ms={work_ms:.0} reflected_ms={all_ms:.0} lag_after_ops_ms={:.0} watcher_cpu_ms={:.0} own_cpu_ms={:.0} private_MiB before={private:.1} after={:.1} process_peak_commit={:.1} query_max_ms={:.1} rescans={} delta={} entries={}",
            all_ms - work_ms,
            (cpu_ms(false) - process) - (cpu_ms(true) - own),
            cpu_ms(true) - own,
            memory().0,
            memory().2,
            queries.last().unwrap(),
            s["volumes"][0]["rescans"],
            s["delta"],
            s["entries"],
        );
        std::thread::sleep(Duration::from_secs(2));
    }
    println!("peak_working_set_MiB={:.1}", memory().1);
}

#[test]
fn long_paths_junctions_and_two_roots() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let (a, b) = (first.path(), second.path());
    let live = Live::start(&[a, b]);

    // 두 번째 뿌리
    std::fs::write(b.join("둘째뿌리.txt"), b"").unwrap();
    live.expect("둘째뿌리", b, &["둘째뿌리.txt"]);

    // 260자를 넘는 경로
    let mut rel = String::new();
    for i in 0..8 {
        if i > 0 {
            rel.push('\\');
        }
        rel.push_str(&format!("아주긴폴더이름_{i}_{}", "가".repeat(30)));
    }
    let deep = std::path::PathBuf::from(format!("\\\\?\\{}\\{rel}", a.display()));
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("긴경로파일.txt"), b"abc").unwrap();
    assert!(a.join(&rel).as_os_str().len() > 260);
    live.expect("긴경로파일", a, &[&format!("{rel}\\긴경로파일.txt")]);

    // 자기 조상을 가리키는 정션: 이름만 보이고 들어가지 않는다.
    std::fs::create_dir(a.join("loopbase")).unwrap();
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(a.join("loopbase").join("loopjunction"))
        .arg(a)
        .output()
        .unwrap();
    assert!(ok.status.success(), "{ok:?}");
    std::fs::write(a.join("loopbase").join("junction_marker.txt"), b"").unwrap();
    live.expect("junction_marker", a, &["loopbase\\junction_marker.txt"]);
    live.expect("loopjunction", a, &["loopbase\\loopjunction"]);
    live.expect("긴경로파일", a, &[&format!("{rel}\\긴경로파일.txt")]);
    // 정션은 대상을 따라가 지우지 않게 먼저 걷어 낸다.
    std::fs::remove_dir(a.join("loopbase").join("loopjunction")).unwrap();
    live.expect("loopjunction", a, &[]);
    std::fs::remove_dir_all(std::path::PathBuf::from(format!("\\\\?\\{}", a.join(&rel).ancestors().nth(7).unwrap().display()))).unwrap();
    live.expect("긴경로파일", a, &[]);
}
