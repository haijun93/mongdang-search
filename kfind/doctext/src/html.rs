//! MONGSPLIT5: HTML(`.html`·`.htm`)과 EPUB 장(XHTML) 본문. 브라우저처럼 너그럽게 읽는 작은 토큰 읽기(DOM 을 만들지
//! 않음). XML 해석기를 쓰지 않으므로 DTD·외부 개체가 풀릴 길이 없다(`<!DOCTYPE …>` 는 건너뛰고, 개체는 미리 정한 이름과
//! 숫자 참조만 푼다). `script`·`style`·`template`·`svg`·`math`·`noscript` 안은 읽지 않는다.
//!
//! 위계: `<title>` 0(HTML 만), `h1` 1(문서 제목이 없고 첫 문단이면 0), `h2` 2, `h3`~`h6` 3, 표 칸은 8, `li` 는 글 첫머리
//! 규칙, 그 밖 블록(`p`·`div`·`br` 로 나뉜 줄 등)은 첫머리 규칙 + 제목 규칙(`docs/HIERARCHY_RULES.md`).
use crate::build::{Hint, Paras};
use crate::{Error, Limits, Para, Result};
use std::io::Read;
use std::time::Instant;

pub(crate) fn extract<R: Read>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut bytes = Vec::new();
    reader.take(limits.max_total_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limits.max_total_bytes {
        return Err(Error::TooLarge("HTML 파일 크기"));
    }
    let text = crate::text::decode(&bytes)?;
    drop(bytes);
    let head = text.get(..text.len().min(4096)).unwrap_or(&text).to_ascii_lowercase();
    if !["<html", "<!doctype", "<body", "<p", "<div", "<h1", "<head", "<meta", "<title", "<table"].iter().any(|t| head.contains(t)) {
        return Err(Error::NotDocument("HTML 태그가 없음"));
    }
    let mut out = Paras::new(limits);
    walk(&text, &mut out, &Opts { title: true, loc: None }, deadline)?;
    Ok(out.paras)
}

pub(crate) struct Opts<'a> {
    /// `<title>` 을 문서 제목(0)으로 낸다(EPUB 장은 책 제목을 따로 내므로 끈다).
    pub title: bool,
    /// 이 글에서 나온 문단의 위치 꼬리표(EPUB `N장`).
    pub loc: Option<&'a str>,
}

/// 내용을 읽지 않는 요소.
const SKIP: &[&str] = &["script", "style", "template", "svg", "math", "noscript", "iframe", "object", "select"];
/// 문단을 끊는 블록 요소.
const BLOCK: &[&str] = &[
    "p", "div", "li", "ul", "ol", "dl", "dt", "dd", "tr", "table", "tbody", "thead", "tfoot", "caption", "blockquote", "pre",
    "section", "article", "header", "footer", "nav", "aside", "main", "figure", "figcaption", "address", "hr", "br", "body",
    "form", "fieldset", "legend", "details", "summary", "h1", "h2", "h3", "h4", "h5", "h6", "td", "th", "title", "head", "html",
];

struct State<'o, 'l> {
    out: &'o mut Paras<'l>,
    buf: String,
    hint: Hint,
    table: usize,
    in_title: bool,
    in_head: bool,
    in_pre: bool,
    title_done: bool,
    /// 이 `<title>` 글은 내지 않는다(EPUB 장, 두 번째 제목).
    drop_title: bool,
}

impl State<'_, '_> {
    fn flush(&mut self, loc: Option<&str>) -> Result<()> {
        if self.buf.trim().is_empty() {
            self.buf.clear();
            return Ok(());
        }
        let hint = if self.table > 0 { Hint::Table } else { self.hint };
        let text = std::mem::take(&mut self.buf);
        self.out.push(&text, hint, loc.map(str::to_owned))
    }
}

/// HTML 글 하나를 읽어 `out` 에 문단을 더한다.
pub(crate) fn walk(html: &str, out: &mut Paras<'_>, opts: &Opts<'_>, deadline: Instant) -> Result<()> {
    let b = html.as_bytes();
    let mut st = State { out, buf: String::new(), hint: Hint::Auto, table: 0, in_title: false, in_head: false, in_pre: false, title_done: false, drop_title: false };
    let mut i = 0usize;
    let mut steps = 0u64;
    while i < b.len() {
        steps += 1;
        if steps % 4096 == 0 && Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        if b[i] != b'<' {
            let end = memchr::memchr(b'<', &b[i..]).map_or(b.len(), |n| i + n);
            let raw = &html[i..end];
            if !(st.in_head && !st.in_title) && !(st.in_title && st.drop_title) {
                if st.in_pre {
                    for (k, line) in raw.split('\n').enumerate() {
                        if k > 0 {
                            st.flush(opts.loc)?;
                        }
                        unescape_into(line, &mut st.buf);
                    }
                } else {
                    unescape_into(raw, &mut st.buf);
                }
            }
            i = end;
            continue;
        }
        // 주석·선언·처리 지시.
        if b[i..].starts_with(b"<!--") {
            i = find(b, i + 4, b"-->").map_or(b.len(), |n| n + 3);
            continue;
        }
        if b[i..].starts_with(b"<!") || b[i..].starts_with(b"<?") {
            i = memchr::memchr(b'>', &b[i..]).map_or(b.len(), |n| i + n + 1);
            continue;
        }
        let closing = b.get(i + 1) == Some(&b'/');
        let name_start = i + 1 + usize::from(closing);
        let name_len = b[name_start..].iter().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b':' | b'-' | b'_')).count();
        if name_len == 0 || !b[name_start].is_ascii_alphabetic() {
            // 태그가 아닌 `<`(예: `a < b`)는 글이다.
            st.buf.push('<');
            i += 1;
            continue;
        }
        let full = html[name_start..name_start + name_len].to_ascii_lowercase();
        let name = full.rsplit(':').next().unwrap_or(&full).to_string();
        let tag_end = tag_end(b, name_start + name_len);
        let self_closing = tag_end >= 2 && b[tag_end - 2] == b'/';
        i = tag_end;
        if !closing && SKIP.contains(&name.as_str()) && !self_closing {
            // 내용을 건너뛴다: 같은 이름의 닫는 태그까지(대소문자 무시).
            i = find_close(b, i, &name).unwrap_or(b.len());
            continue;
        }
        if !BLOCK.contains(&name.as_str()) {
            continue;
        }
        st.flush(opts.loc)?;
        match (name.as_str(), closing) {
            ("head", false) => st.in_head = true,
            ("head", true) | ("body", false) => st.in_head = false,
            ("title", false) => {
                st.in_title = true;
                st.drop_title = !opts.title || st.title_done;
            }
            ("title", true) => {
                st.in_title = false;
            }
            ("table", false) => st.table = (st.table + 1).min(1 << 16),
            ("table", true) => st.table = st.table.saturating_sub(1),
            ("pre", c) => st.in_pre = !c,
            _ => {}
        }
        // 다음 문단의 위계 근거.
        st.hint = match (name.as_str(), closing) {
            ("title", false) if opts.title && !st.title_done => {
                st.title_done = true;
                Hint::Fixed(0)
            }
            ("h1", false) => {
                if st.out.at_start() && !st.title_done {
                    Hint::Fixed(0)
                } else {
                    Hint::Fixed(1)
                }
            }
            ("h2", false) => Hint::Fixed(2),
            ("h3" | "h4" | "h5" | "h6", false) => Hint::Fixed(3),
            ("li", false) => Hint::Rule,
            _ => Hint::Auto,
        };
    }
    st.flush(opts.loc)?;
    Ok(())
}

/// `from` 에서 `>` 까지(따옴표 안 `>` 는 건너뜀). 다음 바이트 위치.
fn tag_end(b: &[u8], from: usize) -> usize {
    let mut quote = 0u8;
    for (k, &c) in b[from..].iter().enumerate() {
        match c {
            b'"' | b'\'' if quote == 0 => quote = c,
            c2 if c2 == quote => quote = 0,
            b'>' if quote == 0 => return from + k + 1,
            _ => {}
        }
    }
    b.len()
}

fn find(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    memchr::memmem::find(b.get(from..)?, pat).map(|n| from + n)
}

/// `</name` 닫는 태그 뒤 위치(대소문자 무시).
fn find_close(b: &[u8], mut from: usize, name: &str) -> Option<usize> {
    let n = name.as_bytes();
    while let Some(k) = memchr::memmem::find(&b[from..], b"</") {
        let at = from + k + 2;
        if b.get(at..at + n.len()).is_some_and(|s| s.eq_ignore_ascii_case(n)) {
            return Some(tag_end(b, at + n.len()));
        }
        from = at;
    }
    None
}

/// 개체 참조를 풀어 붙인다. 미리 정한 이름과 숫자 참조만(그 밖은 글 그대로).
pub(crate) fn unescape_into(s: &str, out: &mut String) {
    let mut rest = s;
    while let Some(k) = rest.find('&') {
        out.push_str(&rest[..k]);
        rest = &rest[k..];
        let semi = rest[1..].find(';').map(|n| n + 1).filter(|&n| n <= 12);
        let Some(semi) = semi else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let body = &rest[1..semi];
        let c = if let Some(num) = body.strip_prefix('#') {
            let v = match num.strip_prefix(['x', 'X']) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => num.parse::<u32>().ok(),
            };
            v.map(|v| char::from_u32(v).filter(|c| *c != '\0').unwrap_or('\u{FFFD}'))
        } else {
            named(body)
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
}

fn named(n: &str) -> Option<char> {
    Some(match n {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" | "ensp" | "emsp" | "thinsp" => ' ',
        "middot" => '·',
        "hellip" => '…',
        "ndash" => '–',
        "mdash" => '—',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "bull" => '•',
        "copy" => '©',
        "reg" => '®',
        "deg" => '°',
        "times" => '×',
        "divide" => '÷',
        "plusmn" => '±',
        "rarr" => '→',
        "larr" => '←',
        "uarr" => '↑',
        "darr" => '↓',
        "sim" => '∼',
        "le" => '≤',
        "ge" => '≥',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities() {
        let mut s = String::new();
        unescape_into("a &amp; b &lt;c&gt; &#54620;&#xAE00; &nbsp;x &unknown; &#9999999; &#0; & 끝 &#99999999999;", &mut s);
        assert_eq!(s, "a & b <c> 한글  x &unknown; \u{FFFD} \u{FFFD} & 끝 &#99999999999;");
    }
}
