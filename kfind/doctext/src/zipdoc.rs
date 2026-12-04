//! 안전한 zip 묶음 읽기(HWPX·DOCX·XLSX·PPTX 공용).
//!
//! - 암호 걸린 OOXML(OLE 복합 문서 `D0 CF 11 E0`)은 [`Error::Encrypted`].
//! - 중앙 디렉터리를 읽기 전에 끝 레코드(EOCD, zip64 포함)로 항목 수를 보고 상한을 넘으면 거절(디렉터리 메모리 폭탄).
//! - 항목 이름에 `..`·절대 경로·드라이브가 있으면 거절(경로 탈출). 우리는 디스크에 풀지 않지만 그런 묶음은 악성이다.
//! - 항목마다 머리의 크기와 실제로 풀린 양을 모두 자르고, 문서 전체 합도 자른다(압축 폭탄).
use crate::xml::{Ev, walk};
use crate::{Error, Limits, Result};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::time::Instant;

pub(crate) struct Package<'l, R: Read + Seek> {
    archive: zip::ZipArchive<R>,
    names: Vec<String>,
    limits: &'l Limits,
    pub deadline: Instant,
    total: u64,
}

const OLE_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// 끝 레코드에서 항목 수를 읽는다. 끝 레코드가 없으면(잘린 파일) 오류.
fn entry_count<R: Read + Seek>(r: &mut R) -> Result<u64> {
    let len = r.seek(SeekFrom::End(0))?;
    let tail_len = len.min(65_535 + 22);
    r.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    r.read_exact(&mut tail)?;
    let Some(pos) = (0..tail.len().saturating_sub(21)).rev().find(|&i| tail[i..i + 4] == *b"PK\x05\x06") else {
        return Err(Error::Zip("끝 레코드가 없습니다(잘린 파일)".into()));
    };
    let count = u16::from_le_bytes([tail[pos + 10], tail[pos + 11]]) as u64;
    if count != 0xFFFF {
        return Ok(count);
    }
    // zip64: 끝 레코드 바로 앞의 위치 기록이 zip64 끝 레코드를 가리킨다.
    if pos < 20 || tail[pos - 20..pos - 16] != *b"PK\x06\x07" {
        return Err(Error::Zip("zip64 위치 기록이 없습니다".into()));
    }
    let at = u64::from_le_bytes(tail[pos - 12..pos - 4].try_into().expect("8 bytes"));
    r.seek(SeekFrom::Start(at))?;
    let mut rec = [0u8; 56];
    r.read_exact(&mut rec)?;
    if rec[..4] != *b"PK\x06\x06" {
        return Err(Error::Zip("zip64 끝 레코드가 깨졌습니다".into()));
    }
    Ok(u64::from_le_bytes(rec[32..40].try_into().expect("8 bytes")))
}

/// 항목 이름이 묶음 밖을 가리키는가.
fn escapes(name: &str) -> bool {
    name.starts_with('/')
        || name.starts_with('\\')
        || name.contains(':')
        || name.split(['/', '\\']).any(|part| part == "..")
}

impl<'l, R: Read + Seek> Package<'l, R> {
    pub fn open(mut reader: R, limits: &'l Limits, deadline: Instant) -> Result<Self> {
        let mut magic = [0u8; 8];
        let n = read_up_to(&mut reader, &mut magic)?;
        if n == 8 && magic == OLE_MAGIC {
            return Err(Error::Encrypted);
        }
        if entry_count(&mut reader)? > limits.max_entries as u64 {
            return Err(Error::TooLarge("압축 항목 수"));
        }
        reader.seek(SeekFrom::Start(0))?;
        let archive = zip::ZipArchive::new(reader).map_err(zip_error)?;
        if archive.len() > limits.max_entries {
            return Err(Error::TooLarge("압축 항목 수"));
        }
        let names: Vec<String> = archive.file_names_raw().map(|n| String::from_utf8_lossy(n).into_owned()).collect();
        if let Some(bad) = names.iter().find(|n| escapes(n)) {
            return Err(Error::Unsafe(format!("묶음 밖 경로를 가리키는 항목: {bad}")));
        }
        Ok(Package { archive, names, limits, deadline, total: 0 })
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    pub fn has(&self, name: &str) -> bool {
        self.archive.index_for_name(name).is_some()
    }

    /// 항목 하나를 상한 안에서 읽어 `f(읽기)` 에 넘긴다.
    fn with_entry<T>(&mut self, name: &str, f: impl FnOnce(&mut dyn Read) -> Result<T>) -> Result<T> {
        if Instant::now() >= self.deadline {
            return Err(Error::Timeout);
        }
        let entry = self.archive.by_name(name).map_err(zip_error)?;
        if entry.encrypted() {
            return Err(Error::Encrypted);
        }
        if entry.size() > self.limits.max_entry_bytes {
            return Err(Error::TooLarge("압축 항목 크기"));
        }
        self.total += entry.size();
        if self.total > self.limits.max_total_bytes {
            return Err(Error::TooLarge("문서 크기"));
        }
        // 머리의 크기를 믿지 않고 실제로 풀린 양도 자른다(한 바이트 더 읽히면 초과).
        let mut limited = entry.take(self.limits.max_entry_bytes + 1);
        let out = f(&mut limited)?;
        if limited.limit() == 0 {
            return Err(Error::TooLarge("압축 항목 크기"));
        }
        Ok(out)
    }

    /// 항목을 XML 로 읽는다.
    pub fn xml(&mut self, name: &str, f: impl FnMut(Ev<'_, '_>) -> Result<()>) -> Result<()> {
        let (limits, deadline) = (self.limits, self.deadline);
        self.with_entry(name, |r| walk(BufReader::new(r), limits, deadline, f))
    }

    /// 작은 항목(목록·관계 파일)을 바이트로 읽는다(`cap` 상한).
    pub fn bytes(&mut self, name: &str, cap: u64) -> Result<Vec<u8>> {
        self.with_entry(name, |r| {
            let mut out = Vec::new();
            r.take(cap + 1).read_to_end(&mut out).map_err(io_error)?;
            if out.len() as u64 > cap {
                return Err(Error::TooLarge("목록 항목 크기"));
            }
            Ok(out)
        })
    }
}

fn read_up_to<R: Read>(r: &mut R, buf: &mut [u8]) -> Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

fn io_error(e: std::io::Error) -> Error {
    match e.raw_os_error() {
        Some(32 | 33) => Error::Locked,
        _ => Error::Zip(e.to_string()),
    }
}

fn zip_error(e: zip::result::ZipError) -> Error {
    match e {
        zip::result::ZipError::Io(io) => io_error(io),
        e => {
            let m = e.to_string();
            if m.contains("assword") || m.contains("ncrypt") {
                Error::Encrypted
            } else {
                Error::Zip(m)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::escapes;
    #[test]
    fn escaping_names() {
        for bad in ["../a", "a/../../b", "..\\a", "/a", "\\a", "C:/a", "a/.."] {
            assert!(escapes(bad), "{bad}");
        }
        for ok in ["Contents/section0.xml", "word/document.xml", "a..b/c", "[Content_Types].xml"] {
            assert!(!escapes(ok), "{ok}");
        }
    }
}
