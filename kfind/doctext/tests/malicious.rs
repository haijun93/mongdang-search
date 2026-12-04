//! MONGSPLIT2: 악성·깨진 입력(깨진 zip, 압축 폭탄, 거대 XML, 깊은 중첩, DTD·외부 개체, 경로 탈출 항목, 암호 문서,
//! 시간 상한). 모두 오류로 거절하고, 프로세스를 멈추거나 디스크에 쓰지 않는다. 합성 바이트만 쓴다.
mod common;
use common::*;
use kfind_doctext::{Error, Format, Limits, extract};
use std::io::Cursor;
use std::time::Duration;

fn run(format: Format, bytes: Vec<u8>, limits: &Limits) -> Result<Vec<kfind_doctext::Para>, Error> {
    extract(format, Cursor::new(bytes), limits)
}

#[test]
fn broken_and_truncated_zips_are_rejected() {
    for f in [Format::Hwpx, Format::Docx, Format::Xlsx, Format::Pptx] {
        assert!(matches!(run(f, b"PK\x03\x04garbage".to_vec(), &Limits::default()), Err(Error::Zip(_))), "{f:?}");
        let mut cut = docx();
        cut.truncate(cut.len() / 2);
        assert!(run(f, cut, &Limits::default()).is_err(), "{f:?} 잘린 zip");
    }
    // 압축된 바이트를 망가뜨린 항목.
    let mut bad = zip_of(&[("word/document.xml", "<w:document>".repeat(200).as_bytes())]);
    let mid = bad.len() / 3;
    for b in &mut bad[mid..mid + 16] {
        *b ^= 0x5A;
    }
    assert!(run(Format::Docx, bad, &Limits::default()).is_err());
}

#[test]
fn zip_bomb_stops_at_the_decompressed_limit() {
    // 0 으로 채운 65MB 섹션: 압축하면 몇십 KB. 기본 상한(섹션 64MB)에서 실제 풀린 양으로 멈춘다.
    let mut xml = b"<hs:sec><hp:p><hp:run><hp:t>".to_vec();
    xml.resize(65 << 20, b' ');
    let bomb = zip_of(&[("Contents/section0.xml", &xml)]);
    assert!(bomb.len() < 1 << 20, "압축 폭탄 크기 {}", bomb.len());
    drop(xml);
    assert!(matches!(run(Format::Hwpx, bomb, &Limits::default()), Err(Error::TooLarge(_))));
    // 머리에 적힌 크기를 속여도 실제 풀린 양으로 자른다: 작은 상한으로 확인.
    let small = Limits { max_entry_bytes: 4096, ..Limits::default() };
    let body = section(&p(&"가".repeat(5000)));
    assert!(matches!(run(Format::Hwpx, hwpx(&[body]), &small), Err(Error::TooLarge(_))));
    // 문서 전체 합 상한.
    let total = Limits { max_total_bytes: 3000, ..Limits::default() };
    let s = section(&p(&"나".repeat(400)));
    assert!(matches!(run(Format::Hwpx, hwpx(&[s.clone(), s.clone(), s]), &total), Err(Error::TooLarge(_))));
}

#[test]
fn too_many_entries_are_refused_before_reading_the_directory() {
    let names: Vec<String> = (0..300).map(|i| format!("x/{i}.bin")).collect();
    let entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
    let limits = Limits { max_entries: 100, ..Limits::default() };
    assert!(matches!(run(Format::Docx, zip_of(&entries), &limits), Err(Error::TooLarge(_))));
}

#[test]
fn huge_xml_text_and_deep_nesting_are_bounded() {
    let small = Limits { max_entry_bytes: 1 << 20, ..Limits::default() };
    let giant = format!("<w:document><w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:body></w:document>", "다".repeat(400_000));
    assert!(matches!(run(Format::Docx, zip_of(&[("word/document.xml", giant.as_bytes())]), &small), Err(Error::TooLarge(_))));
    let deep = format!("<w:document>{}{}</w:document>", "<w:x>".repeat(5000), "</w:x>".repeat(5000));
    assert!(matches!(run(Format::Docx, zip_of(&[("word/document.xml", deep.as_bytes())]), &Limits::default()), Err(Error::Xml(_))));
    // 문단 수 상한.
    let many = Limits { max_paras: 10, ..Limits::default() };
    let body: String = (0..20).map(|i| p(&format!("문단 {i}"))).collect();
    assert!(matches!(run(Format::Hwpx, hwpx(&[section(&body)]), &many), Err(Error::TooLarge(_))));
    // 글 파일 크기 상한.
    let text = Limits { max_total_bytes: 100, ..Limits::default() };
    assert!(matches!(run(Format::Txt, vec![b'a'; 200], &text), Err(Error::TooLarge(_))));
}

#[test]
fn dtd_and_external_entities_are_refused() {
    // 외부 개체(XXE)와 개체 폭탄(billion laughs): DTD 가 있으면 읽지 않고 거절한다.
    let xxe = r#"<?xml version="1.0"?><!DOCTYPE w [<!ENTITY x SYSTEM "file:///C:/Windows/win.ini">]><w:document><w:body><w:p><w:r><w:t>&x;</w:t></w:r></w:p></w:body></w:document>"#;
    let laughs = r#"<?xml version="1.0"?><!DOCTYPE l [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">]><hs:sec><hp:p><hp:run><hp:t>&b;</hp:t></hp:run></hp:p></hs:sec>"#;
    match run(Format::Docx, zip_of(&[("word/document.xml", xxe.as_bytes())]), &Limits::default()) {
        Err(Error::Xml(m)) => assert!(m.contains("DTD"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(run(Format::Hwpx, zip_of(&[("Contents/section0.xml", laughs.as_bytes())]), &Limits::default()), Err(Error::Xml(_))));
    // DTD 없이 정의 안 된 개체를 쓰면 글에 넣지 않는다(풀지 않음).
    let undefined = r#"<w:document><w:body><w:p><w:r><w:t>앞&x;뒤 &amp; &#44032;</w:t></w:r></w:p></w:body></w:document>"#;
    let paras = run(Format::Docx, zip_of(&[("word/document.xml", undefined.as_bytes())]), &Limits::default()).unwrap();
    assert_eq!(paras[0].t, "앞뒤 & 가");
}

#[test]
fn path_escape_entries_are_refused_and_nothing_is_written() {
    let dir = std::env::temp_dir().join(format!("mongsplit2-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("cwd")).unwrap();
    let ok = section(&p("정상 문단"));
    for evil in ["../../escape.txt", "..\\escape.txt", "/abs/escape.txt", "C:/escape.txt", "Contents/../../escape.txt"] {
        let bytes = zip_of(&[("Contents/section0.xml", ok.as_bytes()), (evil, b"x")]);
        match run(Format::Hwpx, bytes, &Limits::default()) {
            Err(Error::Unsafe(m)) => assert!(m.contains("경로"), "{m}"),
            other => panic!("{evil}: {other:?}"),
        }
    }
    assert!(!dir.join("escape.txt").exists() && !std::path::Path::new("escape.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn encrypted_documents_are_named_as_such() {
    // 암호 걸린 OOXML 은 OLE 복합 문서(D0 CF 11 E0)로 저장된다.
    let mut ole = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    ole.resize(4096, 0);
    for f in [Format::Docx, Format::Xlsx, Format::Pptx, Format::Hwpx] {
        assert!(matches!(run(f, ole.clone(), &Limits::default()), Err(Error::Encrypted)), "{f:?}");
    }
    // 암호 HWPX: manifest 에 암호화 정보가 있다.
    let manifest = r#"<odf:manifest xmlns:odf="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0"><odf:file-entry odf:full-path="Contents/section0.xml"><odf:encryption-data odf:checksum-type="SHA1"/></odf:file-entry></odf:manifest>"#;
    let bytes = zip_of(&[("META-INF/manifest.xml", manifest.as_bytes()), ("Contents/section0.xml", b"\x01\x02\x03garbage")]);
    assert!(matches!(run(Format::Hwpx, bytes, &Limits::default()), Err(Error::Encrypted)));
}

#[test]
fn time_limit_is_enforced() {
    let fast = Limits { time: Duration::ZERO, ..Limits::default() };
    let body: String = (0..5000).map(|i| p(&format!("문단 {i}"))).collect();
    assert!(matches!(run(Format::Hwpx, hwpx(&[section(&body)]), &fast), Err(Error::Timeout)));
}
