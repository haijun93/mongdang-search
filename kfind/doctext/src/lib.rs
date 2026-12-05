//! 문서 본문·위계 추출(MONGSPLIT1 D 최소 구현: HWPX → MONGSPLIT2: DOCX·XLSX·PPTX·TXT·MD, 안전한 zip·XML →
//! MONGSPLIT3 HWP·PDF → MONGSPLIT4 CSV → MONGSPLIT5 RTF·ODT·HTML·EPUB).
//!
//! 원본 앱은 Python 으로 문서에서 문단과 위계를 뽑아 색인 서비스에 `ingest`(문단 `[{p, lv, t}]`)로 보낸다.
//! 몽땅검색은 원본 없이 같은 꼴의 문단을 Rust 로 직접 만든다. 이 크레이트는 문서 형식별 추출기와
//! 위계 판정 규칙([`level_of`]), 그리고 `kfind-core` 색인에 넣는 도우미([`add_to_index`])를 둔다.
//!
//! 위계 수준(색인 서비스·화면과 같은 값, `ktm::backend::unified::BODY_LEVEL`):
//!
//! | 값 | 뜻 | 예 |
//! |---|---|---|
//! | 0 | 문서 제목 | 첫 문단(짧고 번호·기호가 없을 때), DOCX `Title`, PPTX 표지 제목 |
//! | 1 | 장 | `제1장`, `Ⅰ.`, `II.`, 개요 1, 제목 1, 슬라이드 제목, 시트 이름 |
//! | 2 | 절 | `제2절`, `1.`, 개요 2, 제목 2 |
//! | 3 | 항 | `가.`, `1)`, `(1)`, 개요 3 이하 |
//! | 4 | □ 항목 | `□`, `■` |
//! | 5 | ○ 항목 | `○`, `◦`, `●`, `ㅇ ` |
//! | 6 | - 항목 | `- `, `– `, `― ` |
//! | 7 | * 항목 | `*`, `※` |
//! | 8 | 일반 본문 | 나머지, 표 칸 전부 |
//!
//! 안전(악성 문서 방어, Python `defusedxml` 에 해당):
//! - XML: DTD(`<!DOCTYPE`)가 있으면 거절한다 → 외부 개체(XXE)·개체 폭탄을 읽을 길이 없다. 정의되지 않은 개체는 풀지
//!   않고 버린다(미리 정한 5개와 문자 참조만). 중첩 깊이 상한.
//! - zip: 중앙 디렉터리를 읽기 전에 끝 레코드로 항목 수를 확인하고, 항목마다 머리의 크기와 **실제로 풀린 양**을 둘 다
//!   자른다(압축 폭탄). `..`·절대 경로·드라이브 이름 항목이 있으면 거절한다(경로 탈출). 디스크에 풀지 않는다.
//! - 시간 상한(기본 30초), 문단 수 상한. 넘으면 오류로 거절한다(프로세스는 계속).
//! - 파일 열기: OneDrive 온라인 전용 파일은 열지 않는다(내려받기 방지, `FILE_FLAG_OPEN_NO_RECALL`). 다른 프로그램이
//!   잠근 파일은 [`Error::Locked`](다시 시도할 수 있음).
use std::fmt;
use std::io::{BufReader, Read, Seek};
use std::path::Path;
use std::time::{Duration, Instant};

mod build;
mod cfb;
pub mod child;
mod csv;
mod epub;
mod html;
mod hwp;
mod hwpx;
mod odt;
mod ooxml;
mod pdf;
mod rtf;
pub mod synth;
mod text;
mod xml;
mod zipdoc;

/// 일반 본문(표 칸 포함) 위계.
pub const BODY_LEVEL: u8 = 8;
/// 압축 안 한 XML 항목 하나의 기본 상한.
pub const MAX_SECTION_BYTES: u64 = 64 << 20;
/// 문서 하나에서 읽는 압축 안 한 XML 합의 기본 상한.
pub const MAX_TOTAL_BYTES: u64 = 256 << 20;
/// 섹션 수 상한.
pub const MAX_SECTIONS: usize = 1024;
/// 문단 수 기본 상한.
pub const MAX_PARAS: usize = 1_000_000;
/// 제목으로 볼 첫 문단의 최대 글자 수.
pub const MAX_TITLE_CHARS: usize = 100;

/// 자원 상한(원칙 2: 최저 리소스, 악성 문서 방어).
#[derive(Clone, Debug)]
pub struct Limits {
    /// 압축 안 한 zip 항목 하나(머리 크기와 실제 풀린 양 모두).
    pub max_entry_bytes: u64,
    /// 문서 하나에서 읽는 압축 안 한 바이트 합(글 파일은 파일 크기).
    pub max_total_bytes: u64,
    /// zip 항목 수.
    pub max_entries: usize,
    pub max_paras: usize,
    /// XML 요소 중첩 깊이.
    pub max_depth: usize,
    /// 문서 하나를 읽는 시간.
    pub time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_entry_bytes: MAX_SECTION_BYTES,
            max_total_bytes: MAX_TOTAL_BYTES,
            max_entries: 20_000,
            max_paras: MAX_PARAS,
            max_depth: 512,
            time: Duration::from_secs(30),
        }
    }
}

/// 지원 형식. HWP 5.0(OLE)·PDF 는 MONGSPLIT3(`docs/ARCHITECTURE.md` §4.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Hwpx,
    /// HWP 5.0(OLE 복합 파일).
    Hwp,
    /// 글자 있는 PDF.
    Pdf,
    Docx,
    Xlsx,
    Pptx,
    Txt,
    Md,
    /// CSV·TSV(MONGSPLIT4).
    Csv,
    /// MONGSPLIT5: RTF(서식 있는 글).
    Rtf,
    /// MONGSPLIT5: ODT(OpenDocument 글).
    Odt,
    /// MONGSPLIT5: HTML(`.html`·`.htm`).
    Html,
    /// MONGSPLIT5: EPUB(전자책).
    Epub,
}

impl Format {
    /// 확장자(대소문자 무시)로 형식을 고른다. 모르는 확장자는 None.
    pub fn from_path(path: &Path) -> Option<Format> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "hwpx" => Format::Hwpx,
            "hwp" => Format::Hwp,
            "pdf" => Format::Pdf,
            "docx" => Format::Docx,
            "xlsx" => Format::Xlsx,
            "pptx" => Format::Pptx,
            "txt" => Format::Txt,
            "md" | "markdown" => Format::Md,
            "csv" | "tsv" => Format::Csv,
            "rtf" => Format::Rtf,
            "odt" | "ott" => Format::Odt,
            "html" | "htm" | "xhtml" => Format::Html,
            "epub" => Format::Epub,
            _ => return None,
        })
    }

    /// 해석기 결함이 프로세스를 멈출 수 있는 복잡한 이진 형식(색인 서비스는 자식 프로세스에서 읽는다).
    pub fn binary(self) -> bool {
        matches!(self, Format::Hwp | Format::Pdf)
    }

    /// 모든 형식(상태 응답·설정 화면용).
    pub const ALL: [Format; 13] = [
        Format::Hwpx,
        Format::Hwp,
        Format::Docx,
        Format::Xlsx,
        Format::Pptx,
        Format::Pdf,
        Format::Txt,
        Format::Md,
        Format::Csv,
        Format::Rtf,
        Format::Odt,
        Format::Html,
        Format::Epub,
    ];

    /// MONGSPLIT5: 파일 전체를 메모리에 읽는 글 형식(색인 서비스의 글 파일 크기 상한을 받는다).
    pub fn whole_text(self) -> bool {
        matches!(self, Format::Txt | Format::Md | Format::Csv | Format::Rtf | Format::Html)
    }

    pub fn name(self) -> &'static str {
        match self {
            Format::Hwpx => "hwpx",
            Format::Hwp => "hwp",
            Format::Pdf => "pdf",
            Format::Docx => "docx",
            Format::Xlsx => "xlsx",
            Format::Pptx => "pptx",
            Format::Txt => "txt",
            Format::Md => "md",
            Format::Csv => "csv",
            Format::Rtf => "rtf",
            Format::Odt => "odt",
            Format::Html => "html",
            Format::Epub => "epub",
        }
    }
}

/// 색인 서비스 `ingest` 문단과 같은 꼴(`p` 문단 번호, `lv` 위계, `t` 글) + 화면에 보일 위치(`loc`, 없으면 문단 번호).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Para {
    pub p: u32,
    pub lv: u8,
    pub t: String,
    /// 위치 꼬리표(`예산 12행`, `슬라이드 3`). HWPX·DOCX·글 파일은 None(문단 번호로 보인다).
    pub loc: Option<String>,
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// zip 묶음을 읽지 못함(깨짐·잘림·지원하지 않는 압축).
    Zip(String),
    /// XML 을 읽지 못함(깨짐·DTD·중첩 상한).
    Xml(String),
    /// HWPX 가 아님(섹션 XML 없음).
    NotHwpx,
    /// 형식에 맞는 본문이 없음(이유).
    NotDocument(&'static str),
    /// 자원 상한 초과.
    TooLarge(&'static str),
    /// 다른 프로그램이 잠금(나중에 다시).
    Locked,
    /// 암호가 걸린 문서.
    Encrypted,
    /// OneDrive 등 온라인 전용 파일(내려받지 않음).
    CloudOnly,
    /// 경로 탈출 등 안전하지 않은 구조.
    Unsafe(String),
    /// 시간 상한.
    Timeout,
    /// 이진 문서(OLE·HWP 레코드·PDF)의 구조가 깨짐.
    Broken(String),
    /// 배포용(보호) HWP: 본문이 암호화되어 있다.
    Distribution,
    /// 글자가 없는(스캔·그림만 있는) PDF.
    ImageOnly,
    /// 지원하지 않는 판·형식(이유).
    Unsupported(&'static str),
    /// 자식 추출 프로세스가 비정상으로 끝남(해석기 결함·메모리 상한).
    Crashed(String),
}

impl Error {
    /// 사용자에게 보일 쉬운 말.
    pub fn reason(&self) -> String {
        match self {
            Error::Io(e) if e.kind() == std::io::ErrorKind::NotFound => "파일을 찾을 수 없습니다".into(),
            Error::Io(_) => "파일을 읽지 못했습니다".into(),
            Error::Zip(_) => "문서 파일이 깨져 있어 읽지 못했습니다".into(),
            Error::Xml(_) => "문서 내용이 깨져 있어 읽지 못했습니다".into(),
            Error::NotHwpx | Error::NotDocument(_) => "확장자와 내용이 맞지 않는 문서입니다".into(),
            Error::TooLarge(what) => format!("문서가 너무 커서 본문을 색인하지 않았습니다({what})"),
            Error::Locked => "다른 프로그램이 문서를 쓰고 있어 잠시 뒤 다시 읽습니다".into(),
            Error::Encrypted => "암호가 걸린 문서라 본문을 읽지 않았습니다".into(),
            Error::CloudOnly => "온라인 전용 파일이라 내려받지 않았습니다".into(),
            Error::Unsafe(_) => "안전하지 않은 구조의 문서라 읽지 않았습니다".into(),
            Error::Timeout => "읽는 데 너무 오래 걸려 건너뛰었습니다".into(),
            Error::Broken(_) => "문서 파일이 깨져 있어 읽지 못했습니다".into(),
            Error::Distribution => "배포용(보호) 문서라 본문을 읽지 않았습니다".into(),
            Error::ImageOnly => "글자가 없는 그림(스캔) 문서라 본문을 읽지 않았습니다".into(),
            Error::Unsupported(what) => format!("지원하지 않는 문서 형식이라 본문을 읽지 않았습니다({what})"),
            Error::Crashed(_) => "문서를 읽다가 멈춰서 건너뛰었습니다(문서가 깨졌거나 너무 큼)".into(),
        }
    }

    /// 상태 이름 → 오류(자식 추출 프로세스의 응답을 되살릴 때). 모르는 이름은 [`Error::Crashed`].
    pub fn from_code(code: &str, detail: &str) -> Error {
        match code {
            "missing" => Error::Io(std::io::Error::new(std::io::ErrorKind::NotFound, detail.to_owned())),
            "io" => Error::Io(std::io::Error::other(detail.to_owned())),
            "broken" => Error::Broken(detail.to_owned()),
            "not_document" => Error::NotDocument("내용이 형식과 다름"),
            "too_large" => Error::TooLarge(match detail {
                d if d.contains("메모리") => "메모리",
                _ => "크기 상한",
            }),
            "locked" => Error::Locked,
            "encrypted" => Error::Encrypted,
            "cloud_only" => Error::CloudOnly,
            "unsafe" => Error::Unsafe(detail.to_owned()),
            "timeout" => Error::Timeout,
            "distribution" => Error::Distribution,
            "image_only" => Error::ImageOnly,
            "unsupported" => Error::Unsupported("옛 판"),
            _ => Error::Crashed(detail.to_owned()),
        }
    }

    /// 짧은 상태 이름(상태 응답·기록용).
    pub fn code(&self) -> &'static str {
        match self {
            Error::Io(e) if e.kind() == std::io::ErrorKind::NotFound => "missing",
            Error::Io(_) => "io",
            Error::Zip(_) | Error::Xml(_) => "broken",
            Error::NotHwpx | Error::NotDocument(_) => "not_document",
            Error::TooLarge(_) => "too_large",
            Error::Locked => "locked",
            Error::Encrypted => "encrypted",
            Error::CloudOnly => "cloud_only",
            Error::Unsafe(_) => "unsafe",
            Error::Timeout => "timeout",
            Error::Broken(_) => "broken",
            Error::Distribution => "distribution",
            Error::ImageOnly => "image_only",
            Error::Unsupported(_) => "unsupported",
            Error::Crashed(_) => "crashed",
        }
    }

    /// 잠시 뒤 다시 읽으면 될 수 있는 오류.
    pub fn retryable(&self) -> bool {
        matches!(self, Error::Locked)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "읽기 오류: {e}"),
            Error::Zip(e) => write!(f, "zip 오류: {e}"),
            Error::Xml(e) => write!(f, "XML 오류: {e}"),
            Error::NotHwpx => write!(f, "HWPX 문서가 아닙니다(Contents/section*.xml 없음)"),
            Error::NotDocument(what) => write!(f, "문서가 아닙니다: {what}"),
            Error::TooLarge(what) => write!(f, "문서가 너무 큽니다: {what}"),
            Error::Locked => write!(f, "다른 프로그램이 잠근 파일"),
            Error::Encrypted => write!(f, "암호가 걸린 문서"),
            Error::CloudOnly => write!(f, "온라인 전용 파일"),
            Error::Unsafe(what) => write!(f, "안전하지 않은 문서: {what}"),
            Error::Timeout => write!(f, "시간 상한 초과"),
            Error::Broken(what) => write!(f, "깨진 문서: {what}"),
            Error::Distribution => write!(f, "배포용 문서"),
            Error::ImageOnly => write!(f, "글자 없는 PDF"),
            Error::Unsupported(what) => write!(f, "지원하지 않는 형식: {what}"),
            Error::Crashed(what) => write!(f, "추출 프로세스 비정상 종료: {what}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        // 공유 위반·잠금 위반: 다른 프로그램(한/글 등)이 쓰는 중.
        if matches!(e.raw_os_error(), Some(32 | 33)) {
            return Error::Locked;
        }
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// 클라우드 동기화 앱이 아직 내려받지 않은(온라인 전용) 파일의 속성.
pub const CLOUD_ONLY_ATTRIBUTES: u32 = 0x0000_1000 /* OFFLINE */ | 0x0004_0000 /* RECALL_ON_OPEN */ | 0x0040_0000 /* RECALL_ON_DATA_ACCESS */;

/// 파일 속성이 온라인 전용인가.
pub fn is_cloud_only(attributes: u32) -> bool {
    attributes & CLOUD_ONLY_ATTRIBUTES != 0
}

/// 문서 파일을 읽기 전용으로 연다. 온라인 전용이면 열지 않고(내려받기 방지) [`Error::CloudOnly`],
/// 다른 프로그램이 잠갔으면 [`Error::Locked`].
pub fn open_document(path: &Path) -> Result<std::fs::File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        let meta = std::fs::metadata(path)?;
        if is_cloud_only(meta.file_attributes()) {
            return Err(Error::CloudOnly);
        }
        const FILE_FLAG_OPEN_NO_RECALL: u32 = 0x0010_0000;
        Ok(std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_NO_RECALL).open(path)?)
    }
    #[cfg(not(windows))]
    {
        Ok(std::fs::File::open(path)?)
    }
}

/// 파일 하나를 확장자로 형식을 골라 읽는다. 모르는 확장자는 [`Error::NotDocument`].
pub fn extract_path(path: &Path, limits: &Limits) -> Result<Vec<Para>> {
    let format = Format::from_path(path).ok_or(Error::NotDocument("지원하지 않는 형식"))?;
    let file = open_document(path)?;
    extract(format, BufReader::new(file), limits)
}

/// 형식을 정해 읽는다.
pub fn extract<R: Read + Seek>(format: Format, reader: R, limits: &Limits) -> Result<Vec<Para>> {
    let deadline = Instant::now() + limits.time;
    match format {
        Format::Hwpx => hwpx::extract(reader, limits, deadline),
        Format::Hwp => hwp::extract(reader, limits, deadline),
        Format::Pdf => pdf::extract(reader, limits, deadline),
        Format::Docx => ooxml::docx(reader, limits, deadline),
        Format::Xlsx => ooxml::xlsx(reader, limits, deadline),
        Format::Pptx => ooxml::pptx(reader, limits, deadline),
        Format::Txt => text::extract(reader, limits, false),
        Format::Md => text::extract(reader, limits, true),
        Format::Csv => csv::extract(reader, limits),
        Format::Rtf => rtf::extract(reader, limits, deadline),
        Format::Odt => odt::extract(reader, limits, deadline),
        Format::Html => html::extract(reader, limits, deadline),
        Format::Epub => epub::extract(reader, limits, deadline),
    }
}

/// 문단 글(앞뒤 공백 제거한 것) 하나의 위계. 제목(0)은 문서 안 위치가 필요해 추출기가 정한다.
pub fn level_of(text: &str) -> u8 {
    let s = text.trim_start();
    let mut chars = s.chars();
    let Some(c0) = chars.next() else { return BODY_LEVEL };
    let rest = chars.as_str();
    let next = rest.chars().next();
    let space_next = next.is_some_and(char::is_whitespace);
    // MONGSPLIT3: 가린 이름(`○○구청`·`□□시`)은 글머리 기호가 아니다.
    if next == Some(c0) && matches!(c0, '□' | '■' | '◆' | '◇' | '○' | '◦' | '●' | '◯') {
        return BODY_LEVEL;
    }
    match c0 {
        '□' | '■' | '◆' | '◇' => return 4,
        '○' | '◦' | '●' | '◯' => return 5,
        'ㅇ' if space_next => return 5,
        '-' | '–' | '―' | '‐' | '−' | '•' | '·' | '∙' if space_next => return 6,
        '*' | '※' => return 7,
        // 원 숫자 ①~⑳.
        '\u{2460}'..='\u{2473}' => return 3,
        _ => {}
    }
    // 第N章·第N節(한자).
    if let Some(r) = s.strip_prefix('第') {
        let r = r.trim_start();
        let digits = r.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            let after = r[digits..].trim_start();
            if after.starts_with('章') {
                return 1;
            }
            if after.starts_with('節') {
                return 2;
            }
        }
    }
    // 제N장·제N절
    if let Some(r) = s.strip_prefix('제') {
        let r = r.trim_start();
        let digits = r.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 {
            let after = r[digits..].trim_start();
            if after.starts_with('장') {
                return 1;
            }
            if after.starts_with('절') {
                return 2;
            }
        }
    }
    // 로마 숫자: Ⅰ~Ⅻ(한 글자) 또는 I·V·X 4자 이하, 뒤에 마침표·공백.
    let heading_mark = |n: Option<char>| matches!(n, Some('.' | '．')) || n.is_some_and(char::is_whitespace);
    if ('\u{2160}'..='\u{216B}').contains(&c0) && heading_mark(next) {
        return 1;
    }
    let roman = s.bytes().take_while(|b| matches!(b, b'I' | b'V' | b'X')).count();
    if (1..=4).contains(&roman) && matches!(s[roman..].chars().next(), Some('.' | '．')) && after_mark_ok(&s[roman..]) {
        return 1;
    }
    // MONGSPLIT3: `1.1 `·`2.3.1 ` 꼴 하위 번호(마디마다 1~2자리, 뒤에 빈칸) → 항. `1.1배` 는 소수라 아님.
    if let Some(n) = dotted_number(s) {
        if s[n..].starts_with(char::is_whitespace) {
            return 3;
        }
    }
    // 아라비아 숫자: `1.` → 절, `1)` → 항.
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=2).contains(&digits) {
        match s[digits..].chars().next() {
            Some('.' | '．') if after_mark_ok(&s[digits..]) => return 2,
            Some(')') => return 3,
            _ => {}
        }
    }
    // `(1)`·`(가)` → 항.
    if let Some(r) = s.strip_prefix('(') {
        let d = r.bytes().take_while(u8::is_ascii_digit).count();
        if (1..=2).contains(&d) && r[d..].starts_with(')') {
            return 3;
        }
        let mut it = r.chars();
        if it.next().is_some_and(|c| "가나다라마바사아자차카타파하".contains(c)) && it.next() == Some(')') {
            return 3;
        }
    }
    // `가.`·`가)` → 항.
    if "가나다라마바사아자차카타파하".contains(c0) && matches!(next, Some('.' | '．' | ')')) && after_mark_ok(rest) {
        return 3;
    }
    BODY_LEVEL
}

/// `1.1`·`2.3.1` 꼴(마디 1~2자리, 마디 둘 이상)의 바이트 길이. 아니면 None.
fn dotted_number(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let (mut i, mut groups) = (0, 0);
    loop {
        let d = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=2).contains(&d) {
            return None;
        }
        i += d;
        groups += 1;
        if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i += 1;
        } else {
            break;
        }
    }
    (groups >= 2).then_some(i)
}

/// `mark` 는 표지 글자(`.`·`)`)로 시작한다. 표지 뒤가 숫자이면(`1.5배`) 제목 번호가 아니다. 표지만 있으면 아니다.
fn after_mark_ok(mark: &str) -> bool {
    let mut it = mark.chars();
    it.next();
    match it.next() {
        Some(c) => !c.is_ascii_digit(),
        None => false,
    }
}

/// 개요 수준(0부터: 개요 1·제목 1·`outlineLvl 0`) → 위계(장 1, 절 2, 항 3).
pub fn outline_level(n: u32) -> u8 {
    (n + 1).min(3) as u8
}

/// 파일에서 HWPX 문단을 뽑는다(기본 상한).
pub fn extract_hwpx_path(path: &Path) -> Result<Vec<Para>> {
    let file = open_document(path)?;
    extract_hwpx(BufReader::new(file))
}

/// HWPX(zip + OWPML XML)에서 문단과 위계를 뽑는다. 섹션 순서(`section0`, `section1`, …)대로, 문단 번호는 0부터.
/// 표 안 문단은 일반 본문(8)이다. 글이 없는 문단은 버리되 번호는 매기지 않는다.
pub fn extract_hwpx<R: Read + Seek>(reader: R) -> Result<Vec<Para>> {
    extract(Format::Hwpx, reader, &Limits::default())
}

/// 문단 → 색인 문장(색인 서비스 `ingest` 와 같은 나누기: `kfind_core::index_sentences`).
pub fn sentences(paras: &[Para]) -> Vec<kfind_core::Sentence<'_>> {
    let mut out = Vec::new();
    for para in paras {
        for sp in kfind_core::index_sentences(&para.t) {
            out.push(kfind_core::Sentence { para: para.p, level: para.lv, text: sp.text(&para.t) });
        }
    }
    out
}

/// 문단을 `kfind-core` 색인에 문서 하나로 넣는다(커밋은 부르는 쪽이 한다).
pub fn add_to_index(writer: &mut kfind_core::Writer, doc_id: u64, date: i64, paras: &[Para]) -> kfind_core::Result<()> {
    writer.add_document(doc_id, date, &sentences(paras))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_rules() {
        for (text, lv) in [
            ("제1장 총칙", 1),
            ("제 2 장 사업 개요", 1),
            ("Ⅰ. 추진 배경", 1),
            ("Ⅱ 추진 방향", 1),
            ("II. 현황", 1),
            ("제3절 세부 계획", 2),
            ("1. 추진 배경", 2),
            ("12. 기타", 2),
            ("가. 사업 목적", 3),
            ("나) 추진 일정", 3),
            ("1) 대상", 3),
            ("(2) 방법", 3),
            ("□ 추진 배경", 4),
            ("■ 주요 내용", 4),
            ("○ 예산 집행률 점검", 5),
            ("◦ 세부 과제", 5),
            ("ㅇ 대상 확대", 5),
            ("- 공영주차장 33개소", 6),
            ("– 세부 일정", 6),
            ("* 2026년 기준", 7),
            ("※ 붙임 참고", 7),
            ("부서별 집행률을 점검한다.", 8),
            ("2026년 예산 집행 계획", 8),
            ("1.5배 늘었다", 8),
            ("-5% 감소", 8),
            ("가나다 순으로", 8),
            ("ㅇㅇ구청", 8),
            ("제2차 회의", 8),
            ("IV", 8),
            ("", 8),
        ] {
            assert_eq!(level_of(text), lv, "{text:?}");
        }
    }

    #[test]
    fn outline_levels_map_to_chapter_section_item() {
        assert_eq!((outline_level(0), outline_level(1), outline_level(2), outline_level(8)), (1, 2, 3, 3));
    }

    #[test]
    fn sharing_violation_is_locked() {
        assert!(matches!(Error::from(std::io::Error::from_raw_os_error(32)), Error::Locked));
        assert!(matches!(Error::from(std::io::Error::from_raw_os_error(5)), Error::Io(_)));
        assert!(is_cloud_only(0x0040_0000) && is_cloud_only(0x1000) && !is_cloud_only(0x20 | 0x400));
    }
}
