//! SYMQUERY1: 합성 대량 색인에서 일반 낱말·기호 낱말 질의 시간을 잰다(공개 API만 써서 수정 전후 비교 가능).
//! cargo run --release --example symbol_bench -- [항목 수] [반복]
use kfind_names::query::{Options, search};
use kfind_names::{Builder, parse};
use std::time::Instant;

const DIRECTORY: u32 = 0x10;

/// 한글·ASCII·기호 이름과 분해형(NFD) 이름을 섞는다.
fn name(i: usize) -> String {
    match i % 8 {
        0 => format!("보고서_2026_{i:07}.docx"),
        1 => format!("업무계획 (최종) {i:07}.hwp"),
        2 => format!("memo_{i:07}.txt"),
        3 => format!("예산 집행 결과 {i:07}.pdf"),
        4 => format!("Archive-{i:07}.zip"),
        5 => format!("공사 계약 {i:07}.hwpx"),
        6 if i % 800 == 6 => format!("★중요 {i:07}.hwp"),
        6 => format!("회의 자료 {i:07}.xlsx"),
        // NFD "보고"
        _ => format!("\u{1107}\u{1169}\u{1100}\u{1169} {i:07}.txt"),
    }
}

const QUERIES: &[&str] = &[
    // 비교형 낱말만(수정 전후 결과·시간이 같아야 한다)
    "보고서", "예산 집행", "memo_", "계약 ext:hwpx", "path:자료_000001 보고", "업무계획 -최종", "0001234",
    // 기호 낱말
    "(", "_", "★", "-", ". -", "( ext:hwp", "보고서 _", "업무 -(", "path:( 보고", "★\\보고",
];

fn main() {
    let mut args = std::env::args().skip(1).filter_map(|s| s.parse::<usize>().ok());
    let target = args.next().unwrap_or(3_343_333);
    let rounds = args.next().unwrap_or(15).max(1);
    let folders = (target / 12).max(1);
    let mut b = Builder::with_capacity(target, target * 28);
    b.add_volume("C:", 5);
    let mut recs = vec![5u64];
    for d in 0..folders {
        let rec = 6 + d as u64;
        let parent = recs[d / 32];
        let folder = if d % 500 == 7 { format!("(보관)_{d:06}") } else { format!("자료_{d:06}") };
        b.push(0, rec, parent, &folder, DIRECTORY);
        recs.push(rec);
    }
    for i in 0..target - folders {
        b.push(0, 6 + (folders + i) as u64, recs[1 + i % folders], &name(i), 0);
    }
    let names = b.finish();
    let v = names.view();
    println!("entries={} rounds={rounds} threads={}", names.len(), rayon_threads());
    let options = Options::default();
    for text in QUERIES {
        let q = parse(text);
        let mut ms = Vec::with_capacity(rounds);
        let mut total = 0;
        for _ in 0..rounds {
            let t = Instant::now();
            total = search(&v, &q, &options).expect("query").total;
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        ms.sort_by(f64::total_cmp);
        println!("query={text:?} total={total} p50_ms={:.3} max_ms={:.3}", ms[ms.len() / 2], ms[ms.len() - 1]);
    }
}

fn rayon_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}
