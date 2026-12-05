//! MONGSPLIT3: 시험·측정용 합성 문서 만들기(OLE 복합 파일·HWP 5.0·PDF). 실제 사용자 문서를 쓰지 않으려고 둔다.
//!
//! 한/글·PDF 프로그램이 만든 파일을 흉내 낸 **최소 꼴**이다(규격 문서의 구조만 따른다). 색인 서비스·앱 시험과
//! 측정 도구(`content_bench`, `bench/`)가 같은 생성기를 쓴다. 제품 동작에는 쓰이지 않는다.
use std::io::Write;

/// `(경로, 내용)` → OLE 복합 파일. `small_mini` 이면 4096바이트 미만 스트림을 미니 스트림에 둔다.
pub fn ole(streams: &[(&str, &[u8])], small_mini: bool) -> Vec<u8> {
    crate::cfb::writer::build(streams, small_mini)
}

/// HWP 레코드 하나(태그·수준·내용). 4095바이트 이상이면 확장 크기를 쓴다.
pub fn hwp_record(tag: u16, level: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 8);
    let base = u32::from(tag & 0x3FF) | (u32::from(level & 0x3FF) << 10);
    if data.len() >= 0xFFF {
        out.extend_from_slice(&(base | 0xFFF << 20).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    } else {
        out.extend_from_slice(&(base | (data.len() as u32) << 20).to_le_bytes());
    }
    out.extend_from_slice(data);
    out
}

pub const TAG_PARA_SHAPE: u16 = 0x10 + 9;
pub const TAG_PARA_HEADER: u16 = 0x10 + 50;
pub const TAG_PARA_TEXT: u16 = 0x10 + 51;
pub const TAG_PARA_LINE_SEG: u16 = 0x10 + 53;
pub const TAG_CTRL_HEADER: u16 = 0x10 + 55;
pub const TAG_LIST_HEADER: u16 = 0x10 + 56;
pub const TAG_TABLE: u16 = 0x10 + 61;

/// 합성 HWP 의 문단 모양 ID: 0 보통, 1 개요 1, 2 개요 2, 3 개요 3, 4 번호 문단(개요 아님).
pub const SHAPE_BODY: u16 = 0;
pub const SHAPE_OUTLINE1: u16 = 1;
pub const SHAPE_OUTLINE2: u16 = 2;
pub const SHAPE_OUTLINE3: u16 = 3;
pub const SHAPE_NUMBER: u16 = 4;

/// 합성 HWP 본문 항목.
#[derive(Clone, Debug)]
pub enum HwpItem {
    /// 문단(모양 ID, 글). 글 안의 `\t` 는 탭 제어(8칸), `\n` 은 줄바꿈 제어로 쓴다.
    P(u16, String),
    /// 1행 표(칸 글들). 표를 품은 문단 + 표 컨트롤 + 칸 문단(수준 2).
    Table(Vec<String>),
    /// 다음 본문 문단의 첫 줄이 새 쪽에서 시작(줄 배치 `PARA_LINE_SEG` 태그 비트 0). `line_segs` 일 때만 뜻이 있다.
    NewPage,
    /// 다음 본문 문단 머리의 나누기 종류에 쪽 나누기(0x04)를 둔다(줄 배치 없는 문서 꼴).
    PageBreak,
    /// 본문 문단 하나가 두 쪽에 걸침(첫 줄은 지금 쪽, 둘째 줄이 새 쪽).
    Spanning(String),
}

pub fn p(shape: u16, text: &str) -> HwpItem {
    HwpItem::P(shape, text.to_owned())
}

#[derive(Clone, Debug)]
pub struct HwpOptions {
    /// 스트림을 raw deflate 로 압축(속성 비트 0).
    pub compressed: bool,
    /// 속성에 더할 비트(2 암호, 4 배포용).
    pub extra_props: u32,
    /// 판(기본 5.1.0.1).
    pub version: u32,
    /// 작은 스트림을 미니 스트림에.
    pub small_mini: bool,
    /// 본문 문단마다 줄 배치(`PARA_LINE_SEG`)를 쓴다(한/글이 저장한 문서 꼴). 기본은 쓰지 않음(MONGSPLIT3 합성 꼴).
    pub line_segs: bool,
}

impl Default for HwpOptions {
    fn default() -> Self {
        HwpOptions { compressed: true, extra_props: 0, version: 0x0501_0001, small_mini: true, line_segs: false }
    }
}

/// raw deflate(HWP 압축 스트림 꼴).
pub fn deflate(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

/// `FileHeader` 스트림(256바이트).
pub fn hwp_file_header(version: u32, props: u32) -> Vec<u8> {
    let mut h = vec![0u8; 256];
    h[..17].copy_from_slice(crate::hwp::SIGNATURE);
    h[32..36].copy_from_slice(&version.to_le_bytes());
    h[36..40].copy_from_slice(&props.to_le_bytes());
    h
}

/// `DocInfo` 레코드: 문단 모양 5개(보통, 개요 1~3, 번호).
pub fn hwp_doc_info() -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, level) in [(0u32, 0u32), (1, 0), (1, 1), (1, 2), (2, 0)] {
        let mut d = vec![0u8; 54];
        d[..4].copy_from_slice(&((kind << 23) | (level << 25)).to_le_bytes());
        out.extend(hwp_record(TAG_PARA_SHAPE, 1, &d));
    }
    out
}

fn para_header(level: u16, shape: u16, nchars: usize, break_type: u8) -> Vec<u8> {
    let mut d = vec![0u8; 22];
    d[..4].copy_from_slice(&(nchars as u32 | 0x8000_0000).to_le_bytes());
    d[8..10].copy_from_slice(&shape.to_le_bytes());
    d[11] = break_type;
    hwp_record(TAG_PARA_HEADER, level, &d)
}

/// 줄 배치 레코드(줄마다 36바이트, 태그 비트 0 = 쪽의 첫 줄).
pub fn hwp_line_segs(level: u16, page_first: &[bool]) -> Vec<u8> {
    let mut d = Vec::new();
    for (i, &first) in page_first.iter().enumerate() {
        let mut seg = [0u8; 36];
        seg[4..8].copy_from_slice(&((i as i32) * 1600).to_le_bytes());
        seg[8..12].copy_from_slice(&1000i32.to_le_bytes());
        seg[32..36].copy_from_slice(&u32::from(first).to_le_bytes());
        d.extend_from_slice(&seg);
    }
    hwp_record(TAG_PARA_LINE_SEG, level, &d)
}

/// 문단 글 → PARA_TEXT 바이트(UTF-16LE, 탭은 8칸 인라인 제어, 줄바꿈은 10, 끝은 13).
pub fn hwp_para_text(text: &str) -> Vec<u16> {
    let mut u: Vec<u16> = Vec::new();
    for c in text.chars() {
        match c {
            '\t' => u.extend_from_slice(&[9, 0, 0, 0, 0, 0, 0, 9]),
            '\n' => u.push(10),
            _ => {
                let mut buf = [0u16; 2];
                u.extend_from_slice(c.encode_utf16(&mut buf));
            }
        }
    }
    u.push(13);
    u
}

fn text_record(level: u16, units: &[u16]) -> Vec<u8> {
    let b: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
    hwp_record(TAG_PARA_TEXT, level, &b)
}

/// 구역 하나의 레코드 바이트(압축 전). 줄 배치 없이(MONGSPLIT3 꼴).
pub fn hwp_section(items: &[HwpItem]) -> Vec<u8> {
    hwp_section_with(items, false, &mut true)
}

/// 구역 하나. `line_segs` 이면 본문 문단마다 줄 배치를 쓰고, `doc_start` 는 문서 첫 줄(1쪽 시작)을 아직 안 썼는지.
/// 새 구역의 첫 문단은 새 쪽에서 시작한다(한/글 구역 나누기).
pub fn hwp_section_with(items: &[HwpItem], line_segs: bool, doc_start: &mut bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut new_page = true;
    let mut brk = 0u8;
    let mut segs = |out: &mut Vec<u8>, new_page: &mut bool, lines: &[bool]| {
        if line_segs {
            let mut l = lines.to_vec();
            l[0] |= *new_page || *doc_start;
            out.extend(hwp_line_segs(1, &l));
            *doc_start = false;
        }
        *new_page = false;
    };
    for it in items {
        match it {
            HwpItem::NewPage => new_page = true,
            HwpItem::PageBreak => brk = 0x04,
            HwpItem::P(_, text) | HwpItem::Spanning(text) => {
                let shape = if let HwpItem::P(s, _) = it { *s } else { SHAPE_BODY };
                let u = hwp_para_text(text);
                out.extend(para_header(0, shape, u.len(), std::mem::take(&mut brk)));
                out.extend(text_record(1, &u));
                let lines: &[bool] = if matches!(it, HwpItem::Spanning(_)) { &[false, true] } else { &[false] };
                segs(&mut out, &mut new_page, lines);
            }
            HwpItem::Table(cells) => {
                // 표를 품은 문단: 확장 제어(11, 'tbl ' 표지) + 문단 끝.
                let mut u: Vec<u16> = vec![11, 0x6c20, 0x7462, 0, 0, 0, 0, 11];
                u.push(13);
                out.extend(para_header(0, SHAPE_BODY, u.len(), std::mem::take(&mut brk)));
                out.extend(text_record(1, &u));
                segs(&mut out, &mut new_page, &[false]);
                out.extend(hwp_record(TAG_CTRL_HEADER, 1, &0x7462_6c20u32.to_le_bytes()));
                out.extend(hwp_record(TAG_TABLE, 2, &[0u8; 18]));
                for c in cells {
                    out.extend(hwp_record(TAG_LIST_HEADER, 2, &[0u8; 8]));
                    let u = hwp_para_text(c);
                    out.extend(para_header(2, SHAPE_BODY, u.len(), 0));
                    out.extend(text_record(3, &u));
                    if line_segs {
                        // 칸 문단의 줄 배치(칸 안 첫 줄 비트는 쪽과 무관해야 한다).
                        out.extend(hwp_line_segs(3, &[true]));
                    }
                }
            }
        }
    }
    out
}

/// 합성 HWP 5.0 파일.
pub fn hwp(sections: &[Vec<HwpItem>], opts: &HwpOptions) -> Vec<u8> {
    let props = u32::from(opts.compressed) | opts.extra_props;
    let header = hwp_file_header(opts.version, props);
    let pack = |b: Vec<u8>| if opts.compressed { deflate(&b) } else { b };
    let doc_info = pack(hwp_doc_info());
    let mut doc_start = true;
    let secs: Vec<(String, Vec<u8>)> = sections
        .iter()
        .enumerate()
        .map(|(i, s)| (format!("BodyText/Section{i}"), pack(hwp_section_with(s, opts.line_segs, &mut doc_start))))
        .collect();
    hwp_streams(&header, &doc_info, &secs, opts.small_mini)
}

/// 스트림을 직접 정해 HWP 그릇을 만든다(악성 입력 시험용).
pub fn hwp_streams(header: &[u8], doc_info: &[u8], sections: &[(String, Vec<u8>)], small_mini: bool) -> Vec<u8> {
    let mut streams: Vec<(&str, &[u8])> = vec![("FileHeader", header), ("DocInfo", doc_info)];
    for (n, b) in sections {
        streams.push((n.as_str(), b.as_slice()));
    }
    ole(&streams, small_mini)
}

/// 합성 업무 문서(HWP): 제목·장(개요 1)·절(개요 2)·항·□○-* ·본문·표·탭·두 번째 구역.
pub fn hwp_plan_document() -> Vec<u8> {
    let s0 = vec![
        p(SHAPE_BODY, "2026년 하천 정비 기본계획"),
        p(SHAPE_OUTLINE1, "사업 개요"),
        p(SHAPE_OUTLINE2, "추진 배경"),
        p(SHAPE_BODY, "가. 정비 대상"),
        p(SHAPE_BODY, "□ 제방 보강 필요"),
        p(SHAPE_BODY, "○ 노후 제방 12개소"),
        p(SHAPE_BODY, "- 침식 구간 3.2km"),
        p(SHAPE_BODY, "※ 2026년 9월 조사"),
        p(SHAPE_BODY, "둑 높이를\t1.5m 올리고\n배수문을 고친다."),
        HwpItem::Table(vec!["구간".into(), "길이".into(), "1. 상류".into()]),
        p(SHAPE_NUMBER, "번호 문단은 개요가 아니다"),
    ];
    let s1 = vec![p(SHAPE_OUTLINE1, "추진 계획"), p(SHAPE_OUTLINE3, "세부 일정")];
    hwp(&[s0, s1], &HwpOptions::default())
}

// ------------------------------------------------------------------ PDF

/// PDF 한 줄(글자 크기, 글).
#[derive(Clone, Debug)]
pub struct PdfLine {
    pub size: f64,
    pub text: String,
}

pub fn line(size: f64, text: &str) -> PdfLine {
    PdfLine { size, text: text.to_owned() }
}

#[derive(Clone, Debug, Default)]
pub struct PdfOptions {
    /// 내용 스트림을 FlateDecode 로.
    pub compress: bool,
    /// 문서 목록·쪽 트리·글꼴을 개체 묶음 스트림(ObjStm)에.
    pub object_stream: bool,
    /// 낱말마다 따로 `Tj` 로 찍는다(빈칸 추정 시험).
    pub split_words: bool,
    /// MONGSPLIT4: 글꼴 너비 표(좁은 글자 너비, 넓은 글자(U+1100 이상) 너비; 1/1000 em)를 자손 CID 글꼴 `/W`·`/DW` 로 쓰고,
    /// `split_words`·`split_glyphs` 의 위치를 이 너비로 계산한다. None 이면 너비 표 없음(어림 폭 0.5em·1em 으로 위치 계산).
    pub widths: Option<(u32, u32)>,
    /// `split_words` 의 낱말 사이 간격(em). 0 이면 0.5em.
    pub word_gap: f64,
    /// 글자마다 따로 `Tm`·`Tj` 로 찍는다(낱말 안 빈칸이 생기지 않는지 시험).
    pub split_glyphs: bool,
}

fn zlib(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

fn hex_units(text: &str) -> String {
    text.encode_utf16().map(|u| format!("{u:04X}")).collect()
}

/// 합성 PDF: 쪽마다 줄 목록. 글꼴은 Type0(Identity-H) + ToUnicode CMap(2바이트 코드 = UTF-16 단위).
/// 빈 쪽 목록(`vec![]`)은 그림만 있는 쪽(스캔 흉내)이 된다.
pub fn pdf(pages: &[Vec<PdfLine>], opts: &PdfOptions) -> Vec<u8> {
    // 쓰인 글자 → ToUnicode bfchar.
    let mut units: Vec<u16> = pages.iter().flatten().flat_map(|l| l.text.encode_utf16()).collect();
    units.sort_unstable();
    units.dedup();
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /Synth def 1 begincodespacerange <0000> <FFFF> endcodespacerange\n",
    );
    for chunk in units.chunks(100) {
        cmap.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for u in chunk {
            cmap.push_str(&format!("<{u:04X}> <{u:04X}>\n"));
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap CMapName currentdict /CMap defineresource pop end end\n");
    // 개체 번호: 1 목록, 2 쪽 트리, 3 글꼴, 4 ToUnicode, 5 그림, 6.. (쪽, 내용) 쌍.
    let n = pages.len();
    let page_ids: Vec<usize> = (0..n).map(|i| 6 + i * 2).collect();
    let kids: String = page_ids.iter().map(|id| format!("{id} 0 R ")).collect();
    let mut dicts: Vec<(usize, String)> = vec![
        (1, "<< /Type /Catalog /Pages 2 0 R >>".into()),
        (2, format!("<< /Type /Pages /Kids [{kids}] /Count {n} /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 5 0 R >> >> >>")),
        (
            3,
            match opts.widths {
                Some((narrow, wide)) => format!(
                    "<< /Type /Font /Subtype /Type0 /BaseFont /Synth /Encoding /Identity-H /ToUnicode 4 0 R /DescendantFonts [<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Synth /DW {wide} /W [0 4351 {narrow}] >>] >>"
                ),
                None => "<< /Type /Font /Subtype /Type0 /BaseFont /Synth /Encoding /Identity-H /ToUnicode 4 0 R >>".into(),
            },
        ),
    ];
    let (nw, ww) = opts.widths.map_or((0.5, 1.0), |(n, w)| (f64::from(n) / 1000.0, f64::from(w) / 1000.0));
    let em = |ch: char| if (ch as u32) >= 0x1100 { ww } else { nw };
    let gap = if opts.word_gap > 0.0 { opts.word_gap } else { 0.5 };
    let mut streams: Vec<(usize, String, Vec<u8>)> = Vec::new();
    streams.push((4, String::new(), cmap.into_bytes()));
    streams.push((5, "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8".into(), vec![0x80]));
    for (i, lines) in pages.iter().enumerate() {
        let mut c = String::new();
        if lines.is_empty() {
            c.push_str("q 500 0 0 700 50 50 cm /Im1 Do Q\n");
        }
        let mut y = 800.0;
        for l in lines {
            c.push_str(&format!("BT /F1 {} Tf 1 0 0 1 72 {y:.1} Tm ", l.size));
            if opts.split_glyphs {
                let mut x = 72.0;
                for ch in l.text.chars() {
                    if ch != ' ' {
                        c.push_str(&format!("1 0 0 1 {x:.2} {y:.1} Tm <{}> Tj ", hex_units(&ch.to_string())));
                    }
                    x += em(ch) * l.size;
                }
            } else if opts.split_words {
                let mut x = 72.0;
                for w in l.text.split(' ') {
                    c.push_str(&format!("1 0 0 1 {x:.2} {y:.1} Tm <{}> Tj ", hex_units(w)));
                    let adv: f64 = w.chars().map(em).sum();
                    x += (adv + gap) * l.size;
                }
            } else {
                c.push_str(&format!("<{}> Tj ", hex_units(&l.text)));
            }
            c.push_str("ET\n");
            y -= l.size * 1.4;
        }
        dicts.push((page_ids[i], format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents {} 0 R >>", page_ids[i] + 1)));
        streams.push((page_ids[i] + 1, String::new(), c.into_bytes()));
    }
    let mut out: Vec<u8> = b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets: Vec<(usize, usize)> = Vec::new();
    let write_stream = |out: &mut Vec<u8>, offsets: &mut Vec<(usize, usize)>, id: usize, extra: &str, data: &[u8], compress: bool| {
        offsets.push((id, out.len()));
        let (data, filter) = if compress { (zlib(data), " /Filter /FlateDecode") } else { (data.to_vec(), "") };
        out.extend_from_slice(format!("{id} 0 obj\n<< {extra} /Length {}{filter} >>\nstream\n", data.len()).as_bytes());
        out.extend_from_slice(&data);
        out.extend_from_slice(b"\nendstream\nendobj\n");
    };
    let objstm_id = 6 + n * 2;
    if opts.object_stream {
        let mut head = String::new();
        let mut body = String::new();
        for (id, d) in &dicts {
            head.push_str(&format!("{id} {} ", body.len()));
            body.push_str(d);
            body.push('\n');
        }
        let first = head.len();
        let data = format!("{head}{body}");
        write_stream(&mut out, &mut offsets, objstm_id, &format!("/Type /ObjStm /N {} /First {first}", dicts.len()), data.as_bytes(), true);
    } else {
        for (id, d) in &dicts {
            offsets.push((*id, out.len()));
            out.extend_from_slice(format!("{id} 0 obj\n{d}\nendobj\n").as_bytes());
        }
    }
    for (id, extra, data) in &streams {
        let is_content = *id >= 6;
        write_stream(&mut out, &mut offsets, *id, extra, data, opts.compress && is_content || *id == 4 && opts.compress);
    }
    // xref(개체 묶음 안 개체는 표에 없다: 읽기 쪽은 xref 를 믿지 않고 훑는다).
    offsets.sort();
    let size = offsets.last().map_or(1, |o| o.0 + 1);
    let xref_at = out.len();
    out.extend_from_slice(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for id in 1..size {
        match offsets.iter().find(|o| o.0 == id) {
            Some((_, off)) => out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes()),
            None => out.extend_from_slice(b"0000000000 65535 f \n"),
        }
    }
    out.extend_from_slice(format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    out
}

/// 합성 업무 문서(PDF): 제목(가장 큰 글자)·장(큰 글자)·절·□ 항목·본문 두 줄(한 문단)·두 번째 쪽.
pub fn pdf_plan_document(opts: &PdfOptions) -> Vec<u8> {
    let p1 = vec![
        line(20.0, "스마트 가로등 설치 계획"),
        line(16.0, "사업 개요"),
        line(10.0, "야간 보행 안전을 높이려고 가로등을"),
        line(10.0, "스마트 가로등으로 바꾼다."),
        line(10.0, "□ 시범 설치 30개소"),
        line(13.0, "추진 방법"),
        line(10.0, "조도 측정 결과를 공개한다."),
    ];
    let p2 = vec![line(16.0, "예산 계획"), line(10.0, "국비와 시비를 반씩 나눈다.")];
    pdf(&[p1, p2], opts)
}
