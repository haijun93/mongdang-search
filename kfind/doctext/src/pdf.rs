//! MONGSPLIT3: PDF 본문(글자 있는 PDF). 스캔(이미지만 있는) PDF 는 [`Error::ImageOnly`] 로 건너뛴다(OCR 안 함).
//!
//! 외부 크레이트(`lopdf`·`pdf-extract`) 대신 작은 해석기를 직접 둔다: 의존성(`encoding_rs` 의 BSD 데이터·`nom` 등)을
//! 들이지 않고, 모든 길이·깊이·개수를 우리 상한으로 자르기 위해서다.
//!
//! - 개체 찾기: 파일을 훑어 `N G obj` 를 모두 찾는다(xref 표가 깨져도 읽힘, 뒤에 나온 같은 번호가 이김). 개체 묶음
//!   스트림(`/Type /ObjStm`) 안 개체도 푼다.
//! - 쪽: 문서 목록(`/Root`) → `/Pages` 트리(깊이·방문 표시로 순환 끊기). 목록이 없으면 `/Type /Page` 개체를 번호순으로.
//! - 글: 내용 스트림의 `Tf`·`Td`·`TD`·`Tm`·`T*`·`Tj`·`TJ`·`'`·`"`, 양식 XObject(`Do`, 깊이 8). 글꼴의 `ToUnicode`
//!   CMap(`bfchar`·`bfrange`), 없으면 Type0 의 UCS-2/UTF-16 인코딩·한국어 EUC(CP949)·단순 글꼴(Latin-1).
//! - 낱말 사이 빈칸(MONGSPLIT4): 글꼴 너비 표(단순 글꼴 `/FirstChar`·`/Widths`·`/MissingWidth`, Type0 Identity 의 자손
//!   `/W`·`/DW`)와 `Tc`·`Tw`·`Tz` 로 글이 끝나는 위치를 재고, 다음 글이 그보다 0.15em 넘게 오른쪽이면 빈칸을 넣는다.
//!   너비 표가 있으면 `TJ` 조각도 실제 위치에 놓는다. 너비 표가 없으면 글자 폭을 어림한다(넓은 글자 1em, 나머지 0.5em).
//! - 줄: 기준선 y 가 바뀌면 새 줄. 같은 글자 크기의 이어지는 줄은 한 문단(줄 간격 1.6배 이내, 다음 줄이 번호·기호로
//!   시작하지 않을 때).
//! - 위계: 글 첫머리 규칙이 먼저, 아니면 문서 안 글자 크기 순위(본문 크기보다 15% 이상 큰 크기: 가장 큼 → 1, 다음 → 2,
//!   그다음 → 3). 문서 첫 문단이 가장 큰 크기이면 제목(0). 위치는 `N쪽`.
//! - 상한: 파일 크기(`max_total_bytes`), 개체 수 20만, 스트림 하나 풀린 양(`max_entry_bytes`, Flate 폭탄), 풀린 합,
//!   쪽 2만, 중첩 64, 시간. `/Encrypt` 가 있으면 '암호'.
use crate::build::{Hint, Paras};
use crate::{Error, Limits, Para, Result, level_of};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::rc::Rc;
use std::time::Instant;

const MAX_OBJECTS: usize = 200_000;
const MAX_PAGES: usize = 20_000;
const MAX_DEPTH: usize = 64;
const MAX_FORM_DEPTH: usize = 8;
/// 글자 크기 차이가 이보다 작으면 같은 크기로 본다.
const SIZE_EPS: f64 = 0.3;

fn broken(what: impl Into<String>) -> Error {
    Error::Broken(format!("PDF: {}", what.into()))
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Obj {
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u8>),
    Name(Vec<u8>),
    Array(Vec<Obj>),
    Dict(Dict),
    Ref(u32),
    /// 스트림(사전, 원래 바이트의 범위 또는 바이트).
    Stream(Dict, Rc<Vec<u8>>),
    /// 내용 스트림의 연산자.
    Op(Vec<u8>),
}

pub(crate) type Dict = Vec<(Vec<u8>, Obj)>;

fn is_name(o: Option<&Obj>, n: &[u8]) -> bool {
    o.and_then(Obj::name) == Some(n)
}

fn get<'a>(d: &'a Dict, key: &[u8]) -> Option<&'a Obj> {
    d.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

impl Obj {
    fn num(&self) -> Option<f64> {
        if let Obj::Num(n) = self { Some(*n) } else { None }
    }
    fn name(&self) -> Option<&[u8]> {
        if let Obj::Name(n) = self { Some(n) } else { None }
    }
    fn dict(&self) -> Option<&Dict> {
        match self {
            Obj::Dict(d) | Obj::Stream(d, _) => Some(d),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------- 낱말 읽기

fn is_ws(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

pub(crate) struct Lexer<'a> {
    pub b: &'a [u8],
    pub pos: usize,
    depth: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(b: &'a [u8], pos: usize) -> Self {
        Lexer { b, pos, depth: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if is_ws(c) {
                self.pos += 1;
            } else if c == b'%' {
                while self.pos < self.b.len() && !matches!(self.b[self.pos], b'\r' | b'\n') {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let s = self.pos;
        while self.pos < self.b.len() && !is_ws(self.b[self.pos]) && !is_delim(self.b[self.pos]) {
            self.pos += 1;
        }
        &self.b[s..self.pos]
    }

    /// 값 하나. `ops` 이면 모르는 낱말은 연산자, 아니면 '깨짐'. 끝이면 None.
    pub fn obj(&mut self, ops: bool) -> Result<Option<Obj>> {
        self.skip_ws();
        let Some(&c) = self.b.get(self.pos) else { return Ok(None) };
        let v = match c {
            b'/' => {
                self.pos += 1;
                let w = self.word();
                let mut name = Vec::with_capacity(w.len());
                let mut i = 0;
                while i < w.len() {
                    if w[i] == b'#' && i + 2 < w.len() {
                        if let Some(h) = hex2(w[i + 1], w[i + 2]) {
                            name.push(h);
                            i += 3;
                            continue;
                        }
                    }
                    name.push(w[i]);
                    i += 1;
                }
                Obj::Name(name)
            }
            b'(' => Obj::Str(self.literal()?),
            b'<' if self.b.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                self.enter()?;
                let mut d = Dict::new();
                loop {
                    self.skip_ws();
                    match self.b.get(self.pos) {
                        None => return Err(broken("사전이 끝나지 않음")),
                        Some(b'>') => {
                            self.pos += if self.b.get(self.pos + 1) == Some(&b'>') { 2 } else { 1 };
                            break;
                        }
                        _ => {}
                    }
                    let k = match self.obj(false)? {
                        Some(Obj::Name(k)) => k,
                        Some(_) => continue,
                        None => return Err(broken("사전이 끝나지 않음")),
                    };
                    let v = self.obj(false)?.ok_or_else(|| broken("사전 값 없음"))?;
                    if d.len() < 4096 {
                        d.push((k, v));
                    }
                }
                self.depth -= 1;
                // 스트림?
                let save = self.pos;
                self.skip_ws();
                if self.b[self.pos..].starts_with(b"stream") {
                    return self.stream(d).map(Some);
                }
                self.pos = save;
                Obj::Dict(d)
            }
            b'<' => {
                self.pos += 1;
                let mut out = Vec::new();
                let mut hi: Option<u8> = None;
                loop {
                    let Some(&c) = self.b.get(self.pos) else { return Err(broken("16진 글이 끝나지 않음")) };
                    self.pos += 1;
                    if c == b'>' {
                        break;
                    }
                    let Some(v) = hexv(c) else { continue };
                    match hi.take() {
                        None => hi = Some(v),
                        Some(h) => out.push(h << 4 | v),
                    }
                }
                if let Some(h) = hi {
                    out.push(h << 4);
                }
                Obj::Str(out)
            }
            b'[' => {
                self.pos += 1;
                self.enter()?;
                let mut a = Vec::new();
                loop {
                    self.skip_ws();
                    match self.b.get(self.pos) {
                        None => return Err(broken("배열이 끝나지 않음")),
                        Some(b']') => {
                            self.pos += 1;
                            break;
                        }
                        _ => {}
                    }
                    match self.obj(ops)? {
                        Some(v) => {
                            if a.len() < 1 << 20 {
                                a.push(v);
                            }
                        }
                        None => return Err(broken("배열이 끝나지 않음")),
                    }
                }
                self.depth -= 1;
                Obj::Array(a)
            }
            b')' | b'>' | b']' | b'{' | b'}' => {
                self.pos += 1;
                if ops {
                    return self.obj(ops);
                }
                return Err(broken("뜻밖의 구분 글자"));
            }
            _ => {
                let w = self.word();
                if w.is_empty() {
                    self.pos += 1;
                    return Err(broken("알 수 없는 글자"));
                }
                if let Some(n) = number(w) {
                    // `N G R` 참조?
                    if !ops && n >= 0.0 && n.fract() == 0.0 {
                        let save = self.pos;
                        self.skip_ws();
                        let g = self.word();
                        if !g.is_empty() && g.iter().all(u8::is_ascii_digit) {
                            self.skip_ws();
                            if self.b.get(self.pos) == Some(&b'R') && self.b.get(self.pos + 1).is_none_or(|&c| is_ws(c) || is_delim(c)) {
                                self.pos += 1;
                                return Ok(Some(Obj::Ref(n as u32)));
                            }
                        }
                        self.pos = save;
                    }
                    Obj::Num(n)
                } else {
                    match w {
                        b"true" => Obj::Bool(true),
                        b"false" => Obj::Bool(false),
                        b"null" => Obj::Null,
                        _ if ops => Obj::Op(w.to_vec()),
                        _ => Obj::Op(w.to_vec()),
                    }
                }
            }
        };
        Ok(Some(v))
    }

    fn enter(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Error::Unsafe("PDF 중첩이 너무 깊음".into()));
        }
        Ok(())
    }

    fn literal(&mut self) -> Result<Vec<u8>> {
        self.pos += 1;
        let mut out = Vec::new();
        let mut nest = 1usize;
        while let Some(&c) = self.b.get(self.pos) {
            self.pos += 1;
            match c {
                b'\\' => {
                    let Some(&e) = self.b.get(self.pos) else { break };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if self.b.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match self.b.get(self.pos) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'(' => {
                    nest += 1;
                    out.push(c);
                }
                b')' => {
                    nest -= 1;
                    if nest == 0 {
                        return Ok(out);
                    }
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        Err(broken("글이 끝나지 않음"))
    }

    /// `stream` 낱말 뒤 바이트. `/Length` 가 바로 쓴 수이고 그 뒤가 `endstream` 이면 그 길이, 아니면 `endstream` 을 찾는다.
    fn stream(&mut self, d: Dict) -> Result<Obj> {
        self.pos += b"stream".len();
        if self.b.get(self.pos) == Some(&b'\r') {
            self.pos += 1;
        }
        if self.b.get(self.pos) == Some(&b'\n') {
            self.pos += 1;
        }
        let start = self.pos;
        if let Some(n) = get(&d, b"Length").and_then(Obj::num) {
            let end = start.saturating_add(n.max(0.0) as usize);
            if end <= self.b.len() {
                let mut l = Lexer::new(self.b, end);
                l.skip_ws();
                if self.b[l.pos..].starts_with(b"endstream") {
                    self.pos = l.pos + 9;
                    return Ok(Obj::Stream(d, Rc::new(self.b[start..end].to_vec())));
                }
            }
        }
        let Some(rel) = memchr::memmem::find(&self.b[start..], b"endstream") else {
            return Err(broken("endstream 없음"));
        };
        let mut end = start + rel;
        // 끝 줄바꿈은 스트림 바이트가 아니다.
        if end > start && self.b[end - 1] == b'\n' {
            end -= 1;
        }
        if end > start && self.b[end - 1] == b'\r' {
            end -= 1;
        }
        self.pos = start + rel + 9;
        Ok(Obj::Stream(d, Rc::new(self.b[start..end].to_vec())))
    }
}

fn hexv(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn hex2(a: u8, b: u8) -> Option<u8> {
    Some(hexv(a)? << 4 | hexv(b)?)
}

fn number(w: &[u8]) -> Option<f64> {
    let first = *w.first()?;
    if !(first.is_ascii_digit() || matches!(first, b'+' | b'-' | b'.')) {
        return None;
    }
    let s = std::str::from_utf8(w).ok()?;
    s.parse::<f64>().ok().or_else(|| {
        // `--5`·`5.` 같은 느슨한 꼴.
        let t: String = s.chars().filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-').collect();
        t.trim_start_matches('-').parse::<f64>().ok().map(|v| if s.starts_with('-') { -v } else { v })
    })
}

// ---------------------------------------------------------------- 문서

struct Doc<'l> {
    objs: HashMap<u32, Obj>,
    limits: &'l Limits,
    deadline: Instant,
    inflated: u64,
}

impl<'l> Doc<'l> {
    fn resolve<'a>(&'a self, o: &'a Obj) -> &'a Obj {
        let mut cur = o;
        for _ in 0..16 {
            match cur {
                Obj::Ref(n) => match self.objs.get(n) {
                    Some(v) => cur = v,
                    None => return &Obj::Null,
                },
                _ => return cur,
            }
        }
        &Obj::Null
    }

    fn rdict<'a>(&'a self, o: Option<&'a Obj>) -> Option<&'a Dict> {
        o.map(|o| self.resolve(o)).and_then(Obj::dict)
    }

    fn check_time(&self) -> Result<()> {
        if Instant::now() >= self.deadline { Err(Error::Timeout) } else { Ok(()) }
    }

    /// 스트림을 푼다(FlateDecode·ASCIIHex·ASCII85, 실제 풀린 양 상한). 모르는 필터(그림 등)는 None.
    fn decode(&mut self, d: &Dict, raw: &[u8]) -> Result<Option<Vec<u8>>> {
        let filters: Vec<Vec<u8>> = match get(d, b"Filter").map(|f| self.resolve(f)) {
            None | Some(Obj::Null) => vec![],
            Some(Obj::Name(n)) => vec![n.clone()],
            Some(Obj::Array(a)) => a.iter().filter_map(|f| self.resolve(f).name().map(<[u8]>::to_vec)).collect(),
            _ => return Ok(None),
        };
        let mut data = raw.to_vec();
        for f in filters {
            data = match f.as_slice() {
                b"FlateDecode" | b"Fl" => {
                    let mut out = Vec::new();
                    let room = self.limits.max_entry_bytes;
                    let r = flate2::read::ZlibDecoder::new(&data[..]).take(room + 1).read_to_end(&mut out);
                    if r.is_err() && out.is_empty() {
                        // zlib 머리 없는 raw deflate 도 받아 준다.
                        out.clear();
                        let _ = flate2::read::DeflateDecoder::new(&data[..]).take(room + 1).read_to_end(&mut out);
                    }
                    if out.len() as u64 > room {
                        return Err(Error::TooLarge("PDF 스트림 풀린 크기"));
                    }
                    out
                }
                b"ASCIIHexDecode" | b"AHx" => {
                    let mut v = data.clone();
                    if !v.ends_with(b">") {
                        v.push(b'>');
                    }
                    v.insert(0, b'<');
                    let mut l = Lexer::new(&v, 0);
                    match l.obj(false)? {
                        Some(Obj::Str(s)) => s,
                        _ => return Ok(None),
                    }
                }
                b"ASCII85Decode" | b"A85" => ascii85(&data),
                _ => return Ok(None),
            };
            self.inflated += data.len() as u64;
            if self.inflated > self.limits.max_total_bytes {
                return Err(Error::TooLarge("PDF 풀린 합"));
            }
        }
        Ok(Some(data))
    }
}

fn ascii85(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut group = [0u32; 5];
    let mut n = 0;
    for &c in b {
        match c {
            b'~' => break,
            b'z' if n == 0 => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group[n] = u32::from(c - b'!');
                n += 1;
                if n == 5 {
                    let v = group.iter().fold(0u32, |a, &d| a.wrapping_mul(85).wrapping_add(d));
                    out.extend_from_slice(&v.to_be_bytes());
                    n = 0;
                }
            }
            _ => {}
        }
    }
    if n > 1 {
        for g in group.iter_mut().skip(n) {
            *g = 84;
        }
        let v = group.iter().fold(0u32, |a, &d| a.wrapping_mul(85).wrapping_add(d));
        out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
    }
    out
}

/// 파일에서 `N G obj` 를 모두 찾아 읽는다.
fn load_objects(b: &[u8], doc: &mut Doc<'_>) -> Result<()> {
    let mut found = 0usize;
    let mut streams: Vec<u32> = Vec::new();
    for at in memchr::memmem::find_iter(b, b"obj") {
        // 뒤는 구분 글자, 앞은 `N G ` 여야 한다.
        if b.get(at + 3).is_some_and(|&c| !is_ws(c) && !is_delim(c)) {
            continue;
        }
        if at == 0 || b.get(at.wrapping_sub(1)).is_some_and(|&c| !is_ws(c)) {
            continue;
        }
        let mut i = at;
        while i > 0 && is_ws(b[i - 1]) {
            i -= 1;
        }
        let g_end = i;
        while i > 0 && b[i - 1].is_ascii_digit() {
            i -= 1;
        }
        if i == g_end || g_end - i > 5 {
            continue;
        }
        while i > 0 && is_ws(b[i - 1]) {
            i -= 1;
        }
        let n_end = i;
        while i > 0 && b[i - 1].is_ascii_digit() {
            i -= 1;
        }
        if i == n_end || n_end - i > 10 || (i > 0 && !is_ws(b[i - 1]) && !is_delim(b[i - 1])) {
            continue;
        }
        let Some(num) = std::str::from_utf8(&b[i..n_end]).ok().and_then(|s| s.parse::<u32>().ok()) else { continue };
        found += 1;
        if found > MAX_OBJECTS {
            return Err(Error::TooLarge("PDF 개체 수"));
        }
        if found % 1024 == 0 {
            doc.check_time()?;
        }
        let mut lx = Lexer::new(b, at + 3);
        let Ok(Some(v)) = lx.obj(false) else { continue };
        if let Obj::Stream(d, _) = &v {
            if is_name(get(d, b"Type"), b"ObjStm") {
                streams.push(num);
            }
        }
        doc.objs.insert(num, v);
    }
    // 개체 묶음 스트림: 머리(`번호 위치` 쌍 N 개) 뒤 `/First` 부터 개체들.
    for s in streams {
        doc.check_time()?;
        let Some(Obj::Stream(d, raw)) = doc.objs.get(&s).cloned() else { continue };
        let Some(data) = doc.decode(&d, &raw)? else { continue };
        let n = get(&d, b"N").and_then(Obj::num).unwrap_or(0.0).max(0.0) as usize;
        let first = get(&d, b"First").and_then(Obj::num).unwrap_or(0.0).max(0.0) as usize;
        if first > data.len() {
            continue;
        }
        found += n;
        if found > MAX_OBJECTS {
            return Err(Error::TooLarge("PDF 개체 수"));
        }
        let mut head = Lexer::new(&data[..first], 0);
        for _ in 0..n {
            let (Ok(Some(Obj::Num(num))), Ok(Some(Obj::Num(off)))) = (head.obj(true), head.obj(true)) else { break };
            let at = first + off.max(0.0) as usize;
            if at >= data.len() {
                continue;
            }
            let mut lx = Lexer::new(&data, at);
            if let Ok(Some(v)) = lx.obj(false) {
                // 파일 본문에 같은 번호가 따로 있으면(나중 고침) 그것을 둔다.
                doc.objs.entry(num as u32).or_insert(v);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- 글꼴·CMap

#[derive(Default)]
struct Font {
    /// 코드 길이(바이트) 후보, 짧은 것부터.
    lens: Vec<usize>,
    map: HashMap<u32, String>,
    /// (코드 길이, 시작, 끝, 시작 글자 UTF-16)
    ranges: Vec<(usize, u32, u32, Vec<u16>)>,
    kind: Enc,
    /// MONGSPLIT4: 글꼴 너비 표(1/1000 em). 없으면 글자 폭을 어림한다.
    widths: Option<Widths>,
}

/// 글꼴 너비 표. 단순 글꼴은 `/FirstChar`·`/Widths`(+ `/MissingWidth`), Type0(Identity)은 자손 CID 글꼴의 `/W`·`/DW`.
#[derive(Default)]
struct Widths {
    first: u32,
    simple: Vec<f32>,
    /// (CID 처음, 끝, 너비), 처음 순.
    cid: Vec<(u32, u32, f32)>,
    /// 표에 없는 코드의 너비.
    default: f32,
}

/// 너비 표 항목 수 상한(악성 입력).
const MAX_WIDTHS: usize = 65_536;

impl Widths {
    fn of(&self, code: u32) -> f32 {
        if !self.simple.is_empty() {
            return code.checked_sub(self.first).and_then(|i| self.simple.get(i as usize)).copied().unwrap_or(self.default);
        }
        let i = self.cid.partition_point(|r| r.0 <= code);
        match i.checked_sub(1).map(|i| self.cid[i]) {
            Some((lo, hi, w)) if (lo..=hi).contains(&code) => w,
            _ => self.default,
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Enc {
    /// ToUnicode 표.
    #[default]
    Map,
    /// 2바이트 UCS-2/UTF-16BE.
    Utf16,
    /// 한국어 EUC/UHC(CP949).
    Cp949,
    /// 1바이트 단순 글꼴(Latin-1 로 근사).
    Latin1,
    /// 풀 수 없음(Identity 인데 ToUnicode 없음).
    Unknown,
}

fn code_of(b: &[u8]) -> u32 {
    b.iter().take(4).fold(0u32, |a, &c| a << 8 | u32::from(c))
}

fn utf16_be(b: &[u8]) -> Vec<u16> {
    b.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect()
}

fn parse_cmap(data: &[u8], font: &mut Font) {
    let mut lx = Lexer::new(data, 0);
    let mut stack: Vec<Obj> = Vec::new();
    let mut mode = 0u8; // 1 codespace, 2 bfchar, 3 bfrange
    let mut lens: HashSet<usize> = HashSet::new();
    let mut entries = 0usize;
    while let Ok(Some(o)) = lx.obj(true) {
        match o {
            Obj::Op(op) => {
                match op.as_slice() {
                    b"begincodespacerange" => mode = 1,
                    b"beginbfchar" => mode = 2,
                    b"beginbfrange" => mode = 3,
                    b"endcodespacerange" | b"endbfchar" | b"endbfrange" => {
                        match mode {
                            1 => {
                                for pair in stack.chunks(2) {
                                    if let [Obj::Str(lo), _] = pair {
                                        lens.insert(lo.len().clamp(1, 4));
                                    }
                                }
                            }
                            2 => {
                                for pair in stack.chunks(2) {
                                    if let [Obj::Str(src), dst] = pair {
                                        let s = match dst {
                                            Obj::Str(d) => String::from_utf16_lossy(&utf16_be(d)),
                                            Obj::Name(n) => String::from_utf8_lossy(n).into_owned(),
                                            _ => continue,
                                        };
                                        lens.insert(src.len().clamp(1, 4));
                                        entries += 1;
                                        if entries < 200_000 {
                                            font.map.insert(code_of(src), s);
                                        }
                                    }
                                }
                            }
                            3 => {
                                for tri in stack.chunks(3) {
                                    if let [Obj::Str(lo), Obj::Str(hi), dst] = tri {
                                        let (l, h) = (code_of(lo), code_of(hi));
                                        if h < l {
                                            continue;
                                        }
                                        lens.insert(lo.len().clamp(1, 4));
                                        match dst {
                                            Obj::Str(d) => {
                                                if font.ranges.len() < 100_000 {
                                                    font.ranges.push((lo.len(), l, h, utf16_be(d)));
                                                }
                                            }
                                            Obj::Array(a) => {
                                                for (i, d) in a.iter().enumerate().take(65_536) {
                                                    if let Obj::Str(d) = d {
                                                        entries += 1;
                                                        if entries < 200_000 {
                                                            font.map.insert(l + i as u32, String::from_utf16_lossy(&utf16_be(d)));
                                                        }
                                                    }
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        mode = 0;
                    }
                    _ => {}
                }
                stack.clear();
            }
            other => {
                if mode != 0 && stack.len() < 300_000 {
                    stack.push(other);
                }
            }
        }
    }
    let mut lens: Vec<usize> = lens.into_iter().collect();
    lens.sort_unstable();
    font.lens = if lens.is_empty() { vec![2] } else { lens };
}

impl Font {
    /// 글 바이트를 코드로 자른다(코드, 길이). 풀기([`Font::decode`])와 같은 규칙.
    fn codes(&self, s: &[u8], mut f: impl FnMut(u32, usize)) {
        let mut i = 0;
        while i < s.len() {
            let len = match self.kind {
                Enc::Map => self
                    .lens
                    .iter()
                    .copied()
                    .find(|&len| i + len <= s.len() && self.lookup(len, code_of(&s[i..i + len])).is_some())
                    .unwrap_or(self.lens[0]),
                Enc::Utf16 | Enc::Unknown => 2,
                Enc::Cp949 => if s[i] >= 0x81 { 2 } else { 1 },
                Enc::Latin1 => 1,
            };
            let len = len.min(s.len() - i).max(1);
            f(code_of(&s[i..i + len]), len);
            i += len;
        }
    }

    /// 너비 표로 잰 (너비 합 1/1000 em, 글자 수, 1바이트 빈칸 32 수). 표가 없으면 None.
    fn measure(&self, s: &[u8]) -> Option<(f64, usize, usize)> {
        let w = self.widths.as_ref()?;
        let (mut sum, mut n, mut spaces) = (0.0f64, 0usize, 0usize);
        self.codes(s, |code, len| {
            sum += f64::from(w.of(code));
            n += 1;
            if len == 1 && code == 32 {
                spaces += 1;
            }
        });
        Some((sum, n, spaces))
    }

    fn lookup(&self, len: usize, code: u32) -> Option<String> {
        if let Some(s) = self.map.get(&code) {
            return Some(s.clone());
        }
        for (l, lo, hi, base) in &self.ranges {
            if *l == len && (*lo..=*hi).contains(&code) {
                let mut v = base.clone();
                if let Some(last) = v.last_mut() {
                    *last = last.wrapping_add((code - lo) as u16);
                }
                return Some(String::from_utf16_lossy(&v));
            }
        }
        None
    }

    fn decode(&self, s: &[u8], out: &mut String) {
        match self.kind {
            Enc::Utf16 => out.push_str(&String::from_utf16_lossy(&utf16_be(s))),
            Enc::Cp949 => out.push_str(&crate::text::cp949_lossy(s)),
            Enc::Latin1 => out.extend(s.iter().map(|&b| char::from(b))),
            Enc::Unknown => {}
            Enc::Map => {
                let mut i = 0;
                while i < s.len() {
                    let mut hit = false;
                    for &len in &self.lens {
                        if i + len > s.len() {
                            continue;
                        }
                        if let Some(t) = self.lookup(len, code_of(&s[i..i + len])) {
                            out.push_str(&t);
                            i += len;
                            hit = true;
                            break;
                        }
                    }
                    if !hit {
                        i += self.lens[0];
                    }
                }
            }
        }
    }
}

fn load_font(doc: &mut Doc<'_>, fobj: &Obj) -> Result<Font> {
    let Some(fd) = doc.resolve(fobj).dict().cloned() else { return Ok(Font { kind: Enc::Unknown, ..Font::default() }) };
    let subtype = get(&fd, b"Subtype").and_then(Obj::name).unwrap_or(b"").to_vec();
    let encoding = get(&fd, b"Encoding").map(|e| doc.resolve(e).clone());
    let enc_name: Vec<u8> = encoding.as_ref().and_then(|e| e.name().map(<[u8]>::to_vec)).unwrap_or_default();
    let mut font = Font { widths: load_widths(doc, &fd, &subtype, &enc_name), ..Font::default() };
    if let Some(Obj::Stream(d, raw)) = get(&fd, b"ToUnicode").map(|t| doc.resolve(t).clone()) {
        if let Some(data) = doc.decode(&d, &raw)? {
            parse_cmap(&data, &mut font);
            if !font.map.is_empty() || !font.ranges.is_empty() {
                return Ok(font);
            }
        }
    }
    let enc = String::from_utf8_lossy(&enc_name).to_ascii_uppercase();
    font.lens = vec![if subtype == b"Type0" { 2 } else { 1 }];
    font.kind = if enc.contains("UCS2") || enc.contains("UTF16") {
        Enc::Utf16
    } else if enc.starts_with("KSC") || enc.contains("UHC") {
        Enc::Cp949
    } else if subtype == b"Type0" {
        Enc::Unknown
    } else {
        Enc::Latin1
    };
    Ok(font)
}

/// 글꼴 너비 표 읽기. Type0 은 Identity 부호화일 때만(코드 = CID).
fn load_widths(doc: &Doc<'_>, fd: &Dict, subtype: &[u8], enc_name: &[u8]) -> Option<Widths> {
    let nums = |o: Option<&Obj>| -> Vec<f32> {
        match o.map(|o| doc.resolve(o)) {
            Some(Obj::Array(a)) => a.iter().take(MAX_WIDTHS).map(|x| doc.resolve(x).num().unwrap_or(0.0) as f32).collect(),
            _ => Vec::new(),
        }
    };
    if subtype == b"Type0" {
        if !enc_name.starts_with(b"Identity") {
            return None;
        }
        let desc = match get(fd, b"DescendantFonts").map(|d| doc.resolve(d)) {
            Some(Obj::Array(a)) => doc.rdict(a.first())?.clone(),
            _ => return None,
        };
        let dw = get(&desc, b"DW").and_then(|d| doc.resolve(d).num()).unwrap_or(1000.0) as f32;
        let mut cid = Vec::new();
        if let Some(Obj::Array(a)) = get(&desc, b"W").map(|w| doc.resolve(w)) {
            let mut i = 0;
            while i < a.len() && cid.len() < MAX_WIDTHS {
                let Some(c) = doc.resolve(&a[i]).num() else { break };
                match a.get(i + 1).map(|x| doc.resolve(x)) {
                    Some(Obj::Array(ws)) => {
                        for (k, w) in ws.iter().take(MAX_WIDTHS).enumerate() {
                            let code = (c as u32).saturating_add(k as u32);
                            cid.push((code, code, doc.resolve(w).num().unwrap_or(f64::from(dw)) as f32));
                        }
                        i += 2;
                    }
                    Some(o) => {
                        let (Some(hi), Some(w)) = (o.num(), a.get(i + 2).and_then(|x| doc.resolve(x).num())) else { break };
                        if hi >= c {
                            cid.push((c as u32, hi as u32, w as f32));
                        }
                        i += 3;
                    }
                    None => break,
                }
            }
        }
        cid.sort_by_key(|r| r.0);
        return Some(Widths { cid, default: dw, ..Widths::default() });
    }
    let simple = nums(get(fd, b"Widths"));
    if simple.is_empty() {
        return None;
    }
    let first = get(fd, b"FirstChar").and_then(|f| doc.resolve(f).num()).unwrap_or(0.0).max(0.0) as u32;
    let missing = doc
        .rdict(get(fd, b"FontDescriptor"))
        .and_then(|d| get(d, b"MissingWidth"))
        .and_then(|m| doc.resolve(m).num())
        .unwrap_or(0.0) as f32;
    Some(Widths { first, simple, default: missing, ..Widths::default() })
}

// ---------------------------------------------------------------- 쪽 내용 해석

/// 글 조각 하나(기준선, 글자 크기, 글).
struct Line {
    page: u32,
    y: f64,
    size: f64,
    text: String,
}

struct Interp<'d, 'l> {
    doc: &'d mut Doc<'l>,
    page: u32,
    lines: Vec<Line>,
    fonts: HashMap<Vec<u8>, Rc<Font>>,
    /// 지금 줄(기준선, 크기, 글, 앞 글이 끝난 x — 너비 표로 잰 값, 표가 없으면 어림).
    cur: Option<(f64, f64, String, f64)>,
    chars: u64,
}

#[derive(Clone, Copy)]
struct TState {
    tm: [f64; 6],
    lm: [f64; 6],
    size: f64,
    leading: f64,
    ctm: [f64; 6],
    /// 글자 간격(Tc)·낱말 간격(Tw)·가로 비율(Tz/100).
    tc: f64,
    tw: f64,
    th: f64,
}

fn mul(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

const IDENT: [f64; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

impl<'d, 'l> Interp<'d, 'l> {
    fn end_line(&mut self) {
        if let Some((y, size, text, _)) = self.cur.take() {
            if !text.trim().is_empty() {
                self.lines.push(Line { page: self.page, y, size, text });
            }
        }
    }

    /// 글 조각을 지금 위치(사용자 공간)에 놓는다. 기준선이 다르면 새 줄, 같은 줄에서 앞 글 끝보다 오른쪽이면 빈칸.
    /// `end_x` 는 이 글이 끝나는 사용자 공간 x.
    fn show(&mut self, st: &TState, text: &str, end_x: f64) {
        if text.is_empty() {
            return;
        }
        let m = mul(st.tm, st.ctm);
        let (x, y) = (m[4], m[5]);
        let scale = (m[2] * m[2] + m[3] * m[3]).sqrt();
        let size = (st.size * if scale > 0.0 { scale } else { 1.0 }).abs().max(0.1);
        let same = self.cur.as_ref().is_some_and(|(cy, cs, _, _)| (cy - y).abs() <= cs.max(size) * 0.5);
        if !same {
            self.end_line();
            self.cur = Some((y, size, String::new(), x));
        }
        let (_, csize, buf, next_x) = self.cur.as_mut().unwrap();
        if !buf.is_empty() && !buf.ends_with(' ') && !text.starts_with(' ') && x > *next_x + size * 0.15 {
            buf.push(' ');
        }
        buf.push_str(text);
        *csize = csize.max(size);
        *next_x = end_x;
        self.chars += text.chars().filter(|c| !c.is_whitespace()).count() as u64;
    }

    fn font(&mut self, res: &Dict, name: &[u8]) -> Result<Rc<Font>> {
        if let Some(f) = self.fonts.get(name) {
            return Ok(f.clone());
        }
        let fobj = self.doc.rdict(get(res, b"Font")).and_then(|fd| get(fd, name)).cloned();
        let f = Rc::new(match fobj {
            Some(o) => load_font(self.doc, &o)?,
            None => Font { kind: Enc::Latin1, lens: vec![1], ..Font::default() },
        });
        if self.fonts.len() < 4096 {
            self.fonts.insert(name.to_vec(), f.clone());
        }
        Ok(f)
    }

    fn run(&mut self, content: &[u8], res: &Dict, ctm: [f64; 6], depth: usize) -> Result<()> {
        let mut lx = Lexer::new(content, 0);
        let mut args: Vec<Obj> = Vec::new();
        let mut st = TState { tm: IDENT, lm: IDENT, size: 12.0, leading: 0.0, ctm, tc: 0.0, tw: 0.0, th: 1.0 };
        let mut gstack: Vec<[f64; 6]> = Vec::new();
        let mut font: Rc<Font> = Rc::new(Font { kind: Enc::Latin1, lens: vec![1], ..Font::default() });
        let mut n = 0usize;
        // 글꼴 바꿈은 지금 줄을 끊지 않는다(같은 기준선이면 이어 붙임).
        loop {
            n += 1;
            if n % 8192 == 0 {
                self.doc.check_time()?;
            }
            let o = match lx.obj(true) {
                Ok(Some(o)) => o,
                Ok(None) => break,
                // 깨진 내용 스트림: 읽은 데까지만.
                Err(Error::Unsafe(e)) => return Err(Error::Unsafe(e)),
                Err(_) => break,
            };
            let Obj::Op(op) = o else {
                if args.len() < 64 {
                    args.push(o);
                }
                continue;
            };
            let num = |i: usize| args.get(i).and_then(Obj::num).unwrap_or(0.0);
            match op.as_slice() {
                b"q" => {
                    if gstack.len() < 256 {
                        gstack.push(st.ctm);
                    }
                }
                b"Q" => {
                    if let Some(c) = gstack.pop() {
                        st.ctm = c;
                    }
                }
                b"cm" if args.len() >= 6 => st.ctm = mul([num(0), num(1), num(2), num(3), num(4), num(5)], st.ctm),
                b"BT" => {
                    st.tm = IDENT;
                    st.lm = IDENT;
                }
                b"Tf" if args.len() >= 2 => {
                    if let Some(Obj::Name(name)) = args.first() {
                        font = self.font(res, name)?;
                    }
                    st.size = num(1);
                }
                b"TL" => st.leading = num(0),
                b"Tc" => st.tc = num(0),
                b"Tw" => st.tw = num(0),
                b"Tz" => st.th = num(0) / 100.0,
                b"Td" | b"TD" if args.len() >= 2 => {
                    if op == b"TD" {
                        st.leading = -num(1);
                    }
                    st.lm = mul([1.0, 0.0, 0.0, 1.0, num(0), num(1)], st.lm);
                    st.tm = st.lm;
                }
                b"Tm" if args.len() >= 6 => {
                    st.lm = [num(0), num(1), num(2), num(3), num(4), num(5)];
                    st.tm = st.lm;
                }
                b"T*" => {
                    st.lm = mul([1.0, 0.0, 0.0, 1.0, 0.0, -st.leading], st.lm);
                    st.tm = st.lm;
                }
                b"Tj" | b"'" | b"\"" => {
                    if op == b"\"" && args.len() >= 3 {
                        st.tw = num(0);
                        st.tc = num(1);
                    }
                    if op != b"Tj" {
                        st.lm = mul([1.0, 0.0, 0.0, 1.0, 0.0, -st.leading], st.lm);
                        st.tm = st.lm;
                    }
                    if let Some(Obj::Str(s)) = args.last() {
                        let mut t = String::new();
                        font.decode(s, &mut t);
                        let before = st;
                        advance(&mut st, &font, s, &t);
                        self.show(&before, &t, mul(st.tm, st.ctm)[4]);
                    }
                }
                b"TJ" if font.widths.is_some() => {
                    // 너비 표가 있으면 조각마다 실제 위치에 놓는다(간격 숫자는 1/1000 em 만큼 왼쪽으로).
                    if let Some(Obj::Array(a)) = args.last() {
                        for item in a {
                            match item {
                                Obj::Str(s) => {
                                    let mut t = String::new();
                                    font.decode(s, &mut t);
                                    let before = st;
                                    advance(&mut st, &font, s, &t);
                                    self.show(&before, &t, mul(st.tm, st.ctm)[4]);
                                }
                                Obj::Num(k) => st.tm = mul([1.0, 0.0, 0.0, 1.0, -k / 1000.0 * st.size * st.th, 0.0], st.tm),
                                _ => {}
                            }
                        }
                    }
                }
                b"TJ" => {
                    if let Some(Obj::Array(a)) = args.last() {
                        let mut t = String::new();
                        for item in a {
                            match item {
                                Obj::Str(s) => font.decode(s, &mut t),
                                // 큰 음수 간격(1/1000 em)은 낱말 사이 빈칸.
                                Obj::Num(k) if *k < -180.0 && !t.ends_with(' ') && !t.is_empty() => t.push(' '),
                                _ => {}
                            }
                        }
                        let before = st;
                        advance(&mut st, &font, &[], &t);
                        self.show(&before, &t, mul(st.tm, st.ctm)[4]);
                    }
                }
                b"Do" if depth < MAX_FORM_DEPTH => {
                    if let Some(Obj::Name(name)) = args.first() {
                        let xo = self.doc.rdict(get(res, b"XObject")).and_then(|x| get(x, name)).cloned();
                        if let Some(Obj::Stream(d, raw)) = xo.map(|x| self.doc.resolve(&x).clone()) {
                            if is_name(get(&d, b"Subtype"), b"Form") {
                                if let Some(data) = self.doc.decode(&d, &raw)? {
                                    let inner_res = self.doc.rdict(get(&d, b"Resources")).cloned().unwrap_or_else(|| res.clone());
                                    let m = match get(&d, b"Matrix") {
                                        Some(Obj::Array(a)) if a.len() == 6 => {
                                            let v: Vec<f64> = a.iter().map(|x| x.num().unwrap_or(0.0)).collect();
                                            [v[0], v[1], v[2], v[3], v[4], v[5]]
                                        }
                                        _ => IDENT,
                                    };
                                    let saved = std::mem::take(&mut self.fonts);
                                    self.run(&data, &inner_res, mul(m, st.ctm), depth + 1)?;
                                    self.fonts = saved;
                                }
                            }
                        }
                    }
                }
                b"BI" => {
                    // 인라인 그림: `ID` 뒤 바이트를 `EI` 까지 건너뛴다.
                    if let Some(i) = memchr::memmem::find(&lx.b[lx.pos..], b"ID") {
                        let from = lx.pos + i + 2;
                        let mut end = lx.b.len();
                        for at in memchr::memmem::find_iter(&lx.b[from..], b"EI") {
                            let p = from + at;
                            if p > 0 && is_ws(lx.b[p - 1]) && lx.b.get(p + 2).is_none_or(|&c| is_ws(c)) {
                                end = p + 2;
                                break;
                            }
                        }
                        lx.pos = end;
                    }
                }
                _ => {}
            }
            args.clear();
        }
        Ok(())
    }
}

/// 보인 글만큼 글 위치를 옮긴다. 너비 표가 있으면 PDF 규칙대로(글자 너비 × 크기 + 글자 간격 + 1바이트 빈칸의 낱말 간격,
/// × 가로 비율), 없으면 어림(넓은 글자(한글·한자) 1em, 나머지 0.5em).
fn advance(st: &mut TState, font: &Font, raw: &[u8], text: &str) {
    let tx = match font.measure(raw).filter(|_| !raw.is_empty()) {
        Some((w, n, spaces)) => (w / 1000.0 * st.size + n as f64 * st.tc + spaces as f64 * st.tw) * st.th,
        None => text.chars().map(|c| if (c as u32) >= 0x1100 { 1.0 } else { 0.5 }).sum::<f64>() * st.size,
    };
    st.tm = mul([1.0, 0.0, 0.0, 1.0, tx, 0.0], st.tm);
}

fn pages(doc: &Doc<'_>) -> Result<Vec<Dict>> {
    // 문서 목록 찾기: `/Type /Catalog`.
    let catalog = doc.objs.iter().filter(|(_, o)| o.dict().is_some_and(|d| is_name(get(d, b"Type"), b"Catalog"))).max_by_key(|(n, _)| **n).map(|(_, o)| o.clone());
    let mut out = Vec::new();
    if let Some(root) = catalog.as_ref().and_then(|c| c.dict()).and_then(|d| get(d, b"Pages")).cloned() {
        // 트리 걷기: (노드, 물려받은 자원).
        let mut seen: HashSet<u32> = HashSet::new();
        let mut stack: Vec<(Obj, Option<Obj>, usize)> = vec![(root, None, 0)];
        while let Some((node, inherited, depth)) = stack.pop() {
            if depth > MAX_DEPTH {
                return Err(Error::Unsafe("PDF 쪽 트리가 너무 깊음".into()));
            }
            if let Obj::Ref(n) = node {
                if !seen.insert(n) {
                    continue;
                }
            }
            let Some(d) = doc.resolve(&node).dict() else { continue };
            let res = get(d, b"Resources").cloned().or(inherited);
            match get(d, b"Type").and_then(Obj::name) {
                Some(b"Pages") | None if get(d, b"Kids").is_some() => {
                    if let Obj::Array(kids) = doc.resolve(get(d, b"Kids").unwrap()) {
                        for k in kids.iter().rev() {
                            stack.push((k.clone(), res.clone(), depth + 1));
                        }
                    }
                }
                _ => {
                    let mut page = d.clone();
                    if get(&page, b"Resources").is_none() {
                        if let Some(r) = res {
                            page.push((b"Resources".to_vec(), r));
                        }
                    }
                    out.push(page);
                    if out.len() > MAX_PAGES {
                        return Err(Error::TooLarge("PDF 쪽 수"));
                    }
                }
            }
        }
    }
    if out.is_empty() {
        let mut nums: Vec<(&u32, &Obj)> = doc.objs.iter().filter(|(_, o)| o.dict().is_some_and(|d| is_name(get(d, b"Type"), b"Page"))).collect();
        nums.sort_by_key(|(n, _)| **n);
        for (_, o) in nums.into_iter().take(MAX_PAGES + 1) {
            out.push(o.dict().cloned().unwrap_or_default());
        }
        if out.len() > MAX_PAGES {
            return Err(Error::TooLarge("PDF 쪽 수"));
        }
    }
    Ok(out)
}

pub(crate) fn extract<R: Read>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut b = Vec::new();
    reader.take(limits.max_total_bytes + 1).read_to_end(&mut b)?;
    if b.len() as u64 > limits.max_total_bytes {
        return Err(Error::TooLarge("PDF 파일 크기"));
    }
    if memchr::memmem::find(&b[..b.len().min(1024)], b"%PDF-").is_none() {
        return Err(Error::NotDocument("PDF 머리 없음"));
    }
    // 암호: 꼬리 사전·xref 스트림 사전의 `/Encrypt`.
    for at in memchr::memmem::find_iter(&b, b"/Encrypt") {
        let mut lx = Lexer::new(&b, at + 8);
        if matches!(lx.obj(false), Ok(Some(Obj::Ref(_) | Obj::Dict(_)))) {
            return Err(Error::Encrypted);
        }
    }
    let mut doc = Doc { objs: HashMap::new(), limits, deadline, inflated: 0 };
    load_objects(&b, &mut doc)?;
    drop(b);
    let pages = pages(&doc)?;
    if pages.is_empty() {
        return Err(broken("쪽이 없음"));
    }
    let mut it = Interp { doc: &mut doc, page: 0, lines: Vec::new(), fonts: HashMap::new(), cur: None, chars: 0 };
    for (i, page) in pages.iter().enumerate() {
        it.page = i as u32 + 1;
        it.fonts.clear();
        let res = it.doc.rdict(get(page, b"Resources")).cloned().unwrap_or_default();
        let contents: Vec<Obj> = match get(page, b"Contents").map(|c| it.doc.resolve(c).clone()) {
            Some(Obj::Array(a)) => a,
            Some(o @ Obj::Stream(..)) => vec![o],
            _ => vec![],
        };
        let mut data = Vec::new();
        for c in contents {
            if let Obj::Stream(d, raw) = it.doc.resolve(&c).clone() {
                if let Some(bytes) = it.doc.decode(&d, &raw)? {
                    data.extend_from_slice(&bytes);
                    data.push(b'\n');
                }
            }
        }
        it.run(&data, &res, IDENT, 0)?;
        it.end_line();
    }
    if it.chars == 0 {
        return Err(Error::ImageOnly);
    }
    let lines = std::mem::take(&mut it.lines);
    paragraphs(lines, limits)
}

/// 줄 → 문단 → 위계.
fn paragraphs(lines: Vec<Line>, limits: &Limits) -> Result<Vec<Para>> {
    // 같은 크기의 이어지는 줄을 한 문단으로.
    struct P {
        page: u32,
        size: f64,
        text: String,
        last_y: f64,
    }
    let mut ps: Vec<P> = Vec::new();
    for l in lines {
        let text = l.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            continue;
        }
        if let Some(p) = ps.last_mut() {
            let gap = p.last_y - l.y;
            if p.page == l.page
                && (p.size - l.size).abs() <= SIZE_EPS
                && gap > 0.0
                && gap <= l.size * 1.6
                && level_of(&text) == crate::BODY_LEVEL
                && level_of(&p.text) == crate::BODY_LEVEL
            {
                // 한국어 줄 끝은 낱말 가운데서 끊기지 않는 것이 보통이라 빈칸으로 잇는다.
                p.text.push(' ');
                p.text.push_str(&text);
                p.last_y = l.y;
                continue;
            }
        }
        ps.push(P { page: l.page, size: l.size, text, last_y: l.y });
    }
    // 본문 크기: 글자 수가 가장 많은 크기.
    let mut by_size: BTreeMap<i64, usize> = BTreeMap::new();
    for p in &ps {
        *by_size.entry((p.size * 10.0).round() as i64).or_default() += p.text.chars().count();
    }
    let body = by_size.iter().max_by_key(|(_, n)| **n).map_or(0, |(s, _)| *s) as f64 / 10.0;
    let key = |size: f64| (size * 10.0).round() as i64;
    let mut bigger: Vec<i64> = by_size.keys().copied().filter(|&s| s as f64 / 10.0 >= body * 1.15).collect();
    bigger.sort_unstable_by(|a, b| b.cmp(a));
    // 문서 첫 문단만 가장 큰 크기이면 제목(0)이고, 장·절 순위는 그다음 크기부터 센다.
    let title = ps.first().filter(|f| {
        bigger.first() == Some(&key(f.size))
            && ps.iter().filter(|p| key(p.size) == key(f.size)).count() == 1
            && f.text.chars().count() <= crate::MAX_TITLE_CHARS
            && level_of(&f.text) == crate::BODY_LEVEL
    });
    if title.is_some() {
        bigger.remove(0);
    }
    let rank = |size: f64| -> Option<u8> { bigger.iter().position(|&s| s == key(size)).map(|i| (i as u8 + 1).min(3)) };
    let mut out = Paras::new(limits);
    for (i, p) in ps.iter().enumerate() {
        let rule = level_of(&p.text);
        let hint = if rule != crate::BODY_LEVEL {
            Hint::Fixed(rule)
        } else {
            match rank(p.size) {
                _ if i == 0 && title.is_some() => Hint::Fixed(0),
                Some(r) => Hint::Fixed(r),
                None => Hint::Fixed(crate::BODY_LEVEL),
            }
        };
        out.push(&p.text, hint, Some(format!("{}쪽", p.page)))?;
    }
    Ok(out.paras)
}
