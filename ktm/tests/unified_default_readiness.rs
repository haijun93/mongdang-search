//! UNIFIED3: 통합 보기를 기본으로 켤 때의 위험(옛 서비스, 서비스 없음, 색인 중, 빈 색인, 0건)을 앱 경로
//! (`app_host::collect`, 파일명 실패에도 위계·본문을 보임)와 퀵몽땅검색 창 경로(`unified::collect`, 파일명이
//! 실패하면 아래 단을 확정하지 않음)에서 같은 가짜 서비스로 재현한다. 기본값은 바꾸지 않는다(근거만).
//! 시험 전용 이름의 파이프와 합성 업무 문서 색인만 쓴다.
#![cfg(windows)]
use ktm::app_host::{self, Pages, Start};
use ktm::backend::{Answer, Backend, unified};
use ktm::tm_state::{MatchMode, ResultKind};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[path = "../examples/unified_rank_eval.rs"]
#[allow(dead_code)]
mod eval;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Service {
    /// `names_snapshot`을 모르는 옛 서비스(파일명 탭의 `names_query`는 된다).
    Old,
    /// 파이프가 없다(서비스 미설치·꺼짐).
    Missing,
    /// 파일명 색인을 만드는 중.
    Building,
    /// 색인을 아직 만들지 않음.
    Empty,
    /// 정상, 파일명 일치 없음(색인 항목은 있음).
    ReadyNoNames,
}

fn reply(service: Service, request: &Value) -> Value {
    let command = request["command"].as_str().unwrap_or("");
    let unavailable = |state: &str| json!({"ok":false,"error":format!("names index unavailable ({state})")});
    let status = |state: &str, entries: u64| json!({"ok":true,"result":{"state":state,"mode":"service","entries":entries,"volumes":[]}});
    match (service, command) {
        // 실제 서비스(crates/kfind `bad_request`)가 모르는 명령에 주는 응답 모양.
        (Service::Old, "names_snapshot") => json!({"ok":false,
            "error":"bad request: unknown variant `names_snapshot`, expected one of `query`, `names_query`, `names_status`"}),
        (Service::Old, "names_status") => status("ready", 5000),
        (Service::Old, _) => json!({"ok":true,"result":{"total":0,"items":[]}}),
        (Service::Building, "names_status") => status("building", 0),
        (Service::Building, _) => unavailable("building"),
        (Service::Empty, "names_status") => status("empty", 0),
        (Service::Empty, _) => unavailable("empty"),
        (_, "names_status") => status("ready", 5000),
        (_, "names_snapshot") => json!({"ok":true,"result":{"total":0,"complete":true,"items":[],"syntax":2}}),
        _ => json!({"ok":true,"result":{"total":0,"items":[],"syntax":2}}),
    }
}

/// 연결마다 정해 둔 규칙으로 답하는 가짜 서비스. `Missing`이면 파이프를 만들지 않는다.
fn serve(service: Service) -> String {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE},
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::Pipes::{ConnectNamedPipe, CreateNamedPipeW},
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = format!(r"\\.\pipe\unified3-ready-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    if service == Service::Missing {
        return name;
    }
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let create = move || unsafe {
        CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_DUPLEX, 0, 4, 65536, 65536, 0, std::ptr::null()) as usize
    };
    let mut next = create();
    assert_ne!(next, INVALID_HANDLE_VALUE as usize);
    std::thread::spawn(move || loop {
        let handle = next as windows_sys::Win32::Foundation::HANDLE;
        unsafe {
            if ConnectNamedPipe(handle, std::ptr::null_mut()) == 0 && GetLastError() != ERROR_PIPE_CONNECTED {
                return;
            }
        }
        next = create();
        let mut pipe = unsafe { std::fs::File::from_raw_handle(handle as _) };
        let mut length = [0; 4];
        if pipe.read_exact(&mut length).is_err() {
            continue;
        }
        let mut request = vec![0; u32::from_le_bytes(length) as usize];
        if pipe.read_exact(&mut request).is_err() {
            continue;
        }
        let bytes = serde_json::to_vec(&reply(service, &serde_json::from_slice(&request).unwrap_or_default())).unwrap();
        let _ = pipe.write_all(&(bytes.len() as u32).to_le_bytes());
        let _ = pipe.write_all(&bytes);
    });
    name
}

/// 앱 경로: 첫 페이지 응답.
fn app(service: Service, query: &str, index: &std::path::Path) -> Value {
    let pipe = serve(service);
    let request: Start = serde_json::from_value(json!({"generation":1,"query":query,"roots":[eval::ROOT],
        "pipe":pipe,"index_root":index,"paragraphs":index.join("no-paragraphs.sqlite")})).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    match app_host::collect(&request, &cancel, |_| {}) {
        Ok(collected) => Pages::new(&request, collected).page(0).unwrap(),
        Err(error) => json!({"event":"error","message":error}),
    }
}

/// 퀵몽땅검색 창 경로(창의 작업 스레드와 같은 원천 호출): (단별 개수, 오류 수, 미완료).
fn window(service: Service, query: &str, backend: &mut Backend) -> ([usize; 3], usize, bool) {
    let pipe = serve(service);
    let content = unified::content_query(query);
    let session = unified::collect(80, &AtomicBool::new(false), |kind, top| {
        if kind == ResultKind::Names {
            let rows = unified::fetch_names(&pipe, query, None, None, None, "relevance", top, true)?;
            return Ok(Answer { rows, ..Answer::default() });
        }
        let Some(text) = content.text.as_deref() else { return Ok(Answer::default()) };
        backend.search_snapshot(text, kind == ResultKind::Hierarchy, None, None, None, MatchMode::AllTerms, None, true)
    }, |_| {}).unwrap();
    (session.totals(), session.errors.len(), session.state == unified::SessionState::Incomplete)
}

#[test]
fn default_on_risks_are_reproduced_for_app_and_quick_window() {
    let root = std::env::temp_dir().join(format!("unified3-ready-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    drop(eval::build(&root).unwrap());
    let mut backend = Backend::open(&root).unwrap();
    let mut table = Vec::new();
    // "지방세"는 본문에만 있다(파일명 0건). "없는낱말"은 어디에도 없다.
    for (service, query) in [
        (Service::Old, "지방세"),
        (Service::Missing, "지방세"),
        (Service::Building, "지방세"),
        (Service::Empty, "지방세"),
        (Service::ReadyNoNames, "지방세"),
        (Service::ReadyNoNames, "없는낱말"),
    ] {
        let page = app(service, query, &root);
        let (totals, errors, incomplete) = window(service, query, &mut backend);
        table.push(json!({"service":format!("{service:?}"),"query":query,
            "app":{"totals":page["totals"],"incomplete":page["incomplete"],"summary":page["summary"],
                "notice":page["notice"]["title"],"errors":page["errors"]},
            "window":{"totals":totals,"errors":errors,"incomplete":incomplete}}));
        match service {
            Service::ReadyNoNames => {
                assert_eq!(page["incomplete"], false, "{page}");
                assert_eq!(errors, 0);
                if query == "지방세" {
                    // 정상 서비스: 앱·창 모두 본문 결과를 보인다.
                    assert_eq!(page["totals"], json!([0, 0, 1]), "{page}");
                    assert_eq!(totals, [0, 0, 1]);
                } else {
                    // 진짜 0건은 '결과 없음'으로 안내한다(실패와 구분).
                    assert_eq!(page["totals"], json!([0, 0, 0]), "{page}");
                    assert_eq!(page["notice"]["title"], "검색 결과가 없습니다", "{page}");
                    assert_eq!(totals, [0, 0, 0]);
                }
            }
            _ => {
                // 파일명 원천 실패: 앱은 위계·본문을 보이되 미완료로 표시하고 파일명 사유를 남긴다.
                assert_eq!(page["incomplete"], true, "{service:?}: {page}");
                assert_eq!(page["totals"], json!([0, 0, 1]), "{service:?}: {page}");
                assert!(page["errors"][0].as_str().unwrap().starts_with("파일명"), "{service:?}: {page}");
                if service == Service::Old {
                    // 옛 서비스는 날 오류 대신 다시 설치하라는 안내를 보인다.
                    assert!(page["errors"][0].as_str().unwrap().contains("예전 버전"), "{page}");
                }
                // 창은 파일명이 실패하면 위계·본문을 확정하지 않는다: 본문에 있는 문서도 0건이 된다.
                assert_eq!(totals, [0, 0, 0], "{service:?}");
                assert!(errors >= 1 && incomplete, "{service:?}");
            }
        }
    }
    drop(backend);
    let _ = std::fs::remove_dir_all(&root);
    println!("UNIFIED3_READINESS {}", serde_json::to_string(&table).unwrap());
}
