//! SEARCHQ3: 파이프 명령 names_suggest(0건 질의의 '이것을 찾으셨나요?'). 사용자 모드, 임시 폴더만 순회한다.
use kfind::pipe::{Handler, decode};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const SID: &str = "S-1-5-21-7";

fn call(h: &Handler, v: Value) -> kfind::Result<Value> {
    h.handle(SID, decode(&serde_json::to_vec(&v).unwrap()).unwrap())
}

fn wait_ready(h: &Handler) {
    let t = Instant::now();
    while call(h, json!({"command":"names_status"})).unwrap()["state"] == "building" {
        assert!(t.elapsed() < Duration::from_secs(30), "build timeout");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn names_suggest_returns_corrected_queries() {
    let idx = tempfile::tempdir().unwrap();
    let h = Handler::new(idx.path().to_path_buf());
    // 색인이 없으면 상태를 알리는 오류.
    let e = call(&h, json!({"command":"names_suggest","id":1,"text":"공영줘차장"})).unwrap_err().to_string();
    assert!(e.contains("unavailable"), "{e}");

    let data = tempfile::tempdir().unwrap();
    let r = data.path();
    for n in ["공영주차장 확충 추진 보고.hwp", "(회의록) 第4次 공영주차장 회의 결과.hwp", "가을 문화축제 개최 결과보고서.hwp"] {
        std::fs::write(r.join(n), b"").unwrap();
    }
    call(&h, json!({"command":"names_build","roots":[r.to_string_lossy()]})).unwrap();
    wait_ready(&h);

    let q = call(&h, json!({"command":"names_query","id":2,"text":"공영줘차장 회의"})).unwrap();
    assert_eq!(q["total"], 0);
    let s = call(&h, json!({"command":"names_suggest","id":3,"text":"공영줘차장 회의"})).unwrap();
    assert_eq!(s["id"], 3);
    let items = s["suggestions"].as_array().unwrap();
    assert_eq!(items[0]["text"], "공영주차장 회의", "{s}");
    assert_eq!(items[0]["from"], "공영줘차장");
    assert_eq!(items[0]["to"], "공영주차장");
    assert!(s["ms"].as_f64().is_some() && s["partial"].is_boolean(), "{s}");
    // 고친 질의는 결과가 있다.
    let q = call(&h, json!({"command":"names_query","id":4,"text":items[0]["text"]})).unwrap();
    assert_eq!(q["total"], 1);

    // 결과가 있는 질의·고칠 수 없는 질의는 빈 목록.
    for text in ["공영주차장", "없는낱말없음"] {
        let s = call(&h, json!({"command":"names_suggest","id":5,"text":text})).unwrap();
        assert_eq!(s["suggestions"], json!([]), "{text}");
    }
    // limit 은 1..=3.
    let s = call(&h, json!({"command":"names_suggest","id":6,"text":"문화춱제","limit":1})).unwrap();
    assert_eq!(s["suggestions"].as_array().unwrap().len(), 1);
    assert!(call(&h, json!({"command":"names_suggest","id":7,"text":"문화춱제","limit":9})).is_err());
    // 지원하지 않는 문법은 질의와 같은 안내.
    let e = call(&h, json!({"command":"names_suggest","id":8,"text":"regex:보고"})).unwrap_err().to_string();
    assert!(e.starts_with("검색 문법: "), "{e}");
}
