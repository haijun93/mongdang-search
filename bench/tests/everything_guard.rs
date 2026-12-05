//! MONGSPLIT4: 비교 도구의 Everything 안전 장치를 **가짜 Everything**(`fake_everything`)으로 시험한다.
//! 실제 Everything·사용자 Everything 은 쓰지 않는다. 인스턴스 이름은 시험마다 다르다.
#![cfg(windows)]
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn tool() -> &'static str {
    env!("CARGO_BIN_EXE_everything-compare")
}
fn fake() -> &'static str {
    env!("CARGO_BIN_EXE_fake_everything")
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mongsplit4-evguard-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

struct Run {
    code: i32,
    out: String,
    log: String,
    work: PathBuf,
}

fn run(name: &str, mode: &str) -> Run {
    let base = temp(name);
    let work = base.join("work");
    let log = base.join("fake.log");
    let o = Command::new(tool())
        .arg(&work)
        .args(["--with-everything", "--everything", fake(), "--everything-only", "--files", "200", "--reps", "2", "--limit-s", "20"])
        .args(["--instance", &format!("mongsplit4-test-{name}-{}", std::process::id())])
        .env("FAKE_EVERYTHING_MODE", mode)
        .env("FAKE_EVERYTHING_LOG", &log)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let out = format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    Run { code: o.status.code().unwrap_or(-1), out, log: std::fs::read_to_string(&log).unwrap_or_default(), work }
}

fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        code == 259
    }
}

/// 가짜가 남긴 로그의 PID 들(띄운 인스턴스). '-exit' 로 뜬 짧은 프로세스도 포함.
fn pids(log: &str) -> Vec<u32> {
    let mut v: Vec<u32> = log.lines().filter_map(|l| l.split_whitespace().next()?.parse().ok()).collect();
    v.dedup();
    v
}

fn assert_clean(r: &Run) {
    // 그 인스턴스는 끝났다.
    let t = Instant::now();
    while pids(&r.log).iter().any(|&p| alive(p)) && t.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    for p in pids(&r.log) {
        assert!(!alive(p), "가짜 인스턴스 {p} 가 남음\n{}", r.out);
    }
    // 임시 폴더(복사한 실행 파일·설정·DB)는 지웠다.
    for d in ["everything-preflight", "everything"] {
        assert!(!r.work.join(d).exists(), "{d} 가 남음\n{}", r.out);
    }
    // ④ 다시 훑기 신호 없음.
    assert!(!r.log.contains("rescan"), "{}", r.log);
    assert!(!r.log.contains("ipc 405") && !r.log.contains("ipc 406"), "{}", r.log);
}

fn spawn_fake(instance: &str, log: &Path, ini_dir: &Path) -> std::process::Child {
    let ini = ini_dir.join("standin.ini");
    std::fs::write(&ini, "[Everything]\r\nfolders=\r\n").unwrap();
    let c = Command::new(fake()).args(["-instance", instance, "-config"]).arg(&ini).env("FAKE_EVERYTHING_LOG", log).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    c
}

#[test]
fn ok_run_measures_and_cleans_up_and_leaves_other_instances_alone() {
    // 사용자 Everything 대역: 다른 인스턴스 이름의 가짜. 도구가 이것에 아무 메시지도 보내지 않아야 한다.
    let base = temp("standin");
    let slog = base.join("standin.log");
    let mut standin = spawn_fake(&format!("mongsplit4-standin-{}", std::process::id()), &slog, &base);
    let r = run("ok", "ok");
    assert_eq!(r.code, 0, "{}", r.out);
    assert!(r.out.contains("preflight: 정상 종료, 다시 쓴 설정 확인 통과"), "{}", r.out);
    assert!(r.out.contains("범위 밖 0"), "{}", r.out);
    assert!(r.out.contains("| 시작 → 색인 준비 |"), "{}", r.out);
    assert!(r.out.contains("새 파일 반영(3회)") && !r.out.contains("(못 찾음)"), "{}", r.out);
    assert_clean(&r);
    // 대역은 살아 있고, 띄울 때 줄 말고는 받은 것이 없다.
    assert!(alive(standin.id()));
    let s = std::fs::read_to_string(&slog).unwrap();
    assert_eq!(s.lines().count(), 1, "대역이 메시지를 받음: {s}");
    let _ = standin.kill();
    let _ = standin.wait();
}

#[test]
fn growing_item_count_stops_with_count_only_queries() {
    let r = run("volumes", "volumes");
    assert_eq!(r.code, 3, "{}", r.out);
    assert!(r.out.contains("상한"), "{}", r.out);
    // ② 멈추기 전까지 경로를 받는 질의(max>0)는 없었다.
    for l in r.log.lines().filter(|l| l.contains("query max=")) {
        assert!(l.ends_with("max=0"), "경로를 받는 질의가 있었음: {l}");
    }
    // 본 측정은 시작하지 않았다(미리 보기에서 멈춤).
    assert_eq!(r.log.lines().filter(|l| l.contains(" args ")).count(), 1, "{}", r.log);
    assert_clean(&r);
}

#[test]
fn outside_path_stops_without_showing_it() {
    let r = run("outside", "outside");
    assert_eq!(r.code, 3, "{}", r.out);
    assert!(r.out.contains("범위 밖") || r.out.contains("밖 항목"), "{}", r.out);
    // ③ 범위 밖 경로는 어디에도 적지 않는다.
    assert!(!r.out.contains("secret-real-name") && !r.out.contains("Outside Folder"), "{}", r.out);
    assert_clean(&r);
}

#[test]
fn ignored_settings_stop_before_main_run() {
    let r = run("ini", "ini_ignored");
    assert_eq!(r.code, 3, "{}", r.out);
    assert!(r.out.contains("auto_include_fixed_volumes"), "{}", r.out);
    assert_eq!(r.log.lines().filter(|l| l.contains(" args ")).count(), 1, "본 측정을 띄움: {}", r.log);
    assert_clean(&r);
}

#[test]
fn existing_instance_with_same_name_is_not_touched() {
    let name = "same";
    let base = temp("same-standin");
    let slog = base.join("standin.log");
    let instance = format!("mongsplit4-test-{name}-{}", std::process::id());
    let mut standin = spawn_fake(&instance, &slog, &base);
    let r = run(name, "ok");
    assert_eq!(r.code, 3, "{}", r.out);
    assert!(r.out.contains("이미 떠 있음"), "{}", r.out);
    assert!(alive(standin.id()));
    let s = std::fs::read_to_string(&slog).unwrap();
    assert_eq!(s.lines().count(), 1, "같은 이름 인스턴스가 메시지를 받음: {s}");
    assert!(r.log.is_empty(), "새 인스턴스를 띄움: {}", r.log);
    let _ = standin.kill();
    let _ = standin.wait();
}

#[test]
fn ntfs_volume_flag_stops() {
    let r = run("ntfs", "ntfs");
    assert_eq!(r.code, 3, "{}", r.out);
    assert!(r.out.contains("E: 드라이브를 색인"), "{}", r.out);
    assert_eq!(r.log.lines().filter(|l| l.contains(" args ")).count(), 1, "{}", r.log);
    assert_clean(&r);
}
