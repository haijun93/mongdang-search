//! SEARCHQ3: 합성 대량 색인에서 질의 시간(p50·최대). `searchq1_bench`와 같은 합성 이름 3,343,333개·본문 30,000문서.
//!
//! - '원래': 넓히기 없이 한 번 찾기(SEARCHQ3 이전과 같은 경로).
//! - '넓힘': 퀵몽땅검색과 같은 순서(약어 `(a|b)` → 결과가 `FEW_RESULTS`건 미만이면 혼용 갈래 질의로 새 결과를 뒤에 붙임).
//!   약어·갈래가 없는 질의는 해석 비용만 더해진다.
//! - '제안': 0건 질의의 오타 제안(`kfind_names::suggest`, 30ms 상한) 시간과 첫 제안.
//!
//! 원래/넓힘을 번갈아 `rounds`번씩 재고 p50·최대를 적는다.
//! cargo run --release --example searchq3_bench -- <본문 색인 임시 폴더> [항목 수] [반복] [본문 문서 수]
use kfind_core::expand::{FEW_RESULTS, Synonyms, append_new, body_plan, names_plan};
use kfind_core::{Index, SearchOptions, Sentence, Writer, WriterOptions};
use kfind_names::query::{Options, search};
use kfind_names::suggest::{SuggestOptions, suggest};
use kfind_names::{Builder, View, parse};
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

/// 드문 이름(넓히기 대상). 1만 개마다 하나씩 섞는다.
fn rare(i: usize) -> String {
    match i % 4 {
        0 => format!("기획재정부 예산 지침 {i:07}.hwp"),
        1 => format!("2027 정원 기본계획(案) {i:07}.hwpx"),
        2 => format!("(회의록) 第2次 정원 회의 {i:07}.hwp"),
        _ => format!("폐쇄회로텔레비전 설치 {i:07}.xlsx"),
    }
}

/// (구분, 질의). '기존'은 SEARCHQ1과 같은 질의(넓힐 것이 없어 결과·순위가 같아야 함).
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
    ("약어", "기재부 예산"),
    ("약어", "CCTV 설치"),
    ("약어", "기재부"),
    ("혼용", "정원 기본계획안"),
    ("혼용", "제2차 정원"),
    ("오타", "보고셔"),
    ("오타", "업무계횤 최종"),
    ("오타", "예싼 집행"),
    ("오타", "없는이름"),
];

const BODY_QUERIES: &[(&str, &str)] = &[
    ("기존", "예산"),
    ("기존", "무더위쉼터 운영"),
    ("기존", "세부 추진 계획"),
    ("기존", "대상을 확대"),
    ("기존", "없는낱말"),
    ("약어", "기재부 예산"),
    ("약어", "행안부 협의"),
    ("혼용", "세부 추진 계획안"),
];

fn p50(ms: &mut [f64]) -> (f64, f64) {
    ms.sort_by(f64::total_cmp);
    (ms[ms.len() / 2], ms[ms.len() - 1])
}

fn names_widened(v: &View, text: &str, opts: &Options) -> (usize, Vec<u32>) {
    let plan = names_plan(text, Some(Synonyms::builtin()), true);
    let r = search(v, &parse(&plan.text), opts).unwrap_or_default();
    let (mut total, mut top) = (r.total, r.top);
    if total < FEW_RESULTS {
        if let Some(t) = &plan.variant_text {
            total += append_new(&mut top, search(v, &parse(t), opts).unwrap_or_default().top, |&i| i, opts.limit);
        }
    }
    (total, top)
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
        let n = if i % 10_000 == 9_999 { rare(i / 10_000) } else { name(i) };
        b.push(0, 6 + (folders + i) as u64, recs[1 + i % folders], &n, 0);
    }
    let names = b.finish();
    let v = names.view();
    println!("names entries={} rounds={rounds}", names.len());
    println!("| 구분 | 파일명 질의 | 결과 수 원래 → 넓힘 | 같은 상위 100 | p50 원래 | p50 넓힘 | 최대 넓힘 | 제안 p50 / 최대 ms | 첫 제안 |");
    println!("|---|---|---|---|---:|---:|---:|---|---|");
    let options = Options::default();
    for (kind, text) in NAME_QUERIES {
        let q = parse(text);
        let (mut a, mut w, mut s) = (Vec::new(), Vec::new(), Vec::new());
        let (mut plain, mut wide) = (Default::default(), (0, Vec::new()));
        let mut first = String::from("-");
        let mut partial = false;
        for _ in 0..rounds {
            let t = Instant::now();
            plain = search(&v, &q, &options).unwrap_or_default();
            a.push(t.elapsed().as_secs_f64() * 1000.0);
            let t = Instant::now();
            wide = names_widened(&v, text, &options);
            w.push(t.elapsed().as_secs_f64() * 1000.0);
            if wide.0 == 0 {
                let t = Instant::now();
                let sug = suggest(&v, text, &[], &SuggestOptions::default());
                s.push(t.elapsed().as_secs_f64() * 1000.0);
                partial |= sug.partial;
                first = sug.items.first().map_or("(없음)".into(), |x| format!("`{}`", x.text));
            }
        }
        let plain: kfind_names::Results = plain;
        let same = if wide.1.starts_with(&plain.top) { "예" } else { "아니오" };
        let (pa, _) = p50(&mut a);
        let (pw, mw) = p50(&mut w);
        let sug = if s.is_empty() {
            "-".to_string()
        } else {
            let (ps, ms) = p50(&mut s);
            format!("{ps:.2} / {ms:.2}{}", if partial { " (상한)" } else { "" })
        };
        println!("| {kind} | `{text}` | {} → {} | {same} | {pa:.2} | {pw:.2} | {mw:.2} | {sug} | {first} |", plain.total, wide.0);
    }
    drop(names);

    let _ = std::fs::remove_dir_all(&body_dir);
    std::fs::create_dir_all(&body_dir).unwrap();
    let mut wr = Writer::create(&body_dir, WriterOptions::default()).unwrap();
    let keys = ["무더위쉼터", "주민참여예산", "도시재생", "전통시장", "어린이공원", "노인일자리", "공공자전거", "미세먼지"];
    for d in 0..n_docs {
        let k = keys[d % keys.len()];
        let mut texts = vec![
            format!("{k} 사업 추진 보고 {d}"),
            format!("Ⅰ. {k} 추진 배경"),
            format!("{k} 운영 현황은 {}개소이다.", d % 97),
            format!("Ⅱ. {k} 세부 추진 계획"),
            format!("{k} 대상을 {}개소에서 {}개소로 확대한다.", d % 50, d % 50 + 7),
            format!("관계 부서와 협의하여 {k} 예산 {}백만 원을 확보한다.", d % 900),
            format!("{k}를 이용하는 주민의 만족도는 {}퍼센트이다.", d % 100),
            format!("{k} 결과는 {}월 중 공개한다.", d % 12 + 1),
        ];
        if d % 1000 == 7 {
            texts.push("기획재정부 예산 협의 결과를 알린다.".into());
            texts.push("행정안전부 협의 일정을 정한다.".into());
            texts.push("세부 추진 계획案을 검토한다.".into());
        }
        let s: Vec<Sentence> =
            texts.iter().enumerate().map(|(p, t)| Sentence { para: p as u32, level: if p == 1 || p == 3 { 1 } else { 8 }, text: t }).collect();
        wr.add_document(d as u64 + 1, 20260101, &s).unwrap();
    }
    wr.commit().unwrap();
    drop(wr);
    let index = Index::open(&body_dir).unwrap();
    println!();
    println!("body docs={n_docs} sentences={}", index.num_sentences());
    println!("| 구분 | 본문 질의 | 문서 수 원래 → 넓힘 | p50 원래 | p50 넓힘 | 최대 넓힘 |");
    println!("|---|---|---|---:|---:|---:|");
    let opts = SearchOptions { top: 20, ..SearchOptions::default() };
    let ids = |text: &str| -> (usize, Vec<u64>) {
        index.search(text, &opts).map(|r| (r.total_docs, r.hits.iter().map(|h| h.doc_id).collect())).unwrap_or_default()
    };
    for (kind, text) in BODY_QUERIES {
        let (mut a, mut w) = (Vec::new(), Vec::new());
        let (mut plain, mut wide) = (0, 0);
        for _ in 0..rounds {
            let t = Instant::now();
            plain = ids(text).0;
            a.push(t.elapsed().as_secs_f64() * 1000.0);
            let t = Instant::now();
            let (mut total, mut top) = ids(text);
            let plan = body_plan(text, Some(Synonyms::builtin()), true);
            let complete = top.len() < opts.top;
            if complete {
                for t in &plan.extra {
                    total += append_new(&mut top, ids(t).1, |&d| d, opts.top);
                }
                if top.len() < FEW_RESULTS {
                    for t in &plan.variant_texts {
                        total += append_new(&mut top, ids(t).1, |&d| d, opts.top);
                    }
                }
            }
            wide = total;
            w.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        let (pa, _) = p50(&mut a);
        let (pw, mw) = p50(&mut w);
        println!("| {kind} | `{text}` | {plain} → {wide} | {pa:.2} | {pw:.2} | {mw:.2} |");
    }
}
