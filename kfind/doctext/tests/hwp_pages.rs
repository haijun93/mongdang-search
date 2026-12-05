//! MONGSPLIT4: HWP 쪽 위치(줄 배치 `PARA_LINE_SEG` 의 '쪽 첫 줄' 비트, 줄 배치 없으면 쪽 나누기). 합성 HWP 만 쓴다.
use kfind_doctext::synth::{self, HwpItem, HwpOptions, p};
use kfind_doctext::{Format, Limits, Para, extract};
use std::io::Cursor;

fn run(bytes: Vec<u8>) -> Vec<Para> {
    extract(Format::Hwp, Cursor::new(bytes), &Limits::default()).unwrap()
}

fn locs(paras: &[Para]) -> Vec<(&str, Option<&str>)> {
    paras.iter().map(|x| (x.t.as_str(), x.loc.as_deref())).collect()
}

#[test]
fn line_layout_gives_page_numbers() {
    let s0 = vec![
        p(0, "첫 쪽 제목"),
        p(0, "첫 쪽 본문"),
        HwpItem::NewPage,
        p(0, "둘째 쪽 본문"),
        HwpItem::Table(vec!["구간".into(), "길이".into()]),
        HwpItem::Spanning("두 쪽에 걸친 문단".into()),
        p(0, "셋째 쪽 본문"),
    ];
    let s1 = vec![p(synth::SHAPE_OUTLINE1, "새 구역은 새 쪽")];
    for compressed in [true, false] {
        let opts = HwpOptions { line_segs: true, compressed, ..HwpOptions::default() };
        let paras = run(synth::hwp(&[s0.clone(), s1.clone()], &opts));
        assert_eq!(
            locs(&paras),
            vec![
                ("첫 쪽 제목", Some("1쪽")),
                ("첫 쪽 본문", Some("1쪽")),
                ("둘째 쪽 본문", Some("2쪽")),
                ("구간", Some("2쪽")),
                ("길이", Some("2쪽")),
                ("두 쪽에 걸친 문단", Some("2쪽")),
                ("셋째 쪽 본문", Some("3쪽")),
                ("새 구역은 새 쪽", Some("4쪽")),
            ]
        );
    }
}

#[test]
fn page_break_without_layout_counts_pages() {
    let items = vec![p(0, "가"), HwpItem::PageBreak, p(0, "나"), p(0, "다"), HwpItem::PageBreak, HwpItem::Table(vec!["칸".into()])];
    let paras = run(synth::hwp(&[items], &HwpOptions::default()));
    assert_eq!(locs(&paras), vec![("가", Some("1쪽")), ("나", Some("2쪽")), ("다", Some("2쪽")), ("칸", Some("3쪽"))]);
}

#[test]
fn no_layout_no_breaks_means_no_page_label() {
    let paras = run(synth::hwp(&[vec![p(0, "가"), p(0, "나")]], &HwpOptions::default()));
    assert!(paras.iter().all(|x| x.loc.is_none()));
}

#[test]
fn malicious_line_segs_are_bounded() {
    // 줄 배치만 가득한 문단(모든 줄이 '쪽 첫 줄'), 잘린 줄 배치, 크기 0 줄 배치.
    let mut sec = Vec::new();
    let u = synth::hwp_para_text("폭탄");
    let mut head = vec![0u8; 22];
    head[..4].copy_from_slice(&(u.len() as u32).to_le_bytes());
    sec.extend(synth::hwp_record(synth::TAG_PARA_HEADER, 0, &head));
    sec.extend(synth::hwp_record(synth::TAG_PARA_TEXT, 1, &u.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()));
    sec.extend(synth::hwp_line_segs(1, &vec![true; 100_000]));
    sec.extend(synth::hwp_record(synth::TAG_PARA_LINE_SEG, 1, &[1u8; 35]));
    sec.extend(synth::hwp_record(synth::TAG_PARA_LINE_SEG, 1, &[]));
    sec.extend(synth::hwp_record(synth::TAG_PARA_HEADER, 0, &head));
    sec.extend(synth::hwp_record(synth::TAG_PARA_TEXT, 1, &u.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>()));
    let file = synth::hwp_streams(
        &synth::hwp_file_header(0x0501_0001, 0),
        &synth::hwp_doc_info(),
        &[("BodyText/Section0".into(), sec)],
        false,
    );
    let paras = run(file);
    assert_eq!(locs(&paras), vec![("폭탄", Some("1쪽")), ("폭탄", Some("100000쪽"))]);
}
