//! 파일 이름 검색 문법의 확장분(QSYNTAX1): 와일드카드·또는·`size:`·`dm:`와 지원하지 않는 문법 안내.
//!
//! 색인 서비스(kfind-names)와 화면(퀵몽땅검색·통합 검색)이 같은 해석을 쓰도록 여기 둔다. 앱 '이름 찾기'의
//! 같은 규칙은 `docfit_core/timemachine/name_query.py`다. 입력 한 묶음(`;`로 나눈 하나)을 [`Item`] 목록으로
//! 바꾼다. 확장분이 아닌 낱말은 따옴표만 벗긴 [`Item::Plain`]이라 기존 해석이 그대로 읽는다.
//!
//! - `*`·`?`가 있고 다른 글자도 있는 낱말: 이름 **전체**가 맞아야 한다(`보고*.hwp`, 대소문자 무시).
//! - `a|b`·`(a|b)`: 하나라도. 공백을 둔 `a | b`도 같다. `-(a|b)`는 하나도 없어야 한다.
//! - `size:`: `>`·`>=`·`<`·`<=`·값(정확히)·`a..b`(`a-b`), 단위 b·kb·mb·gb·tb(1024배). 파일만.
//! - `dm:`(`datemodified:`): 고친 날짜. 날짜(`2026`·`2026-11`·`2026-11-30`)·`오늘`·`이번주` 등, `>`·`<`·`a..b`.
//! - 크기·날짜를 모르는 항목은 그 조건의 결과에 넣지 않는다.
//! - 따옴표 안의 글자는 확장 문법으로 읽지 않는다.

/// 이 문법을 해석하는 색인 서비스가 `names_query` 응답의 `syntax`에 싣는 값.
pub const SYNTAX_VERSION: u64 = 2;

/// 모든 안내 문구의 머리.
pub const ERROR_HEAD: &str = "검색 문법: ";

/// 크기·날짜 조건을 쓸 때 화면에 덧붙이는 안내.
pub const VALUE_GUIDE: &str = "크기·날짜를 모르는 항목은 제외(폴더는 크기 없음)";

/// 연관 검색(`;`)은 낱말만 읽는다.
pub const RELATED_UNSUPPORTED: &str = "검색 문법: 연관 검색에서는 와일드카드·(a|b)·size:·dm: 를 쓸 수 없습니다.";

/// 문법 해석 판을 알리지 않는 옛 색인 서비스.
pub const OUTDATED_SERVICE: &str =
    "검색 문법: 색인 서비스가 예전 버전이라 와일드카드·(a|b)·size:·dm: 를 처리하지 못합니다. 설정에서 색인 서비스를 새 버전으로 다시 설치해 주세요.";

/// 화면 도움말(짧게).
pub const HELP: &str = "파일 이름: *.hwp  (a|b)  size:>1mb  dm:오늘";

/// 모르는 크기(`size:` 상한은 이 값보다 작다).
pub const SIZE_MAX: u64 = u64::MAX - 1;

/// `또는`·와일드카드의 한 갈래.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alt {
    /// 보통 낱말(기호만이면 기호 낱말).
    Word(String),
    /// `*`·`?` 무늬.
    Wild(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// 확장 문법이 아닌 낱말(따옴표를 벗긴 글).
    Plain(String),
    /// 하나라도 맞아야 하는(`negate`면 모두 없어야 하는) 갈래들.
    Any { alts: Vec<Alt>, negate: bool },
    /// `a\b*`의 앞쪽 폴더 칸.
    Dirs(Vec<String>),
    /// 바이트 크기 [lo, hi]. lo > hi면 맞는 것이 없다.
    Size(u64, u64),
    /// 고친 날짜 [시작일, 끝일). 값은 1970-01-01부터 센 지역 달력 날짜.
    Modified(Option<i64>, Option<i64>),
    /// 지원하지 않거나 읽을 수 없는 문법 안내([`ERROR_HEAD`]로 시작).
    Error(String),
}

/// 아직 지원하지 않는 Everything 조건 이름.
const UNSUPPORTED: &[&str] = &[
    "regex", "content", "ansicontent", "utf8content", "utf16content", "utf16lecontent", "utf16becontent", "case",
    "nocase", "wholeword", "nowholeword", "ww", "wfn", "nowfn", "wholefilename", "wildcards", "nowildcards",
    "diacritics", "nodiacritics", "ascii", "utf8", "nopath", "startwith", "endwith", "parent", "infolder",
    "nosubfolders", "parents", "depth", "len", "attrib", "attributes", "da", "dateaccessed", "dr", "daterun", "rc",
    "recentchange", "runcount", "type", "child", "childcount", "childfilecount", "childfoldercount", "empty", "dupe",
    "sizedupe", "namepartdupe", "attribdupe", "dadupe", "dcdupe", "dmdupe", "root", "shell", "fsi", "filelist",
    "frn", "width", "height", "dimensions", "orientation", "bitdepth", "title", "artist", "album", "comment",
    "genre", "track", "year", "count", "sort", "audio", "video", "pic", "doc", "exe", "zip", "re",
];

/// (글자, 따옴표 안인가).
type Chars = Vec<(char, bool)>;

fn tokenize(text: &str) -> Vec<Chars> {
    let mut out: Vec<Chars> = Vec::new();
    let mut cur = Chars::new();
    let mut quoted = false;
    for c in text.chars() {
        if c == '"' {
            quoted = !quoted;
            continue;
        }
        if c.is_whitespace() && !quoted {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push((c, quoted));
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    // `a | b` → `a|b`.
    let mut merged: Vec<Chars> = Vec::with_capacity(out.len());
    for t in out {
        match merged.last_mut() {
            Some(prev) if prev.last() == Some(&('|', false)) || t.first() == Some(&('|', false)) => prev.extend(t),
            _ => merged.push(t),
        }
    }
    merged
}

fn text_of(t: &[(char, bool)]) -> String {
    t.iter().map(|c| c.0).collect()
}

fn bare(t: &[(char, bool)], want: char) -> bool {
    t.contains(&(want, false))
}

fn error(message: impl std::fmt::Display) -> Item {
    Item::Error(format!("{ERROR_HEAD}{message}"))
}

/// 앞머리 `이름:`(따옴표 밖 영문자). (소문자 이름, 값의 시작 위치).
fn operator(t: &[(char, bool)]) -> Option<(String, usize)> {
    let colon = t.iter().position(|c| *c == (':', false))?;
    let head = &t[..colon];
    (!head.is_empty() && head.iter().all(|c| !c.1 && (c.0.is_ascii_alphanumeric())))
        .then(|| (text_of(head).to_ascii_lowercase(), colon + 1))
}

fn known_operator(name: &str) -> bool {
    matches!(name, "ext" | "path" | "file" | "folder" | "dir" | "size" | "dm" | "datemodified" | "dc" | "datecreated")
        || UNSUPPORTED.contains(&name)
}

/// `*`·`?`가 따옴표 밖에 있고 그 둘이 아닌 글자도 있는가.
fn is_wild(t: &[(char, bool)]) -> bool {
    (bare(t, '*') || bare(t, '?')) && t.iter().any(|c| !matches!(c.0, '*' | '?'))
}

/// 한 묶음 → 항목. `today`는 (년, 월, 일) 지역 날짜.
pub fn parse_name_syntax(group: &str, today: (i64, u32, u32)) -> Vec<Item> {
    let tokens = tokenize(group);
    let mut out = Vec::with_capacity(tokens.len());
    if spaced_group(&tokens) {
        out.push(error("괄호 안에는 `|`로 나눈 낱말만 쓸 수 있습니다(예: (보고|계획))."));
    }
    for t in &tokens {
        item(t, today, &mut out);
    }
    out
}

/// `(a b|c)`처럼 공백이 든 괄호 묶음.
fn spaced_group(tokens: &[Chars]) -> bool {
    let depth = |t: &Chars| t.iter().map(|c| match c { ('(', false) => 1i32, (')', false) => -1, _ => 0 }).sum::<i32>();
    for (i, t) in tokens.iter().enumerate() {
        let start = t.iter().position(|c| !matches!(c, ('-' | '!', false)));
        if !start.is_some_and(|s| t[s] == ('(', false)) {
            continue;
        }
        let mut open = depth(t);
        if open <= 0 {
            continue;
        }
        for j in i + 1..tokens.len() {
            open += depth(&tokens[j]);
            if open <= 0 {
                if tokens[i..=j].iter().any(|t| bare(t, '|')) {
                    return true;
                }
                break;
            }
        }
    }
    false
}

fn item(t: &Chars, today: (i64, u32, u32), out: &mut Vec<Item>) {
    let plain = || Item::Plain(text_of(t));
    let negate = t.len() > 1 && matches!(t[0], ('-' | '!', false));
    let body = &t[usize::from(negate)..];
    if let Some((name, at)) = operator(body) {
        let value = &body[at..];
        match name.as_str() {
            "ext" => {
                let bad = text_of(value).contains(':');
                out.push(if bad { error("ext: 에는 확장자만 적습니다(예: ext:hwp;pdf).") } else { plain() });
                return;
            }
            "path" => {
                let wild = text_of(value)
                    .split(['\\', '/'])
                    .any(|part| part != "?" && part.chars().any(|c| matches!(c, '*' | '?')) && part.chars().any(|c| !matches!(c, '*' | '?')));
                let bad = bare(value, '|') || (wild && (bare(value, '*') || bare(value, '?')));
                out.push(if bad { error("path: 에는 와일드카드·`|`를 쓸 수 없습니다.") } else { plain() });
                return;
            }
            "file" | "folder" | "dir" => {
                out.push(if value.is_empty() {
                    plain()
                } else {
                    error(format_args!("{name}: 은 따로 씁니다(예: {name}: 보고)."))
                });
                return;
            }
            "size" | "dm" | "datemodified" => {
                if negate {
                    out.push(error(format_args!("{name}: 앞에는 -·! 를 붙일 수 없습니다.")));
                    return;
                }
                let value = text_of(value);
                out.push(if name == "size" {
                    size_condition(&value).unwrap_or_else(|| {
                        error("size: 값을 읽을 수 없습니다(예: size:>1mb, size:<=500kb, size:1mb..10mb).")
                    })
                } else {
                    date_condition(&value, today).unwrap_or_else(|| {
                        error("dm: 값을 읽을 수 없습니다(예: dm:오늘, dm:이번주, dm:2026-11, dm:>=2026-11-01).")
                    })
                });
                return;
            }
            "dc" | "datecreated" => {
                out.push(error("생성 날짜는 색인에 없어 dc: 를 지원하지 않습니다. 수정 날짜 dm: 을 쓰세요."));
                return;
            }
            other if UNSUPPORTED.contains(&other) => {
                out.push(error(format_args!(
                    "{other}: 는 지원하지 않습니다. 글자 그대로 찾으려면 따옴표로 감싸세요."
                )));
                return;
            }
            _ => {}
        }
    }
    let only_marks = body.iter().all(|c| matches!(c.0, '|' | '(' | ')'));
    if bare(body, '|') && !only_marks {
        out.push(any_of(body, negate));
        return;
    }
    if is_wild(body) {
        let parts: Vec<&[(char, bool)]> = body.split(|c| matches!(c.0, '\\' | '/')).collect();
        let (last, dirs) = parts.split_last().expect("split");
        if dirs.iter().any(|d| is_wild(d)) {
            out.push(error("폴더 칸에는 와일드카드를 쓸 수 없습니다."));
        } else if is_wild(last) {
            if !dirs.is_empty() {
                out.push(Item::Dirs(dirs.iter().map(|d| text_of(d)).collect()));
            }
            out.push(Item::Any { alts: vec![Alt::Wild(text_of(last))], negate });
        } else {
            out.push(plain());
        }
        return;
    }
    out.push(plain());
}

fn any_of(body: &[(char, bool)], negate: bool) -> Item {
    if bare(body, '<') || bare(body, '>') {
        return error("`<a|b>` 대신 (a|b) 를 쓰세요.");
    }
    if body.iter().any(|c| matches!(c.0, '\\' | '/')) {
        return error("`|` 갈래에는 폴더 경로를 쓸 수 없습니다.");
    }
    let mut inner = body;
    if inner.first() == Some(&('(', false)) {
        let mut open = 0i32;
        let mut closes_at = None;
        for (i, c) in inner.iter().enumerate() {
            match c {
                ('(', false) => open += 1,
                (')', false) => {
                    open -= 1;
                    if open == 0 {
                        closes_at = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        match closes_at {
            Some(i) if i + 1 == inner.len() => inner = &inner[1..i],
            // 입력 중인 `(a|b`.
            None => inner = &inner[1..],
            Some(_) => {}
        }
    }
    let mut alts = Vec::new();
    for part in inner.split(|c| *c == ('|', false)) {
        if part.is_empty() {
            continue;
        }
        if operator(part).is_some_and(|(name, _)| known_operator(&name)) {
            return error("`|` 갈래에는 낱말·와일드카드만 쓸 수 있습니다(확장자는 ext:hwp;pdf).");
        }
        alts.push(if is_wild(part) { Alt::Wild(text_of(part)) } else { Alt::Word(text_of(part)) });
    }
    if alts.is_empty() { Item::Plain(text_of(body)) } else { Item::Any { alts, negate } }
}

/// 연산자(`>=`·`<=`·`>`·`<`·`=`)와 나머지.
fn comparison(value: &str) -> (&str, &str) {
    for op in [">=", "<=", ">", "<", "="] {
        if let Some(rest) = value.strip_prefix(op) {
            return (op, rest);
        }
    }
    ("", value)
}

/// `1.5mb` → 바이트(소수 가능).
fn bytes_of(s: &str) -> Option<f64> {
    let s = s.trim().to_ascii_lowercase();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (number, unit) = s.split_at(split);
    let scale = match unit {
        "" | "b" => 1u64,
        "k" | "kb" => 1 << 10,
        "m" | "mb" => 1 << 20,
        "g" | "gb" => 1 << 30,
        "t" | "tb" => 1 << 40,
        _ => return None,
    };
    if !number.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some(number.parse::<f64>().ok()? * scale as f64)
}

fn size_condition(value: &str) -> Option<Item> {
    let (op, rest) = comparison(value.trim());
    let (mut lo, mut hi) = (0u64, SIZE_MAX);
    // `as`는 범위를 넘으면 끝값에 붙는다.
    let up = |v: f64| (v.ceil() as u64).min(SIZE_MAX);
    let down = |v: f64| (v.floor() as u64).min(SIZE_MAX);
    let range = rest.split_once("..").or_else(|| rest.split_once('-'));
    match (op, range) {
        ("", Some((a, b))) => {
            lo = up(bytes_of(a)?);
            hi = down(bytes_of(b)?);
        }
        (_, Some(_)) => return None,
        (op, None) => {
            let v = bytes_of(rest)?;
            match op {
                ">" => lo = down(v).saturating_add(1),
                ">=" => lo = up(v),
                "<" => {
                    if up(v) == 0 {
                        lo = 1;
                        hi = 0;
                    } else {
                        hi = up(v) - 1;
                    }
                }
                "<=" => hi = down(v),
                _ => {
                    lo = up(v);
                    hi = down(v);
                }
            }
        }
    }
    Some(Item::Size(lo, hi))
}

/// (년, 월, 일) → 1970-01-01부터 센 날.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn month_start(y: i64, m: i64) -> i64 {
    let y = y + (m - 1).div_euclid(12);
    days_from_civil(y, (m - 1).rem_euclid(12) as u32 + 1, 1)
}

/// 날짜·기간 낱말 → [시작일, 끝일).
fn period(value: &str, today: (i64, u32, u32)) -> Option<(i64, i64)> {
    let word: String = value.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let (ty, tm) = (today.0, i64::from(today.1));
    let day = days_from_civil(today.0, today.1, today.2);
    // 1970-01-01은 목요일. 월요일에 시작하는 주.
    let monday = day - (day + 3).rem_euclid(7);
    let year = |y: i64| (days_from_civil(y, 1, 1), days_from_civil(y + 1, 1, 1));
    let month = |y: i64, m: i64| (month_start(y, m), month_start(y, m + 1));
    Some(match word.as_str() {
        "today" | "오늘" => (day, day + 1),
        "yesterday" | "어제" => (day - 1, day),
        "thisweek" | "이번주" | "금주" => (monday, monday + 7),
        "lastweek" | "지난주" | "전주" => (monday - 7, monday),
        "thismonth" | "이번달" | "이달" | "금월" => month(ty, tm),
        "lastmonth" | "지난달" | "전월" => month(ty, tm - 1),
        "thisyear" | "올해" | "금년" => year(ty),
        "lastyear" | "작년" | "지난해" | "전년" => year(ty - 1),
        _ => {
            let parts: Vec<&str> = word.split(['-', '/', '.']).collect();
            if !parts.iter().all(|p| !p.is_empty() && p.len() <= 8 && p.bytes().all(|b| b.is_ascii_digit())) {
                return None;
            }
            let n = |s: &str| s.parse::<i64>().ok();
            let (y, m, d) = match parts.as_slice() {
                [all] if all.len() == 8 => (n(&all[..4])?, Some(n(&all[4..6])?), Some(n(&all[6..])?)),
                [all] if all.len() == 6 => (n(&all[..4])?, Some(n(&all[4..])?), None),
                [y] if y.len() == 4 => (n(y)?, None, None),
                [y, m] if y.len() == 4 && m.len() <= 2 => (n(y)?, Some(n(m)?), None),
                [y, m, d] if y.len() == 4 && m.len() <= 2 && d.len() <= 2 => (n(y)?, Some(n(m)?), Some(n(d)?)),
                _ => return None,
            };
            if !(1601..=2999).contains(&y) || m.is_some_and(|m| !(1..=12).contains(&m)) {
                return None;
            }
            match (m, d) {
                (None, _) => year(y),
                (Some(m), None) => month(y, m),
                (Some(m), Some(d)) => {
                    let (a, b) = month(y, m);
                    if !(1..=b - a).contains(&d) {
                        return None;
                    }
                    (a + d - 1, a + d)
                }
            }
        }
    })
}

fn date_condition(value: &str, today: (i64, u32, u32)) -> Option<Item> {
    let (op, rest) = comparison(value.trim());
    if let Some((a, b)) = rest.split_once("..") {
        if !op.is_empty() {
            return None;
        }
        return Some(Item::Modified(Some(period(a, today)?.0), Some(period(b, today)?.1)));
    }
    let (start, end) = period(rest, today)?;
    Some(match op {
        ">" => Item::Modified(Some(end), None),
        ">=" => Item::Modified(Some(start), None),
        "<" => Item::Modified(None, Some(start)),
        "<=" => Item::Modified(None, Some(end)),
        _ => Item::Modified(Some(start), Some(end)),
    })
}

/// 질의 전체(`;` 묶음 모두)의 항목. 날짜 값은 쓰지 않는 확인용.
fn all_items(query: &str) -> Vec<Item> {
    crate::split_semicolon_groups(query).iter().flat_map(|g| parse_name_syntax(g, (2000, 1, 1))).collect()
}

/// 확장 문법(지원하지 않는 문법 포함)을 쓰는가. 쓰면 옛 색인 서비스의 답을 믿을 수 없다.
pub fn uses_name_syntax(query: &str) -> bool {
    all_items(query).iter().any(|i| !matches!(i, Item::Plain(_)))
}

/// 첫 번째 문법 안내.
pub fn name_syntax_error(query: &str) -> Option<String> {
    all_items(query).into_iter().find_map(|i| match i {
        Item::Error(e) => Some(e),
        _ => None,
    })
}

/// `size:` 조건이 있는가(폴더는 크기를 모른다).
pub fn has_size_condition(query: &str) -> bool {
    all_items(query).iter().any(|i| matches!(i, Item::Size(..)))
}

/// `size:`·`dm:` 조건이 있는가.
pub fn has_value_conditions(query: &str) -> bool {
    all_items(query).iter().any(|i| matches!(i, Item::Size(..) | Item::Modified(..)))
}

/// 결과 강조에 쓸 낱말(확장 문법을 쓰는 질의용). 조건·제외는 빠진다.
pub fn name_highlight_terms(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    for item in all_items(query) {
        match item {
            Item::Plain(text) => {
                if !text.starts_with(['-', '!']) && !text.contains(':') {
                    out.push(text);
                }
            }
            Item::Any { alts, negate: false } => {
                for alt in alts {
                    match alt {
                        Alt::Word(w) => out.push(w),
                        Alt::Wild(w) => out.extend(w.split(['*', '?']).filter(|s| !s.is_empty()).map(str::to_owned)),
                    }
                }
            }
            _ => {}
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: (i64, u32, u32) = (2026, 11, 30);

    #[test]
    fn plain_input_stays_plain() {
        for q in ["예산 집행 -초안", "(최종) ★", "ext:hwp;pdf path:문서 file:", "c:\\docs\\a", "\\\\?\\c:\\x", "*", "??", "|", "\"a|b\" \"*.hwp\" \"size:1\""] {
            assert!(!uses_name_syntax(q), "{q}: {:?}", all_items(q));
        }
    }

    #[test]
    fn dates_and_sizes() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 11, 1), 20_758);
        let day = days_from_civil(2026, 11, 30);
        assert_eq!(period("이번주", TODAY), Some((day, day + 7)));
        assert_eq!(period("지난달", (2026, 1, 15)), Some((days_from_civil(2025, 12, 1), days_from_civil(2026, 1, 1))));
        assert_eq!(period("2026-02-29", TODAY), None);
        assert_eq!(period("2028-02-29", TODAY).map(|p| p.1 - p.0), Some(1));
        assert_eq!(size_condition("1.5kb"), Some(Item::Size(1536, 1536)));
        assert_eq!(size_condition(">1kb"), Some(Item::Size(1025, SIZE_MAX)));
        assert_eq!(size_condition("<0"), Some(Item::Size(1, 0)));
        assert_eq!(size_condition("1mb-2mb"), Some(Item::Size(1 << 20, 2 << 20)));
        assert_eq!(size_condition("99999999999999999999tb"), Some(Item::Size(SIZE_MAX, SIZE_MAX)));
        for bad in ["", ">", "abc", "1pb", ">1..2", "-1", "1..", ".5mb"] {
            assert_eq!(size_condition(bad), None, "{bad}");
        }
    }

    #[test]
    fn helpers() {
        assert_eq!(name_highlight_terms("보고*.hwp (초안|최종) size:>1mb -x"), [".hwp", "보고", "초안", "최종"]);
        assert!(name_syntax_error("계약; content:x").unwrap().starts_with(ERROR_HEAD));
        assert!(has_value_conditions("a dm:today") && !has_value_conditions("a*"));
    }
}
