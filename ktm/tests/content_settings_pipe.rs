//! MONGSPLIT3: 설정 창 '본문 색인' 탭이 쓰는 파이프 요청(`ktm::backend::pipe_content`)을 시험용 파이프의 색인
//! 서비스(사용자 모드, 임시 색인 폴더)에 보내 화면 모델(`content_ui::view`)이 바뀌는지 본다. 합성 문서만 쓴다.
use ktm::backend::pipe_content;
use ktm::content_ui::view;
use serde_json::json;
use std::time::{Duration, Instant};

fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let t = Instant::now();
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(60), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn settings_tab_requests_change_the_service() {
    let index = tempfile::tempdir().unwrap();
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    std::fs::write(a.path().join("계획.md"), "# 계획\n\n공영주차장 확충 계획이다.\n").unwrap();
    std::fs::write(b.path().join("보고.txt"), "하천 정비 보고\n제방을 보강한다.\n").unwrap();
    std::fs::write(b.path().join("깨짐.pdf"), b"not a pdf").unwrap();
    let pipe = format!(r"\\.\pipe\mongsplit3-settings-{}", std::process::id());
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let service = {
        let (pipe, root, docs) = (pipe.clone(), index.path().to_path_buf(), a.path().to_string_lossy().into_owned());
        std::thread::spawn(move || {
            tokio::runtime::Runtime::new().unwrap().block_on(kfind::pipe::run_user_with_content(&pipe, root, stopped, vec![docs.clone()], Some(vec![docs])))
                .map_err(|e| e.to_string())
        })
    };
    std::thread::sleep(Duration::from_millis(500));
    if service.is_finished() {
        panic!("service ended: {:?}", service.join().unwrap());
    }
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let status = || pipe_content(&pipe, &json!({"command":"content_status"})).ok();
    let v = wait("first folder indexed", || status().map(|s| view(&s, now())).filter(|v| v.roots.len() == 1 && v.roots[0].detail.starts_with("문서 1개")));
    assert!(v.values[0].starts_with("최신 상태 · 문서 1개"), "{:?}", v.values);
    // 폴더 더하기(화면의 '폴더 추가'와 같은 요청).
    let roots = ktm::content_ui::with_root(&v.root_paths, &b.path().to_string_lossy());
    pipe_content(&pipe, &json!({"command":"content_roots","roots":roots})).unwrap();
    let v = wait("second folder", || status().map(|s| view(&s, now())).filter(|v| v.roots.len() == 2 && v.roots[1].detail.starts_with("문서 1개 · 건너뜀 1개")));
    assert_eq!(v.skipped.len(), 1);
    assert_eq!(v.skipped[0].0, "깨짐.pdf");
    // 일시정지 → 재개, 배터리 모드 차례.
    let s = pipe_content(&pipe, &json!({"command":"content_pause","paused":true})).unwrap();
    assert_eq!(view(&s, now()).values[1], "멈춤 · 누르면 다시 시작");
    let s = pipe_content(&pipe, &json!({"command":"content_pause","paused":false})).unwrap();
    assert_eq!(view(&s, now()).values[1], "켜짐 · 누르면 잠시 멈춤");
    let s = pipe_content(&pipe, &json!({"command":"content_battery","mode":ktm::content_ui::next_battery("live_only")})).unwrap();
    assert!(view(&s, now()).values[2].starts_with("모두 멈춤"));
    // 폴더 빼기, 다시 만들기.
    pipe_content(&pipe, &json!({"command":"content_roots","roots":[v.root_paths[0].clone()]})).unwrap();
    pipe_content(&pipe, &json!({"command":"content_rebuild"})).unwrap();
    let v = wait("rebuild", || status().map(|s| view(&s, now())).filter(|v| v.roots.len() == 1 && v.roots[0].detail.starts_with("문서 1개")));
    assert_eq!(v.skipped_total, 0);
    // 잘못된 요청은 쉬운 말.
    let e = pipe_content(&pipe, &json!({"command":"content_roots","roots":["상대 경로"]})).unwrap_err();
    assert!(!e.is_empty() && !e.contains("content"), "{e}");
    stop.send(true).unwrap();
    service.join().unwrap().unwrap();
    // 서비스가 없으면 연결 실패 안내.
    let e = pipe_content(&format!("{pipe}-none"), &json!({"command":"content_status"})).unwrap_err();
    assert!(e.contains("연결하지 못했습니다"), "{e}");
}
