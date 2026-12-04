//! 질의 넓히기(SEARCHQ3): 약어 사전, 한자·영문 혼용 대응표, 오타 거리. 입출력이 없다.
//!
//! - **약어**(`Synonyms`): 내장 목록(`docs/search_abbreviations.tsv`)과 사용자 목록. 질의의 보통 낱말이 약어(또는
//!   본딧말)와 비교형으로 같으면 상대 꼴도 함께 찾는다(OR). 약어가 아닌 낱말은 건드리지 않는다.
//! - **한자·영문 혼용**(`variant_expansions`): 색인을 다시 만들지 않고 질의 쪽에서 `기본계획안`↔`기본계획案`,
//!   `제5차`↔`第5次`, `붙임`↔`附件`, `smart`↔`스마트` 같은 갈래를 만든다. 원래 질의 결과가 `FEW_RESULTS`건 미만일
//!   때만 쓰고, 더 찾은 것은 원래 결과 뒤에 붙인다(원래 결과의 순서는 그대로).
//! - **오타 거리**(`typo_cost`): 글자 하나 차이(바꿈·더함·뺌·이웃 글자 맞바꿈). 한글 음절은 두벌식 자판 글쇠열로
//!   풀어 자모 하나 차이·이웃 글쇠 오타를 더 가깝게 본다.
//!
//! 질의 글 고쳐 쓰기는 **보통 낱말**(따옴표 안·`ext:` 같은 조건·`-제외`·와일드카드·`(a|b)`가 아닌 것)만 바꾼다.
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::fold::fold;

/// 내장 약어 사전(저장소 `docs/search_abbreviations.tsv`).
pub const BUILTIN_ABBREVIATIONS: &str = include_str!("../../../docs/search_abbreviations.tsv");

/// 한자·영문 혼용 갈래를 더 찾는 기준: 원래 질의 결과가 이 수보다 적을 때만(첫 화면 위쪽 다섯 줄을 못 채울 때).
pub const FEW_RESULTS: usize = 5;

/// 낱말 하나에서 만드는 갈래의 최대 수.
pub const MAX_ALTERNATIVES: usize = 4;

/// 오타 제안으로 받아들이는 최대 거리(글자 하나 바꿈·더함·뺌 = 1).
pub const MAX_TYPO_COST: f32 = 1.0;

/// 약어 한 쌍.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Abbreviation {
    pub short: String,
    pub long: String,
}

impl Abbreviation {
    pub fn new(short: impl Into<String>, long: impl Into<String>) -> Self {
        Abbreviation { short: short.into(), long: long.into() }
    }
}

/// `약어<TAB>본딧말` 줄 목록을 읽는다. 빈 줄·`#` 줄은 건너뛴다. 읽지 못한 줄 번호(1부터)를 함께 돌려준다.
pub fn parse_abbreviations(text: &str) -> (Vec<Abbreviation>, Vec<usize>) {
    let mut out = Vec::new();
    let mut bad = Vec::new();
    for (n, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match entry(line, '\t') {
            Some(a) => out.push(a),
            None => bad.push(n + 1),
        }
    }
    (out, bad)
}

/// 사용자가 한 줄로 적은 약어(`기재부=기획재정부`, `기재부→기획재정부`, `기재부<TAB>기획재정부`).
pub fn parse_abbreviation_entry(text: &str) -> Option<Abbreviation> {
    let text = text.trim();
    ['\t', '=', '→'].into_iter().find_map(|sep| entry(text, sep))
}

fn entry(line: &str, sep: char) -> Option<Abbreviation> {
    let (a, b) = line.split_once(sep)?;
    let (a, b) = (a.trim(), b.trim());
    if b.contains(sep) {
        return None;
    }
    let (fa, fb) = (fold(a), fold(b));
    (!fa.is_empty() && !fb.is_empty() && fa != fb).then(|| Abbreviation::new(a, b.replace(char::is_whitespace, "")))
}

/// 내장 약어 목록.
pub fn builtin_abbreviations() -> &'static [Abbreviation] {
    static LIST: OnceLock<Vec<Abbreviation>> = OnceLock::new();
    LIST.get_or_init(|| parse_abbreviations(BUILTIN_ABBREVIATIONS).0)
}

/// 약어 ↔ 본딧말 찾기표(비교형 열쇠, 양방향).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Synonyms {
    by_fold: HashMap<String, Vec<String>>,
}

impl Synonyms {
    pub fn new(entries: &[Abbreviation]) -> Self {
        let mut s = Synonyms::default();
        for e in entries {
            s.add(&e.short, &e.long);
            // 본딧말 → 약어: 2글자 이하 영문 약어(`IT`·`AI`)는 다른 영어 낱말 속에도 흔해(email, edit) 거꾸로 넓히지 않는다.
            if !short_ascii(&e.short) {
                s.add(&e.long, &e.short);
            }
        }
        s
    }

    /// 내장 목록만.
    pub fn builtin() -> &'static Synonyms {
        static S: OnceLock<Synonyms> = OnceLock::new();
        S.get_or_init(|| Synonyms::new(builtin_abbreviations()))
    }

    /// 내장 목록 + 사용자 목록.
    pub fn with_user(user: &[Abbreviation]) -> Self {
        let mut all = builtin_abbreviations().to_vec();
        all.extend(user.iter().cloned());
        Synonyms::new(&all)
    }

    fn add(&mut self, from: &str, to: &str) {
        let list = self.by_fold.entry(fold(from)).or_default();
        if !list.iter().any(|x| fold(x) == fold(to)) {
            list.push(to.to_string());
        }
    }

    pub fn is_empty(&self) -> bool {
        self.by_fold.is_empty()
    }

    /// 낱말(비교형으로 맞춤)의 상대 꼴. 없으면 빈 목록.
    pub fn alternatives(&self, word: &str) -> Vec<String> {
        let mut v = self.by_fold.get(&fold(word)).cloned().unwrap_or_default();
        v.truncate(MAX_ALTERNATIVES);
        v
    }
}

fn short_ascii(s: &str) -> bool {
    let f = fold(s);
    f.is_ascii() && f.len() <= 2
}

/// 넓힌 까닭.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpandKind {
    /// 약어·본딧말(늘 함께 찾음).
    Abbreviation,
    /// 한자·영문 혼용(결과가 적을 때만).
    Variant,
}

/// 질의 낱말 하나를 넓힌 것.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expansion {
    /// 질의에 적힌 낱말 그대로.
    pub word: String,
    /// 함께 찾을 꼴.
    pub alts: Vec<String>,
    pub kind: ExpandKind,
}

/// 질의 글의 보통 낱말 위치(바이트 [시작, 끝)).
fn plain_tokens(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut in_quote = false;
    let mut start = None;
    let mut push = |a: usize, b: usize, in_quote: &mut bool| {
        let t = &text[a..b];
        let quotes = t.chars().filter(|c| matches!(c, '"' | '“' | '”')).count();
        let was = *in_quote;
        if quotes % 2 == 1 {
            *in_quote = !*in_quote;
        }
        let plain = !was
            && quotes == 0
            && !t.starts_with(['-', '!'])
            && !t.contains([':', '*', '?', '(', ')', '|', '\\', '/', ';', '<', '>'])
            && !fold(t).is_empty();
        if plain {
            out.push((a, b));
        }
    };
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if let Some(a) = start.take() {
                push(a, i, &mut in_quote);
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(a) = start {
        push(a, text.len(), &mut in_quote);
    }
    out
}

/// 질의의 보통 낱말 가운데 약어 사전에 있는 것.
pub fn abbreviation_expansions(text: &str, syn: &Synonyms) -> Vec<Expansion> {
    if syn.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<Expansion> = Vec::new();
    for (a, b) in plain_tokens(text) {
        let word = &text[a..b];
        let alts = syn.alternatives(word);
        if !alts.is_empty() && !out.iter().any(|e| fold(&e.word) == fold(word)) {
            out.push(Expansion { word: word.to_string(), alts, kind: ExpandKind::Abbreviation });
        }
    }
    out
}

/// 문서 관행 한자 ↔ 한글(부분 일치로 바꿈). 한 글자짜리는 `variants_of`가 따로 다룬다.
const HANJA: &[(&str, &str)] = &[
    ("붙임", "附件"),
    ("첨부", "添附"),
    ("결재", "決裁"),
    ("결정", "決定"),
    ("결산", "決算"),
    ("결의", "決議"),
    ("결과", "結果"),
    ("계획", "計劃"),
    ("보고", "報告"),
    ("회의", "會議"),
    ("공문", "公文"),
    ("기안", "起案"),
    ("시행", "施行"),
    ("예산", "豫算"),
    ("대외비", "對外秘"),
    ("비공개", "非公開"),
    ("최종", "最終"),
    ("수정", "修正"),
    ("협조", "協助"),
    ("통보", "通報"),
    ("검토", "檢討"),
];

/// 한 글자 한자 ↔ 한글(낱말 전체가 그 글자일 때만).
const HANJA_ONE: &[(char, char)] = &[('결', '決'), ('안', '案'), ('붙', '附'), ('차', '次')];

/// 순번 표기: 제N차 ↔ 第N次 등.
const ORDINAL: &[(char, char)] = &[('차', '次'), ('회', '回'), ('호', '號'), ('조', '條')];

/// 문서에 흔한 영어 ↔ 한글 표기(비교형). 영어 4글자 이상은 낱말 속에서도, 그보다 짧으면 낱말 전체일 때만 바꾼다.
const LOANWORDS: &[(&str, &str)] = &[
    ("smart", "스마트"),
    ("wifi", "와이파이"),
    ("center", "센터"),
    ("centre", "센터"),
    ("data", "데이터"),
    ("system", "시스템"),
    ("platform", "플랫폼"),
    ("program", "프로그램"),
    ("manual", "매뉴얼"),
    ("guideline", "가이드라인"),
    ("guide", "가이드"),
    ("workshop", "워크숍"),
    ("seminar", "세미나"),
    ("forum", "포럼"),
    ("campaign", "캠페인"),
    ("consulting", "컨설팅"),
    ("monitoring", "모니터링"),
    ("network", "네트워크"),
    ("digital", "디지털"),
    ("online", "온라인"),
    ("offline", "오프라인"),
    ("mobile", "모바일"),
    ("homepage", "홈페이지"),
    ("email", "이메일"),
    ("version", "버전"),
    ("startup", "스타트업"),
    ("project", "프로젝트"),
    ("design", "디자인"),
    ("test", "테스트"),
    ("city", "시티"),
    ("care", "케어"),
    ("bus", "버스"),
    ("taxi", "택시"),
    ("hub", "허브"),
    ("app", "앱"),
];

/// 낱말 하나(비교형)의 한자·영문 혼용 갈래. 없으면 빈 목록.
pub fn variants_of(word: &str) -> Vec<String> {
    let w = fold(word);
    let chars: Vec<char> = w.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: String| {
        if s != w && !s.is_empty() && !out.contains(&s) && out.len() < MAX_ALTERNATIVES {
            out.push(s);
        }
    };
    // 제N차 ↔ 第N次: 숫자 앞뒤 글자를 함께 바꾼다.
    add(ordinal(&chars, |c| (c == '제').then_some('第'), |c| ORDINAL.iter().find(|p| p.0 == c).map(|p| p.1)));
    add(ordinal(&chars, |c| (c == '第').then_some('제'), |c| ORDINAL.iter().find(|p| p.1 == c).map(|p| p.0)));
    // 낱말 끝 안 ↔ 案(기본계획안 ↔ 기본계획(案)).
    if chars.len() >= 3 {
        match chars.last() {
            Some('안') => add(format!("{}案", &w[..w.len() - '안'.len_utf8()])),
            Some('案') => add(format!("{}안", &w[..w.len() - '案'.len_utf8()])),
            _ => {}
        }
    }
    if chars.len() == 1 {
        for &(k, h) in HANJA_ONE {
            if chars[0] == k {
                add(h.to_string());
            } else if chars[0] == h {
                add(k.to_string());
            }
        }
    }
    for &(k, h) in HANJA {
        if w.contains(k) {
            add(w.replacen(k, h, 1));
        } else if w.contains(h) {
            add(w.replacen(h, k, 1));
        }
    }
    for &(e, k) in LOANWORDS {
        if w == e || (e.len() >= 4 && w.contains(e)) {
            add(w.replacen(e, k, 1));
        } else if w == k || (k.chars().count() >= 2 && w.contains(k)) {
            add(w.replacen(k, e, 1));
        }
    }
    out
}

fn ordinal(chars: &[char], head: impl Fn(char) -> Option<char>, tail: impl Fn(char) -> Option<char>) -> String {
    let mut out: Vec<char> = chars.to_vec();
    let mut changed = false;
    let mut i = 0;
    while i < chars.len() {
        if let Some(h) = head(chars[i]) {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < chars.len() {
                if let Some(t) = tail(chars[j]) {
                    out[i] = h;
                    out[j] = t;
                    changed = true;
                    i = j;
                }
            }
        }
        i += 1;
    }
    if changed { out.into_iter().collect() } else { String::new() }
}

/// 질의의 보통 낱말 가운데 한자·영문 혼용 갈래가 있는 것.
pub fn variant_expansions(text: &str) -> Vec<Expansion> {
    let mut out: Vec<Expansion> = Vec::new();
    for (a, b) in plain_tokens(text) {
        let word = &text[a..b];
        let alts = variants_of(word);
        if !alts.is_empty() && !out.iter().any(|e| fold(&e.word) == fold(word)) {
            out.push(Expansion { word: word.to_string(), alts, kind: ExpandKind::Variant });
        }
    }
    out
}

/// 파일명 질의 문법으로 넓힌 글: 넓힐 낱말을 `(낱말|갈래…)`로 바꾼다. 넓힐 것이 없으면 원래 글 그대로.
pub fn or_text(text: &str, exps: &[Expansion]) -> String {
    rewrite(text, |word| {
        let e = exps.iter().find(|e| fold(&e.word) == fold(word))?;
        let mut parts = vec![word.to_string()];
        for a in &e.alts {
            let a: String = a.chars().filter(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | '|' | '"')).collect();
            if !a.is_empty() && !parts.iter().any(|p| fold(p) == fold(&a)) {
                parts.push(a);
            }
        }
        (parts.len() > 1).then(|| format!("({})", parts.join("|")))
    })
}

/// 본문처럼 OR 문법이 없는 엔진용: 갈래 하나씩을 넣은 질의 글들(원래 글은 빼고). 여러 낱말이 넓혀지면
/// 모든 낱말을 첫 갈래로 바꾼 글도 더한다. 최대 `max`개.
pub fn substituted_texts(text: &str, exps: &[Expansion], max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if s != text && !out.contains(&s) && out.len() < max {
            out.push(s);
        }
    };
    if exps.len() > 1 {
        push(rewrite(text, |w| exps.iter().find(|e| fold(&e.word) == fold(w)).and_then(|e| e.alts.first().cloned())));
    }
    for e in exps {
        for alt in &e.alts {
            push(rewrite(text, |w| (fold(w) == fold(&e.word)).then(|| alt.clone())));
        }
    }
    out
}

/// 보통 낱말 가운데 비교형이 `from`인 첫 낱말을 `to`로 바꾼 글. 없으면 None.
pub fn replace_word(text: &str, from: &str, to: &str) -> Option<String> {
    let target = fold(from);
    let mut done = false;
    let out = rewrite(text, |w| {
        (!done && fold(w) == target).then(|| {
            done = true;
            to.to_string()
        })
    });
    done.then_some(out)
}

fn rewrite(text: &str, mut f: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut last = 0;
    for (a, b) in plain_tokens(text) {
        if let Some(r) = f(&text[a..b]) {
            out.push_str(&text[last..a]);
            out.push_str(&r);
            last = b;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// 파일명 질의 계획: `text`는 늘 보내는 질의(약어를 `(약어|본딧말)`로), `variant_text`는 원래 결과가
/// `FEW_RESULTS`건 미만일 때 한 번 더 보내 **새로 나온 것만 뒤에 붙일** 질의(약어 + 한자·영문 갈래).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NamesPlan {
    pub text: String,
    pub abbreviations: Vec<Expansion>,
    pub variant_text: Option<String>,
    pub variants: Vec<Expansion>,
}

/// `syn`이 None이면 약어를 쓰지 않는다(설정 끔). `variants`가 false면 한자·영문 갈래를 만들지 않는다.
pub fn names_plan(text: &str, syn: Option<&Synonyms>, variants: bool) -> NamesPlan {
    let abbreviations = syn.map(|s| abbreviation_expansions(text, s)).unwrap_or_default();
    let variants = if variants { variant_expansions(text) } else { Vec::new() };
    let variant_text = (!variants.is_empty()).then(|| or_text(text, &joined(&abbreviations, &variants)));
    NamesPlan { text: or_text(text, &abbreviations), abbreviations, variant_text, variants }
}

/// 본문 질의 계획: 본문 엔진에는 OR 문법이 없어 원래 질의 뒤에 `extra`(약어를 바꿔 넣은 글, 늘)와
/// `variant_texts`(결과가 적을 때만)를 차례로 찾아 새 문서만 붙인다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BodyPlan {
    pub extra: Vec<String>,
    pub abbreviations: Vec<Expansion>,
    pub variant_texts: Vec<String>,
    pub variants: Vec<Expansion>,
}

pub fn body_plan(text: &str, syn: Option<&Synonyms>, variants: bool) -> BodyPlan {
    let abbreviations = syn.map(|s| abbreviation_expansions(text, s)).unwrap_or_default();
    let variants = if variants { variant_expansions(text) } else { Vec::new() };
    BodyPlan {
        extra: substituted_texts(text, &abbreviations, 6),
        variant_texts: substituted_texts(text, &variants, 6),
        abbreviations,
        variants,
    }
}

/// 같은 낱말의 약어 갈래와 혼용 갈래를 합친다.
fn joined(a: &[Expansion], b: &[Expansion]) -> Vec<Expansion> {
    let mut out = a.to_vec();
    for e in b {
        match out.iter_mut().find(|x| fold(&x.word) == fold(&e.word)) {
            Some(x) => {
                for alt in &e.alts {
                    if !x.alts.contains(alt) {
                        x.alts.push(alt.clone());
                    }
                }
            }
            None => out.push(e.clone()),
        }
    }
    out
}

/// `main` 뒤에 `extra` 가운데 `key`가 처음 보는 것만 붙인다. `limit`(0이면 끝없음)까지만.
/// 돌려주는 값은 붙인 수.
pub fn append_new<T, K: Eq + std::hash::Hash>(main: &mut Vec<T>, extra: Vec<T>, key: impl Fn(&T) -> K, limit: usize) -> usize {
    let mut seen: std::collections::HashSet<K> = main.iter().map(&key).collect();
    let mut added = 0;
    for x in extra {
        if limit != 0 && main.len() >= limit {
            break;
        }
        if seen.insert(key(&x)) {
            main.push(x);
            added += 1;
        }
    }
    added
}

/// 화면 안내: `기재부 → 기획재정부도 함께 찾았어요`.
pub fn expansion_note(exps: &[Expansion]) -> Option<String> {
    if exps.is_empty() {
        return None;
    }
    let parts: Vec<String> = exps.iter().map(|e| format!("{} → {}", e.word, e.alts.join("·"))).collect();
    Some(format!("{}도 함께 찾았어요", parts.join(", ")))
}

// ───────────── 오타 거리 ─────────────

/// 두벌식 글쇠(QWERTY 자리, 윗글쇠는 대문자).
const CHO_KEYS: [&str; 19] = ["r", "R", "s", "e", "E", "f", "a", "q", "Q", "t", "T", "d", "w", "W", "c", "z", "x", "v", "g"];
const JUNG_KEYS: [&str; 21] = [
    "k", "o", "i", "O", "j", "p", "u", "P", "h", "hk", "ho", "hl", "y", "n", "nj", "np", "nl", "b", "m", "ml", "l",
];
const JONG_KEYS: [&str; 28] = [
    "", "r", "R", "rt", "s", "sw", "sg", "e", "f", "fr", "fa", "fq", "ft", "fx", "fv", "fg", "a", "q", "qt", "t", "T", "d",
    "w", "c", "z", "x", "v", "g",
];

/// 호환 자모 → 글쇠.
fn jamo_keys(c: char) -> Option<&'static str> {
    const CONS: &str = "ㄱㄲㄳㄴㄵㄶㄷㄸㄹㄺㄻㄼㄽㄾㄿㅀㅁㅂㅃㅄㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ";
    const CONS_KEYS: [&str; 30] = [
        "r", "R", "rt", "s", "sw", "sg", "e", "E", "f", "fr", "fa", "fq", "ft", "fx", "fv", "fg", "a", "q", "Q", "qt", "t",
        "T", "d", "w", "W", "c", "z", "x", "v", "g",
    ];
    if let Some(i) = CONS.chars().position(|x| x == c) {
        return Some(CONS_KEYS[i]);
    }
    let v = c as u32;
    (0x314F..=0x3163).contains(&v).then(|| JUNG_KEYS[(v - 0x314F) as usize])
}

/// 글자 → 글쇠열. 한글이 아니면 그 글자 자체(소문자).
fn keys_of(c: char) -> Vec<u8> {
    let v = c as u32;
    if (0xAC00..=0xD7A3).contains(&v) {
        let s = v - 0xAC00;
        let mut k = Vec::with_capacity(5);
        k.extend_from_slice(CHO_KEYS[(s / 588) as usize].as_bytes());
        k.extend_from_slice(JUNG_KEYS[((s % 588) / 28) as usize].as_bytes());
        k.extend_from_slice(JONG_KEYS[(s % 28) as usize].as_bytes());
        return k;
    }
    if let Some(k) = jamo_keys(c) {
        return k.as_bytes().to_vec();
    }
    if c.is_ascii_alphanumeric() {
        return vec![c.to_ascii_lowercase() as u8];
    }
    Vec::new()
}

/// QWERTY에서 이웃한 글쇠인가(같은 줄 옆, 위아래 줄 엇갈림). 윗글쇠 차이(r/R)도 이웃으로 본다.
fn adjacent_key(a: u8, b: u8) -> bool {
    if a.eq_ignore_ascii_case(&b) {
        return true;
    }
    const ROWS: [&[u8]; 3] = [b"qwertyuiop", b"asdfghjkl", b"zxcvbnm"];
    let pos = |k: u8| {
        let k = k.to_ascii_lowercase();
        ROWS.iter().enumerate().find_map(|(r, row)| row.iter().position(|&x| x == k).map(|c| (r as i32, c as i32)))
    };
    let (Some((ra, ca)), Some((rb, cb))) = (pos(a), pos(b)) else { return false };
    match ra - rb {
        0 => (ca - cb).abs() == 1,
        // a가 아랫줄: 윗줄 같은 칸·오른쪽 칸과 이웃.
        1 => cb == ca || cb == ca + 1,
        -1 => ca == cb || ca == cb + 1,
        _ => false,
    }
}

/// 글쇠열 편집 거리(이웃 글쇠 바꿈 0.5, 나머지 1).
fn key_distance(a: &[u8], b: &[u8]) -> f32 {
    let mut prev: Vec<f32> = (0..=b.len()).map(|j| j as f32).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i as f32; b.len() + 1];
        for j in 1..=b.len() {
            let sub = if a[i - 1] == b[j - 1] {
                0.0
            } else if adjacent_key(a[i - 1], b[j - 1]) {
                0.5
            } else {
                1.0
            };
            cur[j] = (prev[j - 1] + sub).min(prev[j] + 1.0).min(cur[j - 1] + 1.0);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// 글자 하나를 다른 글자로 바꾸는 값: 이웃 글쇠 하나 차이 0.4, 자모(글쇠) 하나 차이 0.6, 그 밖 1.
fn char_cost(a: char, b: char) -> f32 {
    if a == b {
        return 0.0;
    }
    let (ka, kb) = (keys_of(a), keys_of(b));
    if ka.is_empty() || kb.is_empty() {
        return 1.0;
    }
    let d = key_distance(&ka, &kb);
    if d <= 0.5 {
        0.4
    } else if d <= 1.0 {
        0.6
    } else {
        1.0
    }
}

/// 입력한 낱말 `typed`에서 후보 `cand`까지의 오타 거리(글자 하나 바꿈·더함·뺌·이웃 맞바꿈 안에서). 둘 다 비교형으로
/// 준다. 거리가 `MAX_TYPO_COST`를 넘거나 같은 낱말이면 None. 2글자 이하 낱말은 자모 하나 차이(0.6)까지만 받는다.
pub fn typo_cost(typed: &str, cand: &str) -> Option<f32> {
    let a: Vec<char> = typed.chars().collect();
    let b: Vec<char> = cand.chars().collect();
    if a == b || a.len().abs_diff(b.len()) > 1 || b.is_empty() {
        return None;
    }
    let limit = if a.len() <= 2 { 0.6 } else { MAX_TYPO_COST };
    let cost = if a.len() == b.len() {
        let diff: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
        match diff.as_slice() {
            [i] => char_cost(a[*i], b[*i]),
            [i, j] if *j == i + 1 && a[*i] == b[*j] && a[*j] == b[*i] => 0.8,
            _ => return None,
        }
    } else {
        let (long, short) = if a.len() > b.len() { (&a, &b) } else { (&b, &a) };
        let i = (0..short.len()).find(|&i| long[i] != short[i]).unwrap_or(short.len());
        if long[i + 1..] != short[i..] {
            return None;
        }
        1.0
    };
    (cost <= limit).then_some(cost)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_list_reads_every_line() {
        let (list, bad) = parse_abbreviations(BUILTIN_ABBREVIATIONS);
        assert!(bad.is_empty(), "읽지 못한 줄: {bad:?}");
        assert!((90..=130).contains(&list.len()), "{}", list.len());
    }

    #[test]
    fn keys_and_adjacency() {
        assert_eq!(keys_of('줘'), b"wnj");
        assert_eq!(keys_of('닭'), b"ekfr");
        assert_eq!(keys_of('ㅂ'), b"q");
        assert!(adjacent_key(b'a', b'q') && adjacent_key(b'a', b'w') && adjacent_key(b's', b'd'));
        assert!(!adjacent_key(b'a', b'e') && !adjacent_key(b'l', b'm'));
    }
}
