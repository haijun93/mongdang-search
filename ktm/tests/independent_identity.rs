//! MONGSPLIT1 B: 몽땅검색의 식별자가 원본 HWP_AutoDocFit 과 겹치지 않아 같은 PC 에서 서로 간섭하지 않는지.
//! 실제 설치본·서비스·원본 앱은 건드리지 않는다: 원본 창은 이 시험 프로세스 안에서 원본 창 클래스 이름으로 만든
//! 가짜 창으로 흉내 내고, ktm 은 읽기 전용 `--status` 만 임시 자료 폴더로 실행한다.
#![cfg(windows)]
use mongdang_ids as ids;

#[test]
fn constants_used_by_the_app_are_its_own() {
    for (what, name) in [
        ("backend::PIPE_NAME", ktm::backend::PIPE_NAME),
        ("install::RUN_NAME", ktm::install::RUN_NAME),
        ("ui_theme::CHANGED_MESSAGE_NAME", ui_theme::CHANGED_MESSAGE_NAME),
        ("WINDOW_CLASS", ktm::WINDOW_CLASS),
        ("APP_NAME", ktm::APP_NAME),
    ] {
        assert_eq!(ids::clashes_with_original(name), None, "{what} = {name}");
    }
    assert_eq!(ktm::backend::PIPE_NAME, ids::PIPE_NAME);
    assert_eq!(ktm::WINDOW_CLASS, ids::WINDOW_CLASS);
}

#[test]
fn default_folders_are_under_its_own_data_dir() {
    let base = std::path::Path::new("Z:/synthetic-local");
    let own = ktm::paths::index_under(base, "S-1-5-21-1-2-3-1001", ktm::link::Mode::Standalone);
    assert!(own.starts_with(base.join(ids::DATA_DIR)), "{}", own.display());
    let linked = ktm::paths::index_under(base, "S-1-5-21-1-2-3-1001", ktm::link::Mode::Linked);
    assert!(linked.starts_with(base.join(ids::linked::DATA_DIR)), "{}", linked.display());
    assert_eq!(ktm::link::Mode::Standalone.pipe(), ids::PIPE_NAME);
    assert_eq!(ktm::link::Mode::Linked.pipe(), ids::linked::PIPE_NAME);
}

/// 원본 퀵몽땅검색 창(원본 창 클래스)이 떠 있어도 몽땅검색은 그것을 자기 창으로 보지 않는다
/// (예전 이름이면 `--status` 가 그 창을 '실행 중'으로 읽고, `--quit`·설치가 원본 창을 끄려 했다).
#[test]
fn original_window_is_not_mistaken_for_ours() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let class = wide("HwpAutoDocFit.MongttangSearch");
    unsafe {
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(DefWindowProcW);
        wc.hInstance = GetModuleHandleW(std::ptr::null());
        wc.lpszClassName = class.as_ptr();
        assert_ne!(RegisterClassW(&wc), 0);
        let fake = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_POPUP, 0, 0, 1, 1,
            std::ptr::null_mut(), std::ptr::null_mut(), wc.hInstance, std::ptr::null());
        assert!(!fake.is_null());
        let root = std::env::temp_dir().join(format!("mongsplit1-identity-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_mongdang"))
            .arg("--status")
            .env("KTM_TEST_ROOT", &root)
            .env("LOCALAPPDATA", &root)
            .env(ids::FORBID_REAL_DATA_ENV, "1")
            .output()
            .unwrap();
        // 원본 창 클래스의 모든 창(이 시험의 가짜 창, 그리고 이 PC 에서 원본 앱이 실제로 떠 있으면 그 창)의 pid.
        let mut original_pids = Vec::new();
        let mut after = std::ptr::null_mut();
        loop {
            after = FindWindowExW(std::ptr::null_mut(), after, class.as_ptr(), std::ptr::null());
            if after.is_null() {
                break;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(after, &mut pid);
            original_pids.push(pid as u64);
        }
        DestroyWindow(fake);
        let _ = std::fs::remove_dir_all(&root);
        assert!(original_pids.contains(&(std::process::id() as u64)));
        let text = String::from_utf8_lossy(&output.stdout);
        let value: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("{e}: {text}"));
        if let Some(pid) = value["pid"].as_u64() {
            assert!(!original_pids.contains(&pid), "원본 창(pid {pid})을 몽땅검색으로 오인: {value}");
        }
        // 자동 실행 값도 원본 것(HKCU Run 의 원본 이름)을 자기 것으로 읽지 않는다.
        let command = value["autostart_command"].as_str().unwrap_or("");
        assert!(!command.contains(ids::linked::DATA_DIR), "원본 자동 실행 값을 읽음: {command}");
        assert_eq!(value["name"], ids::APP_NAME);
    }
}

/// MONGSPLIT2: 실행 파일 이름이 원본(`ktm.exe`)과 다르다(작업 관리자·설치 폴더에서 헷갈리지 않음).
#[test]
fn executable_name_is_independent() {
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_mongdang"));
    assert_eq!(exe.file_name().unwrap().to_string_lossy(), ids::APP_EXE);
    assert!(!ids::ORIGINAL_EXES.iter().any(|o| exe.ends_with(o)));
}
