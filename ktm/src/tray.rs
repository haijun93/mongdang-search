use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
            UnregisterHotKey, VK_F1, VK_SPACE,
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

/// `Ctrl+Alt+M` 꼴 단축키 → (수식 키, 가상 키). 수식 키(Ctrl·Alt·Shift·Win) 하나 이상과 키 하나(A~Z, 0~9,
/// F1~F24, Space)가 있어야 한다(MONGSPLIT2: 기본값을 원본과 다르게 하면서 고정 두 개에서 넓힘).
pub fn parse_hotkey(value: &str) -> Result<(u32, u32), String> {
    const BAD: &str = "지원하지 않는 단축키입니다";
    let parts: Vec<&str> = value.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last().ok_or(BAD)?;
    let mut modifiers = MOD_NOREPEAT;
    for m in mods {
        modifiers |= match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => MOD_CONTROL,
            "alt" => MOD_ALT,
            "shift" => MOD_SHIFT,
            "win" => MOD_WIN,
            _ => return Err(BAD.into()),
        };
    }
    if modifiers == MOD_NOREPEAT {
        return Err(BAD.into());
    }
    let k = key.to_ascii_uppercase();
    let vk = match k.as_bytes() {
        [c @ (b'A'..=b'Z' | b'0'..=b'9')] => u32::from(*c),
        _ if k == "SPACE" => VK_SPACE as u32,
        [b'F', rest @ ..] => match std::str::from_utf8(rest).ok().and_then(|n| n.parse::<u32>().ok()) {
            Some(n @ 1..=24) => VK_F1 as u32 + n - 1,
            _ => return Err(BAD.into()),
        },
        _ => return Err(BAD.into()),
    };
    Ok((modifiers, vk))
}

/// 단축키 등록 결과.
#[derive(Debug, PartialEq, Eq)]
pub struct HotkeyChoice {
    /// 실제로 등록한 단축키(None 이면 하나도 못 함).
    pub active: Option<String>,
    /// 대안을 썼을 때의 쉬운 안내.
    pub notice: Option<String>,
    /// 하나도 등록하지 못했을 때의 쉬운 안내와 대안.
    pub error: Option<String>,
}

/// 고른 단축키를 먼저, 실패하면(다른 앱이 이미 씀) [`mongdang_ids::HOTKEY_FALLBACKS`] 를 차례로 등록해 본다.
pub fn choose_hotkey(preferred: &str, mut register: impl FnMut(&str) -> bool) -> HotkeyChoice {
    if let Err(e) = parse_hotkey(preferred) {
        return HotkeyChoice { active: None, notice: None, error: Some(format!("{e}: {preferred}. 설정에서 다른 단축키를 고르세요")) };
    }
    if register(preferred) {
        return HotkeyChoice { active: Some(preferred.into()), notice: None, error: None };
    }
    for alt in crate::ids::HOTKEY_FALLBACKS.iter().copied().filter(|a| *a != preferred) {
        if register(alt) {
            return HotkeyChoice {
                active: Some(alt.into()),
                notice: Some(format!(
                    "{preferred} 은(는) 다른 앱(원본 퀵몽땅검색 등)이 쓰고 있어 {alt} 로 엽니다. 설정에서 바꿀 수 있습니다."
                )),
                error: None,
            };
        }
    }
    HotkeyChoice {
        active: None,
        notice: None,
        error: Some(format!(
            "{preferred} 과 대안 단축키를 모두 다른 앱이 쓰고 있습니다. 트레이 아이콘으로 열거나 설정에서 다른 단축키를 고르세요."
        )),
    }
}

pub struct Tray {
    hwnd: HWND,
    registered: bool,
    pub error: Option<String>,
    /// 실제로 등록한 단축키(대안일 수 있다).
    pub active: Option<String>,
    /// 대안 단축키를 썼다는 안내.
    pub notice: Option<String>,
}

impl Tray {
    pub fn new(hwnd: HWND, hotkey: &str) -> Result<Self, String> {
        let choice = choose_hotkey(hotkey, |k| {
            parse_hotkey(k).is_ok_and(|(modifiers, key)| unsafe { RegisterHotKey(hwnd, HOTKEY_ID, modifiers, key) } != 0)
        });
        let registered = choice.active.is_some();
        let (error, active, notice) = (choice.error, choice.active, choice.notice);
        let tip_key = active.clone().unwrap_or_default();
        unsafe {
            let mut data: NOTIFYICONDATAW = std::mem::zeroed();
            data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = hwnd;
            data.uID = 1;
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            data.uCallbackMessage = MESSAGE;
            data.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            let tip = wide(&status_tooltip(&tip_key));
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
            active,
            notice,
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
        // MONGSPLIT2: 기본값과 대안이 모두 읽힌다.
        assert_eq!(parse_hotkey(crate::ids::DEFAULT_HOTKEY), Ok((MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, u32::from(b'M'))));
        for k in crate::ids::HOTKEY_FALLBACKS {
            assert!(parse_hotkey(k).is_ok(), "{k}");
        }
        assert_eq!(parse_hotkey("Ctrl+Alt+Shift+F12").unwrap().1, VK_F1 as u32 + 11);
        for bad in ["M", "Ctrl+", "Ctrl+Alt+F25", "Ctrl+Hyper+M", "Ctrl+Alt+MM", ""] {
            assert!(parse_hotkey(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn taken_hotkey_falls_back_with_plain_notice() {
        let taken = |busy: &'static [&'static str]| move |k: &str| !busy.contains(&k);
        let free = choose_hotkey("Ctrl+Alt+M", taken(&[]));
        assert_eq!((free.active.as_deref(), free.notice, free.error), (Some("Ctrl+Alt+M"), None, None));
        // 원본 앱이나 다른 앱이 기본값을 쥐고 있으면 대안으로 열고 알린다.
        let alt = choose_hotkey("Ctrl+Alt+M", taken(&["Ctrl+Alt+M"]));
        assert_eq!(alt.active.as_deref(), Some("Ctrl+Alt+Shift+M"));
        assert!(alt.notice.unwrap().contains("Ctrl+Alt+Shift+M 로 엽니다"));
        // 사용자가 원본과 같은 단축키를 골랐는데 원본이 쓰고 있어도 막히지 않는다.
        let same = choose_hotkey("Ctrl+Alt+Space", taken(&["Ctrl+Alt+Space"]));
        assert_eq!(same.active.as_deref(), Some("Ctrl+Alt+Shift+M"));
        let none = choose_hotkey("Ctrl+Alt+M", |_| false);
        assert_eq!(none.active, None);
        assert!(none.error.unwrap().contains("트레이 아이콘으로 열거나"));
        let bad = choose_hotkey("Space", |_| true);
        assert!(bad.active.is_none() && bad.error.is_some());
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
