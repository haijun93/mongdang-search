//! MONGSPLIT5: RTF 본문. 묶음(`{}`)·제어어(`\word N`)·제어 기호를 흘려 읽는다(DOM 없음).
//!
//! - 글: 일반 바이트와 `\'hh` 는 지금 글꼴의 문자 집합(`\fcharset`, 129 → CP949) 또는 문서 코드 페이지(`\ansicpg`)로 풀고,
//!   `\uN` 은 유니코드 글자 하나(그 뒤 `\ucN` 개 대체 글자는 버림).
//! - 문단: `\par`·`\sect`·`\page` 에서 끊고, `\cell` 은 표 칸 하나(늘 일반 본문 8), `\line`·`\tab` 은 빈칸.
//! - 위계: `\outlinelvlN`(문단 또는 스타일) → 장·절·항, 스타일 이름 `heading N`·`제목 N` → 같은 값, `Title`·`제목` → 0.
//!   없으면 글 첫머리 규칙 + 제목 규칙(`docs/HIERARCHY_RULES.md`).
//! - 위치: `\page` 가 하나라도 있으면 `N쪽`(쪽 나누기만 센다, 쪽을 지어내지 않음). 없으면 문단 번호.
//! - 읽지 않는 곳: 글꼴·색·스타일 표(이름만 봄), 정보, 그림·개체, 머리말·꼬리말, 필드 명령, `{\*\…}` 묶음.
//! - 상한: 파일 크기·문단 수·시간(공통), 묶음 중첩 [`Limits::max_depth`], `\binN` 은 남은 길이 안에서만 건너뜀, `\ucN` 은 8 이하.
use crate::build::{Hint, Paras};
use crate::text::decode_codepage;
use crate::{Error, Limits, Para, Result, outline_level};
use std::collections::HashMap;
use std::io::Read;
use std::time::Instant;

/// 내용을 글로 읽지 않는 묶음.
const SKIP_DEST: &[&str] = &[
    "fonttbl", "colortbl", "stylesheet", "info", "pict", "object", "objdata", "header", "headerl", "headerr", "headerf", "footer",
    "footerl", "footerr", "footerf", "fldinst", "themedata", "colorschememapping", "datastore", "latentstyles", "listtable",
    "listoverridetable", "rsidtbl", "generator", "xmlnstbl", "mmathPr", "annotation", "atnid", "atnauthor", "bkmkstart",
    "bkmkend", "shppict", "nonshppict", "pgdsctbl", "revtbl", "filetbl", "userprops", "xe", "tc", "txe",
];

#[derive(Clone)]
struct Group {
    skip: bool,
    uc: u32,
    /// 지금 글꼴의 코드 페이지(0 이면 문서 코드 페이지).
    cp: u32,
    /// 이 묶음이 무엇을 정의하나(글꼴 표·스타일 표의 항목 읽기용).
    dest: Dest,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dest {
    Text,
    FontTable,
    StyleSheet,
}

fn charset_cp(charset: i32) -> u32 {
    match charset {
        129 => 949,
        128 => 932,
        134 => 936,
        136 => 950,
        130 => 1361,
        161 => 1253,
        162 => 1254,
        177 => 1255,
        178 => 1256,
        186 => 1257,
        204 => 1251,
        222 => 874,
        238 => 1250,
        _ => 0,
    }
}

/// 스타일 이름 → 위계.
fn style_level(name: &str) -> Option<u8> {
    let n = name.trim().trim_end_matches(';').trim().to_lowercase();
    if n == "title" || n == "제목" {
        return Some(0);
    }
    for prefix in ["heading ", "heading", "제목 ", "제목", "개요 ", "개요"] {
        if let Some(d) = n.strip_prefix(prefix) {
            if let Ok(k) = d.trim().parse::<u32>() {
                if (1..=9).contains(&k) {
                    return Some(outline_level(k - 1));
                }
            }
        }
    }
    None
}

struct Reader<'o, 'l> {
    out: &'o mut Paras<'l>,
    doc_cp: u32,
    fonts: HashMap<i32, u32>,
    styles: HashMap<i32, u8>,
    /// 글 바이트(코드 페이지로 풀 때까지).
    bytes: Vec<u8>,
    text: String,
    in_table: bool,
    outline: Option<u8>,
    page: u32,
    pages_seen: bool,
    locs: Vec<u32>,
    /// 글꼴 표·스타일 표 항목 하나를 읽는 중.
    entry_id: Option<i32>,
    entry_charset: i32,
    entry_outline: Option<u8>,
    entry_name: String,
}

impl Reader<'_, '_> {
    fn decode(&mut self, cp: u32) {
        if !self.bytes.is_empty() {
            let cp = if cp == 0 { self.doc_cp } else { cp };
            let s = decode_codepage(cp, &self.bytes);
            self.bytes.clear();
            self.text.push_str(&s);
        }
    }

    fn end_para(&mut self, cp: u32, table_cell: bool) -> Result<()> {
        self.decode(cp);
        let hint = if table_cell || self.in_table {
            Hint::Table
        } else if let Some(lv) = self.outline {
            Hint::Fixed(lv)
        } else {
            Hint::Auto
        };
        let before = self.out.paras.len();
        let text = std::mem::take(&mut self.text);
        self.out.push(&text, hint, None)?;
        if self.out.paras.len() > before {
            self.locs.push(self.page);
        }
        Ok(())
    }
}

pub(crate) fn extract<R: Read>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut b = Vec::new();
    reader.take(limits.max_total_bytes + 1).read_to_end(&mut b)?;
    if b.len() as u64 > limits.max_total_bytes {
        return Err(Error::TooLarge("RTF 파일 크기"));
    }
    let start = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len());
    let start = if b[start..].starts_with(&[0xEF, 0xBB, 0xBF]) { start + 3 } else { start };
    if !b[start..].starts_with(b"{\\rtf") {
        return Err(Error::NotDocument("RTF 머리({\\rtf)가 없음"));
    }
    let mut out = Paras::new(limits);
    let mut r = Reader {
        out: &mut out,
        doc_cp: 1252,
        fonts: HashMap::new(),
        styles: HashMap::new(),
        bytes: Vec::new(),
        text: String::new(),
        in_table: false,
        outline: None,
        page: 1,
        pages_seen: false,
        locs: Vec::new(),
        entry_id: None,
        entry_charset: 0,
        entry_outline: None,
        entry_name: String::new(),
    };
    let mut stack: Vec<Group> = Vec::new();
    let mut g = Group { skip: false, uc: 1, cp: 0, dest: Dest::Text };
    // `\uN` 뒤에 버릴 대체 글자 수.
    let mut skip_chars = 0u32;
    let mut i = start;
    let mut steps = 0u64;
    while i < b.len() {
        steps += 1;
        if steps % 8192 == 0 && Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        let c = b[i];
        match c {
            b'{' => {
                if stack.len() >= limits.max_depth {
                    return Err(Error::Broken("RTF 묶음 중첩이 너무 깊음".into()));
                }
                r.decode(g.cp);
                stack.push(g.clone());
                skip_chars = 0;
                i += 1;
                if matches!(g.dest, Dest::FontTable | Dest::StyleSheet) {
                    r.entry_id = None;
                    r.entry_charset = 0;
                    r.entry_outline = None;
                    r.entry_name.clear();
                }
            }
            b'}' => {
                r.decode(g.cp);
                let Some(parent) = stack.pop() else {
                    break; // 맨 바깥 묶음 끝.
                };
                // 글꼴·스타일 항목 하나가 끝났다(항목이 따로 묶이지 않은 표는 표 묶음이 끝날 때).
                if g.dest == Dest::FontTable && matches!(parent.dest, Dest::FontTable | Dest::Text) {
                    if let Some(id) = r.entry_id.take() {
                        r.fonts.insert(id, charset_cp(r.entry_charset));
                    }
                } else if g.dest == Dest::StyleSheet && matches!(parent.dest, Dest::StyleSheet | Dest::Text) {
                    if let Some(id) = r.entry_id.take() {
                        if let Some(lv) = r.entry_outline.or_else(|| style_level(&r.entry_name)) {
                            r.styles.insert(id, lv);
                        }
                    }
                }
                g = parent;
                skip_chars = 0;
                i += 1;
            }
            b'\\' => {
                let Some(&n) = b.get(i + 1) else { break };
                if n.is_ascii_alphabetic() {
                    let ws = i + 1;
                    let we = ws + b[ws..].iter().take_while(|c| c.is_ascii_alphabetic()).count().min(32);
                    let word = std::str::from_utf8(&b[ws..we]).unwrap_or("");
                    let mut j = we;
                    let neg = b.get(j) == Some(&b'-');
                    if neg {
                        j += 1;
                    }
                    let ds = j;
                    while j < b.len() && b[j].is_ascii_digit() && j - ds < 10 {
                        j += 1;
                    }
                    let param: Option<i32> = std::str::from_utf8(&b[ds..j]).ok().and_then(|d| d.parse::<i64>().ok()).map(|v| {
                        let v = if neg { -v } else { v };
                        v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
                    });
                    if b.get(j) == Some(&b' ') {
                        j += 1;
                    }
                    i = j;
                    if skip_chars > 0 && word != "bin" {
                        skip_chars -= 1;
                        continue;
                    }
                    control(&mut r, &mut g, word, param, &mut skip_chars, &b, &mut i)?;
                } else {
                    i += 2;
                    match n {
                        b'\'' => {
                            let hex = b.get(i..i + 2).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
                            if let Some(v) = hex {
                                i += 2;
                                if skip_chars > 0 {
                                    skip_chars -= 1;
                                } else if !g.skip && g.dest == Dest::Text {
                                    r.bytes.push(v);
                                }
                            }
                        }
                        b'*' => g.skip = true,
                        b'\r' | b'\n' => {
                            if !g.skip && g.dest == Dest::Text {
                                r.end_para(g.cp, false)?;
                            }
                        }
                        _ if skip_chars > 0 => skip_chars -= 1,
                        b'\\' | b'{' | b'}' => {
                            if !g.skip {
                                text_byte(&mut r, &g, n);
                            }
                        }
                        b'~' => {
                            if !g.skip {
                                text_byte(&mut r, &g, b' ');
                            }
                        }
                        b'_' => {
                            if !g.skip {
                                text_byte(&mut r, &g, b'-');
                            }
                        }
                        _ => {}
                    }
                }
            }
            b'\r' | b'\n' => i += 1,
            _ => {
                if skip_chars > 0 {
                    skip_chars -= 1;
                } else if g.skip {
                } else {
                    text_byte(&mut r, &g, c);
                }
                i += 1;
            }
        }
    }
    r.end_para(g.cp, false)?;
    let (pages_seen, locs) = (r.pages_seen, std::mem::take(&mut r.locs));
    if pages_seen {
        for (p, page) in out.paras.iter_mut().zip(locs) {
            p.loc = Some(format!("{page}쪽"));
        }
    }
    Ok(out.paras)
}

/// 글 바이트 하나(글꼴·스타일 표 항목 안이면 이름으로 모은다).
fn text_byte(r: &mut Reader<'_, '_>, g: &Group, c: u8) {
    match g.dest {
        Dest::Text => r.bytes.push(c),
        Dest::StyleSheet | Dest::FontTable => {
            if r.entry_name.len() < 256 {
                r.entry_name.push(char::from(c));
            }
        }
    }
}

fn control(r: &mut Reader<'_, '_>, g: &mut Group, word: &str, param: Option<i32>, skip_chars: &mut u32, b: &[u8], i: &mut usize) -> Result<()> {
    match word {
        "bin" => {
            // 이진 자료 N바이트를 그대로 건너뛴다(남은 길이 안에서).
            let n = param.unwrap_or(0).max(0) as usize;
            *i = i.saturating_add(n).min(b.len());
            return Ok(());
        }
        // 표 묶음: 본문 글로 내지 않고(`text_byte` 가 이름으로 모음) 항목만 읽는다.
        "fonttbl" => {
            g.dest = Dest::FontTable;
            return Ok(());
        }
        "stylesheet" => {
            g.dest = Dest::StyleSheet;
            return Ok(());
        }
        _ => {}
    }
    if matches!(g.dest, Dest::FontTable | Dest::StyleSheet) {
        match (word, param) {
            ("f", Some(n)) if g.dest == Dest::FontTable => r.entry_id = Some(n),
            ("s", Some(n)) if g.dest == Dest::StyleSheet => r.entry_id = Some(n),
            ("fcharset", Some(n)) => r.entry_charset = n,
            ("outlinelvl", Some(n)) if (0..9).contains(&n) => r.entry_outline = Some(outline_level(n as u32)),
            // 스타일 이름의 유니코드 글자(`제목 2`).
            ("u", Some(n)) if !g.skip => {
                let v = if n < 0 { n + 65536 } else { n } as u32;
                if let Some(ch) = char::from_u32(v).filter(|c| *c != '\0') {
                    if r.entry_name.len() < 256 {
                        r.entry_name.push(ch);
                    }
                }
                *skip_chars = g.uc;
            }
            ("uc", Some(n)) => g.uc = n.clamp(0, 8) as u32,
            _ => {}
        }
        return Ok(());
    }
    if SKIP_DEST.contains(&word) {
        g.skip = true;
        return Ok(());
    }
    match (word, param) {
        ("ansicpg", Some(n)) if n > 0 => r.doc_cp = n as u32,
        ("uc", Some(n)) => g.uc = n.clamp(0, 8) as u32,
        ("f", Some(n)) => {
            r.decode(g.cp);
            g.cp = r.fonts.get(&n).copied().unwrap_or(0);
        }
        _ if g.skip => {}
        ("u", Some(n)) => {
            r.decode(g.cp);
            let v = if n < 0 { n + 65536 } else { n } as u32;
            if let Some(ch) = char::from_u32(v).filter(|c| *c != '\0') {
                r.text.push(ch);
            }
            *skip_chars = g.uc;
        }
        ("par" | "sect", _) => r.end_para(g.cp, false)?,
        ("page", _) => {
            r.end_para(g.cp, false)?;
            r.page = r.page.saturating_add(1);
            r.pages_seen = true;
        }
        ("cell" | "nestcell", _) => r.end_para(g.cp, true)?,
        ("row" | "nestrow", _) => {
            r.end_para(g.cp, true)?;
        }
        ("line" | "tab" | "emspace" | "enspace" | "qmspace", _) => r.bytes.push(b' '),
        ("emdash", _) => push_char(r, g, '—'),
        ("endash", _) => push_char(r, g, '–'),
        ("bullet", _) => push_char(r, g, '•'),
        ("lquote", _) => push_char(r, g, '‘'),
        ("rquote", _) => push_char(r, g, '’'),
        ("ldblquote", _) => push_char(r, g, '“'),
        ("rdblquote", _) => push_char(r, g, '”'),
        ("intbl", _) => r.in_table = true,
        ("pard", _) => {
            r.in_table = false;
            r.outline = None;
        }
        ("outlinelvl", Some(n)) if (0..9).contains(&n) => r.outline = Some(outline_level(n as u32)),
        ("s", Some(n)) => {
            if let Some(&lv) = r.styles.get(&n) {
                r.outline = Some(lv);
            }
        }
        _ => {}
    }
    Ok(())
}

fn push_char(r: &mut Reader<'_, '_>, g: &Group, c: char) {
    r.decode(g.cp);
    r.text.push(c);
}
