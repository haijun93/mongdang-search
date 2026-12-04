//! 합성 HWPX 만들기(시험 전용). 실제 사용자 문서를 쓰지 않는다.
//! 섹션 XML 은 한/글 OWPML 의 최소 꼴(`hs:sec` > `hp:p` > `hp:run` > `hp:t`, 표는 `hp:tbl` > `hp:tr` > `hp:tc` >
//! `hp:subList` > `hp:p`)만 흉내 낸다.
#![allow(dead_code)]
use std::io::Write;

pub const NS: &str = r#"xmlns:hs="http://www.hancom.co.kr/hwpml/2011/section" xmlns:hp="http://www.hancom.co.kr/hwpml/2011/paragraph""#;

/// 문단 하나(글에 XML 특수 문자가 있으면 바꿔 넣는다).
pub fn p(text: &str) -> String {
    let escaped = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(r#"<hp:p paraPrIDRef="0" styleIDRef="0"><hp:run charPrIDRef="0"><hp:t>{escaped}</hp:t></hp:run></hp:p>"#)
}

/// 칸 글 목록으로 1행 표를 품은 문단.
pub fn table(cells: &[&str]) -> String {
    let tcs: String = cells
        .iter()
        .map(|c| format!("<hp:tc><hp:subList>{}</hp:subList></hp:tc>", p(c)))
        .collect();
    format!(r#"<hp:p><hp:run><hp:tbl rowCnt="1" colCnt="{}"><hp:tr>{tcs}</hp:tr></hp:tbl></hp:run></hp:p>"#, cells.len())
}

pub fn section(body: &str) -> String {
    format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><hs:sec {NS}>{body}</hs:sec>"#)
}

/// `sections` 를 `Contents/section{i}.xml` 로 담은 HWPX 바이트(저장 방식: 무압축).
pub fn hwpx(sections: &[String]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("mimetype", stored).unwrap();
        zip.write_all(b"application/hwp+zip").unwrap();
        zip.start_file("Contents/header.xml", stored).unwrap();
        zip.write_all(b"<?xml version=\"1.0\"?><hh:head xmlns:hh=\"urn:x\"/>").unwrap();
        for (i, s) in sections.iter().enumerate() {
            zip.start_file(format!("Contents/section{i}.xml"), stored).unwrap();
            zip.write_all(s.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

/// 합성 업무 문서 1: 제목·장·절·항·□○-* 항목·본문·표.
pub fn plan_document() -> Vec<u8> {
    let body = [
        p("2026년 공영주차장 확충 기본계획"),
        p("Ⅰ. 추진 배경"),
        p("1. 현황"),
        p("가. 주차 수요"),
        p("□ 원도심 주차난 해소 필요"),
        p("○ 공영주차장 33개소 운영 중"),
        p("- 평일 점유율 95% 이상"),
        p("* 2026년 10월 기준"),
        p("주민 의견을 모아 대상지를 정한다. 사업비는 추경에 반영한다."),
        table(&["구분", "개소", "면수 &amp; 비고"]),
    ]
    .concat();
    let second = [p("Ⅱ. 추진 계획"), p("□ 단계별 확충 & 재원 확보")].concat();
    hwpx(&[section(&body), section(&second)])
}

/// 합성 업무 문서 2: 짧은 회의 결과(제목과 본문만).
pub fn meeting_document() -> Vec<u8> {
    let body = [p("마을버스 노선 개편 회의 결과"), p("노선 개편 초안을 검토하고 의견을 받기로 하였다.")].concat();
    hwpx(&[section(&body)])
}
