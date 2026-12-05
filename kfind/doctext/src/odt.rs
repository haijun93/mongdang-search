//! MONGSPLIT5: ODT(OpenDocument 글, LibreOffice·한컴오피스 내보내기). 안전한 zip([`Package`]) + 흘려 읽기 XML([`walk`],
//! DTD 거절)로 `content.xml` 만 읽는다.
//!
//! - 문단: `text:p`, 제목 `text:h`(`text:outline-level` N → 장·절·항), 스타일 이름 `Title` → 문서 제목 0.
//!   표 칸(`table:table-cell`) 안은 늘 일반 본문 8. 그 밖은 글 첫머리 규칙 + 제목 규칙(`docs/HIERARCHY_RULES.md`).
//! - 글: `text:s`(빈칸 N개, 하나로 줄임)·`text:tab`·`text:line-break` 는 빈칸. 메모(`office:annotation`)·각주 번호
//!   (`text:note-citation`)·고친 기록(`text:tracked-changes`)은 읽지 않는다. 각주 본문은 제 문단으로 낸다.
//! - 위치: 저장할 때 적힌 쪽 나눔(`text:soft-page-break`)이 하나라도 있으면 `N쪽`, 없으면 문단 번호(쪽을 지어내지 않음).
//! - 암호: `META-INF/manifest.xml` 에 `encryption-data` 가 있으면 [`Error::Encrypted`].
use crate::build::{Hint, Paras};
use crate::xml::{Ev, attr, local};
use crate::zipdoc::Package;
use crate::{Error, Limits, Para, Result, outline_level};
use std::io::{Read, Seek};
use std::time::Instant;

const MIMETYPES: &[&str] = &["application/vnd.oasis.opendocument.text", "application/vnd.oasis.opendocument.text-template"];

pub(crate) fn extract<R: Read + Seek>(reader: R, limits: &Limits, deadline: Instant) -> Result<Vec<Para>> {
    let mut pkg = Package::open(reader, limits, deadline)?;
    if pkg.has("mimetype") {
        let m = pkg.bytes("mimetype", 256)?;
        let m = String::from_utf8_lossy(&m);
        if !MIMETYPES.contains(&m.trim()) {
            return Err(Error::NotDocument("ODT 문서가 아님(mimetype)"));
        }
    }
    if pkg.has("META-INF/manifest.xml") {
        let man = pkg.bytes("META-INF/manifest.xml", 4 << 20)?;
        if memchr::memmem::find(&man, b"encryption-data").is_some() {
            return Err(Error::Encrypted);
        }
    }
    if !pkg.has("content.xml") {
        return Err(Error::NotDocument("content.xml 없음"));
    }
    struct Open {
        text: String,
        table: bool,
        fixed: Option<u8>,
        page: u32,
    }
    let mut out = Paras::new(limits);
    let mut stack: Vec<Open> = Vec::new();
    let (mut table_depth, mut skip_depth, mut page, mut breaks) = (0usize, 0usize, 1u32, false);
    let mut pages: Vec<u32> = Vec::new();
    pkg.xml("content.xml", |ev| {
        match ev {
            Ev::Start(e) => {
                let name = local(e);
                if skip_depth > 0 {
                    skip_depth += 1;
                    return Ok(());
                }
                match name {
                    b"annotation" | b"note-citation" | b"tracked-changes" => skip_depth = 1,
                    b"p" | b"h" => {
                        let fixed = if name == b"h" {
                            let n = attr(e, b"outline-level").and_then(|v| v.parse::<u32>().ok()).unwrap_or(1).clamp(1, 10);
                            Some(outline_level(n - 1))
                        } else {
                            attr(e, b"style-name").filter(|s| s == "Title" || s.starts_with("Title_")).map(|_| 0)
                        };
                        stack.push(Open { text: String::new(), table: table_depth > 0, fixed, page });
                    }
                    b"table-cell" => table_depth += 1,
                    b"s" | b"tab" | b"line-break" => {
                        if let Some(top) = stack.last_mut() {
                            top.text.push(' ');
                        }
                    }
                    b"soft-page-break" => {
                        page = page.saturating_add(1);
                        breaks = true;
                    }
                    _ => {}
                }
            }
            Ev::End(name) => {
                if skip_depth > 0 {
                    skip_depth -= 1;
                    return Ok(());
                }
                match name {
                    b"p" | b"h" => {
                        if let Some(o) = stack.pop() {
                            let hint = match (o.table, o.fixed) {
                                (true, _) => Hint::Table,
                                (false, Some(lv)) => Hint::Fixed(lv),
                                (false, None) => Hint::Auto,
                            };
                            let before = out.paras.len();
                            out.push(&o.text, hint, None)?;
                            if out.paras.len() > before {
                                pages.push(o.page);
                            }
                        }
                    }
                    b"table-cell" => table_depth = table_depth.saturating_sub(1),
                    _ => {}
                }
            }
            Ev::Text(t) => {
                if skip_depth == 0 {
                    if let Some(top) = stack.last_mut() {
                        top.text.push_str(t);
                    }
                }
            }
        }
        Ok(())
    })?;
    if breaks {
        for (p, n) in out.paras.iter_mut().zip(pages) {
            p.loc = Some(format!("{n}쪽"));
        }
    }
    Ok(out.paras)
}
