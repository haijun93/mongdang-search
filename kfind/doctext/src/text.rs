//! 글 파일(TXT·MD): 인코딩 판정(UTF-8·UTF-16 BOM·CP949), 줄마다 문단. MD 는 `#` 제목을 위계로(첫 `#` 은 문서
//! 제목 0, 그 밖 `#` 1·`##` 2·`###` 이하 3), 코드 울타리 안은 일반 본문.
use crate::build::{Hint, Paras};
use crate::{BODY_LEVEL, Error, Limits, Para, Result};
use std::io::Read;

pub(crate) fn extract<R: Read>(reader: R, limits: &Limits, markdown: bool) -> Result<Vec<Para>> {
    let mut bytes = Vec::new();
    reader.take(limits.max_total_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limits.max_total_bytes {
        return Err(Error::TooLarge("글 파일 크기"));
    }
    let text = decode(&bytes)?;
    drop(bytes);
    let mut out = Paras::new(limits);
    let mut fence = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if markdown {
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                fence = !fence;
                continue;
            }
            if fence {
                out.push(trimmed, Hint::Fixed(BODY_LEVEL), None)?;
                continue;
            }
            let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
                let title = trimmed[hashes..].trim().trim_end_matches('#').trim();
                let lv = if hashes == 1 && out.at_start() { 0 } else { hashes.min(3) as u8 };
                out.push(title, Hint::Fixed(lv), None)?;
                continue;
            }
        }
        out.push(trimmed, Hint::Auto, None)?;
    }
    Ok(out.paras)
}

pub(crate) fn decode(bytes: &[u8]) -> Result<String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Ok(String::from_utf8_lossy(rest).into_owned());
    }
    let utf16 = |rest: &[u8], le: bool| {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| if le { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Ok(utf16(rest, true));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Ok(utf16(rest, false));
    }
    if bytes.contains(&0) {
        return Err(Error::NotDocument("글 파일이 아님(이진 자료)"));
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s.to_owned()),
        Err(_) => Ok(cp949(bytes).unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())),
    }
}

/// CP949(옛 한글 글 파일)를 Windows 코드 페이지 변환으로 푼다. 맞지 않는 바이트가 있으면 None.
#[cfg(windows)]
fn cp949(bytes: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::{MB_ERR_INVALID_CHARS, MultiByteToWideChar};
    if bytes.is_empty() || bytes.len() > i32::MAX as usize {
        return None;
    }
    unsafe {
        let n = MultiByteToWideChar(949, MB_ERR_INVALID_CHARS, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0);
        if n <= 0 {
            return None;
        }
        let mut wide = vec![0u16; n as usize];
        let m = MultiByteToWideChar(949, MB_ERR_INVALID_CHARS, bytes.as_ptr(), bytes.len() as i32, wide.as_mut_ptr(), n);
        (m == n).then(|| String::from_utf16_lossy(&wide))
    }
}

#[cfg(not(windows))]
fn cp949(_: &[u8]) -> Option<String> {
    None
}

/// MONGSPLIT5: 코드 페이지 `cp`(RTF `\ansicpg`·글꼴 문자 집합)의 바이트를 푼다. 맞지 않는 바이트는 대체 글자.
/// Windows 가 아니거나 변환할 수 없으면 ASCII 만 남긴다.
#[cfg(windows)]
pub(crate) fn decode_codepage(cp: u32, bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.is_ascii() || bytes.len() > i32::MAX as usize {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let cp = if cp == 0 { 1252 } else { cp };
    unsafe {
        let n = MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, std::ptr::null_mut(), 0);
        if n > 0 {
            let mut wide = vec![0u16; n as usize];
            let m = MultiByteToWideChar(cp, 0, bytes.as_ptr(), bytes.len() as i32, wide.as_mut_ptr(), n);
            if m > 0 {
                wide.truncate(m as usize);
                return String::from_utf16_lossy(&wide);
            }
        }
    }
    bytes.iter().filter(|b| b.is_ascii()).map(|&b| char::from(b)).collect()
}

#[cfg(not(windows))]
pub(crate) fn decode_codepage(_cp: u32, bytes: &[u8]) -> String {
    bytes.iter().filter(|b| b.is_ascii()).map(|&b| char::from(b)).collect()
}

/// CP949 로 풀되 맞지 않는 바이트는 버린다(PDF 한국어 EUC 글꼴).
pub(crate) fn cp949_lossy(bytes: &[u8]) -> String {
    cp949(bytes).unwrap_or_else(|| {
        bytes.iter().filter(|b| b.is_ascii() && !b.is_ascii_control()).map(|&b| char::from(b)).collect()
    })
}
