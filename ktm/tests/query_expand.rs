//! SEARCHQ3: 퀵몽땅검색의 약어·한자영문 혼용 넓히기, 오타 제안, 사용자 약어 파일.
//! 설치된 색인 서비스·사용자 설정은 건드리지 않는다. 파일명 서비스는 시험용 이름의 가짜 파이프(합성 이름 색인을
//! 프로세스 안에서 찾음), 본문은 임시 폴더 색인만 쓴다.
#![cfg(windows)]
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use kfind_core::expand::Synonyms;
use ktm::abbrev;
use ktm::backend::{self, unified};
use serde_json::{Value, json};

fn table() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/query_expand_cases.json")).unwrap()
}

fn names_index() -> kfind_names::Names {
    let mut b = kfind_names::Builder::new();
    let vol = b.add_volume("Z:\\synthetic", 5);
    for (i, f) in table()["files"].as_array().unwrap().iter().enumerate() {
        b.push_meta(vol, 10 + i as u64, 5, f.as_str().unwrap(), 32, 1000, 0);
    }
    b.finish()
}

fn answer(names: &kfind_names::Names, request: &Value) -> Value {
    use kfind_names::query::{Sort, hits, parse_groups};
    let v = names.view();
    let text = request["text"].as_str().unwrap_or_default();
    match request["command"].as_str() {
        Some("names_query") => {
            let opts = kfind_names::Options {
                limit: request["limit"].as_u64().unwrap_or(100) as usize,
                sort: Sort::Relevance,
                ..Default::default()
            };
            match kfind_names::Searcher::new().search_groups(&v, names.generation(), &parse_groups(text), &opts) {
                Ok(r) => {
                    let items: Vec<Value> = hits(&v, &r.top)
                        .into_iter()
                        .map(|h| json!({"name":h.name,"dir":h.dir,"is_dir":h.is_dir,"size":h.size,"mtime":h.mtime}))
                        .collect();
                    json!({"ok":true,"result":{"total":r.total,"items":items,
                        "syntax":kfind_core::name_syntax::SYNTAX_VERSION}})
                }
                Err(e) => json!({"ok":false,"error":e.to_string()}),
            }
        }
        Some("names_suggest") => {
            let s = kfind_names::suggest::suggest(&v, text, &[], &Default::default());
            let items: Vec<Value> = s.items.iter().map(|x| json!({"text":x.text,"from":x.from,"to":x.to})).collect();
            json!({"ok":true,"result":{"suggestions":items,"partial":s.partial}})
        }
        _ => json!({"ok":false,"error":"unknown command"}),
    }
}

/// 요청마다 새 파이프 인스턴스로 답하는 가짜 파일명 서비스. 받은 요청 글을 `log`에 남긴다.
fn serve(names: kfind_names::Names) -> (String, std::sync::Arc<std::sync::Mutex<Vec<Value>>>) {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE},
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_UNLIMITED_INSTANCES},
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let name = format!(r"\\.\pipe\searchq3-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let create = move || unsafe {
        let h = CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_DUPLEX, 0, PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, std::ptr::null());
        assert_ne!(h, INVALID_HANDLE_VALUE);
        h as usize
    };
    let first = create();
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        let mut handle = first;
        loop {
            let h = handle as windows_sys::Win32::Foundation::HANDLE;
            unsafe {
                if ConnectNamedPipe(h, std::ptr::null_mut()) == 0 && GetLastError() != ERROR_PIPE_CONNECTED {
                    return;
                }
            }
            let next = create();
            let mut pipe = unsafe { std::fs::File::from_raw_handle(h as _) };
            let mut length = [0; 4];
            if pipe.read_exact(&mut length).is_ok() {
                let mut request = vec![0; u32::from_le_bytes(length) as usize];
                pipe.read_exact(&mut request).unwrap();
                let request: Value = serde_json::from_slice(&request).unwrap();
                let bytes = serde_json::to_vec(&answer(&names, &request)).unwrap();
                seen.lock().unwrap().push(request);
                pipe.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
                pipe.write_all(&bytes).unwrap();
                let _ = pipe.sync_all();
            }
            drop(pipe);
            handle = next;
        }
    });
    (name, log)
}

fn sorted_names(rows: &[backend::Row]) -> Vec<String> {
    let mut v: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
    v.sort();
    v
}

#[test]
fn names_leg_expands_abbreviations_and_variants() {
    let (pipe, log) = serve(names_index());
    let syn = Synonyms::builtin();
    for case in table()["names_search"].as_array().unwrap() {
        let q = case[0].as_str().unwrap();
        let rows = unified::fetch_names_expanded(&pipe, q, None, None, None, "relevance", 100, true, Some(syn)).unwrap();
        let mut want: Vec<String> = case[1].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
        want.sort();
        assert_eq!(sorted_names(&rows), want, "통합 파일명 단: {q}");
        let rows = backend::pipe_names_limit_expanded(&pipe, q, "relevance", 100, Some(syn)).unwrap();
        assert_eq!(sorted_names(&rows), want, "파일명 탭: {q}");
    }
    // 끄면 예전과 같다: 약어 그대로, 갈래 없음 질의는 한 번만 묻는다.
    let off = unified::fetch_names_expanded(&pipe, "행안부", None, None, None, "relevance", 100, false, None).unwrap();
    assert_eq!(sorted_names(&off), vec!["행안부 지침 알림.pdf"]);
    let old = unified::fetch_names(&pipe, "행안부", None, None, None, "relevance", 100, false).unwrap();
    assert_eq!(sorted_names(&old), sorted_names(&off));
    log.lock().unwrap().clear();
    unified::fetch_names_expanded(&pipe, "공영주차장 확충", None, None, None, "relevance", 100, false, Some(syn)).unwrap();
    let sent: Vec<String> = log.lock().unwrap().iter().map(|r| r["text"].as_str().unwrap().to_string()).collect();
    assert_eq!(sent, vec!["공영주차장 확충 file:"], "약어·갈래가 없으면 원래 질의 하나만");
}

#[test]
fn suggestions_over_the_pipe() {
    let (pipe, _) = serve(names_index());
    assert_eq!(backend::pipe_names_suggest(&pipe, "공영줘차장 회의", 3).unwrap(), vec!["공영주차장 회의"]);
    assert!(backend::pipe_names_suggest(&pipe, "공영주차장", 3).unwrap().is_empty());
    // 옛 서비스(명령을 모름)는 오류 → 화면은 제안 없이 그대로.
    assert!(backend::pipe_names_suggest(r"\\.\pipe\searchq3-test-no-such-pipe", "공영줘차장", 3).is_err());
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("searchq3-{tag}-{}-{}", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn user_abbreviation_file_is_never_overwritten_when_unreadable() {
    let dir = temp_dir("abbr");
    let settings = dir.join("settings.json");
    let path = abbrev::user_path(&settings);
    assert_eq!(path, dir.join("abbreviations.tsv"));
    // 없는 파일: 빈 목록, 쓸 수 있다.
    let mut list = abbrev::load(&path);
    assert!(list.entries.is_empty() && list.writable && list.problem.is_none());
    abbrev::add(&path, &mut list, "시설공단=시설관리공단").unwrap();
    assert!(abbrev::add(&path, &mut list, "시설공단=시설관리공단").is_err(), "같은 약어 두 번");
    assert!(abbrev::add(&path, &mut list, "그냥 낱말").is_err());
    assert_eq!(abbrev::load(&path), list);
    let syn = abbrev::synonyms(true, &list).unwrap();
    assert_eq!(syn.alternatives("시설공단"), vec!["시설관리공단"]);
    assert_eq!(syn.alternatives("기재부"), vec!["기획재정부"]);
    assert!(abbrev::synonyms(false, &list).is_none(), "설정에서 끔");
    abbrev::remove(&path, &mut list, 0).unwrap();
    assert!(abbrev::load(&path).entries.is_empty());

    // 읽을 수 없는 파일(UTF-8 아님): 내장만 쓰고, 더하기·빼기는 거절하며 파일을 바꾸지 않는다.
    let broken = b"\xff\xfe\x00\x01 not utf8";
    std::fs::write(&path, broken).unwrap();
    let mut list = abbrev::load(&path);
    assert!(!list.writable && list.entries.is_empty() && list.problem.is_some());
    assert!(abbrev::add(&path, &mut list, "시설공단=시설관리공단").is_err());
    assert!(abbrev::remove(&path, &mut list, 0).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), broken);
    assert_eq!(abbrev::synonyms(true, &list).unwrap().alternatives("기재부"), vec!["기획재정부"]);

    // 일부 줄만 잘못된 파일: 맞는 줄은 쓰되 고치지 않는다(잘못된 줄을 잃지 않게).
    std::fs::write(&path, "시설공단\t시설관리공단\n잘못된 줄\n").unwrap();
    let mut list = abbrev::load(&path);
    assert_eq!(list.entries.len(), 1);
    assert!(!list.writable && list.problem.as_deref().unwrap().contains("2"));
    assert!(abbrev::add(&path, &mut list, "문체부=문화체육관광부").is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "시설공단\t시설관리공단\n잘못된 줄\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_default_on_and_old_files_keep_it_on() {
    assert!(ktm::settings::Settings::default().abbreviations);
    let old: ktm::settings::Settings = serde_json::from_str(r#"{"hotkey":"Ctrl+Alt+Space"}"#).unwrap();
    assert!(old.abbreviations);
    let off: ktm::settings::Settings = serde_json::from_str(r#"{"abbreviations":false}"#).unwrap();
    assert!(!off.abbreviations);
}

#[test]
fn notes_above_results_use_plain_words() {
    let syn = Synonyms::builtin();
    assert_eq!(
        abbrev::note("기재부 예산", Some(syn), &["2026 기획재정부 지침.hwp"]).unwrap(),
        "기재부 → 기획재정부도 함께 찾았어요"
    );
    assert_eq!(abbrev::note("기재부 예산", None, &["2026 기획재정부 지침.hwp"]), None);
    assert_eq!(abbrev::note("예산 집행", Some(syn), &["예산 집행.hwp"]), None);
    // 혼용 갈래는 그 꼴이 결과에 실제로 있을 때만 알린다.
    assert_eq!(
        abbrev::note("마을버스 기본계획안", Some(syn), &["마을버스 기본계획(안).hwp", "마을버스 기본계획(案).hwp"]).unwrap(),
        "기본계획안 → 기본계획案도 함께 찾았어요"
    );
    assert_eq!(abbrev::note("마을버스 기본계획안", Some(syn), &["마을버스 기본계획(안).hwp"]), None);
    assert_eq!(ktm::notice::suggestion_title(), "이것을 찾으셨나요?");
}

#[test]
fn choosing_a_suggestion_searches_again() {
    use ktm::tm_state::{Effect, Event, State, step};
    let shown = step(&State::default(), Event::Show).0;
    let typed = step(&shown, Event::Input("공영줘차장 회의".into())).0;
    let (s, fx) = step(&typed, Event::ApplySuggestion("공영주차장 회의".into()));
    assert_eq!(s.query, "공영주차장 회의");
    assert!(s.generation > typed.generation);
    assert!(fx.iter().any(|e| matches!(e, Effect::Search { .. })), "{fx:?}");
    assert_eq!(s.recent_queries.first().map(String::as_str), Some("공영주차장 회의"));
}

#[test]
fn body_leg_finds_long_forms_and_keeps_original_order() {
    use kfind_core::{Sentence, Writer, WriterOptions};
    let root = temp_dir("body");
    let mut writer = Writer::open(&root, WriterOptions::default()).unwrap();
    let docs = [
        (1u64, "행안부합동평가.txt", "행정안전부 합동평가 대응 결과는 10월 중 알린다"),
        (2, "행안부메모.txt", "행안부 합동평가 메모"),
        (3, "주차장.txt", "공영주차장 확충 계획"),
        (4, "계획안.txt", "마을버스 기본계획案 검토"),
        (5, "계획안2.txt", "마을버스 기본계획안 초안"),
    ];
    let mut table = String::new();
    for (id, name, text) in docs {
        writer.add_document(id, id as i64, &[Sentence { para: 0, level: 8, text }]).unwrap();
        table.push_str(&format!("{}\n", json!({"op":"put","key":id.to_string(),"id":id,"meta":{"path":format!("Z:\\synthetic\\{name}")}})));
    }
    writer.commit().unwrap();
    drop(writer);
    std::fs::write(root.join("doctable.jsonl"), table).unwrap();
    let mut backend = backend::Backend::open(&root).unwrap();
    let mode = ktm::tm_state::MatchMode::default();
    let ask = |b: &mut backend::Backend, q: &str| -> Vec<String> {
        b.search_with_scope_ext_limit(q, false, None, None, None, mode, 100, None).unwrap().rows.into_iter().map(|r| r.name).collect()
    };
    // 끈 상태(기본 Backend): 예전 그대로.
    assert_eq!(ask(&mut backend, "행안부 합동평가"), vec!["행안부메모.txt"]);
    let before_plain = ask(&mut backend, "공영주차장 확충");
    backend.set_expansion(Some(std::sync::Arc::new(Synonyms::builtin().clone())));
    let got = ask(&mut backend, "행안부 합동평가");
    assert_eq!(got, vec!["행안부메모.txt", "행안부합동평가.txt"], "원래 결과 먼저, 본딧말로 찾은 문서는 뒤에");
    assert_eq!(ask(&mut backend, "공영주차장 확충"), before_plain, "약어가 없는 질의는 그대로");
    let got = ask(&mut backend, "마을버스 기본계획안");
    assert_eq!(got, vec!["계획안2.txt", "계획안.txt"], "결과가 적으면 案 꼴을 뒤에 붙인다");
    drop(backend);
    let _ = std::fs::remove_dir_all(&root);
}
