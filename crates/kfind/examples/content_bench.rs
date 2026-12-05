//! MONGSPLIT2 측정: 합성 HWPX 문서 N개를 만들고, 색인 서비스 실행 파일(`mongdang-index.exe --user`)을 시험용 파이프·
//! 임시 색인 폴더로 띄워 본문 일꾼이 색인하게 한 뒤 잰다.
//! - 처음 색인 시간(등록 → 상태 idle), 그동안의 최대 작업 집합·전용 메모리·CPU 시간
//! - 본문 질의 지연(파이프 왕복과 서비스 안 시간, 질의마다 15회 p50)
//! - 저장 후 검색에 나올 때까지(새 문서 저장 → 질의 결과에 나옴, 5회)
//! - 쉴 때 CPU·메모리(마지막 저장 10초 뒤부터 `idle` 초 동안 CPU 시간 차이)
//!
//! 실제 사용자 문서·바탕 화면·OneDrive 를 쓰지 않는다(합성 문서, `DOCFIT_FORBID_REAL_DATA=1`, `--no-auto-names`).
//! cargo run --release -p kfind --example content_bench -- <빈 작업 폴더> <문서 수> [쉼 측정 초]
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const VOCAB: &[&str] = &[
    "예산", "집행", "계획", "추진", "사업", "주차장", "공영", "확충", "도로", "포장", "하천", "정비", "민원", "처리", "회의",
    "결과", "보고", "점검", "안전", "시설", "관리", "주민", "의견", "수렴", "대상지", "선정", "재원", "확보", "단계별", "운영",
    "개선", "방안", "교통", "버스", "노선", "개편", "환경", "녹지", "조성", "복지", "지원", "청년", "일자리", "창출", "문화",
    "축제", "홍보", "교육", "협력", "기관", "평가", "성과", "지표", "목표", "달성", "현황", "분석", "과제", "검토", "협의",
];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
    fn word(&mut self) -> &'static str {
        VOCAB[self.next() as usize % VOCAB.len()]
    }
    fn sentence(&mut self, n: usize) -> String {
        let mut s: Vec<&str> = (0..n).map(|_| self.word()).collect();
        s.push("한다.");
        s.join(" ")
    }
}

fn esc(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn para(t: &str) -> String {
    format!(r#"<hp:p paraPrIDRef="0"><hp:run><hp:t>{}</hp:t></hp:run></hp:p>"#, esc(t))
}

/// 합성 업무 문서 하나(제목·장·절·항·□○-·본문·표, 약 30문단).
fn hwpx(rng: &mut Rng, i: usize, extra: Option<&str>) -> Vec<u8> {
    let mut body = String::new();
    body += &para(&format!("{} {} {} 계획 {i}", rng.word(), rng.word(), rng.word()));
    for ch in 0..2 {
        body += &para(&format!("{}. {} {}", ["Ⅰ", "Ⅱ"][ch], rng.word(), rng.word()));
        for s in 1..=2 {
            body += &para(&format!("{s}. {} {}", rng.word(), rng.word()));
            body += &para(&format!("가. {} {}", rng.word(), rng.word()));
            body += &para(&format!("□ {}", rng.sentence(5)));
            body += &para(&format!("○ {}", rng.sentence(6)));
            body += &para(&format!("- {}", rng.sentence(4)));
            body += &para(&rng.sentence(12));
        }
    }
    if let Some(e) = extra {
        body += &para(e);
    }
    let cells: String = (0..4).map(|_| format!("<hp:tc><hp:subList>{}</hp:subList></hp:tc>", para(rng.word()))).collect();
    body += &format!("<hp:p><hp:run><hp:tbl><hp:tr>{cells}</hp:tr></hp:tbl></hp:run></hp:p>");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><hs:sec xmlns:hs="urn:hs" xmlns:hp="urn:hp">{body}</hs:sec>"#
    );
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let deflate = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("mimetype", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        zip.write_all(b"application/hwp+zip").unwrap();
        zip.start_file("Contents/section0.xml", deflate).unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    out.into_inner()
}

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn call(pipe: &str, req: &Value) -> Value {
    let bytes = serde_json::to_vec(req).unwrap();
    let t = Instant::now();
    loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(pipe) {
            Ok(mut f) => {
                let mut msg = (bytes.len() as u32).to_le_bytes().to_vec();
                msg.extend(&bytes);
                f.write_all(&msg).unwrap();
                let mut n = [0u8; 4];
                f.read_exact(&mut n).unwrap();
                let mut buf = vec![0; u32::from_le_bytes(n) as usize];
                f.read_exact(&mut buf).unwrap();
                return serde_json::from_slice(&buf).unwrap();
            }
            Err(e) if matches!(e.raw_os_error(), Some(2 | 231)) && t.elapsed() < Duration::from_secs(30) => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("pipe: {e}"),
        }
    }
}

/// (작업 집합, 최대 작업 집합, 전용 바이트, CPU ms).
fn usage(child: &Child) -> (f64, f64, f64, f64) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let h = child.as_raw_handle() as _;
    let mut m: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    m.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    unsafe { GetProcessMemoryInfo(h, &mut m as *mut _ as *mut _, m.cb) };
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut c, mut e, mut k, mut u) = (z, z, z, z);
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) };
    let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
    let mb = |b: usize| b as f64 / 1048576.0;
    (mb(m.WorkingSetSize), mb(m.PeakWorkingSetSize), mb(m.PrivateUsage), ft(k) + ft(u))
}

fn dir_mb(p: &Path) -> f64 {
    let mut total = 0u64;
    for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
        let m = e.metadata().unwrap();
        total += if m.is_dir() { (dir_mb(&e.path()) * 1048576.0) as u64 } else { m.len() };
    }
    total as f64 / 1048576.0
}

fn p50(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let work = PathBuf::from(args.first().expect("빈 작업 폴더"));
    let n: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(1000);
    let idle_secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(60);
    let docs = work.join("docs");
    let index = work.join("index");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::create_dir_all(&index).unwrap();
    let t = Instant::now();
    let mut rng = Rng(42);
    let mut bytes = 0u64;
    for i in 0..n {
        let dir = docs.join(format!("부서{:03}", i / 500));
        if i % 500 == 0 {
            std::fs::create_dir_all(&dir).unwrap();
        }
        let b = hwpx(&mut rng, i, None);
        bytes += b.len() as u64;
        std::fs::write(dir.join(format!("문서 {i:06}.hwpx")), b).unwrap();
    }
    println!("corpus docs={n} bytes={:.1}MB gen_s={:.1}", bytes as f64 / 1048576.0, t.elapsed().as_secs_f64());
    let exe = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join(mongdang_ids::INDEX_EXE);
    let pipe = format!(r"\\.\pipe\mongsplit2-bench-{}", std::process::id());
    let started = Instant::now();
    let child = Proc(
        Command::new(&exe)
            .args(["--user", "--no-auto-names", "--index-root"])
            .arg(&index)
            .args(["--pipe-name", &pipe, "--content-root"])
            .arg(&docs)
            .env(mongdang_ids::FORBID_REAL_DATA_ENV, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let (mut peak_ws, mut peak_private) = (0f64, 0f64);
    let status = loop {
        std::thread::sleep(Duration::from_millis(200));
        let (ws, _, pr, _) = usage(&child.0);
        peak_ws = peak_ws.max(ws);
        peak_private = peak_private.max(pr);
        let s = call(&pipe, &json!({"command":"content_status"}));
        let r = &s["result"];
        if r["state"] == "idle" && r["backlog"] == 0 && r["indexed"].as_u64() >= Some(n as u64) {
            break r.clone();
        }
        assert!(started.elapsed() < Duration::from_secs(3600), "{s}");
    };
    let index_s = started.elapsed().as_secs_f64();
    let (ws, os_peak, private, cpu) = usage(&child.0);
    println!(
        "index_s={index_s:.2} docs_per_s={:.0} cpu_s={:.2} ws_mb={ws:.1} peak_ws_mb={:.1} peak_private_mb={peak_private:.1} index_mb={:.1} batches={} skipped={}",
        n as f64 / index_s,
        cpu / 1000.0,
        os_peak.max(peak_ws),
        dir_mb(&index),
        status["batches"],
        status["skipped_count"]
    );
    // 본문 질의 지연.
    let queries = ["예산 집행", "주차장 확충", "추진 계획", "청년 일자리", "없는낱말"];
    let mut rows = Vec::new();
    for (k, q) in queries.iter().enumerate() {
        let (mut rt, mut svc) = (Vec::new(), Vec::new());
        let mut docs_found = 0;
        for r in 0..15 {
            let t = Instant::now();
            let v = call(&pipe, &json!({"command":"query","id":100 + k * 100 + r,"text":q,"top":20}));
            rt.push(t.elapsed().as_secs_f64() * 1000.0);
            svc.push(v["result"]["ms"].as_f64().unwrap_or(f64::NAN));
            docs_found = v["result"]["total_docs"].as_u64().unwrap_or(0);
        }
        rows.push(format!("query `{q}` docs={docs_found} pipe_p50_ms={:.2} service_p50_ms={:.2}", p50(&mut rt), p50(&mut svc)));
    }
    for r in rows {
        println!("{r}");
    }
    // 저장 후 검색에 나올 때까지.
    let live_dir = docs.join("새 문서");
    std::fs::create_dir_all(&live_dir).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let mut live = Vec::new();
    let mut batch = Vec::new();
    let mut slowest = Vec::new();
    for k in 0..5 {
        let token = format!("측정표지{}", ["가", "나", "다", "라", "마"][k]);
        let doc = hwpx(&mut rng, 900_000 + k, Some(&format!("{token} 문장이다.")));
        let t = Instant::now();
        std::fs::write(live_dir.join(format!("저장 {k}.hwpx")), doc).unwrap();
        let mut slow = 0f64;
        loop {
            let v = call(&pipe, &json!({"command":"query","id":9000 + k,"text":token,"top":5}));
            slow = slow.max(v["result"]["ms"].as_f64().unwrap_or(0.0));
            if v["result"]["total_docs"].as_u64().unwrap_or(0) >= 1 {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(30), "live {k}");
            std::thread::sleep(Duration::from_millis(10));
        }
        live.push(t.elapsed().as_secs_f64() * 1000.0);
        let st = call(&pipe, &json!({"command":"content_status"}));
        batch.push(st["result"]["last_batch_ms"].as_f64().unwrap_or(f64::NAN));
        slowest.push(slow);
        std::thread::sleep(Duration::from_millis(300));
    }
    println!(
        "save_to_search_ms={:?} p50={:.0} worker_batch_ms(extract+commit)={:?} slowest_poll_query_ms={:?}",
        live.iter().map(|x| x.round() as u64).collect::<Vec<_>>(),
        p50(&mut live.clone()),
        batch.iter().map(|x| x.round() as u64).collect::<Vec<_>>(),
        slowest.iter().map(|x| x.round() as u64).collect::<Vec<_>>()
    );
    // 쉴 때: 마지막 쓰기 5초 뒤 한 번 하는 정리(합치기·쓰기 쪽 닫기, content::IDLE_RELEASE)가 끝난 뒤부터 잰다.
    std::thread::sleep(Duration::from_secs(10));
    let (_, _, _, c0) = usage(&child.0);
    std::thread::sleep(Duration::from_secs(idle_secs));
    let (ws, _, private_idle, c1) = usage(&child.0);
    println!(
        "idle_s={idle_secs} idle_cpu_ms={:.1} idle_cpu_pct={:.3} idle_ws_mb={ws:.1} idle_private_mb={private_idle:.1} (after_index_private_mb={private:.1})",
        c1 - c0,
        (c1 - c0) / (idle_secs as f64 * 1000.0) * 100.0
    );
    // 쉰 뒤 첫 저장(쓰기 쪽을 닫아 둔 상태에서 다시 여는 비용 포함).
    let doc = hwpx(&mut rng, 990_000, Some("쉼뒤표지 문장이다."));
    let t = Instant::now();
    std::fs::write(live_dir.join("쉰 뒤 저장.hwpx"), doc).unwrap();
    loop {
        let v = call(&pipe, &json!({"command":"query","id":99_999,"text":"쉼뒤표지","top":5}));
        if v["result"]["total_docs"].as_u64().unwrap_or(0) >= 1 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "save after idle");
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("save_after_idle_ms={:.0}", t.elapsed().as_secs_f64() * 1000.0);
    drop(child);
}
