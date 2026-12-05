//! MONGSPLIT2: HWPX 밖 형식(DOCX·XLSX·PPTX·TXT·MD)과 HWPX 개요 수준 위계, 형식 고르기·쉬운 이유 글.
//! 합성 문서만 쓴다(실제 사용자 문서 없음).
mod common;
use common::*;
use kfind_doctext::{BODY_LEVEL, Error, Format, Limits, Para, extract, extract_path};
use std::io::Cursor;

fn lv(paras: &[Para]) -> Vec<(u8, &str)> {
    paras.iter().map(|p| (p.lv, p.t.as_str())).collect()
}

fn run(format: Format, bytes: Vec<u8>) -> Vec<Para> {
    extract(format, Cursor::new(bytes), &Limits::default()).unwrap()
}

#[test]
fn hwpx_outline_level_from_header_wins_over_text_rules() {
    let paras = run(Format::Hwpx, hwpx_with_outline());
    assert_eq!(lv(&paras), vec![(0, "개요 시험 문서"), (1, "사업 개요"), (2, "추진 일정"), (BODY_LEVEL, "본문 문장이다.")]);
}

#[test]
fn docx_styles_outline_and_tables() {
    let paras = run(Format::Docx, docx());
    assert_eq!(
        lv(&paras),
        vec![
            (0, "하천 정비 사업 보고"),
            (1, "사업 개요"),
            (2, "세부 추진 내용"),
            (4, "□ 제방 보강 공사 착수"),
            (BODY_LEVEL, "둑 높이를 1.5m 올린다."),
            (BODY_LEVEL, "1. 구간"),
            (BODY_LEVEL, "길이"),
            (3, "직접 지정한 개요"),
        ]
    );
    assert!(paras.iter().enumerate().all(|(i, p)| p.p == i as u32));
}

#[test]
fn xlsx_sheets_rows_and_locations() {
    let paras = run(Format::Xlsx, xlsx());
    let got: Vec<_> = paras.iter().map(|p| (p.lv, p.t.as_str(), p.loc.as_deref())).collect();
    assert_eq!(
        got,
        vec![
            (1, "예산", Some("예산")),
            (BODY_LEVEL, "사업명 예산액", Some("예산 1행")),
            (BODY_LEVEL, "도로 포장 1500", Some("예산 2행")),
            (1, "인원", Some("인원")),
            (BODY_LEVEL, "현장 인력 배치 계산 결과", Some("인원 4행")),
        ]
    );
}

#[test]
fn pptx_titles_body_tables_in_slide_order() {
    let paras = run(Format::Pptx, pptx());
    let got: Vec<_> = paras.iter().map(|p| (p.lv, p.t.as_str(), p.loc.as_deref())).collect();
    assert_eq!(
        got,
        vec![
            (0, "스마트 가로등 도입 계획", Some("슬라이드 1")),
            (BODY_LEVEL, "시설관리과", Some("슬라이드 1")),
            (1, "추진 일정", Some("슬라이드 2")),
            (5, "○ 시범 설치 30개소", Some("슬라이드 2")),
            (BODY_LEVEL, "야간 조도를 측정한다.", Some("슬라이드 2")),
            (BODY_LEVEL, "1. 설치 구간", Some("슬라이드 2")),
        ]
    );
}

#[test]
fn text_encodings_and_markdown_headings() {
    let text = "주간 업무 보고\n\n□ 민원 처리 현황\n○ 접수 12건\r\n일반 문장이다.\n";
    let utf8 = run(Format::Txt, text.as_bytes().to_vec());
    assert_eq!(lv(&utf8), vec![(0, "주간 업무 보고"), (4, "□ 민원 처리 현황"), (5, "○ 접수 12건"), (BODY_LEVEL, "일반 문장이다.")]);
    let mut bom = vec![0xEF, 0xBB, 0xBF];
    bom.extend(text.as_bytes());
    assert_eq!(lv(&run(Format::Txt, bom)), lv(&utf8));
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    assert_eq!(lv(&run(Format::Txt, utf16)), lv(&utf8));
    // CP949(옛 한글 글 파일): '가나' = B0 A1 B3 AA.
    let cp949 = vec![0xB0, 0xA1, 0xB3, 0xAA, b' ', b'a', b'\n'];
    assert_eq!(run(Format::Txt, cp949)[0].t, "가나 a");
    let md = "# 사업 안내서\n\n## 신청 방법\n\n### 서류\n\n- 신청서 1부\n\n본문 설명이다.\n\n# 두 번째 장\n";
    assert_eq!(
        lv(&run(Format::Md, md.as_bytes().to_vec())),
        vec![(0, "사업 안내서"), (2, "신청 방법"), (3, "서류"), (6, "- 신청서 1부"), (BODY_LEVEL, "본문 설명이다."), (1, "두 번째 장")]
    );
    // NUL 이 섞인 글은 글 파일이 아니다.
    assert!(matches!(extract(Format::Txt, Cursor::new(b"ab\0\0cd".to_vec()), &Limits::default()), Err(Error::NotDocument(_))));
}

#[test]
fn format_from_extension_and_plain_reasons() {
    assert_eq!(Format::from_path("C:\\x\\보고.HWPX".as_ref()), Some(Format::Hwpx));
    assert_eq!(Format::from_path("a.docx".as_ref()), Some(Format::Docx));
    assert_eq!(Format::from_path("a.md".as_ref()), Some(Format::Md));
    assert_eq!(Format::from_path("a.markdown".as_ref()), Some(Format::Md));
    // MONGSPLIT3: HWP 5.0·PDF 지원(바뀐 기대값: 2단계까지는 None).
    assert_eq!(Format::from_path("a.hwp".as_ref()), Some(Format::Hwp));
    assert_eq!(Format::from_path("a.pdf".as_ref()), Some(Format::Pdf));
    assert_eq!(Format::from_path("a.doc".as_ref()), None);
    // 이유 글은 사용자에게 보일 쉬운 말이다.
    for e in [
        Error::Locked,
        Error::Encrypted,
        Error::CloudOnly,
        Error::TooLarge("섹션 크기"),
        Error::Timeout,
        Error::Zip("x".into()),
        Error::Broken("OLE: FAT 사슬".into()),
        Error::Distribution,
        Error::ImageOnly,
        Error::Unsupported("옛 판"),
        Error::Crashed("exit 3".into()),
    ] {
        let r = e.reason();
        assert!(!r.is_empty() && !r.contains("zip") && !r.contains("XML") && !r.contains("OLE") && !r.contains("exit"), "{r}");
        // 자식 프로세스 응답(code)으로 되살려도 같은 상태 이름.
        assert_eq!(Error::from_code(e.code(), "x").code(), e.code(), "{e:?}");
    }
    assert!(Error::Locked.retryable() && !Error::Encrypted.retryable());
}

#[test]
fn extract_path_reads_files_and_reports_missing() {
    let dir = std::env::temp_dir().join(format!("mongsplit2-doctext-path-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("하천 보고.docx");
    std::fs::write(&path, docx()).unwrap();
    assert_eq!(extract_path(&path, &Limits::default()).unwrap()[1].t, "사업 개요");
    assert!(matches!(extract_path(&dir.join("없음.docx"), &Limits::default()), Err(Error::Io(_))));
    let _ = std::fs::remove_dir_all(&dir);
}
