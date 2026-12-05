//! 몽땅검색 앱(검색 창·트레이·단축키). 독립 식별자는 `mongdang-ids`, 원본 연동은 [`link`].
pub use mongdang_ids as ids;
/// 화면 이름(창 제목·트레이·알림).
pub const APP_NAME: &str = ids::APP_NAME;
/// 검색 창의 Win32 창 클래스.
pub const WINDOW_CLASS: &str = ids::WINDOW_CLASS;
pub mod abbrev;
pub mod backend;
pub mod content_ui;
pub mod actions;
pub mod app_host;
pub mod export;
pub mod frame;
pub mod highlight;
pub mod install;
pub mod link;
pub mod layout;
pub mod notice;
pub mod open;
pub mod paragraphs;
pub mod paths;
pub mod settings;
#[cfg(windows)]
pub mod shell;
pub mod theme;
pub mod tm_state;
pub mod tray;
pub mod view_dump;
