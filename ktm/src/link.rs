//! 원본 HWP_AutoDocFit 연동(선택, MONGSPLIT1 C).
//!
//! - **독립 모드**(기본): 몽땅검색 자신의 색인 서비스 파이프(`\\.\pipe\MongdangSearch.Index`)와
//!   `%ProgramData%`·`%LOCALAPPDATA%\MongdangSearch\index\<SID>` 색인만 쓴다. 원본 앱이 없어도 동작한다.
//! - **연동 모드**: 원본 앱이 채운 본문·위계 색인(원본 파이프·`HwpAutoDocFit\index\<SID>`), 원본의 문단 표
//!   (`timeline-content.sqlite`, 미리보기 원문), 원본 앱의 화면 테마를 **읽기만** 한다. 원본 쪽 파일·서비스를
//!   만들거나 고치지 않는다.
//!
//! 켜는 방법: 명령줄 `--link-docfit`, 또는 설정 파일의 `"link_docfit": true`. `--search-host`(원본 앱이 자기 화면의
//! 통합 검색을 위해 띄우는 JSONL 호스트)는 원본 앱만 쓰므로 늘 연동 모드다.
use mongdang_ids as ids;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Standalone,
    Linked,
}

impl Mode {
    /// 명령줄과 설정으로 정한다. 명령줄 `--link-docfit` 이 있거나 설정이 켜져 있으면 연동.
    pub fn resolve(args: &[String], setting: bool) -> Mode {
        if setting || args.iter().any(|a| a == "--link-docfit") { Mode::Linked } else { Mode::Standalone }
    }

    /// 색인 서비스 파이프.
    pub fn pipe(self) -> &'static str {
        match self {
            Mode::Standalone => ids::PIPE_NAME,
            Mode::Linked => ids::linked::PIPE_NAME,
        }
    }

    /// 색인이 있는 자료 폴더 이름(`%ProgramData%`·`%LOCALAPPDATA%` 아래).
    pub fn data_dir(self) -> &'static str {
        match self {
            Mode::Standalone => ids::DATA_DIR,
            Mode::Linked => ids::linked::DATA_DIR,
        }
    }

    /// 미리보기 원문을 읽을 원본 문단 표. 독립 모드는 없음(본문 발췌는 색인의 문장만 쓴다).
    pub fn paragraphs(self) -> Option<PathBuf> {
        match self {
            Mode::Standalone => None,
            Mode::Linked => crate::paragraphs::default_path(),
        }
    }

    /// 화면 테마를 따라갈 원본 앱 설정 파일. 독립 모드는 없음(Windows 앱 모드와 자기 설정만).
    pub fn app_settings(self) -> Option<PathBuf> {
        match self {
            Mode::Standalone => None,
            Mode::Linked => crate::theme::default_app_settings(),
        }
    }

    pub fn is_linked(self) -> bool {
        self == Mode::Linked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_is_default_and_never_touches_the_original() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(Mode::default(), Mode::Standalone);
        assert_eq!(Mode::resolve(&args(&["ktm", "--hidden"]), false), Mode::Standalone);
        assert_eq!(Mode::resolve(&args(&["ktm", "--link-docfit"]), false), Mode::Linked);
        assert_eq!(Mode::resolve(&args(&["ktm"]), true), Mode::Linked);
        let own = Mode::Standalone;
        assert_eq!(own.paragraphs(), None);
        assert_eq!(own.app_settings(), None);
        assert_eq!(ids::clashes_with_original(own.pipe()), None);
        assert_eq!(ids::clashes_with_original(own.data_dir()), None);
        assert!(ids::clashes_with_original(Mode::Linked.pipe()).is_some());
    }
}
