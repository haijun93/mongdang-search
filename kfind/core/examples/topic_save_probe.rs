//! MONGSPLIT5 측정: 문서를 고친 뒤 쉴 때 한 번 하는 주제표 저장(`Writer::save_topics`, 늦게 읽기 쓰기 쪽)의 비용.
//!
//! topic_save_probe build <빈 폴더> [문서 수]   — 합성 문서로 색인을 만든다(주제표 크기를 적는다).
//! topic_save_probe save <색인 폴더> [고칠 문서 수] — 문서를 고치고 커밋한 뒤 `save_topics` 의 시간·CPU·최대 전용 메모리를 적는다.
//!     (색인 폴더를 바꾸므로 사본에 돌린다. 최대 전용 메모리는 프로세스 전체 최고값이라 한 번에 한 번만 잰다.)
use kfind_core::{DocumentMeta, Sentence, Writer, WriterOptions};
use std::path::PathBuf;
use std::time::Instant;

const WORDS: &[&str] = &[
    "공영주차장", "하천정비", "도시재생", "청년일자리", "마을버스", "노선개편", "복지시설", "안전점검", "문화축제", "환경정화",
    "교통안전", "주민참여", "예산편성", "재난대응", "스마트도시", "공공도서관", "체육시설", "보건소", "어린이집", "경로당",
    "상수도", "하수처리", "녹지조성", "자전거도로", "전통시장", "소상공인", "일자리센터", "평생학습", "관광안내", "지역축제",
    "기반시설", "생활체육", "주거환경", "에너지절약", "탄소중립", "디지털전환", "민원처리", "행정혁신", "재정건전", "공유경제",
];

fn add(w: &mut Writer, id: u64, salt: u64) {
    let pick = |k: u64| WORDS[((id.wrapping_mul(2654435761) ^ salt).wrapping_add(k * 7919) % WORDS.len() as u64) as usize];
    let title = format!("{} {} 추진 계획 {id}", pick(1), pick(2));
    let body: Vec<String> = (0..30).map(|k| format!("{} {} 관련 {} 세부 내용 {}번 항목 {}", pick(k + 3), pick(k + 4), pick(k + 5), k, (id + k) % 997)).collect();
    let mut s = vec![Sentence { para: 0, level: 0, text: &title }];
    s.extend(body.iter().enumerate().map(|(k, t)| Sentence { para: k as u32 + 1, level: if k % 10 == 0 { 1 } else { 8 }, text: t }));
    let meta = DocumentMeta { path: Some(format!(r"C:\합성\{}\{}\문서{id}.hwpx", pick(9), pick(10))), file_type: Some("hwpx".into()) };
    w.add_document_with_meta(id, 20260000 + (id % 365) as i64, &meta, &s).unwrap();
}

#[cfg(windows)]
fn usage() -> (f64, f64, f64) {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut _, c.cb);
        let mut t: [FILETIME; 4] = std::mem::zeroed();
        let p = t.as_mut_ptr();
        GetProcessTimes(GetCurrentProcess(), p, p.add(1), p.add(2), p.add(3));
        let ms = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e4;
        (c.PrivateUsage as f64 / 1048576.0, c.PeakPagefileUsage as f64 / 1048576.0, ms(t[2]) + ms(t[3]))
    }
}

#[cfg(not(windows))]
fn usage() -> (f64, f64, f64) {
    (0.0, 0.0, 0.0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = PathBuf::from(&args[1]);
    let n: u64 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(30_000);
    match args[0].as_str() {
        "build" => {
            let mut w = Writer::create(&dir, WriterOptions::default()).unwrap();
            for id in 0..n {
                add(&mut w, id, 0);
                if id % 2000 == 1999 {
                    w.commit().unwrap();
                }
            }
            w.commit().unwrap();
            drop(w);
            let size = std::fs::metadata(dir.join("topics.bin")).map(|m| m.len()).unwrap_or(0);
            println!("docs={n} topics.bin={:.1}MB", size as f64 / 1048576.0);
        }
        "save" => {
            let mut w = Writer::open_deferred(&dir, WriterOptions::default()).unwrap();
            w.set_defer_topics(true);
            for k in 0..n {
                add(&mut w, k * 13, 77);
            }
            w.commit().unwrap();
            let (p0, _, c0) = usage();
            let t = Instant::now();
            w.save_topics().unwrap();
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let (p1, peak, c1) = usage();
            drop(w);
            let log = std::fs::metadata(dir.join("topics.log")).map(|m| m.len()).unwrap_or(0);
            println!(
                "edited={n} save_topics_ms={ms:.0} cpu_ms={:.0} private_before={p0:.1} after={p1:.1} peak_commit={peak:.1}MB topics.log={log}",
                c1 - c0
            );
        }
        _ => panic!("build | save"),
    }
}
