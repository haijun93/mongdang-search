//! MONGSPLIT3: HWP 5.0·PDF 본문·위계(합성 문서만). 실제 사용자 문서를 쓰지 않는다.
use kfind_doctext::synth::{self, HwpItem, HwpOptions, PdfOptions, line, p};
use kfind_doctext::{Error, Format, Limits, Para, extract};
use std::io::Cursor;

fn run(format: Format, bytes: Vec<u8>) -> Result<Vec<Para>, Error> {
    extract(format, Cursor::new(bytes), &Limits::default())
}

fn pairs(paras: &[Para]) -> Vec<(u8, &str)> {
    paras.iter().map(|p| (p.lv, p.t.as_str())).collect()
}

#[test]
fn hwp_paragraphs_outline_levels_and_tables() {
    let paras = run(Format::Hwp, synth::hwp_plan_document()).unwrap();
    assert_eq!(
        pairs(&paras),
        vec![
            (0, "2026년 하천 정비 기본계획"),
            (1, "사업 개요"),
            (2, "추진 배경"),
            (3, "가. 정비 대상"),
            (4, "□ 제방 보강 필요"),
            (5, "○ 노후 제방 12개소"),
            (6, "- 침식 구간 3.2km"),
            (7, "※ 2026년 9월 조사"),
            (8, "둑 높이를 1.5m 올리고 배수문을 고친다."),
            (8, "구간"),
            (8, "길이"),
            (8, "1. 상류"),
            (8, "번호 문단은 개요가 아니다"),
            (1, "추진 계획"),
            (3, "세부 일정"),
        ]
    );
    // 문단 번호는 0부터 차례로(빈 문단·표를 품은 문단은 번호 없음), 위치 꼬리표 없음(문단 번호로 보임).
    assert!(paras.iter().enumerate().all(|(i, p)| p.p == i as u32 && p.loc.is_none()));
}

#[test]
fn hwp_uncompressed_and_regular_sectors_read_the_same() {
    let items = vec![p(0, "회의 결과"), p(0, "노선 개편 초안을 검토하였다."), p(1, "향후 계획")];
    let a = run(Format::Hwp, synth::hwp(&[items.clone()], &HwpOptions::default())).unwrap();
    let plain = HwpOptions { compressed: false, small_mini: false, ..HwpOptions::default() };
    let b = run(Format::Hwp, synth::hwp(&[items.clone()], &plain)).unwrap();
    assert_eq!(a, b);
    assert_eq!(pairs(&a), vec![(0, "회의 결과"), (8, "노선 개편 초안을 검토하였다."), (1, "향후 계획")]);
    // 긴 구역(미니 스트림 기준 4096 바이트를 넘음, 확장 크기 레코드).
    let long = "가나다라마바사 ".repeat(400);
    let big = run(Format::Hwp, synth::hwp(&[vec![p(0, "제목"), p(0, &long)]], &plain)).unwrap();
    assert_eq!(big[1].t, long.trim());
    // 구역 순서는 번호 순(Section10 이 Section2 뒤).
    let secs: Vec<Vec<HwpItem>> = (0..12).map(|i| vec![p(0, &format!("구역 {i} 본문입니다."))]).collect();
    let many = run(Format::Hwp, synth::hwp(&secs, &HwpOptions::default())).unwrap();
    let order: Vec<&str> = many.iter().map(|p| p.t.as_str()).collect();
    assert_eq!(order[10], "구역 10 본문입니다.");
    assert_eq!(order[2], "구역 2 본문입니다.");
}

#[test]
fn hwp_encrypted_distribution_and_wrong_contents_have_reasons() {
    let enc = synth::hwp(&[vec![p(0, "비밀")]], &HwpOptions { extra_props: 2, ..HwpOptions::default() });
    let e = run(Format::Hwp, enc).unwrap_err();
    assert!(matches!(e, Error::Encrypted), "{e:?}");
    assert_eq!(e.reason(), "암호가 걸린 문서라 본문을 읽지 않았습니다");
    let dist = synth::hwp(&[vec![p(0, "배포")]], &HwpOptions { extra_props: 4, ..HwpOptions::default() });
    let e = run(Format::Hwp, dist).unwrap_err();
    assert!(matches!(e, Error::Distribution));
    assert_eq!(e.code(), "distribution");
    assert!(e.reason().contains("배포용"));
    // 판 3.0(옛 형식) → 지원 안 함.
    let old = synth::hwp(&[vec![p(0, "옛 문서")]], &HwpOptions { version: 0x0300_0000, ..HwpOptions::default() });
    assert_eq!(run(Format::Hwp, old).unwrap_err().code(), "unsupported");
    // OLE 인데 HWP 가 아님(옛 Word 등) / 암호 OOXML(EncryptedPackage).
    let doc = synth::ole(&[("WordDocument", b"xx")], true);
    assert_eq!(run(Format::Hwp, doc).unwrap_err().code(), "not_document");
    let ooxml = synth::ole(&[("EncryptedPackage", b"xx"), ("EncryptionInfo", b"yy")], true);
    assert!(matches!(run(Format::Hwp, ooxml), Err(Error::Encrypted)));
    // HWPX(zip)를 .hwp 로 저장한 것.
    assert_eq!(run(Format::Hwp, b"PK\x03\x04 not ole".to_vec()).unwrap_err().code(), "not_document");
}

#[test]
fn pdf_text_lines_paragraphs_size_levels_and_pages() {
    for opts in [
        PdfOptions::default(),
        PdfOptions { compress: true, ..PdfOptions::default() },
        PdfOptions { compress: true, object_stream: true, ..PdfOptions::default() },
    ] {
        let paras = run(Format::Pdf, synth::pdf_plan_document(&opts)).unwrap();
        assert_eq!(
            pairs(&paras),
            vec![
                (0, "스마트 가로등 설치 계획"),
                (1, "사업 개요"),
                (8, "야간 보행 안전을 높이려고 가로등을 스마트 가로등으로 바꾼다."),
                (4, "□ 시범 설치 30개소"),
                (2, "추진 방법"),
                (8, "조도 측정 결과를 공개한다."),
                (1, "예산 계획"),
                (8, "국비와 시비를 반씩 나눈다."),
            ],
            "{opts:?}"
        );
        let locs: Vec<&str> = paras.iter().map(|p| p.loc.as_deref().unwrap()).collect();
        assert_eq!(locs, vec!["1쪽", "1쪽", "1쪽", "1쪽", "1쪽", "1쪽", "2쪽", "2쪽"]);
    }
}

#[test]
fn pdf_words_drawn_separately_keep_spaces() {
    let opts = PdfOptions { split_words: true, ..PdfOptions::default() };
    let paras = run(Format::Pdf, synth::pdf(&[vec![line(10.0, "공영주차장 33개소 운영 현황")]], &opts)).unwrap();
    assert_eq!(paras[0].t, "공영주차장 33개소 운영 현황");
}

#[test]
fn scanned_and_encrypted_pdfs_are_skipped_with_reasons() {
    let scan = synth::pdf(&[vec![], vec![]], &PdfOptions::default());
    let e = run(Format::Pdf, scan).unwrap_err();
    assert!(matches!(e, Error::ImageOnly), "{e:?}");
    assert_eq!(e.code(), "image_only");
    assert_eq!(e.reason(), "글자가 없는 그림(스캔) 문서라 본문을 읽지 않았습니다");
    let mut enc = synth::pdf(&[vec![line(10.0, "비밀")]], &PdfOptions::default());
    let tail = b"trailer\n<< /Size 9 /Root 1 0 R /Encrypt 99 0 R >>\n%%EOF\n";
    enc.extend_from_slice(tail);
    assert!(matches!(run(Format::Pdf, enc), Err(Error::Encrypted)));
    assert_eq!(run(Format::Pdf, b"hello".to_vec()).unwrap_err().code(), "not_document");
}

#[test]
fn format_selection_knows_hwp_and_pdf() {
    use std::path::Path;
    assert_eq!(Format::from_path(Path::new("a.HWP")), Some(Format::Hwp));
    assert_eq!(Format::from_path(Path::new("b.Pdf")), Some(Format::Pdf));
    assert!(Format::Hwp.binary() && Format::Pdf.binary() && !Format::Hwpx.binary());
    // MONGSPLIT5: RTF·ODT·HTML·EPUB 추가(이번 범위가 바꾼 사양).
    assert_eq!(Format::ALL.len(), 13);
    assert_eq!(Format::from_path(Path::new("c.CSV")), Some(Format::Csv));
    assert_eq!(Format::from_path(Path::new("d.tsv")), Some(Format::Csv));
}
