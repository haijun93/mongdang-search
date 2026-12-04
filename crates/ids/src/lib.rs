//! 몽땅검색 독립 식별자를 한 곳에 둔다(MONGSPLIT1).
//!
//! 원칙 5(독립 실행): 같은 PC 에 원본 HWP_AutoDocFit 이 있어도 서로 간섭하지 않도록 창 클래스·파이프·서비스·
//! 설정 폴더·자동 실행 이름·방송 메시지 이름이 모두 원본과 다르다(시험 `distinct_from_original`).
//! 원본의 이름은 [`linked`] 에만 두고, 사용자가 '원본 연동'을 켰을 때만 쓴다.

/// 화면에 보이는 앱 이름(창 제목·트레이·알림).
pub const APP_NAME: &str = "몽땅검색";
/// 폴더·로그에 쓰는 ASCII 이름. `%LOCALAPPDATA%\MongdangSearch`, `%ProgramData%\MongdangSearch`.
pub const DATA_DIR: &str = "MongdangSearch";
/// 검색 창의 Win32 창 클래스(단일 실행 확인·`--quit` 이 이 이름으로 찾는다).
pub const WINDOW_CLASS: &str = "MongdangSearch.Window";
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 아래 자동 실행 값 이름.
pub const RUN_NAME: &str = "MongdangSearch";
/// 색인 서비스(Windows 서비스·예약 작업) 이름.
pub const SERVICE_NAME: &str = "MongdangSearch.Index";
/// 색인 서비스 표시 이름.
pub const SERVICE_DISPLAY_NAME: &str = "몽땅검색 색인 서비스";
/// 색인 서비스 파이프.
pub const PIPE_NAME: &str = r"\\.\pipe\MongdangSearch.Index";
/// 다른 프로세스에 테마 변경을 알리는 방송 메시지(`RegisterWindowMessageW`) 이름.
pub const THEME_CHANGED_MESSAGE: &str = "MongdangSearchThemeChanged";
/// 내보내기 파일 이름 앞부분.
pub const EXPORT_PREFIX: &str = "몽땅검색_결과";
/// 시험·격리 실행에서 실제 사용자 폴더 색인을 막는 환경 변수(값 `1`). 원본과 같은 이름을 써서 공용 시험
/// 도구가 두 앱을 같은 방식으로 막을 수 있게 한다(식별자가 아니라 시험 규약).
pub const FORBID_REAL_DATA_ENV: &str = "DOCFIT_FORBID_REAL_DATA";

/// 앱 실행 파일 이름(MONGSPLIT2: 원본 `ktm.exe` 와 다르게).
pub const APP_EXE: &str = "mongdang.exe";
/// 색인 서비스 실행 파일 이름(원본 `kfind.exe` 와 다르게).
pub const INDEX_EXE: &str = "mongdang-index.exe";
/// 원본 앱의 실행 파일 이름(독립 실행 파일 이름은 이들과 달라야 한다).
pub const ORIGINAL_EXES: &[&str] = &["ktm.exe", "kfind.exe"];
/// 기본 전역 단축키(MONGSPLIT2: 원본 `Ctrl+Alt+Space` 와 다르게, M = 몽땅).
pub const DEFAULT_HOTKEY: &str = "Ctrl+Alt+M";
/// 단축키 등록이 실패하면(다른 앱이 이미 씀) 차례로 시도하는 대안. 쓰게 된 단축키는 상태 줄·트레이에 알린다.
pub const HOTKEY_FALLBACKS: &[&str] = &["Ctrl+Alt+Shift+M", "Ctrl+Alt+Space", "Ctrl+Alt+Shift+F12"];

/// 원본 HWP_AutoDocFit 연동 모드에서만 쓰는 이름(읽기·연결만 하고, 만들거나 지우지 않는다).
pub mod linked {
    /// 원본 앱의 기본 전역 단축키(같은 PC 에서 둘 다 켜면 먼저 뜬 쪽이 갖는다).
    pub const HOTKEY: &str = "Ctrl+Alt+Space";
    /// 원본 색인 서비스 파이프(본문·위계 색인을 원본 앱이 채운다).
    pub const PIPE_NAME: &str = r"\\.\pipe\HwpAutoDocFit.Index";
    /// 원본 자료 폴더 이름(`%LOCALAPPDATA%`·`%ProgramData%`·`%APPDATA%` 아래).
    pub const DATA_DIR: &str = "HwpAutoDocFit";
    /// 원본 테마 방송 메시지.
    pub const THEME_CHANGED_MESSAGE: &str = "DocFitThemeChanged";
}

/// 모든 독립 식별자(시험·문서용 목록).
pub const OWN: &[(&str, &str)] = &[
    ("app_name", APP_NAME),
    ("data_dir", DATA_DIR),
    ("window_class", WINDOW_CLASS),
    ("run_name", RUN_NAME),
    ("service_name", SERVICE_NAME),
    ("service_display_name", SERVICE_DISPLAY_NAME),
    ("pipe_name", PIPE_NAME),
    ("theme_changed_message", THEME_CHANGED_MESSAGE),
    ("export_prefix", EXPORT_PREFIX),
];

/// 원본 앱이 쓰는(또는 썼던) 식별자. 독립 식별자는 이들과 같거나 이들을 품어서는 안 된다.
pub const ORIGINAL: &[&str] = &[
    "HwpAutoDocFit",
    "HwpAutoDocFit.Index",
    r"\\.\pipe\HwpAutoDocFit.Index",
    "HwpAutoDocFit.MongttangSearch",
    "HwpAutoDocFit 색인 서비스",
    "DocFitThemeChanged",
    "퀵몽땅검색",
];

/// 원본 식별자와 겹치는지(같거나, 원본 이름을 품거나, `docfit` 을 품음). 다른 크레이트의 시험이 자기 상수를 검사한다.
pub fn clashes_with_original(name: &str) -> Option<&'static str> {
    if name.to_ascii_lowercase().contains("docfit") {
        return Some("docfit");
    }
    ORIGINAL.iter().copied().find(|original| name.eq_ignore_ascii_case(original) || name.contains(original))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_from_original() {
        for (what, own) in OWN {
            assert_eq!(clashes_with_original(own), None, "{what}: {own}");
        }
        for original in ORIGINAL {
            assert!(clashes_with_original(original).is_some(), "{original}");
        }
        assert!(clashes_with_original(linked::PIPE_NAME).is_some());
    }

    /// MONGSPLIT2: 실행 파일 이름이 원본(`ktm.exe`·`kfind.exe`)과 달라 작업 관리자·설치 폴더에서 헷갈리지 않는다.
    /// 기본 단축키도 원본(`Ctrl+Alt+Space`)과 다르다.
    #[test]
    fn executables_and_hotkey_are_independent() {
        for exe in [APP_EXE, INDEX_EXE] {
            assert!(!ORIGINAL_EXES.iter().any(|o| o.eq_ignore_ascii_case(exe)), "{exe}");
            assert!(exe.ends_with(".exe") && exe.is_ascii() && !exe.contains([' ', '\\', '/']), "{exe}");
        }
        assert_ne!(APP_EXE, INDEX_EXE);
        assert_ne!(DEFAULT_HOTKEY, linked::HOTKEY);
        assert!(!HOTKEY_FALLBACKS.contains(&DEFAULT_HOTKEY));
    }

    #[test]
    fn own_names_are_unique_and_safe() {
        // 같은 이름 공간(커널 개체·서비스·창 클래스)을 쓰는 이름끼리는 달라야 한다. 폴더 이름과 Run 값 이름은
        // 서로 다른 곳에 있어 같아도 된다.
        let shared = [WINDOW_CLASS, SERVICE_NAME, PIPE_NAME, THEME_CHANGED_MESSAGE];
        let unique: std::collections::HashSet<_> = shared.iter().map(|s| s.to_ascii_lowercase()).collect();
        assert_eq!(unique.len(), shared.len());
        for (what, own) in OWN {
            assert!(!own.is_empty() && !own.contains(['"', '\0', '\r', '\n', '/']), "{what}: {own}");
        }
        assert!(DATA_DIR.is_ascii() && !DATA_DIR.contains(['\\', ' ']));
        assert!(PIPE_NAME.starts_with(r"\\.\pipe\") && PIPE_NAME.len() < 256);
        assert!(linked::PIPE_NAME.starts_with(r"\\.\pipe\"));
        assert_ne!(PIPE_NAME, linked::PIPE_NAME);
    }
}
