//! MONGSPLIT2 측정 도구: 색인 폴더 하나에서 문서 1개 넣기+커밋, 읽기 쪽 reload, 새로 열기 시간을 잰다(합성 색인 사본에 쓴다).
//! cargo run --release -p kfind-core --example reload_probe -- <색인 폴더 사본>
use kfind_core::{Index, SearchOptions, Sentence, Writer, WriterOptions};
use std::time::Instant;

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("색인 폴더"));
    let t = Instant::now();
    let mut index = Index::open(&dir).unwrap();
    println!("open_ms={:.1} segments={}", t.elapsed().as_secs_f64() * 1000.0, index.num_segments());
    let t = Instant::now();
    let mut w = Writer::open(&dir, WriterOptions::default()).unwrap();
    println!("writer_open_ms={:.1}", t.elapsed().as_secs_f64() * 1000.0);
    for k in 0..5u64 {
        let text = format!("측정 문장 {k} 입니다");
        let t = Instant::now();
        w.add_document(10_000_000 + k, 0, &[Sentence { para: 0, level: 8, text: &text }]).unwrap();
        w.commit().unwrap();
        let commit = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        index.reload().unwrap();
        let reload = t.elapsed().as_secs_f64() * 1000.0;
        let t = Instant::now();
        let n = index.search("측정 문장", &SearchOptions::default()).unwrap().total_docs;
        let search = t.elapsed().as_secs_f64() * 1000.0;
        println!("commit_ms={commit:.1} reload_ms={reload:.1} search_ms={search:.1} found={n} segments={}", w.num_segments());
    }
}
