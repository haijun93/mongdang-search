//! 파일명 질의: 해석(`parse`) → 실행(`search`, 다중 스레드 SIMD 부분 문자열 찾기) → 결과(`Hit`).
//!
//! 문법(Everything과 비슷하게):
//! - 낱말은 공백으로 나누고 모두 들어 있어야 한다(AND, 순서 무관). 비교형(`kfind_core::fold`)으로 맞춘다:
//!   대소문자·NFC 무시, 글자·숫자가 아닌 것(공백·`.`·`_`·`-`)은 빼고 비교 → "예산집행"이 `예산_집행.hwp`를 찾는다.
//! - `"…"`: 따옴표 안을 한 낱말로. `-낱말`·`!낱말`: 그 낱말이 이름에 없어야 한다.
//! - `ext:hwp;pdf`: 확장자 중 하나. `path:낱말`: 조상 폴더 이름 중 하나가 그 낱말을 품음. `a\b`: `a`는 경로 조건, `b`는 이름 낱말.
//! - `file:`·`folder:`(`dir:`): 종류.
//! - 기호 낱말(SYMQUERY1): 비교형에서 모두 지워지는 낱말(`(`·`_`·`★`)은 그 글자가 **이름에 그대로 든 것**만
//!   찾는다(대소문자 무시, NFC). 다른 조건과 AND. `-(`·`!★`는 그 글자가 든 이름을 빼고, `path:(`·`(\b`는 그 글자가 든
//!   조상 폴더를 요구한다. `-`·`!` 하나만 있는 낱말은 다른 이름 낱말·제외 낱말이 있으면 입력 중인 연산자로 보고
//!   무시한다. 공백·보이지 않는 문자만 있는 낱말과 구분자(`;`·`\`·`/`)만 입력한 것은 조건이 아니다.
//!   `ext:` 값은 전과 같다(글자·숫자가 없는 값은 버림). 일치 순위는 일반 낱말만으로 매긴다.
//! - Q-F3(사용자 결정 2026-11-14): 구분 기호를 빼고 비교하는 넓은 일치는 그대로 두고, 관련도 순에서는 입력한 글자
//!   그대로(대소문자만 무시) 이름에 들어 있는 항목을 앞에 둔다("예산_집행" → `예산_집행.hwp`가 `예산집행.hwp`보다 앞).
//! - Q-F2: 크기 순(큰 것 먼저)·날짜 순(최근 먼저). 모르는 값(폴더 크기, MFT 열거 원천)은 맨 뒤.
//! - QSYNTAX1: 와일드카드·`(a|b)`·`size:`·`dm:`와 지원하지 않는 문법 안내는 `kfind_core::name_syntax`.
//!   안내가 있는 질의는 0건 대신 `Error::Query`를 돌려준다.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kfind_core::name_syntax::{Alt, Item, SIZE_MAX, parse_name_syntax};
use memchr::memmem::Finder;
use rayon::prelude::*;

use crate::index::{EXT_OTHER, SIZE_UNKNOWN, TIME_UNKNOWN, View, ext_fold, flag, make_key};
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Any,
    File,
    Dir,
}

/// 해석한 질의(낱말은 비교형 바이트, `*symbols`는 NFC·소문자로 맞춘 원래 글자).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    /// 이름에 모두 들어 있어야 하는 낱말(입력 순서).
    pub words: Vec<Vec<u8>>,
    /// 이름에 없어야 하는 낱말.
    pub not: Vec<Vec<u8>>,
    /// 확장자(하나라도).
    pub exts: Vec<Vec<u8>>,
    /// 조상 폴더 이름에 들어 있어야 하는 낱말(각각 어떤 조상이든).
    pub path: Vec<Vec<u8>>,
    pub kind: Kind,
    /// 글자 그대로 비교할 낱말(소문자). 비교형과 다른 낱말만(구분 기호 등이 있어 넓은 일치와 결과가 갈릴 때).
    pub literal: Vec<String>,
    /// 이름에 글자 그대로 모두 들어 있어야 하는 기호 낱말.
    pub symbols: Vec<String>,
    /// 이름에 글자 그대로 없어야 하는 기호 낱말.
    pub not_symbols: Vec<String>,
    /// 조상 폴더 이름에 글자 그대로 들어 있어야 하는 기호 낱말(각각 어떤 조상이든).
    pub path_symbols: Vec<String>,
    /// 묶음마다 하나라도 맞아야 한다(와일드카드·`a|b`).
    pub any: Vec<Vec<NameTerm>>,
    /// 이름이 맞으면 빼는 와일드카드 무늬(NFC·소문자).
    pub not_wild: Vec<String>,
    /// 파일 크기 [lo, hi]. 크기를 모르는 항목·폴더는 맞지 않는다.
    pub size: Option<(u64, u64)>,
    /// 고친 시각 [lo, hi)(FILETIME). 모르는 항목은 맞지 않는다.
    pub modified: Option<(i64, i64)>,
    /// 지원하지 않거나 읽을 수 없는 문법 안내.
    pub error: Option<String>,
}

/// `또는`·와일드카드의 한 갈래(비교 꼴).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameTerm {
    /// 비교형 낱말.
    Word(Vec<u8>),
    /// 기호 낱말.
    Symbol(String),
    /// 이름 전체와 맞추는 `*`·`?` 무늬.
    Wild(String),
    /// 초성 무늬(SEARCHQ1): 비교형 낱말에 한글 자음(호환 자모)이 섞인 것. 자음은 그 초성으로 시작하는 음절이나
    /// 같은 자음 글자에, 나머지 글자는 같은 글자에 맞는 연속 구간이 이름 비교형에 있으면 맞다(`ㅂㄱㅅ` → 보고서).
    Initials(String),
}

/// 호환 자모 자음 → 초성 번호(ㄱ 0 … ㅎ 18). 겹받침 자음(ㄳ 등)은 초성이 아니다.
fn choseong_index(c: char) -> Option<u32> {
    const CHO: &str = "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ";
    CHO.chars().position(|x| x == c).map(|i| i as u32)
}

/// 비교형 낱말이 초성 무늬인가: 2글자 이상이고 초성이 될 자음이 하나라도 있다. 자음 하나만은 너무 넓어 그대로 둔다.
fn initials_pattern(f: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(f).ok()?;
    (s.chars().count() >= 2 && s.chars().any(|c| choseong_index(c).is_some())).then(|| s.to_string())
}

#[derive(Clone, Copy)]
enum Ini {
    /// 그 초성으로 시작하는 음절의 코드 범위 [lo, hi]와 자음 글자 코드.
    Cho(u32, u32, u32),
    Ch(u32),
}

impl Ini {
    fn compile(p: &str) -> Vec<Ini> {
        p.chars()
            .map(|c| match choseong_index(c) {
                Some(i) => Ini::Cho(0xAC00 + 588 * i, 0xAC00 + 588 * i + 587, c as u32),
                None => Ini::Ch(c as u32),
            })
            .collect()
    }

    /// 이 무늬 글자에 맞는 글자의 UTF-8 첫 바이트들(1~3개). 이어지는 바이트(0x80~0xBF)와 겹치지 않는다.
    fn lead_bytes(self) -> Vec<u8> {
        let lead = |c: u32| char::from_u32(c).map(|ch| ch.encode_utf8(&mut [0; 4]).as_bytes()[0]);
        let mut out: Vec<u8> = match self {
            Ini::Ch(c) => lead(c).into_iter().collect(),
            Ini::Cho(lo, hi, j) => [lead(lo), lead(hi), lead(j)].into_iter().flatten().collect(),
        };
        out.sort_unstable();
        out.dedup();
        out
    }

    #[inline]
    fn eq(self, c: u32) -> bool {
        match self {
            Ini::Ch(x) => x == c,
            Ini::Cho(lo, hi, j) => (lo..=hi).contains(&c) || c == j,
        }
    }
}

/// UTF-8 글자 하나(비교형 버퍼는 올바른 UTF-8이다). (코드, 바이트 수). 잘린 끝은 0으로 읽는다.
#[inline]
fn decode_at(s: &[u8], i: usize) -> (u32, usize) {
    let b = s[i];
    let at = |k: usize| (s.get(i + k).copied().unwrap_or(0) & 0x3F) as u32;
    if b < 0x80 {
        (b as u32, 1)
    } else if b < 0xE0 {
        (((b & 0x1F) as u32) << 6 | at(1), 2)
    } else if b < 0xF0 {
        (((b & 0x0F) as u32) << 12 | at(1) << 6 | at(2), 3)
    } else {
        (((b & 0x07) as u32) << 18 | at(1) << 12 | at(2) << 6 | at(3), 4)
    }
}

/// 초성 무늬에 반드시 그대로 들어 있는 가장 긴 조각(자음이 아닌 글자 연속, 후보 좁히기용). 없으면 빈 값.
fn initials_hint(p: &str) -> Vec<u8> {
    p.split(|c| choseong_index(c).is_some()).max_by_key(|s| s.len()).unwrap_or("").as_bytes().to_vec()
}

/// `at` 에서 시작하는 글자들이 초성 무늬에 맞는가(바이트 선필터 뒤 확인용, 항목 경계는 부르는 쪽이 다시 본다).
#[inline]
fn initials_at(pat: &[Ini], hay: &[u8], at: usize) -> bool {
    let mut j = at;
    for p in pat {
        if j >= hay.len() {
            return false;
        }
        let (c, m) = decode_at(hay, j);
        if !p.eq(c) {
            return false;
        }
        j += m;
    }
    true
}

/// 이름 비교형에 초성 무늬에 맞는 연속 구간이 있는가.
fn initials_match(pat: &[Ini], fold: &[u8]) -> bool {
    let Some(&first) = pat.first() else { return true };
    let mut i = 0;
    while i < fold.len() {
        let (c, n) = decode_at(fold, i);
        if first.eq(c) {
            let mut j = i + n;
            let mut ok = true;
            for p in &pat[1..] {
                if j >= fold.len() {
                    // 남은 글자가 무늬보다 짧다: 뒤 시작점도 맞을 수 없다.
                    return false;
                }
                let (d, m) = decode_at(fold, j);
                if !p.eq(d) {
                    ok = false;
                    break;
                }
                j += m;
            }
            if ok {
                return true;
            }
        }
        i += n;
    }
    false
}

/// 조사 대체 검색(SEARCHQ1)용: 이름 낱말 끝 조사를 뗀 질의. 뗄 낱말이 없으면 None.
fn relaxed(q: &Query) -> Option<Query> {
    if q.error.is_some() {
        return None;
    }
    let mut r = q.clone();
    let mut changed = false;
    for w in &mut r.words {
        if let Some(stem) = std::str::from_utf8(w).ok().and_then(kfind_core::strip_particle) {
            *w = stem.as_bytes().to_vec();
            changed = true;
        }
    }
    // 글자 그대로 순위(Q-F3)는 원래 낱말 기준이라 뗀 질의에서는 쓰지 않는다.
    r.literal.clear();
    changed.then_some(r)
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
            && self.not.is_empty()
            && self.exts.is_empty()
            && self.path.is_empty()
            && self.symbols.is_empty()
            && self.not_symbols.is_empty()
            && self.path_symbols.is_empty()
            && self.kind == Kind::Any
            && self.any.is_empty()
            && self.not_wild.is_empty()
            && self.size.is_none()
            && self.modified.is_none()
            && self.error.is_none()
    }
}

fn fold_b(s: &str) -> Vec<u8> {
    kfind_core::fold(s).into_bytes()
}

fn strip_prefix_ci<'a>(s: &'a str, p: &str) -> Option<&'a str> {
    if s.len() >= p.len() && s.is_char_boundary(p.len()) && s[..p.len()].eq_ignore_ascii_case(p) {
        Some(&s[p.len()..])
    } else {
        None
    }
}

/// 글자 그대로 비교하는 꼴: NFC → 소문자.
fn literal_form(s: &str) -> String {
    kfind_core::nfc(s).to_lowercase()
}

/// 비교형이 빈 낱말을 기호 낱말로. 공백·제어 문자·폭 없는 문자뿐이면 조건이 아니다.
fn symbol(s: &str) -> Option<String> {
    let blank = |c: char| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    (!s.chars().all(blank)).then(|| literal_form(s))
}

/// 경로 조건 한 칸. `.`·`..`·`?`(`\\?\` 머리)는 경로 표기라 조건이 아니다.
fn push_path(q: &mut Query, part: &str) {
    let f = fold_b(part);
    if !f.is_empty() {
        q.path.push(f);
    } else if !matches!(part, "." | ".." | "?") {
        q.path_symbols.extend(symbol(part));
    }
}

/// 갈래 낱말 → 비교 꼴. 조건이 될 수 없으면 None.
fn name_term(alt: &Alt) -> Option<NameTerm> {
    match alt {
        Alt::Wild(w) => Some(NameTerm::Wild(literal_form(w))),
        Alt::Word(w) => {
            let f = fold_b(w);
            if f.is_empty() { symbol(w).map(NameTerm::Symbol) } else { Some(NameTerm::Word(f)) }
        }
    }
}

/// 질의 글 → `Query`. `dm:`의 '오늘'은 지금 지역 날짜.
pub fn parse(text: &str) -> Query {
    parse_at(text, local::today())
}

/// `today`(년, 월, 일)를 오늘로 보고 해석한다.
pub fn parse_at(text: &str, today: (i64, u32, u32)) -> Query {
    let mut q = Query::default();
    // `-`·`!` 하나짜리 낱말은 다 읽은 뒤에 정한다.
    let mut lone = Vec::new();
    for item in parse_name_syntax(text, today) {
        let t = match item {
            Item::Plain(t) => t,
            Item::Any { alts, negate: false } => {
                let group: Vec<NameTerm> = alts.iter().filter_map(name_term).collect();
                if !group.is_empty() {
                    q.any.push(group);
                }
                continue;
            }
            Item::Any { alts, negate: true } => {
                for term in alts.iter().filter_map(name_term) {
                    match term {
                        NameTerm::Word(w) => q.not.push(w),
                        NameTerm::Symbol(s) => q.not_symbols.push(s),
                        NameTerm::Wild(w) => q.not_wild.push(w),
                        // `name_term`은 초성 무늬를 만들지 않는다.
                        NameTerm::Initials(_) => {}
                    }
                }
                continue;
            }
            Item::Dirs(dirs) => {
                for d in &dirs {
                    push_path(&mut q, d);
                }
                continue;
            }
            Item::Size(lo, hi) => {
                let (a, b) = q.size.unwrap_or((0, SIZE_MAX));
                q.size = Some((a.max(lo), b.min(hi)));
                continue;
            }
            Item::Modified(start, end) => {
                // 양 끝 값은 '모르는 시각'(i64::MIN)을 넣지 않는 범위.
                let (a, b) = q.modified.unwrap_or((i64::MIN + 1, i64::MAX));
                q.modified = Some((
                    a.max(start.map_or(i64::MIN + 1, local::day_start)),
                    b.min(end.map_or(i64::MAX, local::day_start)),
                ));
                continue;
            }
            Item::Error(e) => {
                q.error.get_or_insert(e);
                continue;
            }
        };
        if let Some(r) = strip_prefix_ci(&t, "ext:") {
            for e in r.split([';', ',', '|']) {
                let f = fold_b(e.trim_start_matches('.'));
                if !f.is_empty() && !q.exts.contains(&f) {
                    q.exts.push(f);
                }
            }
            continue;
        }
        if let Some(r) = strip_prefix_ci(&t, "path:") {
            for c in r.split(['\\', '/']) {
                push_path(&mut q, c);
            }
            continue;
        }
        if t.eq_ignore_ascii_case("file:") {
            q.kind = Kind::File;
            continue;
        }
        if t.eq_ignore_ascii_case("folder:") || t.eq_ignore_ascii_case("dir:") {
            q.kind = Kind::Dir;
            continue;
        }
        if (t.starts_with('-') || t.starts_with('!')) && t.chars().count() > 1 {
            let f = fold_b(&t[1..]);
            if !f.is_empty() {
                q.not.push(f);
            } else {
                q.not_symbols.extend(symbol(&t[1..]));
            }
            continue;
        }
        if t == "-" || t == "!" {
            lone.push(t);
            continue;
        }
        if t.contains(['\\', '/']) {
            let parts: Vec<&str> = t.split(['\\', '/']).collect();
            let (last, dirs) = parts.split_last().unwrap();
            for d in dirs {
                push_path(&mut q, d);
            }
            let f = fold_b(last);
            if !f.is_empty() {
                q.words.push(f);
            } else {
                q.symbols.extend(symbol(last));
            }
            continue;
        }
        let f = fold_b(&t);
        if let Some(p) = initials_pattern(&f) {
            // 초성 자리는 그 자음 글자 자체에도 맞으므로 이름에 자모가 그대로 든 것(기존 일치)도 찾는다.
            q.any.push(vec![NameTerm::Initials(p)]);
            continue;
        }
        if !f.is_empty() {
            let raw = t.to_lowercase();
            if raw.as_bytes() != f.as_slice() {
                q.literal.push(raw);
            }
            q.words.push(f);
        } else {
            q.symbols.extend(symbol(&t));
        }
    }
    if q.words.is_empty() && q.not.is_empty() && q.symbols.is_empty() && q.not_symbols.is_empty() {
        q.symbols = lone;
    }
    q
}

/// `;` 묶음 나누기. 따옴표 안의 `;`와 `ext:hwp;pdf` 꼴(ext: 낱말 안, 바로 뒤에 글자가 이어지는 `;`)은 가르지 않는다.
/// `;` 가 없으면 입력 전체를 하나로 돌려준다(1묶음 = 기존 `parse` 와 같은 입력).
pub fn split_groups(text: &str) -> Vec<String> {
    kfind_core::split_semicolon_groups(text)
}

/// 질의 글 → `;` 로 나눈 묶음별 `Query`(빈 묶음은 버림). 모두 비면 빈 질의 하나.
/// 묶음이 하나뿐이면 `vec![parse(text)]` 와 같다.
pub fn parse_groups(text: &str) -> Vec<Query> {
    parse_groups_at(text, local::today())
}

/// `parse_groups`에 오늘 날짜를 준 것.
pub fn parse_groups_at(text: &str, today: (i64, u32, u32)) -> Vec<Query> {
    let parts = split_groups(text);
    if parts.len() == 1 {
        return vec![parse_at(&parts[0], today)];
    }
    let mut out: Vec<Query> = parts.iter().map(|g| parse_at(g, today)).filter(|q| !q.is_empty()).collect();
    if out.is_empty() {
        out.push(Query::default());
    }
    out
}

/// 결과 순서.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// 이름 완전 일치 > 앞부분 일치 > 그 밖, 같은 등급은 얕은 경로 → 이름 순(IS1 Q12).
    #[default]
    Relevance,
    /// 비교형 이름 순(Everything 기본 정렬과 같은 꼴).
    Name,
    /// 경로 순(DFS 번호 순).
    Path,
    /// 크기 순(큰 것 먼저, 모르는 크기는 맨 뒤). Q-F2.
    Size,
    /// 고친 날짜 순(최근 먼저, 모르는 날짜는 맨 뒤). Q-F2.
    Date,
}

impl Sort {
    /// 파이프·설정 글 → 정렬. 모르는 글은 None.
    pub fn parse(s: &str) -> Option<Sort> {
        Some(match s {
            "relevance" => Sort::Relevance,
            "name" => Sort::Name,
            "path" => Sort::Path,
            "size" => Sort::Size,
            "date" => Sort::Date,
            _ => return None,
        })
    }
}

/// 대소문자 무시 포함(ASCII는 할당 없이).
fn contains_ci(hay: &str, needle_lower: &str) -> bool {
    if hay.is_ascii() && needle_lower.is_ascii() {
        let (h, n) = (hay.as_bytes(), needle_lower.as_bytes());
        n.is_empty() || h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
    } else {
        hay.to_lowercase().contains(needle_lower)
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// 돌려줄 상위 건수.
    pub limit: usize,
    pub sort: Sort,
    /// 결과에서 뺄 폴더(그 폴더와 하위 전부) 번호.
    pub deny: Vec<u32>,
    /// 숨김·시스템 항목 포함(기본: 포함, Everything과 같음).
    pub hidden: bool,
    pub cancel: Option<Arc<AtomicBool>>,
    /// 병렬로 나누지 않는 최대 바이트(시험·측정용 조절).
    pub serial_bytes: usize,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            limit: 100,
            sort: Sort::Relevance,
            deny: Vec::new(),
            hidden: true,
            cancel: None,
            serial_bytes: 256 * 1024,
        }
    }
}

/// 질의 결과: 전체 개수와 상위 번호.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Results {
    pub total: usize,
    pub top: Vec<u32>,
    /// 앞 결과 안에서만 걸렀는가(측정·시험용).
    pub narrowed: bool,
}

/// 화면에 보낼 한 줄.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub id: u32,
    pub name: String,
    pub dir: String,
    pub is_dir: bool,
    /// 크기(바이트). 모르면 None.
    pub size: Option<u64>,
    /// 고친 시각(FILETIME 100ns). 모르면 None.
    pub mtime: Option<i64>,
}

pub fn hits(v: &View, top: &[u32]) -> Vec<Hit> {
    top.iter()
        .map(|&id| Hit {
            id,
            name: v.name_of(id).to_string(),
            dir: v.dir_path(id),
            is_dir: v.flags[id as usize] & flag::DIR != 0,
            size: Some(v.size[id as usize]).filter(|&s| s != SIZE_UNKNOWN),
            mtime: Some(v.mtime[id as usize]).filter(|&t| t != TIME_UNKNOWN),
        })
        .collect()
}

// ───────────── 구간 계산 ─────────────

type Ranges = Vec<(u32, u32)>;

fn normalize(mut r: Ranges) -> Ranges {
    r.retain(|&(a, b)| a < b);
    r.sort_unstable();
    let mut out: Ranges = Vec::with_capacity(r.len());
    for (a, b) in r {
        if let Some(last) = out.last_mut() {
            if a <= last.1 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        out.push((a, b));
    }
    out
}

fn intersect(x: &Ranges, y: &Ranges) -> Ranges {
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < x.len() && j < y.len() {
        let a = x[i].0.max(y[j].0);
        let b = x[i].1.min(y[j].1);
        if a < b {
            out.push((a, b));
        }
        if x[i].1 < y[j].1 { i += 1 } else { j += 1 }
    }
    out
}

fn subtract(x: &Ranges, y: &Ranges) -> Ranges {
    let mut out = Vec::new();
    let mut j = 0;
    for &(mut a, b) in x {
        while j < y.len() && y[j].1 <= a {
            j += 1;
        }
        let mut k = j;
        while k < y.len() && y[k].0 < b {
            if y[k].0 > a {
                out.push((a, y[k].0));
            }
            a = a.max(y[k].1);
            k += 1;
        }
        if a < b {
            out.push((a, b));
        }
    }
    out
}

fn in_ranges(r: &Ranges, i: u32) -> bool {
    let k = r.partition_point(|&(a, _)| a <= i);
    k > 0 && i < r[k - 1].1
}

// ───────────── 기호 낱말 ─────────────

/// 원래 이름의 바이트를 바로 찾은 결과가 "NFC·소문자 이름에 들어 있다"와 어떤 관계인가.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Raw {
    /// 같다. 이름을 정규화하지 않는다.
    Exact,
    /// 바이트에 없으면 없다. 있으면 NFC 로 다시 확인한다(`<`·`=`·`>`·`←`·`→`·`↔`는 결합 문자와 합쳐진다).
    Superset,
    /// 바이트로는 알 수 없다(정규화·소문자화가 그 글자를 만들 수 있음).
    Unknown,
}

fn raw_rule(w: &str) -> Raw {
    // NFC 가 다른 글자에서 만들어 내지 않는 글자만(`;`·`` ` ``·`·`·`〈`·`〉`는 만들어 낼 수 있어 뺀다).
    // 유니코드 전수로 확인한 범위다(SYMQUERY1).
    let stable = |c: char| match c {
        ';' | '`' => false,
        _ => {
            c.is_ascii()
                || matches!(c, '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}' | '\u{2190}'..='\u{2199}'
                    | '\u{2460}'..='\u{27bf}' | '\u{3001}'..='\u{3003}' | '\u{300a}'..='\u{3011}'
                    | '\u{3200}'..='\u{33ff}' | '\u{ff01}'..='\u{ff5e}')
        }
    };
    if w.to_uppercase() != w || !w.chars().all(stable) {
        Raw::Unknown
    } else if w.contains(['<', '=', '>', '←', '→', '↔']) {
        Raw::Superset
    } else {
        Raw::Exact
    }
}

/// 원래 이름에서 글자 그대로 찾는 기호 낱말(비교형 버퍼에는 기호가 없다).
struct Symbol<'q> {
    finder: Finder<'q>,
    raw: Raw,
    /// 대소문자가 있는 기호(Ⓐ 등). 이름도 소문자로 바꿔 찾는다.
    cased: bool,
}

impl<'q> Symbol<'q> {
    fn new(w: &'q str) -> Symbol<'q> {
        Symbol { finder: Finder::new(w.as_bytes()), raw: raw_rule(w), cased: w.to_uppercase() != w }
    }

    fn list(words: &'q [String]) -> Vec<Symbol<'q>> {
        words.iter().map(|w| Symbol::new(w)).collect()
    }

    #[inline]
    fn in_name(&self, name: &str) -> bool {
        if self.raw != Raw::Unknown {
            let hit = self.finder.find(name.as_bytes()).is_some();
            if !hit || self.raw == Raw::Exact {
                return hit;
            }
        }
        let name = kfind_core::nfc(name);
        if self.cased {
            self.finder.find(name.to_lowercase().as_bytes()).is_some()
        } else {
            self.finder.find(name.as_bytes()).is_some()
        }
    }
}

/// 이름에 기호 낱말이 든 살아 있는 기본판 폴더의 하위 구간(`path_ranges`의 기호판).
fn symbol_path_ranges(v: &View, s: &Symbol, threads_ok: bool) -> Ranges {
    let range = |i: u32| {
        let fl = v.flags[i as usize];
        (fl & flag::DIR != 0 && fl & flag::DELETED == 0 && s.in_name(v.name_of(i)))
            .then(|| (i + 1, v.end[i as usize]))
    };
    let found: Ranges = if threads_ok {
        (0..v.base_len).into_par_iter().with_min_len(4096).filter_map(range).collect()
    } else {
        (0..v.base_len).filter_map(range).collect()
    };
    normalize(found)
}

// ───────────── 와일드카드·또는 ─────────────

/// 이름 전체가 무늬에 맞는가. 무늬는 NFC·소문자, 이름은 ASCII면 대소문자를 여기서 무시한다. `?`는 글자 하나.
fn glob(pattern: &[u8], name: &[u8]) -> bool {
    // 다음 글자의 첫 바이트.
    let step = |i: usize| i + 1 + name[i + 1..].iter().take_while(|&&b| b & 0xC0 == 0x80).count();
    let (mut p, mut n) = (0, 0);
    // 마지막 `*` 다음 무늬 위치와, 그 `*`가 지금까지 삼킨 이름 위치.
    let mut back: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                back = Some((p + 1, n));
                p += 1;
            }
            Some(b'?') => {
                p += 1;
                n = step(n);
            }
            Some(&c) if c == name[n].to_ascii_lowercase() => {
                p += 1;
                n += 1;
            }
            _ => match back {
                Some((bp, bn)) => {
                    let next = step(bn);
                    back = Some((bp, next));
                    p = bp;
                    n = next;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

fn wild_match(pattern: &str, name: &str) -> bool {
    // ASCII·완성형 한글뿐인 이름은 이미 NFC이고 ASCII 말고는 대소문자가 없어 사본을 만들지 않는다.
    if name.chars().all(|c| c.is_ascii() || matches!(c, '\u{ac00}'..='\u{d7a3}')) {
        glob(pattern.as_bytes(), name.as_bytes())
    } else {
        glob(pattern.as_bytes(), literal_form(name).as_bytes())
    }
}

/// 무늬에 반드시 들어 있는 가장 긴 조각의 비교형(후보 좁히기용). 없으면 빈 값.
fn wild_hint(pattern: &str) -> Vec<u8> {
    pattern.split(['*', '?']).map(fold_b).max_by_key(|f| f.len()).unwrap_or_default()
}

enum Term<'q> {
    Word(Finder<'q>),
    Symbol(Symbol<'q>),
    Wild(&'q str),
    Initials(Vec<Ini>),
}

impl<'q> Term<'q> {
    fn new(t: &'q NameTerm) -> Term<'q> {
        match t {
            NameTerm::Word(w) => Term::Word(Finder::new(w.as_slice())),
            NameTerm::Symbol(s) => Term::Symbol(Symbol::new(s)),
            NameTerm::Wild(w) => Term::Wild(w),
            NameTerm::Initials(p) => Term::Initials(Ini::compile(p)),
        }
    }

    #[inline]
    fn matches(&self, v: &View, i: u32) -> bool {
        match self {
            Term::Word(f) => f.find(v.fold_of(i)).is_some(),
            Term::Symbol(s) => s.in_name(v.name_of(i)),
            Term::Wild(w) => wild_match(w, v.name_of(i)),
            Term::Initials(p) => initials_match(p, v.fold_of(i)),
        }
    }
}

// ───────────── 실행 ─────────────

struct Plan<'q> {
    primary: Option<Finder<'q>>,
    /// 비교형 낱말이 없을 때 원래 이름 덩어리를 훑을 기호 낱말(후보만 좁히고 `accept`가 다시 확인).
    name_primary: Option<Finder<'q>>,
    /// 등급을 매길 첫 낱말.
    first: Option<&'q [u8]>,
    others: Vec<Finder<'q>>,
    not: Vec<Finder<'q>>,
    path: Vec<Finder<'q>>,
    symbols: Vec<Symbol<'q>>,
    not_symbols: Vec<Symbol<'q>>,
    path_symbols: Vec<Symbol<'q>>,
    /// 아래 네 조건 가운데 하나라도 있는가(없는 질의는 이 확인을 건너뛴다).
    extended: bool,
    any: Vec<Vec<Term<'q>>>,
    not_wild: &'q [String],
    size: Option<(u64, u64)>,
    modified: Option<(i64, i64)>,
    ext_ok: Option<Vec<bool>>,
    ext_words: &'q [Vec<u8>],
    literal: &'q [String],
    kind: Kind,
    hidden: bool,
    sort: Sort,
    limit: usize,
    /// 기본판에서 훑을 구간(경로 조건·제외 폴더 반영).
    allowed: Ranges,
    /// 덧붙인 항목·옮긴 폴더 아래 항목에 부모 사슬 확인이 필요한가.
    walk: bool,
    walk_all: bool,
    deny: Vec<u32>,
    /// MONGSPLIT2: 낱말 없이 초성 무늬만 있을 때의 바이트 선필터(첫 무늬 글자의 UTF-8 첫 바이트들).
    initials_scan: Option<(Vec<Ini>, Vec<u8>)>,
}

#[derive(Default)]
struct Out {
    count: usize,
    top: Vec<(u64, u32)>,
    ids: Vec<u32>,
}

#[inline]
fn cmp_cand(v: &View, a: (u64, u32), b: (u64, u32), sort: Sort) -> std::cmp::Ordering {
    a.0.cmp(&b.0)
        .then_with(|| {
            if sort == Sort::Path {
                std::cmp::Ordering::Equal
            } else {
                v.fold_of(a.1).cmp(v.fold_of(b.1))
            }
        })
        .then(a.1.cmp(&b.1))
}

impl Out {
    #[inline]
    fn offer(&mut self, v: &View, limit: usize, sort: Sort, c: (u64, u32)) {
        if limit == 0 {
            return;
        }
        // 전수 스냅샷은 순서대로 삽입하지 않고 merge에서 한 번만 정렬한다.
        if limit == usize::MAX {
            self.top.push(c);
            return;
        }
        if self.top.len() == limit {
            let last = *self.top.last().unwrap();
            if c.0 > last.0 || cmp_cand(v, c, last, sort) != std::cmp::Ordering::Less {
                return;
            }
            self.top.pop();
        }
        let pos = self
            .top
            .partition_point(|&x| cmp_cand(v, x, c, sort) == std::cmp::Ordering::Less);
        self.top.insert(pos, c);
    }
}

impl<'q> Plan<'q> {
    #[inline]
    fn key(&self, v: &View, i: u32) -> u64 {
        match self.sort {
            Sort::Path => i as u64,
            Sort::Name => make_key(0, v.fold_of(i)) & ((1u64 << 56) - 1),
            Sort::Size => match v.size[i as usize] {
                SIZE_UNKNOWN => u64::MAX,
                s => u64::MAX - 1 - s,
            },
            Sort::Date => match v.mtime[i as usize] {
                TIME_UNKNOWN => u64::MAX,
                t => (i64::MAX - t.max(0)) as u64,
            },
            Sort::Relevance => {
                let base = make_key(v.depth[i as usize] as u32, v.fold_of(i)) & ((1u64 << 62) - 1);
                // 글자 그대로 일치가 아니면 맨 위 비트(Q-F3). 등급은 그다음 2비트, 깊이·이름 앞부분은 한 비트 줄여
                // 아래에 둔다(같은 열쇠끼리는 비교형 전체로 다시 가르므로 순서는 그대로).
                let nonliteral = !self.literal.is_empty()
                    && !self.literal.iter().all(|w| contains_ci(v.name_of(i), w));
                let g = match self.first {
                    Some(w) => {
                        let f = v.fold_of(i);
                        if f == w {
                            0
                        } else if f.starts_with(w) {
                            1
                        } else {
                            2
                        }
                    }
                    None => 2,
                };
                ((nonliteral as u64) << 63) | (g << 61) | (base >> 1)
            }
        }
    }

    /// 1차 낱말 말고 나머지 조건(표지·종류·확장자·낱말·제외 낱말·경로).
    #[inline]
    fn accept(&self, v: &View, i: u32, check_primary: bool, check_path: bool) -> bool {
        let fl = v.flags[i as usize];
        if fl & flag::DELETED != 0 {
            return false;
        }
        match self.kind {
            Kind::Any => {}
            Kind::File => {
                if fl & flag::DIR != 0 {
                    return false;
                }
            }
            Kind::Dir => {
                if fl & flag::DIR == 0 {
                    return false;
                }
            }
        }
        if !self.hidden && fl & (flag::HIDDEN | flag::SYSTEM) != 0 {
            return false;
        }
        if let Some(ok) = &self.ext_ok {
            let e = v.ext[i as usize];
            let good = if e == EXT_OTHER {
                ext_fold(v.name_of(i), fl & flag::DIR != 0)
                    .map(|f| self.ext_words.iter().any(|w| w.as_slice() == f.as_bytes()))
                    .unwrap_or(false)
            } else {
                ok.get(e as usize).copied().unwrap_or(false)
            };
            if !good {
                return false;
            }
        }
        if !self.others.is_empty() || !self.not.is_empty() || check_primary {
            let f = v.fold_of(i);
            if check_primary {
                if let Some(p) = &self.primary {
                    if p.find(f).is_none() {
                        return false;
                    }
                }
            }
            for o in &self.others {
                if o.find(f).is_none() {
                    return false;
                }
            }
            for o in &self.not {
                if o.find(f).is_some() {
                    return false;
                }
            }
        }
        if !self.symbols.is_empty() || !self.not_symbols.is_empty() {
            let name = v.name_of(i);
            if !self.symbols.iter().all(|s| s.in_name(name)) || self.not_symbols.iter().any(|s| s.in_name(name)) {
                return false;
            }
        }
        if self.extended && !(self.accept_values(v, i, fl) && self.accept_names(v, i)) {
            return false;
        }
        if check_path && self.walk && (self.walk_all || i >= v.base_len) && !self.walk_ok(v, i) {
            return false;
        }
        true
    }

    /// 크기·날짜 조건.
    #[inline(never)]
    fn accept_values(&self, v: &View, i: u32, fl: u8) -> bool {
        // 상한 `hi`는 모르는 크기(SIZE_UNKNOWN)보다 작고, 하한 날짜는 모르는 시각(TIME_UNKNOWN)보다 크다.
        self.size.is_none_or(|(lo, hi)| fl & flag::DIR == 0 && (lo..=hi).contains(&v.size[i as usize]))
            && self.modified.is_none_or(|(lo, hi)| (lo..hi).contains(&v.mtime[i as usize]))
    }

    /// 또는·와일드카드 조건.
    #[inline(never)]
    fn accept_names(&self, v: &View, i: u32) -> bool {
        self.any.iter().all(|g| g.iter().any(|t| t.matches(v, i)))
            && !self.not_wild.iter().any(|w| wild_match(w, v.name_of(i)))
    }

    /// 부모 사슬로 경로 조건·제외 폴더 확인.
    fn walk_ok(&self, v: &View, i: u32) -> bool {
        if self.deny.contains(&i) {
            return false;
        }
        let mut need: u64 = if self.path.len() >= 64 {
            u64::MAX
        } else {
            (1u64 << self.path.len()) - 1
        };
        for a in v.ancestors(i) {
            if self.deny.contains(&a) {
                return false;
            }
            if need != 0 {
                let f = v.fold_of(a);
                for (k, p) in self.path.iter().enumerate().take(64) {
                    if need & (1 << k) != 0 && p.find(f).is_some() {
                        need &= !(1 << k);
                    }
                }
            }
        }
        need == 0 && self.path_symbols.iter().all(|s| v.ancestors(i).any(|a| s.in_name(v.name_of(a))))
    }

    #[inline]
    fn take(&self, v: &View, i: u32, out: &mut Out, collect: bool) {
        out.count += 1;
        if collect {
            out.ids.push(i);
        }
        let k = self.key(v, i);
        out.offer(v, self.limit, self.sort, (k, i));
    }

    /// 항목 구간 [a,b)를 훑는다.
    fn scan(
        &self,
        v: &View,
        a: u32,
        b: u32,
        collect: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<Out> {
        let mut out = Out::default();
        let check_path = true;
        let found = match (&self.primary, &self.name_primary) {
            (Some(f), _) => Some((f, v.fold_off, v.fold)),
            (None, Some(f)) => Some((f, v.name_off, v.name)),
            (None, None) => None,
        };
        let Some((fin, off, pool)) = found else {
            if let Some((pat, leads)) = &self.initials_scan {
                return self.scan_initials(v, a, b, pat, leads, collect, cancel);
            }
            for i in a..b {
                if (i & 0xFFFF) == 0 && cancelled(cancel) {
                    return Err(Error::Cancelled);
                }
                if self.accept(v, i, false, check_path) {
                    self.take(v, i, &mut out, collect);
                }
            }
            return Ok(out);
        };
        let base = off[a as usize] as usize;
        let hay = &pool[base..off[b as usize] as usize];
        let mut pos = 0usize;
        let mut cur = a as usize;
        let b = b as usize;
        let mut n = 0u32;
        while pos < hay.len() {
            let Some(r) = fin.find(&hay[pos..]) else {
                break;
            };
            let p = (base + pos + r) as u32;
            // 질주 탐색: off[cur] <= p < off[cur+1]인 cur.
            let mut step = 1usize;
            while cur + step < b && off[cur + step] <= p {
                step <<= 1;
            }
            let lo = cur + (step >> 1);
            let hi = (cur + step).min(b);
            cur = lo + off[lo..hi].partition_point(|&o| o <= p) - 1;
            let i = cur as u32;
            if self.accept(v, i, false, check_path) {
                self.take(v, i, &mut out, collect);
            }
            cur += 1;
            pos = off[cur] as usize - base;
            n += 1;
            if (n & 0x3FFF) == 0 && cancelled(cancel) {
                return Err(Error::Cancelled);
            }
        }
        Ok(out)
    }

    /// MONGSPLIT2: 초성 무늬만 있는 질의의 훑기. 글자마다 풀어 비교하던 것을, 첫 무늬 글자의 UTF-8 첫 바이트를
    /// `memchr`(SIMD)로 찾아 그 자리에서만 무늬를 맞춰 보고, 맞으면 항목을 찾아 전체 조건(`accept`)으로 확인한다.
    /// 결과는 예전 훑기와 같다(같은 `accept`).
    #[allow(clippy::too_many_arguments)]
    fn scan_initials(
        &self,
        v: &View,
        a: u32,
        b: u32,
        pat: &[Ini],
        leads: &[u8],
        collect: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<Out> {
        let mut out = Out::default();
        let off = v.fold_off;
        let base = off[a as usize] as usize;
        let hay = &v.fold[base..off[b as usize] as usize];
        let find = |h: &[u8]| match *leads {
            [x] => memchr::memchr(x, h),
            [x, y] => memchr::memchr2(x, y, h),
            [x, y, z, ..] => memchr::memchr3(x, y, z, h),
            [] => None,
        };
        let (mut pos, mut cur, b) = (0usize, a as usize, b as usize);
        let mut n = 0u32;
        while pos < hay.len() {
            let Some(r) = find(&hay[pos..]) else { break };
            let at = pos + r;
            n += 1;
            if (n & 0x3FFF) == 0 && cancelled(cancel) {
                return Err(Error::Cancelled);
            }
            if !initials_at(pat, hay, at) {
                pos = at + 1;
                continue;
            }
            let p = (base + at) as u32;
            let mut step = 1usize;
            while cur + step < b && off[cur + step] <= p {
                step <<= 1;
            }
            let lo = cur + (step >> 1);
            let hi = (cur + step).min(b);
            cur = lo + off[lo..hi].partition_point(|&o| o <= p) - 1;
            if self.accept(v, cur as u32, false, true) {
                self.take(v, cur as u32, &mut out, collect);
            }
            cur += 1;
            if cur >= b {
                break;
            }
            pos = off[cur] as usize - base;
        }
        Ok(out)
    }

    fn verify_any(&self, v: &View, cands: &[u32], collect: bool, full: bool) -> Out {
        if full {
            self.verify_full(v, cands, collect)
        } else {
            self.verify(v, cands, collect)
        }
    }

    /// 다른 묶음의 후보 번호를 이 묶음 조건 전부(경로·제외 포함)로 확인한다(`;` 교집합용).
    fn verify_full(&self, v: &View, cands: &[u32], collect: bool) -> Out {
        let mut out = Out::default();
        for &i in cands {
            if i < v.base_len && !in_ranges(&self.allowed, i) {
                continue;
            }
            if self.accept(v, i, true, true) {
                self.take(v, i, &mut out, collect);
            }
        }
        out
    }

    /// 앞 결과(후보 번호)만 확인한다. 후보는 경로·제외·종류·확장자 조건을 이미 지난 것.
    fn verify(&self, v: &View, cands: &[u32], collect: bool) -> Out {
        let mut out = Out::default();
        for &i in cands {
            if self.accept(v, i, true, false) {
                self.take(v, i, &mut out, collect);
            }
        }
        out
    }
}

#[inline]
fn cancelled(c: Option<&AtomicBool>) -> bool {
    c.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

/// 낱말 목록에서 다른 낱말에 들어 있는 것을 뺀다(같은 뜻, 확인 줄이기).
fn reduce_words(words: &[Vec<u8>]) -> Vec<&[u8]> {
    let mut out: Vec<&[u8]> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        let covered = words.iter().enumerate().any(|(j, o)| {
            j != i
                && o.len() >= w.len()
                && memchr::memmem::find(o, w).is_some()
                && (o.len() > w.len() || j < i)
        });
        if !covered {
            out.push(w.as_slice());
        }
    }
    out
}

fn path_ranges(v: &View, w: &[u8], threads_ok: bool) -> Ranges {
    // 이 낱말을 품은 살아 있는 기본판 폴더의 하위 구간(폴더 자신은 빼고).
    let fin = Finder::new(w);
    let n = v.base_len as usize;
    if n == 0 {
        return Vec::new();
    }
    let chunks = chunk_ranges(
        v,
        &[(0, n as u32)],
        if threads_ok {
            rayon::current_num_threads() * 4
        } else {
            1
        },
        64 * 1024,
    );
    let parts: Vec<Ranges> = chunks
        .par_iter()
        .map(|&(a, b)| {
            let mut r = Vec::new();
            let off = v.fold_off;
            let base = off[a as usize] as usize;
            let hay = &v.fold[base..off[b as usize] as usize];
            let mut pos = 0;
            let mut cur = a as usize;
            while pos < hay.len() {
                let Some(x) = fin.find(&hay[pos..]) else {
                    break;
                };
                let p = (base + pos + x) as u32;
                cur += off[cur..b as usize].partition_point(|&o| o <= p) - 1;
                let fl = v.flags[cur];
                if fl & flag::DIR != 0 && fl & flag::DELETED == 0 {
                    r.push((cur as u32 + 1, v.end[cur]));
                }
                cur += 1;
                pos = off[cur] as usize - base;
            }
            r
        })
        .collect();
    normalize(parts.into_iter().flatten().collect())
}

/// 구간들을 비슷한 바이트 크기의 조각(항목 경계)으로 나눈다.
pub(crate) fn chunk_ranges(
    v: &View,
    regions: &[(u32, u32)],
    parts: usize,
    min_bytes: usize,
) -> Vec<(u32, u32)> {
    let bytes = |a: u32, b: u32| (v.fold_off[b as usize] - v.fold_off[a as usize]) as usize;
    let total: usize = regions.iter().map(|&(a, b)| bytes(a, b)).sum();
    let target = (total / parts.max(1)).max(min_bytes).max(1);
    let mut out = Vec::new();
    for &(a, b) in regions {
        let mut s = a;
        while s < b {
            let want = v.fold_off[s as usize] as usize + target;
            let mut e = s + v.fold_off[s as usize..=b as usize]
                .partition_point(|&o| (o as usize) < want) as u32;
            e = e.clamp(s + 1, b);
            out.push((s, e));
            s = e;
        }
    }
    out
}

fn merge(
    v: &View,
    outs: Vec<Out>,
    limit: usize,
    sort: Sort,
    collect: bool,
) -> (usize, Vec<u32>, Vec<u32>) {
    let total = outs.iter().map(|o| o.count).sum();
    let mut all: Vec<(u64, u32)> = Vec::with_capacity(outs.iter().map(|o| o.top.len()).sum());
    let mut ids = Vec::new();
    if collect {
        ids.reserve(total);
    }
    for o in outs {
        all.extend(o.top);
        if collect {
            ids.extend(o.ids);
        }
    }
    all.sort_unstable_by(|&a, &b| cmp_cand(v, a, b, sort));
    all.truncate(limit);
    (total, all.into_iter().map(|c| c.1).collect(), ids)
}

fn plan<'q>(v: &View, q: &'q Query, opts: &Options, reduced: &[&'q [u8]], hints: &'q [Vec<u8>]) -> Plan<'q> {
    // 와일드카드의 고정 조각도 후보를 좁히는 낱말이다(순위에는 쓰지 않는다).
    let mut needed = reduced.to_vec();
    needed.extend(hints.iter().map(|h| h.as_slice()));
    let reduced = needed.as_slice();
    // 1차 낱말: 가장 긴 것(대개 가장 드묾).
    let pi = (0..reduced.len()).max_by_key(|&k| (reduced[k].len(), std::cmp::Reverse(k)));
    let primary = pi.map(|k| Finder::new(reduced[k]));
    let others = reduced
        .iter()
        .enumerate()
        .filter(|(k, _)| Some(*k) != pi)
        .map(|(_, w)| Finder::new(*w))
        .collect();
    let ext_ok = if q.exts.is_empty() {
        None
    } else {
        let mut ok = vec![false; v.exts.len()];
        for e in &q.exts {
            if let Some(id) = v.exts.find(e) {
                ok[id as usize] = true;
            }
        }
        Some(ok)
    };
    let path_symbols = Symbol::list(&q.path_symbols);
    let has_cond = !q.path.is_empty() || !path_symbols.is_empty() || !opts.deny.is_empty();
    let mut allowed: Ranges = vec![(0, v.base_len)];
    let walk_all = v.dirty && has_cond;
    if has_cond && !walk_all {
        let multi = v.fold.len() > opts.serial_bytes;
        for w in &q.path {
            let r = path_ranges(v, w, multi);
            allowed = intersect(&allowed, &r);
        }
        for s in &path_symbols {
            allowed = intersect(&allowed, &symbol_path_ranges(v, s, multi));
        }
        let deny: Ranges = normalize(
            opts.deny
                .iter()
                .filter(|&&d| d < v.base_len)
                .map(|&d| (d, v.end[d as usize]))
                .collect(),
        );
        allowed = subtract(&allowed, &deny);
    }
    // 원래 이름 덩어리에는 구분자가 없어 두 이름에 걸친 일치가 나올 수 있다(`accept`가 거른다).
    let name_primary = if primary.is_some() {
        None
    } else {
        q.symbols
            .iter()
            .filter(|w| raw_rule(w) != Raw::Unknown)
            .max_by_key(|w| w.len())
            .map(|w| Finder::new(w.as_bytes()))
    };
    Plan {
        primary,
        name_primary,
        first: q.words.first().map(|w| w.as_slice()),
        others,
        not: q.not.iter().map(|w| Finder::new(w.as_slice())).collect(),
        path: q.path.iter().map(|w| Finder::new(w.as_slice())).collect(),
        symbols: Symbol::list(&q.symbols),
        not_symbols: Symbol::list(&q.not_symbols),
        path_symbols,
        extended: !q.any.is_empty() || !q.not_wild.is_empty() || q.size.is_some() || q.modified.is_some(),
        any: q.any.iter().map(|g| g.iter().map(Term::new).collect()).collect(),
        not_wild: &q.not_wild,
        size: q.size,
        modified: q.modified,
        ext_ok,
        ext_words: &q.exts,
        literal: &q.literal,
        kind: q.kind,
        hidden: opts.hidden,
        sort: opts.sort,
        limit: opts.limit,
        allowed,
        walk: has_cond,
        walk_all,
        deny: opts.deny.clone(),
        // 확장자 조건이 있으면 예전 항목별 훑기가 확장자로 먼저 거르므로 더 빠르다(측정: ext:hwpx 26ms 대 48ms).
        initials_scan: q
            .exts
            .is_empty()
            .then_some(())
            .and_then(|_| q.any.iter()
            .find_map(|g| match g.as_slice() {
                [NameTerm::Initials(p)] => Some(Ini::compile(p)),
                _ => None,
            })
            .and_then(|pat| {
                let leads = pat.first()?.lead_bytes();
                Some((pat, leads))
            })),
    }
}

fn run(
    v: &View,
    q: &Query,
    opts: &Options,
    cands: Option<&[u32]>,
    collect: bool,
    full_verify: bool,
) -> Result<(usize, Vec<u32>, Vec<u32>)> {
    check(q)?;
    let reduced = reduce_words(&q.words);
    let hints: Vec<Vec<u8>> = q
        .any
        .iter()
        .filter_map(|g| match g.as_slice() {
            [NameTerm::Wild(w)] => Some(wild_hint(w)).filter(|h| !h.is_empty()),
            [NameTerm::Initials(p)] => Some(initials_hint(p)).filter(|h| !h.is_empty()),
            _ => None,
        })
        .collect();
    let p = plan(v, q, opts, &reduced, &hints);
    let cancel = opts.cancel.as_deref();
    let threads = rayon::current_num_threads().max(1);
    if let Some(c) = cands {
        let parts = if c.len() < 50_000 { 1 } else { threads * 4 };
        let size = c.len().div_ceil(parts).max(1);
        let outs: Vec<Out> = if parts == 1 {
            vec![p.verify_any(v, c, collect, full_verify)]
        } else {
            c.par_chunks(size)
                .map(|ch| p.verify_any(v, ch, collect, full_verify))
                .collect()
        };
        if cancelled(cancel) {
            return Err(Error::Cancelled);
        }
        return Ok(merge(v, outs, opts.limit, opts.sort, collect));
    }
    let mut regions: Vec<(u32, u32)> = p.allowed.clone();
    if (v.len() as u32) > v.base_len {
        regions.push((v.base_len, v.len() as u32));
    }
    let bytes: usize = regions
        .iter()
        .map(|&(a, b)| (v.fold_off[b as usize] - v.fold_off[a as usize]) as usize)
        .sum();
    let outs: Vec<Out> = if bytes <= opts.serial_bytes {
        let mut o = Vec::with_capacity(regions.len());
        for &(a, b) in &regions {
            o.push(p.scan(v, a, b, collect, cancel)?);
        }
        o
    } else {
        let chunks = chunk_ranges(v, &regions, threads * 4, 32 * 1024);
        chunks
            .par_iter()
            .map(|&(a, b)| p.scan(v, a, b, collect, cancel))
            .collect::<Result<Vec<Out>>>()?
    };
    Ok(merge(v, outs, opts.limit, opts.sort, collect))
}

/// 원래 질의가 0건일 때 부른다: 조사를 뗀 질의로 처음부터 찾아 1건 이상이면 그 결과(SEARCHQ1).
fn run_relaxed(v: &View, q: &Query, opts: &Options, collect: bool) -> Result<Option<(usize, Vec<u32>, Vec<u32>)>> {
    let Some(r) = relaxed(q) else { return Ok(None) };
    let out = run(v, &r, opts, None, collect, false)?;
    Ok((out.0 > 0).then_some(out))
}

fn check(q: &Query) -> Result<()> {
    match &q.error {
        Some(e) => Err(Error::Query(e.clone())),
        None => Ok(()),
    }
}

/// 한 번 질의(앞 결과를 쓰지 않음).
pub fn search(v: &View, q: &Query, opts: &Options) -> Result<Results> {
    let (mut total, mut top, _) = run(v, q, opts, None, false, false)?;
    if total == 0 {
        if let Some((t, tp, _)) = run_relaxed(v, q, opts, false)? {
            (total, top) = (t, tp);
        }
    }
    Ok(Results {
        total,
        top,
        narrowed: false,
    })
}

/// SEMI1 opt-in: filename is one paragraph, therefore all group terms must
/// occur in that filename. Verify literal punctuation before applying the limit.
pub fn search_related(v: &View, text: &str, opts: &Options) -> Result<Results> {
    use kfind_core::related_query::{parse_related_query, related_matches_single as related_matches, related_normalized};
    let groups=parse_related_query(text).map_err(crate::Error::Corrupt)?;
    if groups.is_empty() { return Ok(Results { total:0,top:Vec::new(),narrowed:false }); }
    let q=Query { words:groups.iter().flat_map(|g|g.terms.iter()).map(|t|fold_b(t)).filter(|t|!t.is_empty()).collect(),..Query::default() };
    let mut candidates_options=opts.clone();
    candidates_options.limit=0;
    let (_,_,candidates)=run(v,&q,&candidates_options,None,true,false)?;
    let mut ids=Vec::new();
    for id in candidates {
        if cancelled(opts.cancel.as_deref()) { return Err(Error::Cancelled); }
        if groups.iter().all(|g|related_matches(v.name_of(id),g)) { ids.push(id); }
    }
    // Every filename has the same hierarchy and one match per group.
    ids.sort_by_cached_key(|&i|related_normalized(&format!("{}/{}",v.dir_path(i),v.name_of(i))));
    let total=ids.len();
    ids.truncate(opts.limit);
    Ok(Results { total,top:ids,narrowed:false })
}

/// 묶음이 얼마나 희소(결과가 적을)해 보이는가: 1차 낱말 길이 > 확장자 > 경로 조건 > 낱말 수.
fn sparsity(q: &Query) -> (usize, bool, usize, usize) {
    let wild = q.any.iter().filter_map(|g| match g.as_slice() {
        [NameTerm::Wild(w)] => Some(wild_hint(w).len()),
        _ => None,
    });
    let longest = q.words.iter().map(|w| w.len()).chain(wild).max().unwrap_or(0);
    (longest, !q.exts.is_empty(), q.path.len(), q.words.len())
}

/// 같은 범위 조건 아래, 새 질의의 일치가 늘 앞 질의의 일치 안에 드는가.
fn refines(old: &Query, new: &Query) -> bool {
    old.kind == new.kind
        && old.error.is_none()
        && new.error.is_none()
        && old.any.iter().all(|g| new.any.contains(g))
        && old.not_wild.iter().all(|w| new.not_wild.contains(w))
        && (old.size.is_none() || old.size == new.size)
        && (old.modified.is_none() || old.modified == new.modified)
        && old.exts == new.exts
        && old.path == new.path
        && old.path_symbols == new.path_symbols
        && old.not.iter().all(|w| new.not.contains(w))
        && old.not_symbols.iter().all(|w| new.not_symbols.contains(w))
        && old.symbols.iter().all(|w| new.symbols.iter().any(|n| n.contains(w.as_str())))
        && old.words.iter().all(|w| {
            new.words
                .iter()
                .any(|n| memchr::memmem::find(n, w).is_some())
        })
}

struct Last {
    generation: u64,
    len: usize,
    q: Query,
    deny: Vec<u32>,
    hidden: bool,
    ids: Vec<u32>,
}

/// 입력할 때마다 부르는 질의기. 새 질의가 앞 질의의 연장(낱말이 길어지거나 늘어남)이면 앞 일치 안에서만 거른다.
#[derive(Default)]
pub struct Searcher {
    last: Option<Last>,
    /// 앞 일치를 기억하는 최대 개수.
    pub max_keep: usize,
}

impl Searcher {
    pub fn new() -> Self {
        Searcher {
            last: None,
            max_keep: 1 << 24,
        }
    }

    pub fn clear(&mut self) {
        self.last = None;
    }

    /// `;` 묶음 교집합(같은 이름이 모든 묶음 조건을 만족). 묶음 하나면 `search` 와 완전히 같다.
    /// 희소해 보이는 묶음(1차 낱말이 길고 확장자·경로 조건이 있는 것)을 먼저 훑고, 나머지 묶음은 그 후보만 확인한다.
    /// 후보가 0이 되면 뒤 묶음은 평가하지 않는다. 여러 묶음일 때는 앞 결과 좁히기 캐시를 쓰지 않는다.
    pub fn search_groups(
        &mut self,
        v: &View,
        generation: u64,
        groups: &[Query],
        opts: &Options,
    ) -> Result<Results> {
        match groups {
            [] => return self.search(v, generation, &Query::default(), opts),
            [one] => return self.search(v, generation, one, opts),
            _ => {}
        }
        self.last = None;
        // 앞 묶음이 0건이어도 뒤 묶음의 문법 안내를 잃지 않게 먼저 본다.
        groups.iter().try_for_each(check)?;
        let mut order: Vec<&Query> = groups.iter().collect();
        order.sort_by_key(|q| std::cmp::Reverse(sparsity(q)));
        let mut all = opts.clone();
        all.limit = 0;
        let (last, rest) = order.split_last().expect("2+ groups");
        let mut ids: Option<Vec<u32>> = None;
        for q in rest {
            let (_, _, found) = run(v, q, &all, ids.as_deref(), true, ids.is_some())?;
            if found.is_empty() {
                return Ok(Results::default());
            }
            ids = Some(found);
        }
        let (total, top, _) = run(v, last, opts, ids.as_deref(), false, true)?;
        Ok(Results { total, top, narrowed: false })
    }

    /// `generation`: 색인 세대(바뀌면 앞 결과를 버린다).
    pub fn search(
        &mut self,
        v: &View,
        generation: u64,
        q: &Query,
        opts: &Options,
    ) -> Result<Results> {
        let last = self.last.take();
        let cands = last
            .filter(|l| {
                l.generation == generation
                    && l.len == v.len()
                    && l.deny == opts.deny
                    && l.hidden == opts.hidden
                    && refines(&l.q, q)
            })
            .map(|l| l.ids);
        let narrowed = cands.is_some();
        let r = run(v, q, opts, cands.as_deref(), true, false);
        let (total, top, ids) = match r {
            Ok(x) => x,
            Err(e) => {
                self.last = None;
                return Err(e);
            }
        };
        if total == 0 {
            match run_relaxed(v, q, opts, false) {
                // 조사를 뗀 결과는 이 질의의 일치가 아니므로 좁히기에 쓰지 않는다(다음 입력은 처음부터).
                Ok(Some((total, top, _))) => return Ok(Results { total, top, narrowed: false }),
                Ok(None) => {}
                Err(e) => return Err(e),
            }
        }
        self.last = if ids.len() <= self.max_keep {
            Some(Last {
                generation,
                len: v.len(),
                q: q.clone(),
                deny: opts.deny.clone(),
                hidden: opts.hidden,
                ids,
            })
        } else {
            None
        };
        Ok(Results {
            total,
            top,
            narrowed,
        })
    }
}

/// 지역 날짜(`dm:`)와 FILETIME.
mod local {
    use kfind_core::name_syntax::days_from_civil;

    /// 1601-01-01부터 1970-01-01까지의 100ns.
    const EPOCH: i64 = 116_444_736_000_000_000;
    const DAY: i64 = 864_000_000_000;

    #[cfg(windows)]
    pub fn today() -> (i64, u32, u32) {
        // SAFETY: 출력 구조체 하나를 채운다.
        let t = unsafe {
            let mut t = std::mem::zeroed();
            windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
            t
        };
        (i64::from(t.wYear), u32::from(t.wMonth), u32::from(t.wDay))
    }

    #[cfg(not(windows))]
    pub fn today() -> (i64, u32, u32) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        civil((secs / 86_400) as i64)
    }

    /// 1970-01-01부터 센 날 → (년, 월, 일).
    fn civil(days: i64) -> (i64, u32, u32) {
        let mut y = 1970 + days.div_euclid(366);
        while days_from_civil(y + 1, 1, 1) <= days {
            y += 1;
        }
        let mut m = 12;
        while days_from_civil(y, m, 1) > days {
            m -= 1;
        }
        (y, m, (days - days_from_civil(y, m, 1)) as u32 + 1)
    }

    /// 그 지역 날짜가 시작하는 FILETIME(UTC). 바꾸지 못하면 UTC 자정.
    pub fn day_start(day: i64) -> i64 {
        let utc = day.saturating_mul(DAY).saturating_add(EPOCH);
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
            use windows_sys::Win32::System::Time::{SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime};
            let (y, m, d) = civil(day);
            // SAFETY: 입출력 구조체는 모두 이 함수의 지역 값이다. 시간대 null은 현재 시간대.
            unsafe {
                let mut local: SYSTEMTIME = std::mem::zeroed();
                local.wYear = y.clamp(1601, 30_827) as u16;
                local.wMonth = m as u16;
                local.wDay = d as u16;
                let mut system: SYSTEMTIME = std::mem::zeroed();
                let mut ft: FILETIME = std::mem::zeroed();
                if TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local, &mut system) != 0
                    && SystemTimeToFileTime(&system, &mut ft) != 0
                {
                    return (i64::from(ft.dwHighDateTime) << 32) | i64::from(ft.dwLowDateTime);
                }
            }
        }
        utc
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MONGSPLIT2: 초성 바이트 선필터 훑기가 이름마다 글자를 풀어 맞추던 예전 방식(`initials_match`)과 같은 결과.
    /// 항목 경계를 넘는 가짜 일치(앞 이름 끝 + 뒤 이름 앞), 자모가 그대로 든 이름, 큰 범위(병렬 훑기)를 포함한다.
    #[test]
    fn initials_prefilter_equals_brute_force() {
        let pieces = ["보", "고", "서", "ㅂ", "ㄱ", "a", "예", "산", "주", "차", "장", "_", "1", "ㅅ", "ㅈ", "회", "의", "록"];
        let mut b = crate::Builder::new();
        b.add_volume("C:", 5);
        b.push(0, 6, 5, "폴더", 0x10);
        let mut seed = 7u64;
        let mut names = Vec::new();
        for i in 0..60_000u64 {
            let mut s = String::new();
            for _ in 0..(1 + i % 7) {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                s.push_str(pieces[(seed >> 33) as usize % pieces.len()]);
            }
            names.push(s.clone());
            b.push(0, 100 + i, 6, &s, 0);
        }
        // 경계: '…보' + '고서…' 는 이어 붙이면 ㅂㄱㅅ 이지만 어느 한 이름에도 없다.
        b.push(0, 99_000_000, 6, "가나다보", 0);
        b.push(0, 99_000_001, 6, "고서라", 0);
        let index = b.finish();
        let v = index.view();
        for pattern in ["ㅂㄱㅅ", "ㅈㅊㅈ", "ㅎㅇㄹ", "ㅅㅅ", "ㅂa", "ㄱㅅ ㅂㄱ", "ㅇㅅ ext:없음"] {
            let q = parse(pattern);
            let opts = Options { limit: usize::MAX, ..Options::default() };
            let got = search(&v, &q, &opts).unwrap();
            let pats: Vec<Vec<Ini>> = q
                .any
                .iter()
                .filter_map(|g| match g.as_slice() {
                    [NameTerm::Initials(p)] => Some(Ini::compile(p)),
                    _ => None,
                })
                .collect();
            let want = (0..v.len() as u32)
                .filter(|&i| v.flags[i as usize] & flag::DIR == 0)
                .filter(|&i| pats.iter().all(|p| initials_match(p, v.fold_of(i))))
                .filter(|_| !pattern.contains("ext:"))
                .count();
            assert_eq!(got.total, want, "{pattern}");
        }
        let q = parse("ㅂㄱㅅ");
        let top = search(&v, &q, &Options { limit: usize::MAX, ..Options::default() }).unwrap();
        let hit_names: Vec<&str> = top.top.iter().map(|&i| v.name_of(i)).collect();
        assert!(!hit_names.contains(&"가나다보") && !hit_names.contains(&"고서라"), "경계를 넘는 일치는 없다");
    }

    #[test]
    fn parse_basic() {
        let q = parse("예산 집행 -초안 ext:hwp;.PDF path:문서 file:");
        assert_eq!(
            q.words,
            vec!["예산".as_bytes().to_vec(), "집행".as_bytes().to_vec()]
        );
        assert_eq!(q.not, vec!["초안".as_bytes().to_vec()]);
        assert_eq!(q.exts, vec![b"hwp".to_vec(), b"pdf".to_vec()]);
        assert_eq!(q.path, vec!["문서".as_bytes().to_vec()]);
        assert_eq!(q.kind, Kind::File);
        let q = parse("\"Annual Report\" docs\\plan");
        assert_eq!(q.words, vec![b"annualreport".to_vec(), b"plan".to_vec()]);
        assert_eq!(q.path, vec![b"docs".to_vec()]);
        let q = parse("folder: !tmp - .");
        assert_eq!(q.kind, Kind::Dir);
        assert_eq!(q.not, vec![b"tmp".to_vec()]);
        assert!(q.words.is_empty());
    }

    #[test]
    fn ranges_ops() {
        let a = vec![(0, 10), (20, 30)];
        let b = vec![(5, 25)];
        assert_eq!(intersect(&a, &b), vec![(5, 10), (20, 25)]);
        assert_eq!(subtract(&a, &b), vec![(0, 5), (25, 30)]);
        assert_eq!(
            subtract(&a, &vec![(0, 10), (21, 22)]),
            vec![(20, 21), (22, 30)]
        );
        assert_eq!(
            normalize(vec![(3, 5), (0, 4), (6, 6), (5, 7)]),
            vec![(0, 7)]
        );
        assert!(in_ranges(&a, 25) && !in_ranges(&a, 10) && in_ranges(&a, 0));
    }

    #[test]
    fn refine_rules() {
        assert!(refines(&parse("보"), &parse("보고")));
        assert!(refines(&parse("보고"), &parse("보고 2026")));
        assert!(refines(&parse("a"), &parse("ba")));
        assert!(!refines(&parse("보고"), &parse("보")));
        assert!(!refines(&parse("a ext:pdf"), &parse("ab")));
        assert!(refines(&parse("a -x"), &parse("ab -x -y")));
        assert!(!refines(&parse("a -x"), &parse("ab")));
    }

    #[test]
    fn reduce() {
        let w = vec![
            b"ab".to_vec(),
            b"abc".to_vec(),
            b"x".to_vec(),
            b"ab".to_vec(),
        ];
        assert_eq!(reduce_words(&w), vec![b"abc".as_slice(), b"x".as_slice()]);
    }

    #[test]
    fn split_groups_rules() {
        assert_eq!(split_groups("예산 집행"), vec!["예산 집행"]);
        assert_eq!(split_groups("2026; 공사 계약"), vec!["2026", " 공사 계약"]);
        // ext: 안의 ; 는 가르지 않는다.
        assert_eq!(split_groups("예산 ext:hwp;pdf"), vec!["예산 ext:hwp;pdf"]);
        assert_eq!(split_groups("예산;ext:hwp;pdf"), vec!["예산", "ext:hwp;pdf"]);
        // 따옴표 안도 가르지 않는다.
        assert_eq!(split_groups("\"a;b\" c"), vec!["\"a;b\" c"]);
        assert_eq!(split_groups("a;;b"), vec!["a", "", "b"]);
    }

    #[test]
    fn parse_groups_drops_empty_and_matches_parse_for_one() {
        for t in ["", "예산 집행 -초안 ext:hwp;.PDF path:문서 file:", r#""Annual Report" docs\plan"#, "folder: !tmp - ."] {
            assert_eq!(parse_groups(t), vec![parse(t)], "{t}");
        }
        assert_eq!(parse_groups("a;b;c").len(), 3);
        assert_eq!(parse_groups("a; ;b").len(), 2);
        assert_eq!(parse_groups(";"), vec![Query::default()]);
        assert_eq!(parse_groups("예산;ext:hwp;pdf")[1].exts, vec![b"hwp".to_vec(), b"pdf".to_vec()]);
    }
}
