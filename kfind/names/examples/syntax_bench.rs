//! QSYNTAX1: 합성 대량 색인에서 확장 문법(와일드카드·또는·크기·날짜) 질의 시간을 일반 낱말과 나란히 잰다.
//! cargo run --release --example syntax_bench -- [항목 수] [반복]
use kfind_names::query::{Options, search};
use kfind_names::{Builder, parse};
use std::time::Instant;

fn name(i: usize) -> String {
    match i % 6 {
        0 => format!("보고서_2026_{i:07}.docx"),
        1 => format!("업무계획 (최종) {i:07}.hwp"),
        2 => format!("memo_{i:07}.txt"),
        3 => format!("예산 집행 결과 {i:07}.pdf"),
        4 => format!("Archive-{i:07}.zip"),
        _ => format!("공사 계약 {i:07}.hwpx"),
    }
}

const QUERIES: &[&str] = &[
    "보고서", "계약 ext:hwpx",
    "*.hwp", "보고*", "*계약*.hwpx", "memo_??????0.txt", "*7?.*",
    "(보고서|예산)", "계약 (000|111)", "업무 -(최종|초안)",
    "size:>1mb", "size:1mb..2mb 보고", "dm:2026-11", "dm:2026-11-03 *.pdf",
];

fn main() {
    let mut args = std::env::args().skip(1).filter_map(|s| s.parse::<usize>().ok());
    let target = args.next().unwrap_or(3_343_333);
    let rounds = args.next().unwrap_or(15).max(1);
    let folders = (target / 12).max(1);
    let mut b = Builder::with_capacity(target, target * 28);
    b.add_volume("C:", 5);
    // 2026-11-01 정오(UTC)의 FILETIME. 항목마다 0~59일 앞뒤로 흩는다.
    let base = ((20_758i64 * 86_400) + 43_200) * 10_000_000 + 116_444_736_000_000_000;
    let mut recs = vec![5u64];
    for d in 0..folders {
        let rec = 6 + d as u64;
        b.push_meta(0, rec, recs[d / 32], &format!("자료_{d:06}"), 0x10, 0, base);
        recs.push(rec);
    }
    for i in 0..target - folders {
        let size = (i as u64 * 7919) % (4 << 20);
        let mtime = base + ((i % 60) as i64 - 30) * 864_000_000_000;
        b.push_meta(0, 6 + (folders + i) as u64, recs[1 + i % folders], &name(i), 0, size, mtime);
    }
    let names = b.finish();
    let v = names.view();
    println!("entries={} rounds={rounds}", names.len());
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
