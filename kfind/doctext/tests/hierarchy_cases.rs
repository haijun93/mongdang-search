//! MONGSPLIT3: 위계 규칙 사례표(`tests/data/hierarchy_cases.tsv`, 이 저장소에서 새로 정의한 합성 문장)와 형식별 구조
//! 규칙(개요 수준이 글 첫머리 규칙보다 먼저, 표 칸은 늘 8, 문서 제목 규칙). 규칙 설명은 `docs/HIERARCHY_RULES.md`.
mod common;
use kfind_doctext::synth::{self, HwpItem, PdfOptions, line, p};
use kfind_doctext::{Format, Limits, Para, extract, level_of};
use std::io::Cursor;

#[test]
fn case_table_matches_level_of() {
    let table = include_str!("data/hierarchy_cases.tsv");
    let mut wrong = Vec::new();
    let mut n = 0;
    for row in table.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        let mut c = row.split('\t');
        let (text, want, why) = (c.next().unwrap(), c.next().unwrap().parse::<u8>().unwrap(), c.next().unwrap_or(""));
        n += 1;
        let got = level_of(text);
        if got != want {
            wrong.push(format!("{text:?}: 기대 {want}, 실제 {got} ({why})"));
        }
    }
    assert!(n >= 50, "사례 {n}개");
    assert!(wrong.is_empty(), "틀린 사례 {}개:\n{}", wrong.len(), wrong.join("\n"));
}

fn levels(format: Format, bytes: Vec<u8>) -> Vec<(u8, String)> {
    let paras: Vec<Para> = extract(format, Cursor::new(bytes), &Limits::default()).unwrap();
    paras.into_iter().map(|p| (p.lv, p.t)).collect()
}

#[test]
fn structure_beats_text_prefix_and_tables_are_body_in_every_format() {
    // HWP: 개요 1 문단 모양이면 글이 `□` 로 시작해도 장(1). 표 칸 `1. 구간` 은 8.
    let hwp = synth::hwp(
        &[vec![p(synth::SHAPE_BODY, "합성 계획"), p(synth::SHAPE_OUTLINE1, "□ 개요로 정한 장"), HwpItem::Table(vec!["1. 구간".into()])]],
        &Default::default(),
    );
    assert_eq!(levels(Format::Hwp, hwp), [(0, "합성 계획".into()), (1, "□ 개요로 정한 장".into()), (8, "1. 구간".into())]);
    // HWPX 표 칸.
    let hwpx = common::hwpx(&[common::section(&[common::p("합성 계획"), common::table(&["Ⅰ. 표 안 장 번호"])].concat())]);
    assert_eq!(levels(Format::Hwpx, hwpx), [(0, "합성 계획".into()), (8, "Ⅰ. 표 안 장 번호".into())]);
    // MD: `#` 이 먼저(첫 `#` 은 제목 0), 그 밖 줄은 글 첫머리 규칙.
    let md = "# 합성 문서\n\n## 1. 둘째 수준\n\n○ 동그라미 항목\n".as_bytes().to_vec();
    assert_eq!(levels(Format::Md, md), [(0, "합성 문서".into()), (2, "1. 둘째 수준".into()), (5, "○ 동그라미 항목".into())]);
    // PDF: 글 첫머리 규칙이 글자 크기보다 먼저(큰 글자 `□` 는 4), 규칙이 없으면 크기 순위.
    // (본문 크기 = 글자 수가 가장 많은 크기이므로 본문을 충분히 둔다.)
    let body = "본문 문장이 이어지고 주민 의견을 모아 대상지를 정한다.";
    let pdf = synth::pdf(&[vec![line(20.0, "합성 보고서"), line(16.0, "□ 큰 글자 네모"), line(16.0, "큰 글자 장"), line(10.0, body)]], &PdfOptions::default());
    assert_eq!(levels(Format::Pdf, pdf), [(0, "합성 보고서".into()), (4, "□ 큰 글자 네모".into()), (1, "큰 글자 장".into()), (8, body.into())]);
}

#[test]
fn document_title_rule() {
    let md = |s: &str| levels(Format::Txt, s.as_bytes().to_vec());
    // 첫 문단이 짧은 일반 글이면 제목(0).
    assert_eq!(md("하천 정비 보고\n본문이다.\n")[0].0, 0);
    // 첫 문단이 번호·기호로 시작하면 제목이 아니다.
    assert_eq!(md("Ⅰ. 개요\n본문이다.\n")[0].0, 1);
    assert_eq!(md("○ 첫 줄이 항목\n")[0].0, 5);
    // 100자를 넘으면 제목이 아니다.
    let long = "가".repeat(101);
    assert_eq!(md(&format!("{long}\n"))[0].0, 8);
    // 두 번째 문단은 제목이 되지 않는다.
    assert_eq!(md("제목\n둘째 짧은 줄\n")[1].0, 8);
}

/// MONGSPLIT4: 사용자 문서 유형(공문·보고서·계획서·회의 결과) 합성 문서 사례표를 TXT·HWP·HWPX(MONGSPLIT5: + RTF·ODT·HTML·EPUB)
/// 로 만들어 같은 위계인지.
#[test]
fn document_type_cases_in_every_format() {
    let table = include_str!("data/hierarchy_docs.tsv");
    let mut docs: Vec<(String, Vec<(u8, String)>)> = Vec::new();
    for row in table.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
        if let Some(name) = row.strip_prefix('@') {
            docs.push((name.to_string(), Vec::new()));
            continue;
        }
        let (lv, text) = row.split_once('\t').unwrap();
        docs.last_mut().unwrap().1.push((lv.parse().unwrap(), text.split_whitespace().collect::<Vec<_>>().join(" ")));
    }
    assert!(docs.len() >= 4 && docs.iter().map(|d| d.1.len()).sum::<usize>() >= 70, "문서 {}개", docs.len());
    let mut wrong = Vec::new();
    for (name, want) in &docs {
        let texts: Vec<&str> = want.iter().map(|w| w.1.as_str()).collect();
        let txt = texts.join("\n").into_bytes();
        let hwp = synth::hwp(&[texts.iter().map(|t| p(synth::SHAPE_BODY, t)).collect()], &Default::default());
        let hwpx = common::hwpx(&[common::section(&texts.iter().map(|t| common::p(t)).collect::<String>())]);
        // MONGSPLIT5: RTF·ODT·HTML·EPUB 도 같은 위계여야 한다(문단 모양·스타일 없이 글 첫머리 규칙과 제목 규칙만).
        let rtf = common::rtf_paras(&texts);
        let odt = common::odt(&texts.iter().map(|t| common::odt_p(t)).collect::<String>(), "");
        let html = common::html_paras(&texts);
        let body: String = texts.iter().map(|t| format!("<p>{}</p>", t.replace('&', "&amp;").replace('<', "&lt;"))).collect();
        let epub = common::epub(None, &[&body], &[]);
        for (fmt, bytes) in [
            (Format::Txt, txt),
            (Format::Hwp, hwp),
            (Format::Hwpx, hwpx),
            (Format::Rtf, rtf),
            (Format::Odt, odt),
            (Format::Html, html),
            (Format::Epub, epub),
        ] {
            let got = levels(fmt, bytes);
            if got.len() != want.len() {
                wrong.push(format!("{name} {fmt:?}: 문단 수 {} != {}", got.len(), want.len()));
                continue;
            }
            for (g, w) in got.iter().zip(want) {
                if g != w {
                    wrong.push(format!("{name} {fmt:?}: {:?} 기대 {}, 실제 {}", w.1, w.0, g.0));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "틀린 문단 {}개:\n{}", wrong.len(), wrong.join("\n"));
}
