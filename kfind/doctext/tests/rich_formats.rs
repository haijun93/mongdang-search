//! MONGSPLIT5: RTF·ODT·HTML·EPUB 본문·위계·위치와 악성 입력. 합성 문서만 쓴다(실제 사용자 문서 없음).
mod common;
use common::*;
use kfind_doctext::{BODY_LEVEL, Error, Format, Limits, Para, extract};
use std::io::Cursor;
use std::time::{Duration, Instant};

fn run(format: Format, bytes: Vec<u8>) -> Result<Vec<Para>, Error> {
    extract(format, Cursor::new(bytes), &Limits::default())
}

fn lv(paras: &[Para]) -> Vec<(u8, &str)> {
    paras.iter().map(|p| (p.lv, p.t.as_str())).collect()
}

fn locs(paras: &[Para]) -> Vec<Option<&str>> {
    paras.iter().map(|p| p.loc.as_deref()).collect()
}

#[test]
fn formats_are_chosen_by_extension() {
    for (name, f) in [("a.rtf", Format::Rtf), ("a.ODT", Format::Odt), ("a.ott", Format::Odt), ("a.html", Format::Html), ("a.htm", Format::Html), ("a.xhtml", Format::Html), ("a.epub", Format::Epub)] {
        assert_eq!(Format::from_path(std::path::Path::new(name)), Some(f), "{name}");
        assert!(!f.binary());
        assert!(Format::ALL.contains(&f));
    }
    assert!(Format::Rtf.whole_text() && Format::Html.whole_text() && !Format::Odt.whole_text() && !Format::Epub.whole_text());
}

// ---------------- RTF ----------------

#[test]
fn rtf_text_codepages_styles_tables_and_pages() {
    // 스타일 표: s1 = heading 1, s2 = 제목 2(outlinelvl 1), s3 = Title. 글꼴 f1 은 CP949(fcharset 129).
    let rtf = format!(
        r#"{{\rtf1\ansi\ansicpg1252\deff0{{\fonttbl{{\f0\fswiss Arial;}}{{\f1\fcharset129 Batang;}}}}{{\colortbl;\red0\green0\blue0;}}
{{\stylesheet{{\s0 Normal;}}{{\s1\outlinelvl0 heading 1;}}{{\s2 {h2};}}{{\s3 Title;}}}}
{{\info{{\title 정보 제목은 본문이 아님}}{{\author x}}}}
{{\*\generator 합성;}}
\pard\s3 {title}\par
\pard\s1 {ch}\par
\pard\s2 {sec}\par
\pard\f1 \'b0\'f8\'bf\'b5\'c1\'d6\'c2\'f7\'c0\'e5 33\'b0\'b3\'bc\'d2\par
\pard {bullet}\tab {tabbed}\par
\pard\intbl {c1}\cell {c2}\cell\row
\pard {field}{{\field{{\*\fldinst HYPERLINK "http://x"}}{{\fldrslt {link}}}}}\par
\page
\pard {after}{{\pict\pngblip 89504e47}}{{\*\shppict x}}\par
\pard\outlinelvl2 {item}\par
\pard \uc1\u54616?\u52380?\bin4 \{{}}x {end}\par}}"#,
        h2 = rtf_text("제목 2"),
        title = rtf_text("하천 정비 사업 보고"),
        ch = rtf_text("사업 개요"),
        sec = rtf_text("세부 추진 내용"),
        bullet = rtf_text("□ 제방 보강"),
        tabbed = rtf_text("공사 착수"),
        c1 = rtf_text("1. 구간"),
        c2 = rtf_text("길이"),
        field = rtf_text("링크:"),
        link = rtf_text("누리집"),
        after = rtf_text("둘째 쪽 본문이다."),
        item = rtf_text("개요 셋째 수준"),
        end = rtf_text("끝"),
    );
    let paras = run(Format::Rtf, rtf.into_bytes()).unwrap();
    assert_eq!(
        lv(&paras),
        vec![
            (0, "하천 정비 사업 보고"),
            (1, "사업 개요"),
            (2, "세부 추진 내용"),
            (BODY_LEVEL, "공영주차장 33개소"),
            (4, "□ 제방 보강 공사 착수"),
            (BODY_LEVEL, "1. 구간"),
            (BODY_LEVEL, "길이"),
            (BODY_LEVEL, "링크:누리집"),
            (BODY_LEVEL, "둘째 쪽 본문이다."),
            (3, "개요 셋째 수준"),
            (BODY_LEVEL, "하천 끝"),
        ]
    );
    let l = locs(&paras);
    assert_eq!(l[0], Some("1쪽"));
    assert_eq!(l[8], Some("2쪽"));
    assert!(paras.iter().enumerate().all(|(i, p)| p.p == i as u32));
    // 쪽 나누기가 없으면 위치를 붙이지 않는다.
    let plain = run(Format::Rtf, rtf_paras(&["제목", "본문 하나"])).unwrap();
    assert_eq!(locs(&plain), vec![None, None]);
    assert_eq!(lv(&plain), vec![(0, "제목"), (BODY_LEVEL, "본문 하나")]);
}

#[test]
fn rtf_malicious_inputs_are_bounded() {
    let deep = format!("{{\\rtf1 {}x{}}}", "{".repeat(100_000), "}".repeat(100_000));
    assert!(matches!(run(Format::Rtf, deep.into_bytes()), Err(Error::Broken(_))));
    // \bin 길이 거짓말(남은 길이보다 큼), \uc 큰 값, 닫히지 않은 묶음, 깨진 \'
    for bad in [
        r"{\rtf1 앞\bin999999999 뒤".to_string(),
        r"{\rtf1 \uc99999999\u54616 가나다라\par}".to_string(),
        r"{\rtf1 {{{{ 닫히지 않음".to_string(),
        r"{\rtf1 \'zz\'1 \u-99999999999 \u99999999999 끝\par}".to_string(),
        format!(r"{{\rtf1 {}\par}}", r"\aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa123456789012345 ".repeat(1000)),
    ] {
        let _ = run(Format::Rtf, bad.into_bytes());
    }
    assert_eq!(run(Format::Rtf, b"not rtf".to_vec()).unwrap_err().code(), "not_document");
    // 무작위 바이트 200회(머리만 RTF): 패닉 없이 끝난다.
    let mut s = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..200 {
        let mut b = b"{\\rtf1 ".to_vec();
        for _ in 0..(s % 2000) {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let tokens = b"{}\\'u0123456789 abcxyz\r\n";
            b.push(tokens[(s % tokens.len() as u64) as usize]);
        }
        let _ = run(Format::Rtf, b);
    }
    // 크기·시간 상한.
    let small = Limits { max_total_bytes: 100, ..Limits::default() };
    assert!(matches!(extract(Format::Rtf, Cursor::new(rtf_paras(&["가"; 50])), &small), Err(Error::TooLarge(_))));
    let slow = Limits { time: Duration::ZERO, ..Limits::default() };
    let big = rtf_paras(&vec!["본문 문장이다."; 20_000]);
    assert!(matches!(extract(Format::Rtf, Cursor::new(big), &slow), Err(Error::Timeout)));
}

// ---------------- ODT ----------------

#[test]
fn odt_headings_title_tables_spaces_pages_and_skips() {
    let body = r#"<text:p text:style-name="Title">하천 정비 사업 보고</text:p>
<text:h text:outline-level="1">사업 개요</text:h>
<text:h text:outline-level="2">세부<text:s text:c="3"/>추진<text:tab/>내용</text:h>
<text:p>□ 제방 보강<office:annotation><text:p>메모는 본문이 아님</text:p></office:annotation> 공사</text:p>
<text:soft-page-break/>
<table:table><table:table-row><table:table-cell><text:p>1. 구간</text:p></table:table-cell><table:table-cell><text:p>길이</text:p></table:table-cell></table:table-row></table:table>
<text:p>둘째 쪽 본문<text:note><text:note-citation>1</text:note-citation><text:note-body><text:p>각주 내용</text:p></text:note-body></text:note>이다.</text:p>
<text:tracked-changes><text:changed-region><text:deletion><text:p>지운 글</text:p></text:deletion></text:changed-region></text:tracked-changes>
<text:h text:outline-level="7">깊은 제목</text:h>"#;
    let paras = run(Format::Odt, odt(body, "")).unwrap();
    assert_eq!(
        lv(&paras),
        vec![
            (0, "하천 정비 사업 보고"),
            (1, "사업 개요"),
            (2, "세부 추진 내용"),
            (4, "□ 제방 보강 공사"),
            (BODY_LEVEL, "1. 구간"),
            (BODY_LEVEL, "길이"),
            (BODY_LEVEL, "각주 내용"),
            (BODY_LEVEL, "둘째 쪽 본문이다."),
            (3, "깊은 제목"),
        ]
    );
    assert_eq!(locs(&paras), vec![Some("1쪽"), Some("1쪽"), Some("1쪽"), Some("1쪽"), Some("2쪽"), Some("2쪽"), Some("2쪽"), Some("2쪽"), Some("2쪽")]);
    // 쪽 나눔이 없으면 위치 없음, 첫 문단은 제목 규칙.
    let plain = run(Format::Odt, odt(&[odt_p("합성 문서"), odt_p("○ 항목")].concat(), "")).unwrap();
    assert_eq!(lv(&plain), vec![(0, "합성 문서"), (5, "○ 항목")]);
    assert_eq!(locs(&plain), vec![None, None]);
}

#[test]
fn odt_encrypted_wrong_and_malicious() {
    let enc = odt(&odt_p("x"), r#"<manifest:encryption-data manifest:checksum-type="SHA1"/>"#);
    assert!(matches!(run(Format::Odt, enc), Err(Error::Encrypted)));
    let wrong = zip_of(&[("mimetype", b"application/vnd.oasis.opendocument.spreadsheet"), ("content.xml", b"<a/>")]);
    assert_eq!(run(Format::Odt, wrong).unwrap_err().code(), "not_document");
    assert_eq!(run(Format::Odt, zip_of(&[("x.txt", b"x")])).unwrap_err().code(), "not_document");
    // DTD·외부 개체는 읽지 않는다.
    let xxe = br#"<?xml version="1.0"?><!DOCTYPE x [<!ENTITY e SYSTEM "file:///c:/windows/win.ini">]><office:document-content><text:p>&e;</text:p></office:document-content>"#;
    assert_eq!(run(Format::Odt, zip_of(&[("content.xml", xxe)])).unwrap_err().code(), "broken");
    // 깊은 중첩·경로 탈출.
    let deep = format!("{}{}", "<text:span>".repeat(10_000), "</text:span>".repeat(10_000));
    assert_eq!(run(Format::Odt, odt(&format!("<text:p>{deep}</text:p>"), "")).unwrap_err().code(), "broken");
    assert_eq!(run(Format::Odt, zip_of(&[("../content.xml", b"<a/>")])).unwrap_err().code(), "unsafe");
}

// ---------------- HTML ----------------

#[test]
fn html_title_headings_lists_tables_and_skipped_parts() {
    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><title>하천 정비 사업 보고</title>
<style>p { color: red } </p></style><script>var s = "<p>스크립트</p>";</script></head>
<body><!-- 주석 <p>안 읽음</p> --><h1>사업 개요</h1><h2>세부 추진 내용</h2><h4>넷째 제목</h4>
<p>□ 제방&nbsp;보강 &amp; 공사 <b>착수</b></p><ul><li>- 1단계 설계</li><li>일반 항목</li></ul>
<table><tr><td>1. 구간</td><td>길이</td></tr></table>
<p>첫 줄<br>둘째 줄</p><div>a &lt; b 이고 a < b 이다 &#54620;&#xAE00;</div><pre>줄 하나
줄 둘</pre><noscript>안 읽음</noscript><svg><text>그림 글</text></svg></body></html>"#;
    let paras = run(Format::Html, html.as_bytes().to_vec()).unwrap();
    assert_eq!(
        lv(&paras),
        vec![
            (0, "하천 정비 사업 보고"),
            (1, "사업 개요"),
            (2, "세부 추진 내용"),
            (3, "넷째 제목"),
            (4, "□ 제방 보강 & 공사 착수"),
            (6, "- 1단계 설계"),
            (BODY_LEVEL, "일반 항목"),
            (BODY_LEVEL, "1. 구간"),
            (BODY_LEVEL, "길이"),
            (BODY_LEVEL, "첫 줄"),
            (BODY_LEVEL, "둘째 줄"),
            (BODY_LEVEL, "a < b 이고 a < b 이다 한글"),
            (BODY_LEVEL, "줄 하나"),
            (BODY_LEVEL, "줄 둘"),
        ]
    );
    assert!(locs(&paras).iter().all(Option::is_none));
    // <title> 이 없으면 첫 h1 이 문서 제목, 그 뒤 h1 은 장.
    let paras = run(Format::Html, "<html><body><h1>합성 문서</h1><h1>제1장 총칙</h1><p>본문</p></body></html>".as_bytes().to_vec()).unwrap();
    assert_eq!(lv(&paras), vec![(0, "합성 문서"), (1, "제1장 총칙"), (BODY_LEVEL, "본문")]);
}

#[test]
fn html_cp949_and_wrong_or_malicious_inputs() {
    // EUC-KR(CP949) 바이트: "공영주차장".
    let mut bytes = b"<html><head><meta charset=\"euc-kr\"></head><body><p>".to_vec();
    bytes.extend_from_slice(&[0xb0, 0xf8, 0xbf, 0xb5, 0xc1, 0xd6, 0xc2, 0xf7, 0xc0, 0xe5]);
    bytes.extend_from_slice(b"</p></body></html>");
    assert_eq!(lv(&run(Format::Html, bytes).unwrap()), vec![(0, "공영주차장")]);
    assert_eq!(run(Format::Html, b"just text without tags".to_vec()).unwrap_err().code(), "not_document");
    assert_eq!(run(Format::Html, b"<html>\0\0\0".to_vec()).unwrap_err().code(), "not_document");
    for bad in [
        format!("<html><body>{}끝</body></html>", "<div>".repeat(200_000)),
        "<html><body><!-- 닫히지 않은 주석 <p>x</p>".to_string(),
        format!("<html><body><p {}>속성</p>", "a=\"".repeat(10_000)),
        format!("<html><body><p>{}</p>", "&#x110000;&#;&#xZZ;&amp".repeat(10_000)),
        "<html><body><script>끝나지 않는 스크립트".to_string(),
        "<html><body><p>< <1 <> </> <!x <?y".to_string(),
    ] {
        let t = Instant::now();
        let _ = run(Format::Html, bad.into_bytes());
        assert!(t.elapsed() < Duration::from_secs(5));
    }
    let slow = Limits { time: Duration::ZERO, ..Limits::default() };
    let big = html_paras(&vec!["본문 문장이다."; 20_000]);
    assert!(matches!(extract(Format::Html, Cursor::new(big), &slow), Err(Error::Timeout)));
    let small = Limits { max_total_bytes: 64, ..Limits::default() };
    assert!(matches!(extract(Format::Html, Cursor::new(html_paras(&["가"; 50])), &small), Err(Error::TooLarge(_))));
}

// ---------------- EPUB ----------------

#[test]
fn epub_spine_order_title_chapters_and_locations() {
    let ch0 = "<h1>제1장 시작</h1><p>□ 첫 장 본문</p><table><tr><td>1. 칸</td></tr></table>";
    let ch1 = "<h2>둘째 장 절</h2><p>둘째 장 &amp; 본문</p>";
    let paras = run(Format::Epub, epub(Some("합성 전자책"), &[ch0, ch1], &[])).unwrap();
    assert_eq!(
        lv(&paras),
        vec![(0, "합성 전자책"), (1, "제1장 시작"), (4, "□ 첫 장 본문"), (BODY_LEVEL, "1. 칸"), (2, "둘째 장 절"), (BODY_LEVEL, "둘째 장 & 본문")]
    );
    assert_eq!(locs(&paras), vec![None, Some("1장"), Some("1장"), Some("1장"), Some("2장"), Some("2장")]);
    // 책 제목이 없으면 첫 장 첫 문단이 제목 규칙을 받는다(장 안 <title> 은 내지 않음).
    let paras = run(Format::Epub, epub(None, &["<p>합성 문서</p><p>본문이다.</p>"], &[])).unwrap();
    assert_eq!(lv(&paras), vec![(0, "합성 문서"), (BODY_LEVEL, "본문이다.")]);
}

#[test]
fn epub_drm_encryption_and_malicious_packages() {
    // 글꼴만 가린 encryption.xml 은 읽고, 장 본문이 암호화로 적혀 있으면 암호.
    let fonts = br#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:CipherData><enc:CipherReference URI="OEBPS/fonts/a.otf"/></enc:CipherData></enc:EncryptedData></encryption>"#;
    assert!(run(Format::Epub, epub(Some("책"), &["<p>본문</p>"], &[("META-INF/encryption.xml", fonts)])).is_ok());
    let chapter = br#"<encryption xmlns:enc="http://www.w3.org/2001/04/xmlenc#"><enc:EncryptedData><enc:CipherData><enc:CipherReference URI="OEBPS/Text/ch%200.xhtml"/></enc:CipherData></enc:EncryptedData></encryption>"#;
    assert!(matches!(run(Format::Epub, epub(Some("책"), &["<p>본문</p>"], &[("META-INF/encryption.xml", chapter)])), Err(Error::Encrypted)));
    assert!(matches!(run(Format::Epub, epub(Some("책"), &["<p>본문</p>"], &[("META-INF/rights.xml", b"<rights/>")])), Err(Error::Encrypted)));
    let container = br#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;
    let pkg = |opf: &[u8]| zip_of(&[("mimetype", b"application/epub+zip"), ("META-INF/container.xml", container), ("OEBPS/content.opf", opf), ("OEBPS/a.xhtml", b"<p>x</p>")]);
    // OPF 의 DTD·외부 개체.
    let xxe = br#"<?xml version="1.0"?><!DOCTYPE p [<!ENTITY e SYSTEM "file:///c:/windows/win.ini">]><package><metadata><title>&e;</title></metadata></package>"#;
    assert_eq!(run(Format::Epub, pkg(xxe)).unwrap_err().code(), "broken");
    // 장 경로가 묶음 밖을 가리키면 건너뛴다(남는 장이 없으면 문서 아님).
    let escape = br#"<package><manifest><item id="a" href="../../../windows/win.ini" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#;
    assert_eq!(run(Format::Epub, pkg(escape)).unwrap_err().code(), "not_document");
    // 장 수 폭탄.
    let many: String = (0..2000).map(|_| r#"<itemref idref="a"/>"#).collect();
    let bomb = format!(r#"<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine>{many}</spine></package>"#);
    assert!(matches!(run(Format::Epub, pkg(bomb.as_bytes())), Err(Error::TooLarge(_))));
    // 같은 장을 여러 번 가리키면 한 번만 읽는다.
    let twice = br#"<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/><itemref idref="a"/><itemref idref="missing"/></spine></package>"#;
    assert_eq!(lv(&run(Format::Epub, pkg(twice)).unwrap()), vec![(0, "x")]);
    // container 없음·mimetype 다름·깨진 zip.
    assert_eq!(run(Format::Epub, zip_of(&[("mimetype", b"application/epub+zip")])).unwrap_err().code(), "not_document");
    assert_eq!(run(Format::Epub, zip_of(&[("mimetype", b"text/plain"), ("META-INF/container.xml", container)])).unwrap_err().code(), "not_document");
    assert_eq!(run(Format::Epub, b"PK\x03\x04 broken".to_vec()).unwrap_err().code(), "broken");
}
