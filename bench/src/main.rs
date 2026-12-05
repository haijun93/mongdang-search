//! MONGSPLIT3·4: Everything 비교 도구. 같은 합성 폴더를 (1) **가둔 Everything 인스턴스**(`ev.rs`: 임시 폴더에 복사한 실행
//! 파일, 다른 인스턴스 이름, 합성 폴더만 색인하는 임시 설정·DB, 안전 장치 ①~⑤)와 (2) 몽땅검색 색인 서비스
//! (`mongdang-index.exe --user`, 시험용 파이프·임시 색인 폴더)에 차례로 색인시키고 잰다: 색인 시간, 질의 첫 결과(1개)·
//! 상위 100개 응답 시간과 결과 수, 새 파일 반영 시간, 메모리.
//!
//! everything-compare <빈 작업 폴더> [--with-everything --everything <Everything.exe>] [--everything-only]
//!     [--index-exe <mongdang-index.exe>] [--files N] [--reps R] [--instance 이름] [--mem-cap-mb M] [--limit-s S] [--hires-timer]
//!
//! Everything 쪽이 안전 장치에 걸리면 그 인스턴스만 끝내고 임시 폴더를 지운 뒤 종료 코드 3 으로 끝난다.
mod ev;

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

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


const QUERIES: &[&str] = &["보고서", "예산 계획", "*.hwpx", "보고*", "budget", "주차장 확충 0", "없는낱말"];

/// 한 도구의 측정값.
#[derive(Default)]
struct Report {
    /// 시작 → 색인 준비(ms).
    index_ms: Option<f64>,
    /// 질의마다 (질의, 전체 결과 수, 첫 결과(1개) p50, 상위 100개 p50).
    rows: Vec<(&'static str, u64, f64, f64)>,
    new_file_ms: Vec<f64>,
    mem_indexed: Option<(f64, f64)>,
    mem_queried: Option<(f64, f64)>,
    mem_after: Option<(f64, f64)>,
    /// 질의·반영 뒤 3초 쉰 다음(MONGSPLIT5).
    mem_idle: Option<(f64, f64)>,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Windows 경로 꼴(\)로: 파일명 색인 훑기는 / 섞인 경로를 읽지 못한다.
    let work = PathBuf::from(args.get(1).expect("작업 폴더").replace('/', "\\"));
    let files: usize = arg(&args, "--files").and_then(|v| v.parse().ok()).unwrap_or(100_000);
    let limit_s: u64 = arg(&args, "--limit-s").and_then(|v| v.parse().ok()).unwrap_or(600);
    let reps: usize = arg(&args, "--reps").and_then(|v| v.parse().ok()).unwrap_or(15);
    let instance = arg(&args, "--instance").unwrap_or_else(|| "mongsplit4-bench".into());
    let mem_cap: u32 = arg(&args, "--mem-cap-mb").and_then(|v| v.parse().ok()).unwrap_or(512);
    let with_ev = args.iter().any(|a| a == "--with-everything");
    let ev_only = args.iter().any(|a| a == "--everything-only");
    // 시험: 이 프로세스의 타이머 해상도를 1ms 로(답 기다림이 타이머 한 칸(15.6ms)에 묶이는지 확인용).
    if args.iter().any(|a| a == "--hires-timer") {
        unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) };
    }
    if work.exists() && std::fs::read_dir(&work).map(|mut d| d.next().is_some()).unwrap_or(true) {
        panic!("빈 작업 폴더를 주세요: {}", work.display());
    }
    let tree = work.join("names");
    let t = Instant::now();
    make_tree(&tree, files);
    let items = ev::walk_count(&tree);
    println!("tree items={items} make_s={:.1}", t.elapsed().as_secs_f64());

    let mut ev_rep = None;
    if with_ev {
        let src = PathBuf::from(arg(&args, "--everything").expect("--everything <Everything.exe>"));
        match run_everything(&src, &work, &tree, &instance, reps, mem_cap, limit_s) {
            Ok(r) => ev_rep = Some(r),
            Err(stop) => {
                // 인스턴스는 이미 끝났고 임시 폴더도 지웠다(Guarded drop). 경로는 적지 않는다.
                eprintln!("Everything 측정 멈춤: {stop}");
                println!("everything_stopped=1");
                std::process::exit(3);
            }
        }
    } else {
        println!("Everything 비교는 --with-everything 을 줄 때만 한다. 몽땅검색만 잰다.");
    }
    let md_rep = if ev_only {
        None
    } else {
        let index_exe = PathBuf::from(arg(&args, "--index-exe").expect("--index-exe <mongdang-index.exe>"));
        Some(run_mongdang(&work, &tree, &index_exe, items, reps))
    };
    print_table(items, md_rep.as_ref(), ev_rep.as_ref());
}

/// 작은 합성 폴더(미리 보기 실행용).
fn make_preflight(root: &Path) {
    for d in ["가 보고서", "nada plan"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
        for f in ["예산 계획 1.hwpx", "budget 2.txt", "회의 결과 3.pdf"] {
            std::fs::write(root.join(d).join(f), b"").unwrap();
        }
    }
}

/// Everything(가둔 인스턴스). 먼저 작은 합성 폴더로 띄워 항목·경로 검사 → 정상 종료 → 다시 쓴 ini 확인을 거친 뒤에만
/// 본 합성 폴더로 띄운다.
fn run_everything(src: &Path, work: &Path, tree: &Path, instance: &str, reps: usize, mem_cap: u32, limit_s: u64) -> Result<Report, ev::Stop> {
    let pre = work.join("preflight");
    make_preflight(&pre);
    let want = ev::walk_count(&pre);
    {
        // 미리 보기는 항목 9개뿐이라 메모리 상한을 더 낮게(볼륨을 색인하기 시작하면 곧바로 넘는다).
        let mut g = ev::Guarded::launch(src, &work.join("everything-preflight"), instance, &pre, mem_cap.min(64))?;
        let ms = g.wait_indexed(want, Duration::from_secs(60))?;
        let a = g.query("", 1000)?.ok_or(ev::Stop::Timeout)?;
        println!("everything preflight: index_ms={ms:.0} items={} (훑은 수 {want}, 모두 합성 폴더 아래)", a.total);
        if !g.exit_gracefully() {
            return Err(ev::Stop::IniNotApplied(vec!["(정상 종료하지 않음)".into()]));
        }
        g.verify_ini()?;
        println!("everything preflight: 정상 종료, 다시 쓴 설정 확인 통과(볼륨 자동 포함 0·볼륨/파일 목록 비움·없는 서비스 파이프·폴더 1개)");
    }
    let items = ev::walk_count(tree);
    let mut g = ev::Guarded::launch(src, &work.join("everything"), instance, tree, mem_cap)?;
    let mut rep = Report { index_ms: Some(g.wait_indexed(items, Duration::from_secs(limit_s))?), ..Default::default() };
    rep.mem_indexed = ev::memory(g.pid());
    println!("everything index_ms={:.0} items={items}", rep.index_ms.unwrap());
    for q in QUERIES {
        let (mut t1, mut t100, mut total) = (Vec::new(), Vec::new(), 0);
        for _ in 0..reps {
            if let Some(a) = g.query(q, 1)? {
                t1.push(a.ms);
            }
            if let Some(a) = g.query(q, 100)? {
                t100.push(a.ms);
                total = a.total as u64;
            }
        }
        if !t1.is_empty() && !t100.is_empty() {
            rep.rows.push((q, total, p50(&mut t1), p50(&mut t100)));
        }
    }
    rep.mem_queried = ev::memory(g.pid());
    for k in 0..3 {
        let name = format!("반영시험e{k}x{}", std::process::id());
        g.ceiling += 1;
        let t0 = Instant::now();
        std::fs::write(tree.join(format!("{name}.hwpx")), b"").unwrap();
        while t0.elapsed() < Duration::from_secs(20) {
            if g.query(&name, 1)?.is_some_and(|a| a.total >= 1) {
                rep.new_file_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    rep.mem_after = ev::memory(g.pid());
    std::thread::sleep(Duration::from_secs(3));
    rep.mem_idle = ev::memory(g.pid());
    // 마지막 확인: 전체 목록 경로 검사(경로는 검사 뒤에도 표시하지 않음).
    let all = g.query("", u32::MAX)?.ok_or(ev::Stop::Timeout)?;
    println!("everything final: total={} received={} checked={} (모두 합성 폴더 아래, 범위 밖 0)", all.total, all.received, all.paths.len());
    if g.exit_gracefully() {
        g.verify_ini()?;
        println!("everything: 정상 종료, 다시 쓴 설정 확인 통과");
    }
    Ok(rep)
}

/// 몽땅검색 색인 서비스(시험용 파이프·임시 색인 폴더, 사용자 폴더 자동 색인 안 함).
fn run_mongdang(work: &Path, tree: &Path, index_exe: &Path, items: u32, reps: usize) -> Report {
    let pipe = format!(r"\\.\pipe\mongsplit4-bench-{}", std::process::id());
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
    pipe_call(&pipe, &json!({"command":"names_build","roots":[tree.to_string_lossy()]})).expect("names_build");
    let built = wait(Duration::from_secs(600), || {
        let s = pipe_call(&pipe, &json!({"command":"names_status"}))?;
        (s["state"] == "ready" && s["entries"].as_u64()? >= items as u64).then(|| s["entries"].as_u64().unwrap())
    });
    let mut rep = Report { index_ms: built.map(|_| t.elapsed().as_secs_f64() * 1000.0), ..Default::default() };
    rep.mem_indexed = ev::memory(svc.0.id());
    println!("mongdang index_ms={:?} entries={:?}", rep.index_ms.map(|v| v.round()), built.map(|b| b.0));
    for (qi, q) in QUERIES.iter().enumerate() {
        let (mut t1, mut t100, mut total) = (Vec::new(), Vec::new(), 0);
        for i in 0..reps {
            for (lim, v) in [(1, &mut t1), (100, &mut t100)] {
                let t = Instant::now();
                if let Some(r) = pipe_call(&pipe, &json!({"command":"names_query","id":qi * 1000 + i,"text":q,"limit":lim})) {
                    v.push(t.elapsed().as_secs_f64() * 1000.0);
                    total = r["total"].as_u64().unwrap_or(0);
                }
            }
        }
        if !t1.is_empty() && !t100.is_empty() {
            rep.rows.push((q, total, p50(&mut t1), p50(&mut t100)));
        }
    }
    rep.mem_queried = ev::memory(svc.0.id());
    for k in 0..3 {
        let name = format!("반영시험m{k}x{}", std::process::id());
        let t0 = Instant::now();
        std::fs::write(tree.join(format!("{name}.hwpx")), b"").unwrap();
        if wait(Duration::from_secs(20), || pipe_call(&pipe, &json!({"command":"names_query","id":9,"text":name,"limit":1})).filter(|r| r["total"].as_u64() >= Some(1))).is_some() {
            rep.new_file_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
    }
    rep.mem_after = ev::memory(svc.0.id());
    std::thread::sleep(Duration::from_secs(3));
    rep.mem_idle = ev::memory(svc.0.id());
    rep
}

fn print_table(items: u32, md: Option<&Report>, ev: Option<&Report>) {
    let col = |r: Option<&Report>, f: &dyn Fn(&Report) -> String| r.map_or(String::new(), f);
    let mut out = vec![format!("| 지표(합성 {items}개) | 몽땅검색 | Everything(가둔 인스턴스) |"), "|---|---|---|".to_string()];
    out.push(format!("| 시작 → 색인 준비 | {} | {} |", col(md, &|r| r.index_ms.map_or("(실패)".into(), |v| format!("{v:.0}ms"))), col(ev, &|r| r.index_ms.map_or("(실패)".into(), |v| format!("{v:.0}ms")))));
    for q in QUERIES {
        let cell = |r: &Report| r.rows.iter().find(|x| x.0 == *q).map_or(String::new(), |x| format!("{:.2} / {:.2}ms ({})", x.2, x.3, x.1));
        out.push(format!("| `{q}` 첫 결과 / 상위 100 p50 (결과 수) | {} | {} |", col(md, &cell), col(ev, &cell)));
    }
    let fmt = |v: &[f64]| if v.is_empty() { "(못 찾음)".to_string() } else { v.iter().map(|x| format!("{x:.0}")).collect::<Vec<_>>().join(" · ") + "ms" };
    out.push(format!("| 새 파일 반영(3회) | {} | {} |", col(md, &|r| fmt(&r.new_file_ms)), col(ev, &|r| fmt(&r.new_file_ms))));
    let mf = |m: Option<(f64, f64)>| m.map_or(String::new(), |(ws, p)| format!("작업 집합 {ws:.1}MB · 전용 {p:.1}MB"));
    out.push(format!("| 메모리(색인 직후) | {} | {} |", col(md, &|r| mf(r.mem_indexed)), col(ev, &|r| mf(r.mem_indexed))));
    out.push(format!("| 메모리(질의 뒤) | {} | {} |", col(md, &|r| mf(r.mem_queried)), col(ev, &|r| mf(r.mem_queried))));
    out.push(format!("| 메모리(질의·반영 뒤) | {} | {} |", col(md, &|r| mf(r.mem_after)), col(ev, &|r| mf(r.mem_after))));
    out.push(format!("| 메모리(질의·반영 뒤 3초 쉼) | {} | {} |", col(md, &|r| mf(r.mem_idle)), col(ev, &|r| mf(r.mem_idle))));
    println!("{}", out.join("\n"));
}
