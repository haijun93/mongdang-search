//! MONGSPLIT3: HWP 5.0(한/글 2002 이후 이진 문서) 본문·위계. 한컴이 공개한 '한글 문서 파일 형식 5.0' 의 구조만 쓴다.
//!
//! - 그릇: OLE 복합 파일([`crate::cfb`]). `FileHeader`(서명·속성), `DocInfo`(문단 모양), `BodyText/Section{N}`(본문).
//! - 속성 비트: 0 압축(스트림이 raw deflate), 1 암호, 2 배포용(본문이 `ViewText` 에 암호화) → 암호·배포용은 읽지 않는다.
//! - 레코드: 머리 32비트(태그 10비트 · 수준 10비트 · 크기 12비트, 크기 0xFFF 이면 다음 32비트가 크기).
//!   `PARA_HEADER`(문단 모양 ID) → `PARA_TEXT`(UTF-16LE, 제어 문자). 수준 0 문단이 본문 문단, 더 깊은 문단은
//!   표 칸·글상자·머리말 등 컨트롤 안 문단이라 일반 본문(8)으로 둔다(HWPX 표 칸 규칙과 같음).
//! - 위계: `DocInfo` 의 `PARA_SHAPE` 속성 1 의 문단 머리 종류(비트 23~24, 1 = 개요)와 수준(비트 25~27)을 글 첫머리 규칙보다
//!   앞세운다(HWPX `hh:heading type="OUTLINE"` 과 같은 뜻).
//! - 상한: 풀린 스트림 크기(`max_entry_bytes`, 실제 풀린 양), 문서 합, 레코드 수, 시간.
use crate::build::{Hint, Paras};
use crate::cfb::Cfb;
use crate::{Error, Limits, MAX_SECTIONS, Para, Result, outline_level};
use std::io::{Read, Seek};
use std::time::Instant;

pub(crate) const SIGNATURE: &[u8] = b"HWP Document File";
const TAG_BEGIN: u16 = 0x010;
const TAG_PARA_SHAPE: u16 = TAG_BEGIN + 9;
const TAG_PARA_HEADER: u16 = TAG_BEGIN + 50;
const TAG_PARA_TEXT: u16 = TAG_BEGIN + 51;
/// 레코드 수 상한(문단 100만 개 × 몇 레코드).
const MAX_RECORDS: usize = 20_000_000;

pub(crate) fn extract<R: Read + Seek>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut cfb = Cfb::open(reader, limits, deadline)?;
    if !cfb.has("FileHeader") {
        // 암호 OOXML(EncryptedPackage)·옛 Word 문서 등.
        return Err(if cfb.has("EncryptedPackage") { Error::Encrypted } else { Error::NotDocument("HWP FileHeader 없음") });
    }
    let header = cfb.read("FileHeader")?;
    if header.len() < 40 || !header.starts_with(SIGNATURE) {
        return Err(Error::NotDocument("HWP 서명 없음"));
    }
    let version = u32::from_le_bytes(header[32..36].try_into().unwrap());
    if version >> 24 != 5 {
        return Err(Error::Unsupported("한/글 5.0 이 아닌 판"));
    }
    let props = u32::from_le_bytes(header[36..40].try_into().unwrap());
    let compressed = props & 1 != 0;
    if props & 2 != 0 {
        return Err(Error::Encrypted);
    }
    if props & 4 != 0 {
        return Err(Error::Distribution);
    }
    let shapes = if cfb.has("DocInfo") {
        let bytes = stream(&mut cfb, "DocInfo", compressed, limits)?;
        para_shapes(&bytes, deadline)?
    } else {
        Vec::new()
    };
    let mut sections: Vec<(u32, String)> = cfb
        .stream_names()
        .filter_map(|n| Some((n.strip_prefix("BodyText/Section")?.parse::<u32>().ok()?, n.to_string())))
        .collect();
    if sections.is_empty() {
        return Err(Error::NotDocument("HWP 본문 구역 없음"));
    }
    if sections.len() > MAX_SECTIONS {
        return Err(Error::TooLarge("구역 수"));
    }
    sections.sort();
    let mut out = Paras::new(limits);
    let mut n_records = 0usize;
    for (_, name) in sections {
        let bytes = stream(&mut cfb, &name, compressed, limits)?;
        // 지금 모으는 문단: (본문 수준인가, 개요 위계, UTF-16 글).
        let mut cur: Option<(bool, Option<u8>, Vec<u16>)> = None;
        for rec in Records::new(&bytes) {
            let (tag, level, data) = rec?;
            n_records += 1;
            if n_records > MAX_RECORDS {
                return Err(Error::TooLarge("레코드 수"));
            }
            if n_records % 4096 == 0 && Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            match tag {
                TAG_PARA_HEADER => {
                    flush(&mut out, cur.take())?;
                    let shape = (data.len() >= 10).then(|| u16::from_le_bytes([data[8], data[9]]) as usize);
                    let outline = shape.and_then(|s| shapes.get(s).copied().flatten());
                    cur = Some((level == 0, outline, Vec::new()));
                }
                TAG_PARA_TEXT => {
                    if let Some((_, _, text)) = cur.as_mut() {
                        decode_text(data, text);
                    }
                }
                _ => {}
            }
        }
        flush(&mut out, cur.take())?;
    }
    Ok(out.paras)
}

fn flush(out: &mut Paras<'_>, cur: Option<(bool, Option<u8>, Vec<u16>)>) -> Result<()> {
    let Some((top, outline, units)) = cur else { return Ok(()) };
    let text = String::from_utf16_lossy(&units);
    let hint = if !top {
        Hint::Table
    } else {
        outline.map_or(Hint::Auto, Hint::Fixed)
    };
    out.push(&text, hint, None)
}

/// 스트림 하나(압축이면 실제 풀린 양으로 자른다).
fn stream<R: Read + Seek>(cfb: &mut Cfb<'_, R>, name: &str, compressed: bool, limits: &Limits) -> Result<Vec<u8>> {
    let raw = cfb.read(name)?;
    if !compressed {
        return Ok(raw);
    }
    let mut out = Vec::new();
    let mut dec = flate2::read::DeflateDecoder::new(&raw[..]).take(limits.max_entry_bytes + 1);
    dec.read_to_end(&mut out).map_err(|e| Error::Broken(format!("HWP 압축 풀기: {e}")))?;
    if out.len() as u64 > limits.max_entry_bytes {
        return Err(Error::TooLarge("풀린 구역 크기"));
    }
    Ok(out)
}

/// `DocInfo` 의 문단 모양(나온 차례가 ID) → 개요 위계(개요가 아니면 None).
fn para_shapes(bytes: &[u8], deadline: Instant) -> Result<Vec<Option<u8>>> {
    let mut out = Vec::new();
    for (i, rec) in Records::new(bytes).enumerate() {
        let (tag, _, data) = rec?;
        if i % 4096 == 4095 && Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        if tag == TAG_PARA_SHAPE {
            if out.len() >= 1 << 16 {
                return Err(Error::TooLarge("문단 모양 수"));
            }
            let p = if data.len() >= 4 { u32::from_le_bytes(data[..4].try_into().unwrap()) } else { 0 };
            let kind = (p >> 23) & 3;
            let level = (p >> 25) & 7;
            out.push((kind == 1).then(|| outline_level(level)));
        }
    }
    Ok(out)
}

/// UTF-16 글에서 제어 문자를 걸러 붙인다. 문자 제어(1칸): 0·10(줄바꿈)·13(문단 끝)·24~31.
/// 나머지 1~31 은 인라인·확장 제어로 8칸(제어 + 정보 7)을 차지한다. 탭(9)은 빈칸으로 둔다.
fn decode_text(data: &[u8], out: &mut Vec<u16>) {
    let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let mut i = 0;
    while i < units.len() {
        let c = units[i];
        if c >= 32 {
            out.push(c);
            i += 1;
            continue;
        }
        match c {
            13 => break,
            10 | 30 | 31 => {
                out.push(u16::from(b' '));
                i += 1;
            }
            24 => {
                out.push(u16::from(b'-'));
                i += 1;
            }
            0 | 25..=29 => i += 1,
            9 => {
                out.push(u16::from(b' '));
                i += 8;
            }
            _ => i += 8,
        }
    }
}

/// 레코드 훑기. 크기가 남은 바이트보다 크면 '깨짐'.
pub(crate) struct Records<'a> {
    b: &'a [u8],
    pos: usize,
    failed: bool,
}

impl<'a> Records<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Records { b, pos: 0, failed: false }
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<(u16, u16, &'a [u8])>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.pos >= self.b.len() {
            return None;
        }
        let rest = &self.b[self.pos..];
        let fail = |me: &mut Self, what: &str| {
            me.failed = true;
            Some(Err(Error::Broken(format!("HWP 레코드: {what}"))))
        };
        if rest.len() < 4 {
            return fail(self, "머리가 잘림");
        }
        let h = u32::from_le_bytes(rest[..4].try_into().unwrap());
        let tag = (h & 0x3FF) as u16;
        let level = ((h >> 10) & 0x3FF) as u16;
        let mut size = (h >> 20) as usize;
        let mut head = 4;
        if size == 0xFFF {
            if rest.len() < 8 {
                return fail(self, "확장 크기가 잘림");
            }
            size = u32::from_le_bytes(rest[4..8].try_into().unwrap()) as usize;
            head = 8;
        }
        if size > rest.len() - head {
            return fail(self, "크기가 스트림보다 큼");
        }
        self.pos += head + size;
        Some(Ok((tag, level, &rest[head..head + size])))
    }
}
