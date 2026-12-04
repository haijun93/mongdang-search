//! SEARCHQ1: 합성 대량 색인에서 질의 시간(p50·최대)을 잰다 — 기존 질의(변화가 없어야 함)와 새 기능 질의(초성, 조사 대체).
//! 파일명: QSYNTAX1 `syntax_bench`와 같은 합성 이름 3,343,333개. 본문: 합성 문서(기본 30,000개 × 8문장)의 kfind-core 색인.
//! cargo run --release --example searchq1_bench -- <본문 색인 임시 폴더> [항목 수] [반복] [본문 문서 수]
use kfind_core::{Index, SearchOptions, Sentence, Writer, WriterOptions};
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

/// (구분, 질의). '기존'은 수정 전후 결과·속도가 같아야 하는 질의.
const NAME_QUERIES: &[(&str, &str)] = &[
    ("기존", "보고서"),
    ("기존", "예산 집행"),
    ("기존", "업무계획 최종"),
    ("기존", "계약 ext:hwpx"),
    ("기존", "memo_00012"),
    ("기존", "2026"),
    ("기존", "공사계약"),
    ("기존", "없는이름"),
    ("기존", "보고*"),
    ("초성", "ㅂㄱㅅ"),
    ("초성", "ㅇㅅ ㅈㅎ"),
    ("초성", "보고ㅅ"),
    ("초성", "ㄱㅅ ㄱㅇ ext:hwpx"),
    ("조사", "보고서의"),
    ("조사", "계약을 공사"),
    ("조사", "없는이름을"),
];

const BODY_QUERIES: &[(&str, &str)] = &[
    ("기존", "예산"),
    ("기존", "무더위쉼터 운영"),
    ("기존", "세부 추진 계획"),
    ("기존", "대상을 확대"),
    ("기존", "없는낱말"),
    ("조사", "예산을"),
    ("조사", "예산의 편성"),
    ("조사", "쉼터를 확대"),
    ("조사", "없는낱말을"),
];

fn p50(ms: &mut [f64]) -> (f64, f64) {
    ms.sort_by(f64::total_cmp);
    (ms[ms.len() / 2], ms[ms.len() - 1])
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let body_dir = std::path::PathBuf::from(args.first().expect("본문 색인 임시 폴더"));
    let mut nums = args.iter().skip(1).filter_map(|s| s.parse::<usize>().ok());
    let target = nums.next().unwrap_or(3_343_333);
    let rounds = nums.next().unwrap_or(15).max(1);
    let n_docs = nums.next().unwrap_or(30_000);

    let folders = (target / 12).max(1);
    let mut b = Builder::with_capacity(target, target * 28);
    b.add_volume("C:", 5);
    let mut recs = vec![5u64];
    for d in 0..folders {
        let rec = 6 + d as u64;
        b.push(0, rec, recs[d / 32], &format!("자료_{d:06}"), 0x10);
        recs.push(rec);
    }
    for i in 0..target - folders {
        b.push(0, 6 + (folders + i) as u64, recs[1 + i % folders], &name(i), 0);
    }
    let names = b.finish();
    let v = names.view();
    println!("names entries={} rounds={rounds}", names.len());
    println!("| 구분 | 파일명 질의 | 결과 수 | p50 ms | 최대 ms |");
    println!("|---|---|---:|---:|---:|");
    let options = Options::default();
    for (kind, text) in NAME_QUERIES {
        let q = parse(text);
        let mut ms = Vec::with_capacity(rounds);
        let mut total = 0;
        for _ in 0..rounds {
            let t = Instant::now();
            total = search(&v, &q, &options).map(|r| r.total).unwrap_or(0);
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let (p, m) = p50(&mut ms);
        println!("| {kind} | `{text}` | {total} | {p:.2} | {m:.2} |");
    }
    drop(names);

    let _ = std::fs::remove_dir_all(&body_dir);
    std::fs::create_dir_all(&body_dir).unwrap();
    let mut w = Writer::create(&body_dir, WriterOptions::default()).unwrap();
    let keys = ["무더위쉼터", "주민참여예산", "도시재생", "전통시장", "어린이공원", "노인일자리", "공공자전거", "미세먼지"];
    for d in 0..n_docs {
        let k = keys[d % keys.len()];
        let texts = [
            format!("{k} 사업 추진 보고 {d}"),
            format!("Ⅰ. {k} 추진 배경"),
            format!("{k} 운영 현황은 {}개소이다.", d % 97),
            format!("Ⅱ. {k} 세부 추진 계획"),
            format!("{k} 대상을 {}개소에서 {}개소로 확대한다.", d % 50, d % 50 + 7),
            format!("관계 부서와 협의하여 {k} 예산 {}백만 원을 확보한다.", d % 900),
            format!("{k}를 이용하는 주민의 만족도는 {}퍼센트이다.", d % 100),
            format!("{k} 결과는 {}월 중 공개한다.", d % 12 + 1),
        ];
        let s: Vec<Sentence> =
            texts.iter().enumerate().map(|(p, t)| Sentence { para: p as u32, level: if p == 1 || p == 3 { 1 } else { 8 }, text: t }).collect();
        w.add_document(d as u64 + 1, 20260101, &s).unwrap();
    }
    w.commit().unwrap();
    drop(w);
    let index = Index::open(&body_dir).unwrap();
    println!();
    println!("body docs={n_docs} sentences={}", index.num_sentences());
    println!("| 구분 | 본문 질의 | 문서 수 | p50 ms | 최대 ms |");
    println!("|---|---|---:|---:|---:|");
    let opts = SearchOptions { top: 20, ..SearchOptions::default() };
    for (kind, text) in BODY_QUERIES {
        let mut ms = Vec::with_capacity(rounds);
        let mut total = 0;
        for _ in 0..rounds {
            let t = Instant::now();
            total = index.search(text, &opts).map(|r| r.total_docs).unwrap_or(0);
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let (p, m) = p50(&mut ms);
        println!("| {kind} | `{text}` | {total} | {p:.2} | {m:.2} |");
    }
}
