use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
            VK_F24, VK_SPACE,
        },
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::*,
    },
};

pub const MESSAGE: u32 = WM_APP + 31;
pub const HOTKEY_ID: i32 = 0x4d47;
pub const SHOW: u32 = 1;
pub const QUIT: u32 = 2;
pub const AUTOSTART: u32 = 3;

/// 트레이 아이콘 툴팁: 퀵가상폴더와 같이 이름 옆에 단축키를 함께 표시한다.
pub fn status_tooltip(hotkey: &str) -> String {
    if hotkey.is_empty() {
        crate::APP_NAME.into()
    } else {
        format!("{} — {hotkey}", crate::APP_NAME)
    }
}

/// 트레이 메뉴 첫 줄(누를 수 없는 상태 표시): 단축키가 살아 있으면 단축키, 아니면 오류.
pub fn status_line(hotkey: &str, hotkey_error: &str) -> String {
    if hotkey_error.is_empty() {
        format!("{} 켜짐 · {hotkey}", crate::APP_NAME)
    } else {
        format!("단축키 없음 · {hotkey_error}")
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

pub fn parse_hotkey(value: &str) -> Result<(u32, u32), String> {
    match value {
        "Ctrl+Alt+Space" => Ok((MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_SPACE as u32)),
        "Ctrl+Alt+Shift+F24" => Ok((
            MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            VK_F24 as u32,
        )),
        _ => Err("지원하지 않는 단축키입니다".into()),
    }
}

pub struct Tray {
    hwnd: HWND,
    registered: bool,
    pub error: Option<String>,
}

impl Tray {
    pub fn new(hwnd: HWND, hotkey: &str) -> Result<Self, String> {
        let mut registered = false;
        let mut error = None;
        unsafe {
            match parse_hotkey(hotkey) {
                Ok((modifiers, key)) => {
                    registered = RegisterHotKey(hwnd, HOTKEY_ID, modifiers, key) != 0;
                    if !registered {
                        error = Some(
                            format!("{} 단축키를 등록하지 못했습니다 (다른 앱과 중복 확인)", crate::APP_NAME),
                        );
                    }
                }
                Err(message) => error = Some(message),
            }
            let mut data: NOTIFYICONDATAW = std::mem::zeroed();
            data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = hwnd;
            data.uID = 1;
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            data.uCallbackMessage = MESSAGE;
            data.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            let tip = wide(&status_tooltip(hotkey));
            let copy_len = tip.len().min(data.szTip.len() - 1);
            data.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
            if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
                if registered {
                    UnregisterHotKey(hwnd, HOTKEY_ID);
                }
                return Err(format!("{} 트레이를 만들지 못했습니다", crate::APP_NAME));
            }
        }
        Ok(Self {
            hwnd,
            registered,
            error,
        })
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let mut data: NOTIFYICONDATAW = std::mem::zeroed();
            data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = self.hwnd;
            data.uID = 1;
            Shell_NotifyIconW(NIM_DELETE, &data);
            if self.registered {
                UnregisterHotKey(self.hwnd, HOTKEY_ID);
            }
        }
    }
}

/// Returns SHOW, QUIT, AUTOSTART, or zero when dismissed.
pub fn menu(hwnd: HWND, status: &str, autostart: bool) -> u32 {
    unsafe {
        let popup = CreatePopupMenu();
        if popup.is_null() {
            return 0;
        }
        AppendMenuW(popup, MF_STRING | MF_GRAYED, 0, wide(status).as_ptr());
        AppendMenuW(popup, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(
            popup,
            MF_STRING,
            SHOW as usize,
            wide(&format!("{} 열기", crate::APP_NAME)).as_ptr(),
        );
        AppendMenuW(
            popup,
            MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED },
            AUTOSTART as usize,
            wide("로그인할 때 자동 실행").as_ptr(),
        );
        AppendMenuW(popup, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(popup, MF_STRING, QUIT as usize, wide("종료").as_ptr());
        let mut point = std::mem::zeroed();
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            popup,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(popup);
        selected as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_hotkeys_are_accepted() {
        assert!(parse_hotkey("Ctrl+Alt+Space").is_ok());
        assert!(parse_hotkey("Ctrl+Alt+Shift+F24").is_ok());
        assert!(parse_hotkey("Space").is_err());
    }
    #[test]
    fn status_line_shows_hotkey_or_error() {
        assert_eq!(status_line("Ctrl+Alt+Space", ""), "몽땅검색 켜짐 · Ctrl+Alt+Space");
        assert!(status_line("Ctrl+Alt+Space", "중복").starts_with("단축키 없음"));
    }
    #[test]
    fn status_tooltip_shows_hotkey() {
        assert_eq!(status_tooltip("Ctrl+Alt+Space"), "몽땅검색 — Ctrl+Alt+Space");
        assert_eq!(status_tooltip(""), "몽땅검색");
    }
    #[test]
    #[cfg(windows)]
    fn isolated_hotkey_registration_is_released() {
        // Thread hotkey avoids creating a window or touching the production chord.
        unsafe {
            let (modifiers, key) = parse_hotkey("Ctrl+Alt+Shift+F24").unwrap();
            let registered = RegisterHotKey(std::ptr::null_mut(), HOTKEY_ID + 1, modifiers, key);
            if registered != 0 {
                assert_ne!(UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID + 1), 0);
            }
            assert_ne!(registered, 0, "isolated test chord is already registered");
        }
    }
}
