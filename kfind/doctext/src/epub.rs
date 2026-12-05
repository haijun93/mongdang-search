//! MONGSPLIT5: EPUB(전자책 2·3). 안전한 zip([`Package`])에서 `META-INF/container.xml` → 꾸러미 문서(OPF)의 읽기 순서
//! (`spine`)대로 장(XHTML)을 [`crate::html`] 토큰 읽기로 읽는다(장 XHTML 의 DOCTYPE·개체는 풀지 않음).
//!
//! - 제목: OPF `dc:title` 을 문서 제목 0 으로 먼저 낸다(없으면 첫 장의 첫 문단에 제목 규칙). 장 안 `<title>` 은 내지 않는다.
//! - 위계: 장 안 `h1` 1·`h2` 2·`h3`~`h6` 3·표 칸 8, 그 밖 글 첫머리 규칙(`docs/HIERARCHY_RULES.md`).
//! - 위치: 읽기 순서의 장 번호 `N장`.
//! - 안전: 장 경로는 OPF 폴더 기준으로 풀고 `..` 로 묶음 밖을 가리키면 건너뛴다(zip 항목 이름도 [`Package`] 가 검사).
//!   장 수 상한 [`crate::MAX_SECTIONS`], 장 하나 크기는 압축 항목 상한. DRM(`META-INF/rights.xml`)이나 장 본문이
//!   `META-INF/encryption.xml` 에 암호화로 적혀 있으면 [`Error::Encrypted`](글꼴만 가린 것은 읽는다).
use crate::build::{Hint, Paras};
use crate::html::{Opts, walk as walk_html};
use crate::xml::{Ev, attr, local, walk};
use crate::zipdoc::Package;
use crate::{Error, Limits, MAX_SECTIONS, Para, Result};
use std::collections::HashMap;
use std::io::{Read, Seek};
use std::time::Instant;

/// 작은 XML 항목(목록·꾸러미 문서)의 상한.
const META_CAP: u64 = 8 << 20;

pub(crate) fn extract<R: Read + Seek>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut pkg = Package::open(reader, limits, deadline)?;
    if pkg.has("mimetype") {
        let m = pkg.bytes("mimetype", 256)?;
        if String::from_utf8_lossy(&m).trim() != "application/epub+zip" {
            return Err(Error::NotDocument("EPUB 문서가 아님(mimetype)"));
        }
    }
    if pkg.has("META-INF/rights.xml") {
        return Err(Error::Encrypted);
    }
    if !pkg.has("META-INF/container.xml") {
        return Err(Error::NotDocument("META-INF/container.xml 없음"));
    }
    let container = pkg.bytes("META-INF/container.xml", META_CAP)?;
    let mut opf_path = None;
    walk(&container[..], limits, deadline, |ev| {
        if let Ev::Start(e) = ev {
            if local(e) == b"rootfile" && opf_path.is_none() {
                opf_path = attr(e, b"full-path");
            }
        }
        Ok(())
    })?;
    let opf_path = opf_path.ok_or(Error::NotDocument("꾸러미 문서(OPF) 경로 없음"))?;
    let opf_path = resolve("", &opf_path).ok_or_else(|| Error::Unsafe("꾸러미 문서 경로가 묶음 밖".into()))?;
    if !pkg.has(&opf_path) {
        return Err(Error::NotDocument("꾸러미 문서(OPF) 없음"));
    }
    let base = opf_path.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let opf = pkg.bytes(&opf_path, META_CAP)?;
    let (mut title, mut in_title) = (String::new(), false);
    let mut items: HashMap<String, (String, String)> = HashMap::new();
    let mut spine: Vec<String> = Vec::new();
    walk(&opf[..], limits, deadline, |ev| {
        match ev {
            Ev::Start(e) => match local(e) {
                b"title" if title.is_empty() => in_title = true,
                b"item" => {
                    if let (Some(id), Some(href)) = (attr(e, b"id"), attr(e, b"href")) {
                        if items.len() < MAX_SECTIONS * 16 {
                            items.insert(id, (href, attr(e, b"media-type").unwrap_or_default()));
                        }
                    }
                }
                b"itemref" => {
                    if let Some(id) = attr(e, b"idref") {
                        if spine.len() >= MAX_SECTIONS {
                            return Err(Error::TooLarge("EPUB 장 수"));
                        }
                        spine.push(id);
                    }
                }
                _ => {}
            },
            Ev::End(b"title") => in_title = false,
            Ev::Text(t) if in_title && title.len() < 4096 => title.push_str(t),
            _ => {}
        }
        Ok(())
    })?;
    // 장 경로(읽기 순서, 겹침 없이).
    let mut chapters: Vec<String> = Vec::new();
    for id in &spine {
        let Some((href, media)) = items.get(id) else { continue };
        if !(media.contains("html") || media.is_empty()) {
            continue;
        }
        if let Some(p) = resolve(&base, href) {
            if pkg.has(&p) && !chapters.contains(&p) {
                chapters.push(p);
            }
        }
    }
    if pkg.has("META-INF/encryption.xml") {
        let enc = pkg.bytes("META-INF/encryption.xml", META_CAP)?;
        let mut locked = false;
        walk(&enc[..], limits, deadline, |ev| {
            if let Ev::Start(e) = ev {
                if local(e) == b"CipherReference" {
                    if let Some(uri) = attr(e, b"URI") {
                        locked |= resolve("", &uri).is_some_and(|u| chapters.contains(&u));
                    }
                }
            }
            Ok(())
        })?;
        if locked {
            return Err(Error::Encrypted);
        }
    }
    if chapters.is_empty() {
        return Err(Error::NotDocument("읽기 순서(spine)에 장이 없음"));
    }
    let mut out = Paras::new(limits);
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if !title.is_empty() {
        out.push(&title, Hint::Fixed(0), None)?;
    }
    for (k, path) in chapters.iter().enumerate() {
        if Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        let bytes = pkg.bytes(path, limits.max_entry_bytes)?;
        let text = crate::text::decode(&bytes).unwrap_or_default();
        drop(bytes);
        let loc = format!("{}장", k + 1);
        walk_html(&text, &mut out, &Opts { title: false, loc: Some(&loc) }, deadline)?;
    }
    Ok(out.paras)
}

/// `base` 폴더 기준 `href`(퍼센트 인코딩·조각 `#…` 포함)를 묶음 안 경로로. 묶음 밖이면 None.
fn resolve(base: &str, href: &str) -> Option<String> {
    let href = href.split('#').next().unwrap_or("");
    let href = percent_decode(href)?;
    if href.is_empty() || href.contains(':') || href.starts_with('/') || href.starts_with('\\') {
        return None;
    }
    let mut parts: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    for seg in href.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn chapter_paths_stay_inside_the_package() {
        assert_eq!(resolve("OEBPS", "Text/ch1.xhtml#s1").as_deref(), Some("OEBPS/Text/ch1.xhtml"));
        assert_eq!(resolve("OEBPS/Text", "../Images/../Text/%EC%9E%A5.xhtml").as_deref(), Some("OEBPS/Text/장.xhtml"));
        assert_eq!(resolve("OEBPS", "../../etc/passwd"), None);
        assert_eq!(resolve("", "../x.xhtml"), None);
        assert_eq!(resolve("OEBPS", "/abs.xhtml"), None);
        assert_eq!(resolve("OEBPS", "C:/x.xhtml"), None);
        assert_eq!(resolve("OEBPS", "%zz"), None);
    }
}
