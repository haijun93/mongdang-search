//! Office Open XML: DOCX(`word/document.xml`, 위계는 스타일·`w:outlineLvl`), XLSX(시트·행, 공유 문자열),
//! PPTX(슬라이드 제목 자리·본문·표). 모두 [`Package`](안전한 zip) + [`walk`](crate::xml::walk) 흘려 읽기.
use crate::build::{Hint, Paras};
use crate::xml::{Ev, attr, local};
use crate::zipdoc::Package;
use crate::{BODY_LEVEL, Error, Limits, Para, Result, outline_level};
use std::collections::HashMap;
use std::io::{Read, Seek};
use std::time::Instant;

// ---------------- DOCX ----------------

pub(crate) fn docx<R: Read + Seek>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut pkg = Package::open(reader, limits, deadline)?;
    if !pkg.has("word/document.xml") {
        return Err(Error::NotDocument("word/document.xml 없음"));
    }
    let styles = if pkg.has("word/styles.xml") { docx_styles(&mut pkg)? } else { HashMap::new() };
    struct Open {
        text: String,
        table: bool,
        fixed: Option<u8>,
    }
    let mut out = Paras::new(limits);
    let mut stack: Vec<Open> = Vec::new();
    let (mut table_depth, mut in_text, mut in_ppr) = (0usize, 0usize, 0usize);
    pkg.xml("word/document.xml", |ev| {
        match ev {
            Ev::Start(e) => match local(e) {
                b"p" => stack.push(Open { text: String::new(), table: table_depth > 0, fixed: None }),
                b"pPr" => in_ppr += 1,
                b"pStyle" if in_ppr > 0 => {
                    if let (Some(top), Some(id)) = (stack.last_mut(), attr(e, b"val")) {
                        if top.fixed.is_none() {
                            top.fixed = styles.get(&id).copied();
                        }
                    }
                }
                b"outlineLvl" if in_ppr > 0 => {
                    if let (Some(top), Some(n)) = (stack.last_mut(), attr(e, b"val").and_then(|v| v.parse::<u32>().ok())) {
                        // 9 는 '본문 수준'.
                        top.fixed = (n < 9).then(|| outline_level(n)).or(top.fixed);
                    }
                }
                b"tbl" => table_depth += 1,
                b"t" => in_text += 1,
                b"tab" | b"br" | b"cr" if in_ppr == 0 => {
                    if let Some(top) = stack.last_mut() {
                        top.text.push(' ');
                    }
                }
                _ => {}
            },
            Ev::End(name) => match name {
                b"p" => {
                    if let Some(o) = stack.pop() {
                        let hint = match (o.table, o.fixed) {
                            (true, _) => Hint::Table,
                            (false, Some(lv)) => Hint::Fixed(lv),
                            (false, None) => Hint::Auto,
                        };
                        out.push(&o.text, hint, None)?;
                    }
                }
                b"pPr" => in_ppr = in_ppr.saturating_sub(1),
                b"tbl" => table_depth = table_depth.saturating_sub(1),
                b"t" => in_text = in_text.saturating_sub(1),
                _ => {}
            },
            Ev::Text(t) if in_text > 0 => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(t);
                }
            }
            Ev::Text(_) => {}
        }
        Ok(())
    })?;
    Ok(out.paras)
}

/// 스타일 ID → 위계: `Title` 0, 개요 수준(`w:outlineLvl`) 또는 이름 `heading N`.
fn docx_styles<R: Read + Seek>(pkg: &mut Package<'_, R>) -> Result<HashMap<String, u8>> {
    let mut map = HashMap::new();
    let mut cur: Option<(String, Option<String>, Option<u32>)> = None;
    pkg.xml("word/styles.xml", |ev| {
        match ev {
            Ev::Start(e) => match local(e) {
                b"style" => cur = attr(e, b"styleId").map(|id| (id, None, None)),
                b"name" => {
                    if let Some(c) = &mut cur {
                        c.1 = attr(e, b"val");
                    }
                }
                b"outlineLvl" => {
                    if let Some(c) = &mut cur {
                        c.2 = attr(e, b"val").and_then(|v| v.parse().ok());
                    }
                }
                _ => {}
            },
            Ev::End(b"style") => {
                if let Some((id, name, outline)) = cur.take() {
                    let name = name.unwrap_or_default().to_ascii_lowercase();
                    let lv = if name == "title" {
                        Some(0)
                    } else if let Some(n) = outline.filter(|&n| n < 9) {
                        Some(outline_level(n))
                    } else {
                        name.strip_prefix("heading ").and_then(|n| n.trim().parse::<u32>().ok()).filter(|&n| n >= 1).map(|n| outline_level(n - 1))
                    };
                    if let Some(lv) = lv {
                        map.insert(id, lv);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(map)
}

// ---------------- XLSX ----------------

/// 관계 대상 경로(`worksheets/sheet1.xml`, `/xl/...`)를 묶음 안 이름으로. 밖을 가리키면 None.
fn resolve(base: &str, target: &str) -> Option<String> {
    let path = match target.strip_prefix('/') {
        Some(abs) => abs.to_string(),
        None => format!("{base}{target}"),
    };
    (!path.split(['/', '\\']).any(|p| p == ".." || p.contains(':'))).then_some(path)
}

pub(crate) fn xlsx<R: Read + Seek>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut pkg = Package::open(reader, limits, deadline)?;
    if !pkg.has("xl/workbook.xml") {
        return Err(Error::NotDocument("xl/workbook.xml 없음"));
    }
    // 시트 이름·관계 ID(통합 문서 순서).
    let mut sheets: Vec<(String, String)> = Vec::new();
    pkg.xml("xl/workbook.xml", |ev| {
        if let Ev::Start(e) = ev {
            if local(e) == b"sheet" {
                if let (Some(name), Some(rid)) = (attr(e, b"name"), attr(e, b"id")) {
                    sheets.push((name, rid));
                }
            }
        }
        Ok(())
    })?;
    let mut rels: HashMap<String, String> = HashMap::new();
    if pkg.has("xl/_rels/workbook.xml.rels") {
        pkg.xml("xl/_rels/workbook.xml.rels", |ev| {
            if let Ev::Start(e) = ev {
                if local(e) == b"Relationship" {
                    if let (Some(id), Some(t)) = (attr(e, b"Id"), attr(e, b"Target")) {
                        if let Some(p) = resolve("xl/", &t) {
                            rels.insert(id, p);
                        }
                    }
                }
            }
            Ok(())
        })?;
    }
    // 공유 문자열(소리 표기 `rPh` 는 뺀다).
    let mut shared: Vec<String> = Vec::new();
    if pkg.has("xl/sharedStrings.xml") {
        let (mut in_si, mut in_t, mut in_rph) = (false, 0usize, 0usize);
        let mut cur = String::new();
        pkg.xml("xl/sharedStrings.xml", |ev| {
            match ev {
                Ev::Start(e) => match local(e) {
                    b"si" => {
                        in_si = true;
                        cur.clear();
                    }
                    b"rPh" => in_rph += 1,
                    b"t" => in_t += 1,
                    _ => {}
                },
                Ev::End(b"si") => {
                    in_si = false;
                    shared.push(std::mem::take(&mut cur));
                }
                Ev::End(b"rPh") => in_rph = in_rph.saturating_sub(1),
                Ev::End(b"t") => in_t = in_t.saturating_sub(1),
                Ev::Text(t) if in_si && in_t > 0 && in_rph == 0 => cur.push_str(t),
                _ => {}
            }
            Ok(())
        })?;
    }
    let mut out = Paras::new(limits);
    for (name, rid) in sheets {
        let Some(path) = rels.get(&rid).cloned() else { continue };
        if !pkg.has(&path) {
            continue;
        }
        out.push(&name, Hint::Fixed(1), Some(name.clone()))?;
        let mut row_no = String::new();
        let mut cells: Vec<String> = Vec::new();
        let (mut ctype, mut value, mut in_v, mut in_is_t) = (String::new(), String::new(), false, 0usize);
        let mut in_is = false;
        pkg.xml(&path, |ev| {
            match ev {
                Ev::Start(e) => match local(e) {
                    b"row" => {
                        row_no = attr(e, b"r").unwrap_or_default();
                        cells.clear();
                    }
                    b"c" => {
                        ctype = attr(e, b"t").unwrap_or_default();
                        value.clear();
                    }
                    b"v" => in_v = true,
                    b"is" => in_is = true,
                    b"t" if in_is => in_is_t += 1,
                    _ => {}
                },
                Ev::End(n) => match n {
                    b"v" => in_v = false,
                    b"is" => in_is = false,
                    b"t" if in_is => in_is_t = in_is_t.saturating_sub(1),
                    b"c" => {
                        let text = match ctype.as_str() {
                            "s" => value.trim().parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_default(),
                            "b" | "e" => String::new(),
                            _ => value.clone(),
                        };
                        if !text.trim().is_empty() {
                            cells.push(text);
                        }
                    }
                    b"row" => {
                        let loc = if row_no.is_empty() { name.clone() } else { format!("{name} {row_no}행") };
                        out.push(&cells.join(" "), Hint::Fixed(BODY_LEVEL), Some(loc))?;
                        cells.clear();
                    }
                    _ => {}
                },
                Ev::Text(t) if in_v || in_is_t > 0 => value.push_str(t),
                Ev::Text(_) => {}
            }
            Ok(())
        })?;
    }
    Ok(out.paras)
}

// ---------------- PPTX ----------------

pub(crate) fn pptx<R: Read + Seek>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut pkg = Package::open(reader, limits, deadline)?;
    let mut slides: Vec<(u32, String)> = pkg
        .names()
        .filter_map(|n| {
            let k = n.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?;
            Some((k.parse::<u32>().ok()?, n.to_string()))
        })
        .collect();
    if slides.is_empty() {
        return Err(Error::NotDocument("슬라이드 없음"));
    }
    slides.sort();
    let mut out = Paras::new(limits);
    for (i, (_, path)) in slides.into_iter().enumerate() {
        let loc = format!("슬라이드 {}", i + 1);
        let mut ph: Option<String> = None;
        let (mut table_depth, mut in_t) = (0usize, 0usize);
        let mut stack: Vec<String> = Vec::new();
        pkg.xml(&path, |ev| {
            match ev {
                Ev::Start(e) => match local(e) {
                    b"sp" => ph = None,
                    b"ph" => ph = Some(attr(e, b"type").unwrap_or_else(|| "body".into())),
                    b"p" => stack.push(String::new()),
                    b"tbl" => table_depth += 1,
                    b"t" => in_t += 1,
                    b"br" => {
                        if let Some(top) = stack.last_mut() {
                            top.push(' ');
                        }
                    }
                    _ => {}
                },
                Ev::End(n) => match n {
                    b"p" => {
                        if let Some(text) = stack.pop() {
                            let hint = if table_depth > 0 {
                                Hint::Table
                            } else {
                                match ph.as_deref() {
                                    Some("ctrTitle") if i == 0 => Hint::Fixed(0),
                                    Some("title" | "ctrTitle") => Hint::Fixed(1),
                                    Some("subTitle") => Hint::Fixed(BODY_LEVEL),
                                    _ => Hint::Rule,
                                }
                            };
                            out.push(&text, hint, Some(loc.clone()))?;
                        }
                    }
                    b"sp" => ph = None,
                    b"tbl" => table_depth = table_depth.saturating_sub(1),
                    b"t" => in_t = in_t.saturating_sub(1),
                    _ => {}
                },
                Ev::Text(t) if in_t > 0 => {
                    if let Some(top) = stack.last_mut() {
                        top.push_str(t);
                    }
                }
                Ev::Text(_) => {}
            }
            Ok(())
        })?;
    }
    Ok(out.paras)
}

#[cfg(test)]
mod tests {
    #[test]
    fn relationship_targets_stay_inside() {
        assert_eq!(super::resolve("xl/", "worksheets/s.xml").as_deref(), Some("xl/worksheets/s.xml"));
        assert_eq!(super::resolve("xl/", "/xl/worksheets/s.xml").as_deref(), Some("xl/worksheets/s.xml"));
        assert_eq!(super::resolve("xl/", "../../x.xml"), None);
        assert_eq!(super::resolve("xl/", "C:/x.xml"), None);
    }
}
