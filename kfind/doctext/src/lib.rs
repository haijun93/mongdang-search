//! 문서 본문·위계 추출(MONGSPLIT1 D, 1단계 최소 구현: HWPX).
//!
//! 원본 앱은 Python 으로 문서에서 문단과 위계를 뽑아 색인 서비스에 `ingest`(문단 `[{p, lv, t}]`)로 보낸다.
//! 몽땅검색은 원본 없이 같은 꼴의 문단을 Rust 로 직접 만든다. 이 크레이트는 문서 형식별 추출기와
//! 위계 판정 규칙([`level_of`]), 그리고 `kfind-core` 색인에 넣는 도우미([`add_to_index`])를 둔다.
//!
//! 위계 수준(색인 서비스·화면과 같은 값, `ktm::backend::unified::BODY_LEVEL`):
//!
//! | 값 | 뜻 | 예 |
//! |---|---|---|
//! | 0 | 문서 제목 | 첫 문단(짧고 번호·기호가 없을 때) |
//! | 1 | 장 | `제1장`, `Ⅰ.`, `II.` |
//! | 2 | 절 | `제2절`, `1.` |
//! | 3 | 항 | `가.`, `1)`, `(1)` |
//! | 4 | □ 항목 | `□`, `■` |
//! | 5 | ○ 항목 | `○`, `◦`, `●`, `ㅇ ` |
//! | 6 | - 항목 | `- `, `– `, `― ` |
//! | 7 | * 항목 | `*`, `※` |
//! | 8 | 일반 본문 | 나머지, 표 칸 전부 |
//!
//! 자원 상한(원칙 2): 압축 안 한 섹션 하나 64MB, 문서 전체 256MB, 섹션 1024개, 문단 100만 개. 넘으면 오류로
//! 거절한다(압축 폭탄 방지). 섹션은 하나씩 흘려 읽어(전체 XML 을 메모리에 올리지 않음) 문단 글만 남긴다.
use std::fmt;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

/// 일반 본문(표 칸 포함) 위계.
pub const BODY_LEVEL: u8 = 8;
/// 압축 안 한 섹션 XML 하나의 상한.
pub const MAX_SECTION_BYTES: u64 = 64 << 20;
/// 문서 하나에서 읽는 압축 안 한 XML 합의 상한.
pub const MAX_TOTAL_BYTES: u64 = 256 << 20;
/// 섹션 수 상한.
pub const MAX_SECTIONS: usize = 1024;
/// 문단 수 상한.
pub const MAX_PARAS: usize = 1_000_000;
/// 제목으로 볼 첫 문단의 최대 글자 수.
pub const MAX_TITLE_CHARS: usize = 100;

/// 색인 서비스 `ingest` 문단과 같은 꼴(`p` 문단 번호, `lv` 위계, `t` 글).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Para {
    pub p: u32,
    pub lv: u8,
    pub t: String,
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// zip 묶음을 읽지 못함.
    Zip(String),
    /// 섹션 XML 을 읽지 못함.
    Xml(String),
    /// HWPX 가 아님(섹션 XML 없음).
    NotHwpx,
    /// 자원 상한 초과.
    TooLarge(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "읽기 오류: {e}"),
            Error::Zip(e) => write!(f, "zip 오류: {e}"),
            Error::Xml(e) => write!(f, "XML 오류: {e}"),
            Error::NotHwpx => write!(f, "HWPX 문서가 아닙니다(Contents/section*.xml 없음)"),
            Error::TooLarge(what) => write!(f, "문서가 너무 큽니다: {what}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// 문단 글(앞뒤 공백 제거한 것) 하나의 위계. 제목(0)은 문서 안 위치가 필요해 [`extract_hwpx`]가 정한다.
pub fn level_of(text: &str) -> u8 {
    let s = text.trim_start();
    let mut chars = s.chars();
    let Some(c0) = chars.next() else { return BODY_LEVEL };
    let rest = chars.as_str();
    let next = rest.chars().next();
    let space_next = next.is_some_and(char::is_whitespace);
    match c0 {
        '□' | '■' => return 4,
        '○' | '◦' | '●' | '◯' => return 5,
        'ㅇ' if space_next => return 5,
        '-' | '–' | '―' | '‐' | '−' if space_next => return 6,
        '*' | '※' => return 7,
        _ => {}
    }
    // 제N장·제N절
    if let Some(r) = s.strip_prefix('제') {
        let r = r.trim_start();
        let digits = r.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            let after = r[digits..].trim_start();
            if after.starts_with('장') {
                return 1;
            }
            if after.starts_with('절') {
                return 2;
            }
        }
    }
    // 로마 숫자: Ⅰ~Ⅻ(한 글자) 또는 I·V·X 4자 이하, 뒤에 마침표·공백.
    let heading_mark = |n: Option<char>| matches!(n, Some('.' | '．')) || n.is_some_and(char::is_whitespace);
    if ('\u{2160}'..='\u{216B}').contains(&c0) && heading_mark(next) {
        return 1;
    }
    let roman = s.bytes().take_while(|b| matches!(b, b'I' | b'V' | b'X')).count();
    if (1..=4).contains(&roman) && matches!(s[roman..].chars().next(), Some('.' | '．')) && after_mark_ok(&s[roman..]) {
        return 1;
    }
    // 아라비아 숫자: `1.` → 절, `1)` → 항.
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=2).contains(&digits) {
        match s[digits..].chars().next() {
            Some('.' | '．') if after_mark_ok(&s[digits..]) => return 2,
            Some(')') => return 3,
            _ => {}
        }
    }
    // `(1)` → 항.
    if let Some(r) = s.strip_prefix('(') {
        let d = r.bytes().take_while(u8::is_ascii_digit).count();
        if (1..=2).contains(&d) && r[d..].starts_with(')') {
            return 3;
        }
    }
    // `가.`·`가)` → 항.
    if "가나다라마바사아자차카타파하".contains(c0) && matches!(next, Some('.' | '．' | ')')) && after_mark_ok(rest) {
        return 3;
    }
    BODY_LEVEL
}

/// `mark` 는 표지 글자(`.`·`)`)로 시작한다. 표지 뒤가 숫자이면(`1.5배`) 제목 번호가 아니다. 표지만 있으면 아니다.
fn after_mark_ok(mark: &str) -> bool {
    let mut it = mark.chars();
    it.next();
    match it.next() {
        Some(c) => !c.is_ascii_digit(),
        None => false,
    }
}

/// 파일에서 HWPX 문단을 뽑는다.
pub fn extract_hwpx_path(path: &Path) -> Result<Vec<Para>> {
    let file = std::fs::File::open(path)?;
    extract_hwpx(BufReader::new(file))
}

/// HWPX(zip + OWPML XML)에서 문단과 위계를 뽑는다. 섹션 순서(`section0`, `section1`, …)대로, 문단 번호는 0부터.
/// 표 안 문단은 일반 본문(8)이다. 글이 없는 문단은 버리되 번호는 매기지 않는다.
pub fn extract_hwpx<R: Read + Seek>(reader: R) -> Result<Vec<Para>> {
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| Error::Zip(e.to_string()))?;
    let mut sections: Vec<(u32, String)> = archive
        .file_names()
        .filter_map(|name| {
            let name = name.ok()?;
            let n = name.strip_prefix("Contents/section")?.strip_suffix(".xml")?;
            Some((n.parse::<u32>().ok()?, name.to_string()))
        })
        .collect();
    if sections.is_empty() {
        return Err(Error::NotHwpx);
    }
    if sections.len() > MAX_SECTIONS {
        return Err(Error::TooLarge("섹션 수"));
    }
    sections.sort();
    let mut out = Extractor::default();
    let mut total = 0u64;
    for (_, name) in sections {
        let entry = archive.by_name(&name).map_err(|e| Error::Zip(e.to_string()))?;
        if entry.size() > MAX_SECTION_BYTES {
            return Err(Error::TooLarge("섹션 크기"));
        }
        total += entry.size();
        if total > MAX_TOTAL_BYTES {
            return Err(Error::TooLarge("문서 크기"));
        }
        // 머리의 크기를 믿지 않고 실제로 풀린 양도 자른다(한 바이트 더 읽히면 초과).
        let mut limited = entry.take(MAX_SECTION_BYTES + 1);
        out.section(&mut limited)?;
        if limited.limit() == 0 {
            return Err(Error::TooLarge("섹션 크기"));
        }
    }
    Ok(out.paras)
}

#[derive(Default)]
struct Extractor {
    paras: Vec<Para>,
    /// 표 밖 문단을 하나라도 냈는지(제목 판정용).
    seen_outside_table: bool,
}

struct Open {
    text: String,
    in_table: bool,
}

impl Extractor {
    fn section<R: Read>(&mut self, xml: R) -> Result<()> {
        use quick_xml::events::Event;
        let mut reader = quick_xml::Reader::from_reader(BufReader::new(xml));
        let mut buf = Vec::new();
        let mut stack: Vec<Open> = Vec::new();
        let mut table_depth = 0usize;
        let mut in_text = 0usize;
        loop {
            let event = reader.read_event_into(&mut buf).map_err(|e| Error::Xml(e.to_string()))?;
            match event {
                Event::Start(e) => match e.local_name().as_ref() {
                    b"p" => stack.push(Open { text: String::new(), in_table: table_depth > 0 }),
                    b"tbl" => table_depth += 1,
                    b"t" => in_text += 1,
                    _ => {}
                },
                Event::End(e) => match e.local_name().as_ref() {
                    b"p" => {
                        if let Some(open) = stack.pop() {
                            self.finish(open)?;
                        }
                    }
                    b"tbl" => table_depth = table_depth.saturating_sub(1),
                    b"t" => in_text = in_text.saturating_sub(1),
                    _ => {}
                },
                Event::Empty(e) => {
                    if in_text > 0 && matches!(e.local_name().as_ref(), b"tab" | b"lineBreak" | b"fwSpace" | b"nbSpace") {
                        push(&mut stack, " ");
                    }
                }
                Event::Text(t) if in_text > 0 => {
                    push(&mut stack, &String::from_utf8_lossy(t.as_ref()));
                }
                Event::CData(t) if in_text > 0 => {
                    push(&mut stack, &String::from_utf8_lossy(t.as_ref()));
                }
                Event::GeneralRef(r) if in_text > 0 => {
                    let resolved = match r.resolve_char_ref() {
                        Ok(Some(c)) => Some(c),
                        _ => match &*r as &[u8] {
                            b"amp" => Some('&'),
                            b"lt" => Some('<'),
                            b"gt" => Some('>'),
                            b"quot" => Some('"'),
                            b"apos" => Some('\''),
                            _ => None,
                        },
                    };
                    if let Some(c) = resolved {
                        push(&mut stack, c.encode_utf8(&mut [0; 4]));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
        }
        Ok(())
    }

    fn finish(&mut self, open: Open) -> Result<()> {
        let text = open.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Ok(());
        }
        if self.paras.len() >= MAX_PARAS {
            return Err(Error::TooLarge("문단 수"));
        }
        let lv = if open.in_table {
            BODY_LEVEL
        } else {
            let first = !self.seen_outside_table;
            self.seen_outside_table = true;
            match level_of(&text) {
                BODY_LEVEL if first && text.chars().count() <= MAX_TITLE_CHARS => 0,
                lv => lv,
            }
        };
        self.paras.push(Para { p: self.paras.len() as u32, lv, t: text });
        Ok(())
    }
}

fn push(stack: &mut [Open], text: &str) {
    if let Some(top) = stack.last_mut() {
        top.text.push_str(text);
    }
}

/// 문단 → 색인 문장(색인 서비스 `ingest` 와 같은 나누기: `kfind_core::index_sentences`).
pub fn sentences(paras: &[Para]) -> Vec<kfind_core::Sentence<'_>> {
    let mut out = Vec::new();
    for para in paras {
        for sp in kfind_core::index_sentences(&para.t) {
            out.push(kfind_core::Sentence { para: para.p, level: para.lv, text: sp.text(&para.t) });
        }
    }
    out
}

/// 문단을 `kfind-core` 색인에 문서 하나로 넣는다(커밋은 부르는 쪽이 한다).
pub fn add_to_index(writer: &mut kfind_core::Writer, doc_id: u64, date: i64, paras: &[Para]) -> kfind_core::Result<()> {
    writer.add_document(doc_id, date, &sentences(paras))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_rules() {
        for (text, lv) in [
            ("제1장 총칙", 1),
            ("제 2 장 사업 개요", 1),
            ("Ⅰ. 추진 배경", 1),
            ("Ⅱ 추진 방향", 1),
            ("II. 현황", 1),
            ("제3절 세부 계획", 2),
            ("1. 추진 배경", 2),
            ("12. 기타", 2),
            ("가. 사업 목적", 3),
            ("나) 추진 일정", 3),
            ("1) 대상", 3),
            ("(2) 방법", 3),
            ("□ 추진 배경", 4),
            ("■ 주요 내용", 4),
            ("○ 예산 집행률 점검", 5),
            ("◦ 세부 과제", 5),
            ("ㅇ 대상 확대", 5),
            ("- 공영주차장 33개소", 6),
            ("– 세부 일정", 6),
            ("* 2026년 기준", 7),
            ("※ 붙임 참고", 7),
            ("부서별 집행률을 점검한다.", 8),
            ("2026년 예산 집행 계획", 8),
            ("1.5배 늘었다", 8),
            ("-5% 감소", 8),
            ("가나다 순으로", 8),
            ("ㅇㅇ구청", 8),
            ("제2차 회의", 8),
            ("IV", 8),
            ("", 8),
        ] {
            assert_eq!(level_of(text), lv, "{text:?}");
        }
    }
}
