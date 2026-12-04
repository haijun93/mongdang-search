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

// ---- MONGSPLIT2: 다른 형식의 합성 문서와 악성 입력 ----

/// `(이름, 내용)` 을 담은 zip 바이트(deflate 압축).
pub fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut out);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
    out.into_inner()
}

/// 개요 수준 문단 모양(`hh:heading type="OUTLINE"`)이 있는 HWPX: 문단 모양 1 → 개요 1, 2 → 개요 2.
pub fn hwpx_with_outline() -> Vec<u8> {
    let header = r#"<?xml version="1.0" encoding="UTF-8"?><hh:head xmlns:hh="http://www.hancom.co.kr/hwpml/2011/head"><hh:refList><hh:paraProperties itemCnt="3">
<hh:paraPr id="0"><hh:heading type="NONE" idRef="0" level="0"/></hh:paraPr>
<hh:paraPr id="1"><hh:heading type="OUTLINE" idRef="1" level="0"/></hh:paraPr>
<hh:paraPr id="2"><hh:heading type="OUTLINE" idRef="1" level="1"/></hh:paraPr>
</hh:paraProperties></hh:refList></hh:head>"#;
    let para = |id: u32, text: &str| format!(r#"<hp:p paraPrIDRef="{id}"><hp:run><hp:t>{text}</hp:t></hp:run></hp:p>"#);
    let body = section(&[para(0, "개요 시험 문서"), para(1, "사업 개요"), para(2, "추진 일정"), para(0, "본문 문장이다.")].concat());
    zip_of(&[("mimetype", b"application/hwp+zip"), ("Contents/header.xml", header.as_bytes()), ("Contents/section0.xml", body.as_bytes())])
}

const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

/// 합성 DOCX: 제목 스타일·제목 1·제목 2(사용자 스타일 ID, `styles.xml` 의 개요 수준)·본문·표.
pub fn docx() -> Vec<u8> {
    let styles = format!(
        r#"<?xml version="1.0"?><w:styles {W}>
<w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/></w:style>
<w:style w:type="paragraph" w:styleId="1"><w:name w:val="heading 1"/><w:pPr><w:outlineLvl w:val="0"/></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="a5"><w:name w:val="내 제목"/><w:pPr><w:outlineLvl w:val="1"/></w:pPr></w:style>
</w:styles>"#
    );
    let p = |style: Option<&str>, text: &str| {
        let ppr = style.map(|s| format!(r#"<w:pPr><w:pStyle w:val="{s}"/></w:pPr>"#)).unwrap_or_default();
        format!(r#"<w:p>{ppr}<w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#)
    };
    let body = [
        p(Some("Title"), "하천 정비 사업 보고"),
        p(Some("1"), "사업 개요"),
        p(Some("a5"), "세부 추진 내용"),
        p(None, "□ 제방 보강 공사 착수"),
        r#"<w:p><w:r><w:t>둑 높이를</w:t></w:r><w:r><w:tab/><w:t>1.5m 올린다.</w:t></w:r></w:p>"#.to_string(),
        format!(r#"<w:tbl><w:tr><w:tc>{}</w:tc><w:tc>{}</w:tc></w:tr></w:tbl>"#, p(None, "1. 구간"), p(None, "길이")),
        r#"<w:p><w:pPr><w:outlineLvl w:val="2"/></w:pPr><w:r><w:t>직접 지정한 개요</w:t></w:r></w:p>"#.to_string(),
    ]
    .concat();
    let doc = format!(r#"<?xml version="1.0"?><w:document {W}><w:body>{body}<w:sectPr/></w:body></w:document>"#);
    zip_of(&[("[Content_Types].xml", b"<Types/>"), ("word/document.xml", doc.as_bytes()), ("word/styles.xml", styles.as_bytes())])
}

/// 합성 XLSX: 시트 두 개(공유 문자열·인라인 문자열·숫자).
pub fn xlsx() -> Vec<u8> {
    let wb = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="예산" sheetId="1" r:id="rId1"/><sheet name="인원" sheetId="2" r:id="rId2"/></sheets></workbook>"#;
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="x/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId1" Type="x/worksheet" Target="/xl/worksheets/sheet1.xml"/></Relationships>"#;
    let sst = r#"<?xml version="1.0"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si><t>사업명</t></si><si><t>예산액</t></si><si><r><t>도로</t></r><r><t> 포장</t></r></si></sst>"#;
    let sheet1 = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2"><v>1500</v></c></row></sheetData></worksheet>"#;
    let sheet2 = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="4"><c r="A4" t="inlineStr"><is><t>현장 인력 배치</t></is></c><c r="B4" t="str"><f>A1</f><v>계산 결과</v></c></row></sheetData></worksheet>"#;
    zip_of(&[
        ("xl/workbook.xml", wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ("xl/sharedStrings.xml", sst.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet1.as_bytes()),
        ("xl/worksheets/sheet2.xml", sheet2.as_bytes()),
    ])
}

/// 합성 PPTX: 슬라이드 두 개(표지 제목·부제, 제목·본문, 표).
pub fn pptx() -> Vec<u8> {
    let ns = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
    let shape = |ph: &str, paras: &[&str]| {
        let ph = if ph.is_empty() { String::new() } else { format!(r#"<p:ph type="{ph}"/>"#) };
        let ps: String = paras.iter().map(|t| format!("<a:p><a:r><a:t>{t}</a:t></a:r></a:p>")).collect();
        format!(r#"<p:sp><p:nvSpPr><p:cNvPr id="1" name="x"/><p:cNvSpPr/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:txBody>{ps}</p:txBody></p:sp>"#)
    };
    let slide = |shapes: String| format!(r#"<?xml version="1.0"?><p:sld {ns}><p:cSld><p:spTree>{shapes}</p:spTree></p:cSld></p:sld>"#);
    let s1 = slide([shape("ctrTitle", &["스마트 가로등 도입 계획"]), shape("subTitle", &["시설관리과"])].concat());
    let table = r#"<p:graphicFrame><a:graphic><a:graphicData><a:tbl><a:tr><a:tc><a:txBody><a:p><a:r><a:t>1. 설치 구간</a:t></a:r></a:p></a:txBody></a:tc></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#;
    let s2 = slide([shape("title", &["추진 일정"]), shape("", &["○ 시범 설치 30개소", "야간 조도를 측정한다."]), table.to_string()].concat());
    // 슬라이드 순서는 이름의 번호 순(10 이 2 뒤).
    zip_of(&[("ppt/slides/slide10.xml", s2.as_bytes()), ("ppt/slides/slide2.xml", s1.as_bytes())])
}
