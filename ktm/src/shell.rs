//! 결과 다루기의 Windows 경계: 셸 데이터 객체·끌어 놓기·클립보드·속성·열기.
//! 판단은 `actions.rs` 에 있다. 시험은 데이터만 확인하고 화면·클립보드·다른 프로그램은 건드리지 않는다.
use crate::actions::{PathState, hdrop_payload, probe_with_timeout};
use std::mem::ManuallyDrop;
use std::time::Duration;
use windows::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{
        Com::{
            COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, DVASPECT_CONTENT, FORMATETC,
            IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        Ole::{DROPEFFECT, IDropSource, OleInitialize},
    },
    UI::Shell::{SHCreateDataObject, SHDoDragDrop},
};
use windows_sys::Win32::{
    System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    },
    UI::{
        Shell::{
            SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHOP_FILEPATH,
            SHObjectProperties, ShellExecuteExW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

/// 확인 한 건을 기다리는 시간.
const PROBE_LIMIT: Duration = Duration::from_secs(3);
const CF_HDROP: u16 = 15;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// 디스크에 있는지(끊긴 드라이브는 기다리다 포기한다). UI 스레드에서는 부르지 않는다.
pub fn probe(path: &str) -> PathState {
    probe_with_timeout(path, PROBE_LIMIT, |p| p.exists())
}

/// 끌어 놓기에서 허용하는 효과: 복사만(이동·바로가기 금지).
pub const DRAG_EFFECTS: u32 = windows::Win32::System::Ole::DROPEFFECT_COPY.0;

/// 클립보드·끌기에 올리는 (형식 번호, 본문).
pub fn file_formats(paths: &[String]) -> Result<Vec<(u16, Vec<u8>)>, String> {
    let files = hdrop_payload(paths)?;
    // 형식 등록은 클립보드 내용을 바꾸지 않는다.
    let effect = unsafe { RegisterClipboardFormatW(wide("Preferred DropEffect").as_ptr()) };
    if effect == 0 {
        return Err("클립보드 형식을 등록하지 못했습니다".into());
    }
    Ok(vec![(CF_HDROP, files), (effect as u16, DRAG_EFFECTS.to_le_bytes().to_vec())])
}

fn global(bytes: &[u8]) -> Result<windows::Win32::Foundation::HGLOBAL, String> {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|e| e.to_string())?;
        let memory = GlobalLock(handle);
        if memory.is_null() {
            let _ = GlobalFree(Some(handle));
            return Err("메모리를 잠그지 못했습니다".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), memory.cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(handle);
        Ok(handle)
    }
}

/// UI 스레드에서 한 번 부른다(끌어 놓기에 필요).
pub fn init_ole() {
    unsafe {
        let _ = OleInitialize(None);
    }
}

/// 셸이 만든 빈 데이터 객체에 우리 형식만 담는다(COM 인터페이스를 직접 구현하지 않는다).
pub fn data_object(paths: &[String]) -> Result<IDataObject, String> {
    let formats = file_formats(paths)?;
    unsafe {
        let object: IDataObject =
            SHCreateDataObject(None, None, None::<&IDataObject>).map_err(|e| e.to_string())?;
        for (format, bytes) in formats {
            let description = FORMATETC {
                cfFormat: format,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let handle = global(&bytes)?;
            let medium = STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: handle },
                pUnkForRelease: ManuallyDrop::new(None),
            };
            // true: 성공하면 메모리는 데이터 객체의 것이다.
            if let Err(error) = object.SetData(&description, &medium, true) {
                let _ = GlobalFree(Some(handle));
                return Err(error.to_string());
            }
        }
        Ok(object)
    }
}

/// 끌어 놓기(복사만). 끌기가 끝날 때까지 돌아오지 않고 그동안 창 메시지가 처리되므로
/// 호출하는 쪽은 상태 참조를 쥐지 않은 채 부른다.
pub fn drag(owner: isize, paths: &[String]) -> Result<(), String> {
    let object = data_object(paths)?;
    unsafe {
        SHDoDragDrop(Some(HWND(owner as _)), &object, None::<&IDropSource>, DROPEFFECT(DRAG_EFFECTS))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// 파일 복사: 탐색기에서 붙여넣으면 복사된다(잘라내기 아님).
pub fn copy_files(owner: isize, paths: &[String]) -> Result<(), String> {
    let formats = file_formats(paths)?;
    unsafe {
        let mut opened = false;
        for _ in 0..5 {
            if OpenClipboard(owner as _) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        if !opened {
            return Err("클립보드를 열지 못했습니다".into());
        }
        let result = (|| {
            if EmptyClipboard() == 0 {
                return Err("클립보드를 비우지 못했습니다".to_string());
            }
            for (format, bytes) in &formats {
                let handle = global(bytes)?;
                if SetClipboardData(u32::from(*format), handle.0 as _).is_null() {
                    let _ = GlobalFree(Some(handle));
                    return Err("클립보드에 파일을 넣지 못했습니다".into());
                }
            }
            Ok(())
        })();
        CloseClipboard();
        result
    }
}

/// Windows 속성 창.
pub fn properties(path: &str) -> Result<(), String> {
    let path = wide(path);
    let shown = unsafe {
        SHObjectProperties(std::ptr::null_mut(), SHOP_FILEPATH as _, path.as_ptr(), std::ptr::null())
    };
    if shown == 0 { Err("속성 창을 열지 못했습니다".into()) } else { Ok(()) }
}

fn launch(path: &str) -> Result<(), String> {
    let file = wide(path);
    let verb = wide("open");
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        // NOASYNC: 이 스레드가 곧 끝나도 실행 요청이 마무리되게 한다.
        info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 {
            return Err(format!("열 수 없습니다 ({})", std::io::Error::last_os_error()));
        }
    }
    Ok(())
}

/// 작업 스레드에서 부른다: 확인하고 연 뒤 실패만 돌려준다.
pub fn open_items(items: &[(String, String)]) -> Vec<(String, String)> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let failed = crate::actions::open_all(items, probe, launch);
        if com.is_ok() {
            CoUninitialize();
        }
        failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::{
        Memory::GlobalSize,
        Ole::{DROPEFFECT_COPY, ReleaseStgMedium},
    };

    fn paths() -> Vec<String> {
        vec!["C:\\합성\\보고서.hwp".into(), "C:\\합성\\표.xlsx".into()]
    }

    unsafe fn read(object: &IDataObject, format: u16) -> Vec<u8> {
        unsafe {
            let wanted = FORMATETC {
                cfFormat: format,
                ptd: std::ptr::null_mut(),
                dwAspect: DVASPECT_CONTENT.0,
                lindex: -1,
                tymed: TYMED_HGLOBAL.0 as u32,
            };
            let mut medium = object.GetData(&wanted).unwrap();
            let handle = medium.u.hGlobal;
            let size = GlobalSize(handle);
            let data = std::slice::from_raw_parts(GlobalLock(handle) as *const u8, size).to_vec();
            let _ = GlobalUnlock(handle);
            ReleaseStgMedium(&mut medium);
            data
        }
    }

    #[test]
    fn drag_allows_copy_only() {
        assert_eq!(DRAG_EFFECTS, DROPEFFECT_COPY.0);
    }

    #[test]
    fn file_formats_are_hdrop_plus_preferred_copy() {
        let formats = file_formats(&paths()).unwrap();
        assert_eq!(formats.len(), 2);
        assert_eq!(formats[0], (15, crate::actions::hdrop_payload(&paths()).unwrap()));
        assert!(formats[1].0 >= 0xC000, "등록 형식");
        assert_eq!(formats[1].1, 1u32.to_le_bytes());
        assert!(file_formats(&[]).is_err());
    }

    #[test]
    fn data_object_hands_back_the_same_bytes() {
        init_ole();
        let object = data_object(&paths()).unwrap();
        for (format, bytes) in file_formats(&paths()).unwrap() {
            let got = unsafe { read(&object, format) };
            assert_eq!(&got[..bytes.len()], &bytes[..], "{format}");
        }
    }
}
