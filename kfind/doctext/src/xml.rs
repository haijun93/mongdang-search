//! 안전한 XML 흘려 읽기: DTD 거절(외부 개체·개체 폭탄 차단), 정의 안 된 개체는 버림, 중첩 깊이·시간 상한.
//! 전체 문서를 메모리에 올리지 않는다(DOM 없음).
use crate::{Error, Limits, Result};
use quick_xml::events::{BytesStart, Event};
use std::io::BufRead;
use std::time::Instant;

/// 읽은 사건 하나. 빈 요소(`<a/>`)는 `Start` 다음 `End` 로 온다.
pub(crate) enum Ev<'a, 'b> {
    Start(&'a BytesStart<'b>),
    End(&'a [u8]),
    Text(&'a str),
}

/// 요소 이름(접두사 뺀 것).
pub(crate) fn local<'a>(e: &'a BytesStart<'_>) -> &'a [u8] {
    let name = e.name().into_inner();
    match name.iter().rposition(|&b| b == b':') {
        Some(i) => &name[i + 1..],
        None => name,
    }
}

/// 속성 값(접두사 뺀 이름으로 찾음, XML 이스케이프 풀기).
pub(crate) fn attr(e: &BytesStart<'_>, key: &[u8]) -> Option<String> {
    for a in e.attributes().with_checks(false).flatten() {
        let k = a.key.into_inner();
        let k = match k.iter().rposition(|&b| b == b':') {
            Some(i) => &k[i + 1..],
            None => k,
        };
        if k == key {
            return Some(match a.unescape_value() {
                Ok(v) => v.into_owned(),
                Err(_) => String::from_utf8_lossy(&a.value).into_owned(),
            });
        }
    }
    None
}

/// XML 을 처음부터 끝까지 읽으며 `f` 를 부른다.
pub(crate) fn walk<R: BufRead>(src: R, limits: &Limits, deadline: Instant, mut f: impl FnMut(Ev<'_, '_>) -> Result<()>) -> Result<()> {
    let mut reader = quick_xml::Reader::from_reader(src);
    let mut buf = Vec::new();
    let mut depth = 0usize;
    let mut events = 0u64;
    loop {
        if events % 1024 == 0 && Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        events += 1;
        let event = reader.read_event_into(&mut buf).map_err(|e| match e {
            quick_xml::Error::Io(io) => match io.raw_os_error() {
                Some(32 | 33) => Error::Locked,
                _ => Error::Xml(io.to_string()),
            },
            e => Error::Xml(e.to_string()),
        })?;
        match &event {
            Event::DocType(_) => return Err(Error::Xml("DTD 가 있는 문서는 읽지 않습니다(외부 개체 금지)".into())),
            Event::Start(e) => {
                depth += 1;
                if depth > limits.max_depth {
                    return Err(Error::Xml("요소 중첩이 너무 깊습니다".into()));
                }
                f(Ev::Start(e))?;
            }
            Event::Empty(e) => {
                f(Ev::Start(e))?;
                f(Ev::End(local(e)))?;
            }
            Event::End(e) => {
                depth = depth.saturating_sub(1);
                let name = e.name().into_inner();
                let name = match name.iter().rposition(|&b| b == b':') {
                    Some(i) => &name[i + 1..],
                    None => name,
                };
                f(Ev::End(name))?;
            }
            Event::Text(t) => f(Ev::Text(&String::from_utf8_lossy(t.as_ref())))?,
            Event::CData(t) => f(Ev::Text(&String::from_utf8_lossy(t.as_ref())))?,
            Event::GeneralRef(r) => {
                // 문자 참조와 미리 정한 개체만 푼다. 그 밖의 개체(정의 안 됨)는 버린다.
                let resolved = match r.resolve_char_ref() {
                    Ok(Some(c)) => Some(c),
                    _ => match &**r as &[u8] {
                        b"amp" => Some('&'),
                        b"lt" => Some('<'),
                        b"gt" => Some('>'),
                        b"quot" => Some('"'),
                        b"apos" => Some('\''),
                        _ => None,
                    },
                };
                if let Some(c) = resolved {
                    f(Ev::Text(c.encode_utf8(&mut [0; 4])))?;
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(())
}
