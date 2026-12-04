//! HWPX(OWPML): `Contents/section*.xml` 의 `hp:p`/`hp:t`, 표 `hp:tbl`. 위계는 `Contents/header.xml` 의 문단 모양
//! 개요 수준(`hh:paraPr` > `hh:heading type="OUTLINE" level`)을 글 첫머리 규칙보다 앞세운다.
use crate::build::{Hint, Paras};
use crate::xml::{Ev, attr, local};
use crate::zipdoc::Package;
use crate::{Error, Limits, MAX_SECTIONS, Para, Result, outline_level};
use std::collections::HashMap;
use std::io::{Read, Seek};
use std::time::Instant;

pub(crate) fn extract<R: Read + Seek>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut pkg = Package::open(reader, limits, deadline)?;
    // 암호 HWPX: 매니페스트에 암호화 정보가 있다(섹션은 암호문).
    if pkg.has("META-INF/manifest.xml") {
        let m = pkg.bytes("META-INF/manifest.xml", 4 << 20)?;
        if memchr_find(&m, b"encryption-data") {
            return Err(Error::Encrypted);
        }
    }
    let mut sections: Vec<(u32, String)> = pkg
        .names()
        .filter_map(|name| {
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
    let outline = if pkg.has("Contents/header.xml") { outline_levels(&mut pkg)? } else { HashMap::new() };
    let mut out = Paras::new(limits);
    for (_, name) in sections {
        let mut stack: Vec<(String, Hint)> = Vec::new();
        let mut table_depth = 0usize;
        let mut in_text = 0usize;
        pkg.xml(&name, |ev| {
            match ev {
                Ev::Start(e) => match local(e) {
                    b"p" => {
                        let hint = if table_depth > 0 {
                            Hint::Table
                        } else {
                            attr(e, b"paraPrIDRef")
                                .and_then(|id| outline.get(&id).copied())
                                .map_or(Hint::Auto, Hint::Fixed)
                        };
                        stack.push((String::new(), hint));
                    }
                    b"tbl" => table_depth += 1,
                    b"t" => in_text += 1,
                    b"tab" | b"lineBreak" | b"fwSpace" | b"nbSpace" if in_text > 0 => push(&mut stack, " "),
                    _ => {}
                },
                Ev::End(name) => match name {
                    b"p" => {
                        if let Some((text, hint)) = stack.pop() {
                            out.push(&text, hint, None)?;
                        }
                    }
                    b"tbl" => table_depth = table_depth.saturating_sub(1),
                    b"t" => in_text = in_text.saturating_sub(1),
                    _ => {}
                },
                Ev::Text(t) if in_text > 0 => push(&mut stack, t),
                Ev::Text(_) => {}
            }
            Ok(())
        })?;
    }
    Ok(out.paras)
}

fn push(stack: &mut [(String, Hint)], text: &str) {
    if let Some(top) = stack.last_mut() {
        top.0.push_str(text);
    }
}

pub(crate) fn memchr_find(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// 문단 모양 ID → 개요 위계.
fn outline_levels<R: Read + Seek>(pkg: &mut Package<'_, R>) -> Result<HashMap<String, u8>> {
    let mut map = HashMap::new();
    let mut current: Option<String> = None;
    pkg.xml("Contents/header.xml", |ev| {
        match ev {
            Ev::Start(e) => match local(e) {
                b"paraPr" => current = attr(e, b"id"),
                b"heading" => {
                    if let Some(id) = &current {
                        if attr(e, b"type").as_deref() == Some("OUTLINE") {
                            if let Some(level) = attr(e, b"level").and_then(|l| l.parse::<u32>().ok()) {
                                map.insert(id.clone(), outline_level(level));
                            }
                        }
                    }
                }
                _ => {}
            },
            Ev::End(b"paraPr") => current = None,
            _ => {}
        }
        Ok(())
    })?;
    Ok(map)
}
