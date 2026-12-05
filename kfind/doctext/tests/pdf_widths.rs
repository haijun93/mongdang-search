//! MONGSPLIT4: PDF 글꼴 너비 표로 낱말 사이 빈칸 정하기(어림 대체). 합성 PDF 만 쓴다.
use kfind_doctext::synth::{self, PdfOptions, line};
use kfind_doctext::{Format, Limits, extract};
use std::io::Cursor;

fn text(bytes: Vec<u8>) -> Vec<String> {
    extract(Format::Pdf, Cursor::new(bytes), &Limits::default()).unwrap().into_iter().map(|p| p.t).collect()
}

#[test]
fn narrow_glyphs_keep_word_spaces() {
    // 좁은 라틴 글자(0.25em)와 좁은 낱말 간격(0.2em): 어림(0.5em)으로는 다음 낱말이 앞 글 끝보다 왼쪽이라 붙어 버린다.
    let opts = PdfOptions { split_words: true, widths: Some((250, 1000)), word_gap: 0.2, ..PdfOptions::default() };
    let t = text(synth::pdf(&[vec![line(10.0, "budget plan review 2026")]], &opts));
    assert_eq!(t, ["budget plan review 2026"]);
}

#[test]
fn wide_glyphs_do_not_split_words() {
    // 넓은 라틴 글자(0.7em)를 글자마다 따로 찍은 문서: 어림(0.5em)으로는 글자 사이마다 빈칸이 생긴다.
    let opts = PdfOptions { split_glyphs: true, widths: Some((700, 900)), ..PdfOptions::default() };
    let t = text(synth::pdf(&[vec![line(10.0, "WIDE MAP 예산 계획")]], &opts));
    assert_eq!(t, ["WIDE MAP 예산 계획"]);
}

/// 단순 글꼴(/FirstChar 32, 모든 글자 너비 500) 한 쪽짜리 PDF.
fn simple_pdf(content: &str) -> Vec<u8> {
    let widths = vec!["500"; 95].join(" ");
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Type /Font /Subtype /Type1 /BaseFont /Synth /FirstChar 32 /LastChar 126 /Widths [{widths}] >>"),
    ];
    let mut out = String::from("%PDF-1.4\n");
    for (i, o) in objs.iter().enumerate() {
        out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
    }
    out.push_str("trailer\n<< /Root 1 0 R >>\n%%EOF\n");
    out.into_bytes()
}

#[test]
fn text_state_spacing_operators_are_applied() {
    // 크기 10, 너비 500 → 글자당 5. 다음 조각은 앞 글 끝 바로 뒤(빈칸 없어야 함) 또는 한참 뒤(빈칸).
    let cases = [
        // 가로 비율 200%: AB 는 20 만큼 → 92 에서 CD.
        ("BT /F1 10 Tf 200 Tz 1 0 0 1 72 700 Tm (AB) Tj 1 0 0 1 92 700 Tm (CD) Tj ET", "ABCD"),
        // 글자 간격 3: AB 는 16 만큼 → 88 에서 CD.
        ("BT /F1 10 Tf 3 Tc 1 0 0 1 72 700 Tm (AB) Tj 1 0 0 1 88 700 Tm (CD) Tj ET", "ABCD"),
        // 낱말 간격 4: 'A B' 는 15 + 4 → 91 에서 CD.
        ("BT /F1 10 Tf 4 Tw 1 0 0 1 72 700 Tm (A B) Tj 1 0 0 1 91 700 Tm (CD) Tj ET", "A BCD"),
        // 너비 그대로: AB 끝(82)보다 0.6em 뒤.
        ("BT /F1 10 Tf 1 0 0 1 72 700 Tm (AB) Tj 1 0 0 1 88 700 Tm (CD) Tj ET", "AB CD"),
        // TJ 간격 숫자: 큰 간격은 빈칸, 작은 간격(자간 조정)은 붙임.
        ("BT /F1 10 Tf 1 0 0 1 72 700 Tm [(AB) -600 (CD) -50 (EF)] TJ ET", "AB CDEF"),
    ];
    for (content, want) in cases {
        assert_eq!(text(simple_pdf(content)), [want], "{content}");
    }
}

#[test]
fn malicious_width_tables_are_bounded() {
    let huge = vec!["1"; 200_000].join(" ");
    let fonts = [
        format!("<< /Type /Font /Subtype /Type1 /FirstChar -5 /Widths [{huge}] >>"),
        "<< /Type /Font /Subtype /Type1 /FirstChar 4294967295 /Widths [1e308 -1e308 (x) /N] >>".to_string(),
        "<< /Type /Font /Subtype /Type0 /Encoding /Identity-H /DescendantFonts [<< /DW -7 /W [0 [1 2 (x)] 5 3 7 9 1 2 [ ] 4294967295 4294967295 1 0] >>] >>".to_string(),
        format!("<< /Type /Font /Subtype /Type0 /Encoding /Identity-H /DescendantFonts [<< /W [0 [{huge}] 0 4294967295 5] >>] >>"),
        "<< /Type /Font /Subtype /Type0 /Encoding /Identity-H /DescendantFonts 7 >>".to_string(),
    ];
    for f in fonts {
        let content = "BT /F1 10 Tf 2 Tc 1e300 Tz 1 0 0 1 72 700 Tm (ABC) Tj [(D) -1e308 (E) 5 (F)] TJ ET";
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            f,
        ];
        let mut out = String::from("%PDF-1.4\n");
        for (i, o) in objs.iter().enumerate() {
            out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        // 글이 읽히거나 오류가 나거나 — 패닉·멈춤 없음.
        let _ = extract(Format::Pdf, Cursor::new(out.into_bytes()), &Limits::default());
    }
}
