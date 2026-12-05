use crate::Result;
use crate::doctable::{
    DocMeta, DocTable, Filters, LevelSrc, check_replace, scope_contains, valid_scope,
};
use crate::ingest::{Accepted, Para, Uploads, merge_paras, sentences, valid_doc_key};
use kfind_core::{Index, MergePolicy, RoaringTreemap, SearchOptions, SplitMode, Writer};
use serde::Deserialize;
use serde_json::{Value, json};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::Authorization::*,
    Security::*,
    System::{Pipes::*, Threading::*},
};
pub const MAX_REQUEST: usize = 65536;
/// 문서 메타 규칙 판. 이전 저장 문서는 다시 보내야 한다.
pub const META_RULE_VERSION: u32 = 2;
#[derive(Deserialize, Debug)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// 간단 형(시험·내부용, 나머지는 기본값). 파이프에서 온 `query`는 `Find`로 읽는다.
    #[serde(skip)]
    Query {
        id: u64,
        text: String,
        top: usize,
    },
    #[serde(rename = "query")]
    Find(QueryArgs),
    Count {
        id: u64,
        text: String,
        #[serde(default)]
        scope: Option<String>,
        #[serde(default)]
        sources: Option<Vec<String>>,
        #[serde(default)]
        split: Option<String>,
        #[serde(default)]
        filters: Filters,
    },
    Cancel {
        id: u64,
    },
    Status {},
    Ingest {
        doc_key: String,
        path: String,
        size: u64,
        mtime: i64,
        date: i64,
        #[serde(default)]
        ref_date: Option<String>,
        scopes: Vec<String>,
        level_src: LevelSrc,
        level_rule: u32,
        paras: Vec<Para>,
        #[serde(default)]
        part: Option<u32>,
        #[serde(default)]
        parts: Option<u32>,
    },
    Remove {
        doc_keys: Vec<String>,
    },
    Stale {
        #[serde(default)]
        scope: Option<String>,
        level_rule: u32,
        #[serde(default)]
        meta_rule: u32,
        /// 이 열쇠 다음부터(앞 응답의 마지막 열쇠).
        #[serde(default)]
        after: Option<String>,
        #[serde(default = "default_stale_limit")]
        limit: usize,
    },
    /// FN1: 드라이브 전체 파일명 검색.
    NamesSnapshot {
        id: u64,
        text: String,
        #[serde(default)]
        related: bool,
        #[serde(default)]
        sort: Option<String>,
    },
    NamesRelated {
        id: u64,
        text: String,
        #[serde(default = "default_names_limit")]
        limit: usize,
    },
    NamesQuery {
        id: u64,
        text: String,
        #[serde(default = "default_names_limit")]
        limit: usize,
        /// `relevance`(기본)·`name`·`path`.
        #[serde(default)]
        sort: Option<String>,
        /// 숨김·시스템 항목 포함(기본 참).
        #[serde(default = "default_true")]
        hidden: bool,
    },
    /// SEARCHQ3: 0건 질의의 오타 제안('이것을 찾으셨나요?'). 결과를 바꾸지 않고 고친 질의 글 1~3개만 돌려준다.
    NamesSuggest {
        id: u64,
        text: String,
        #[serde(default = "default_suggest_limit")]
        limit: usize,
    },
    /// Document/photo view: return every indexed file matching extensions and excluded paths.
    NamesList {
        extensions: Vec<String>,
        #[serde(default)]
        roots: Vec<String>,
        #[serde(default)]
        exclude: Vec<String>,
        #[serde(default)]
        offset: usize,
        #[serde(default = "default_names_list_limit")]
        limit: usize,
    },
    /// FN1: 파일명 색인 (다시) 만들기. 서비스 모드는 roots 없이(고정 드라이브 전체), 사용자 모드는 roots 필수.
    NamesBuild {
        #[serde(default)]
        roots: Option<Vec<String>>,
    },
    NamesStatus {},
    /// MONGSPLIT2: 본문 일꾼 등록 폴더 바꾸기(요청한 사용자 색인). 사용자 모드는 서비스를 띄운 사용자만,
    /// 서비스 모드는 그 사용자 프로필 안 폴더만.
    ContentRoots {
        roots: Vec<String>,
    },
    /// MONGSPLIT2: 본문 일꾼 상태(진행·건너뛴 문서와 이유). MONGSPLIT3: 폴더별 문서 수·건너뜀 수·마지막 갱신(`root_info`),
    /// 일시정지·배터리 모드.
    ContentStatus {},
    /// MONGSPLIT3: 본문 색인 일시정지(true)·재개(false). 멈춘 동안의 변경 알림은 모아 두었다가 재개 때 반영한다.
    ContentPause {
        paused: bool,
    },
    /// MONGSPLIT3: 배터리 절약 모드일 때 동작(`live_only` 기본·`pause_all`·`ignore`).
    ContentBattery {
        mode: String,
    },
    /// MONGSPLIT3: 본문 색인 전체 다시 만들기(색인을 비우고 등록 폴더를 처음부터 다시 훑는다).
    ContentRebuild {},
}

/// 본문 일꾼이 넣을 문서 하나.
pub struct ContentDoc {
    pub key: String,
    pub meta: DocMeta,
    pub paras: Vec<Para>,
}
/// `query` 요청.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct QueryArgs {
    pub id: u64,
    pub text: String,
    #[serde(default = "default_top")]
    pub top: usize,
    /// 문서 범위(`tm`, `box:<id>`, `nb:<id>`). 없으면 범위 거르기 없음.
    #[serde(default)]
    pub scope: Option<String>,
    /// `nb:<id>` 범위의 출처(`nb:<id>:src:<sid>`만 허용).
    #[serde(default)]
    pub sources: Option<Vec<String>>,
    /// 문서마다 돌려줄 일치 문장 수(0..=100).
    #[serde(default = "default_refs")]
    pub refs: usize,
    /// 붙여 쓴 검색어 나누기: `dict`(기본)·`bigram`·`off`.
    #[serde(default)]
    pub split: Option<String>,
    #[serde(default)]
    pub filters: Filters,
}
fn default_top() -> usize {
    20
}
fn default_refs() -> usize {
    3
}
fn default_stale_limit() -> usize {
    1000
}
fn default_names_limit() -> usize {
    100
}
fn default_names_list_limit() -> usize { 10_000 }
fn default_suggest_limit() -> usize {
    3
}
fn default_true() -> bool {
    true
}
pub fn decode(bytes: &[u8]) -> Result<Request> {
    if bytes.len() > MAX_REQUEST {
        return Err("request exceeds 64KB".into());
    }
    Ok(serde_json::from_slice(bytes)?)
}
/// SID comes exclusively from the connected process token, never from request JSON.
pub fn process_sid(pid: u32) -> Result<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        let _process = OwnedHandle::from_raw_handle(process);
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let _token = OwnedHandle::from_raw_handle(token);
        let mut size = 0;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut size);
        let mut buffer = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
        if GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut sid = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut sid) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut n = 0;
        while *sid.add(n) != 0 {
            n += 1;
        }
        let result = String::from_utf16(std::slice::from_raw_parts(sid, n));
        LocalFree(sid.cast());
        Ok(result?)
    }
}
pub fn current_sid() -> Result<String> {
    process_sid(std::process::id())
}
pub fn create(name: &str, first: bool) -> Result<NamedPipeServer> {
    // Protected DACL: SYSTEM and interactive users only. Network logons are also rejected by pipe mode.
    let sddl: Vec<u16> = "D:P(A;;GA;;;SY)(A;;GRGW;;;IU)\0".encode_utf16().collect();
    unsafe {
        let mut descriptor = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let result = ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, &attrs as *const _ as *mut _);
        LocalFree(descriptor);
        Ok(result?)
    }
}
type Active = Arc<Mutex<HashMap<(String, u64), Arc<AtomicBool>>>>;
/// 사용자 하나의 쓰기 쪽: 문서 표와 (처음 쓸 때 여는) 색인 Writer. 질의는 Writer를 열지 않는다
/// (다른 쓰기 쪽이 잡고 있어도 질의는 된다).
struct Store {
    table: DocTable,
    writer: Option<Writer>,
}
#[derive(Clone)]
pub struct Handler {
    root: PathBuf,
    active: Active,
    indices: Arc<Mutex<HashMap<String, Arc<Mutex<Index>>>>>,
    stores: Arc<Mutex<HashMap<String, Arc<Mutex<Store>>>>>,
    uploads: Arc<Mutex<Uploads>>,
    mode: &'static str,
    last_error: Arc<Mutex<Option<String>>>,
    names: Arc<crate::names::NamesService>,
    content: Arc<crate::content::Content>,
}
struct QueryLease {
    active: Active,
    key: (String, u64),
}
impl Drop for QueryLease {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock() {
            active.remove(&self.key);
        }
    }
}
fn split_mode(s: Option<&str>) -> Result<SplitMode> {
    Ok(match s.unwrap_or("dict") {
        "dict" => SplitMode::DictLongest,
        "bigram" => SplitMode::Bigram,
        "off" => SplitMode::Off,
        other => return Err(format!("unknown split mode {other}").into()),
    })
}
/// 범위·출처 → 문서 표에서 찾을 범위 글들. 둘 다 없으면 None(범위 거르기 없음).
fn scope_wants(scope: Option<&str>, sources: Option<&[String]>) -> Result<Option<Vec<String>>> {
    let wants = match (scope, sources) {
        (None, None) => return Ok(None),
        (None, Some(_)) => return Err("sources need a scope".into()),
        (Some(s), None) => vec![s.to_owned()],
        (Some(s), Some(src)) => src.iter().map(|x| format!("{s}:src:{x}")).collect(),
    };
    if wants.len() > 1000 || !wants.iter().all(|w| valid_scope(w)) {
        return Err("invalid scope".into());
    }
    Ok(Some(wants))
}
fn in_scope(wants: Option<&[String]>, scopes: &[String]) -> bool {
    wants.is_none_or(|w| {
        w.iter()
            .any(|w| scopes.iter().any(|d| scope_contains(w, d)))
    })
}
/// 문서 표로 허용 문서 집합을 만든다. 범위도 표 거르개도 없으면 None(전부 허용).
fn allow_set(
    table: &DocTable,
    wants: Option<&[String]>,
    filters: &Filters,
) -> Option<RoaringTreemap> {
    if wants.is_none() && !filters.uses_table() {
        return None;
    }
    let mut allow = RoaringTreemap::new();
    for (_, e) in table.iter() {
        if in_scope(wants, &e.meta.scopes) && filters.admits(e) {
            allow.insert(e.id);
        }
    }
    Some(allow)
}
fn check_filters(filters: &Filters) -> Result<()> {
    if filters.exclude.len() + filters.phrases.len() + filters.ext.len() + filters.path.len() > 64 {
        return Err("too many filters".into());
    }
    Ok(())
}
fn words_json(words: &[kfind_core::QueryWord]) -> Value {
    Value::Array(
        words
            .iter()
            .map(|w| json!({"text":w.text,"pieces":w.pieces}))
            .collect(),
    )
}
impl Handler {
    pub fn new(root: PathBuf) -> Self {
        Self::with_mode(root, "user")
    }
    /// `mode`는 `status`에 그대로 싣는다(`service`·`user`).
    pub fn with_mode(root: PathBuf, mode: &'static str) -> Self {
        Self {
            root,
            active: Arc::new(Mutex::new(HashMap::new())),
            indices: Arc::new(Mutex::new(HashMap::new())),
            stores: Arc::new(Mutex::new(HashMap::new())),
            uploads: Arc::new(Mutex::new(Uploads::default())),
            mode,
            last_error: Arc::new(Mutex::new(None)),
            names: crate::names::NamesService::new(mode),
            content: Arc::new(crate::content::Content::default()),
        }
    }
    /// 사용자 색인 폴더들의 뿌리.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }
    /// MONGSPLIT2 본문 일꾼.
    pub fn content(&self) -> &Arc<crate::content::Content> {
        &self.content
    }
    /// 본문 일꾼을 띄운다. `initial`: 시작 때 정할 (SID, 등록 폴더).
    pub fn start_content(&self, initial: Vec<(String, Vec<String>)>) -> Result<()> {
        self.content.start(self.clone(), initial)
    }
    /// 등록 폴더 바꾸기(프로세스 안에서 부르는 믿는 경로: 시험·시작 인자). 파이프 요청은 `content_roots`.
    pub fn set_content_roots(&self, sid: &str, roots: Vec<String>) -> Result<Value> {
        if !valid_sid(sid) {
            return Err("invalid client SID".into());
        }
        let roots = crate::content::validate_roots(&roots, None)?;
        self.content.set_roots(sid, roots)?;
        Ok(self.content.status_json(Some(sid)))
    }
    /// 등록 폴더 아래 문서 열쇠와 (크기, 수정 시각). `prefix` 는 `fs:c:\폴더\` 꼴.
    pub(crate) fn content_keys_under(&self, sid: &str, prefix: &str) -> Result<HashMap<String, (u64, i64)>> {
        let Some(store) = self.store(sid, false)? else {
            return Ok(HashMap::new());
        };
        let s = store.lock().map_err(|_| "store poisoned")?;
        Ok(s
            .table
            .iter_after(Some(prefix))
            .take_while(|(k, _)| k.starts_with(prefix))
            .map(|(k, e)| (k.to_owned(), (e.meta.size, e.meta.mtime)))
            .collect())
    }
    /// 본문 일꾼의 넣기·빼기를 한 번에 커밋한다. 뺀 문서 수.
    pub(crate) fn content_apply(&self, sid: &str, puts: Vec<ContentDoc>, removes: Vec<String>, merge: bool) -> Result<u64> {
        let store = self.store(sid, true)?.ok_or("store unavailable")?;
        let mut guard = store.lock().map_err(|_| "store poisoned")?;
        let s = &mut *guard;
        // 같은 열쇠가 두 번이면 뒤의 것.
        let mut seen = std::collections::HashSet::new();
        let mut docs: Vec<ContentDoc> = puts.into_iter().rev().filter(|d| seen.insert(d.key.clone())).collect();
        docs.reverse();
        let mut prepared = Vec::new();
        for d in docs {
            if check_replace(s.table.get(&d.key).map(|e| &e.meta), &d.meta).is_err() {
                continue;
            }
            let id = s.table.id_for(&d.key);
            let file_type = std::path::Path::new(&d.meta.path)
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            prepared.push((id, d, file_type));
        }
        let mut rm: Vec<(String, u64)> = removes
            .into_iter()
            .filter(|k| !seen.contains(k))
            .filter_map(|k| s.table.get(&k).map(|e| (k.clone(), e.id)))
            .collect();
        rm.sort_unstable();
        rm.dedup();
        if prepared.is_empty() && rm.is_empty() {
            return Ok(0);
        }
        let mut spans_out: Vec<Vec<u32>> = Vec::with_capacity(prepared.len());
        self.write_with(sid, s, merge, true, |w| {
            for (id, d, file_type) in &prepared {
                let (sents, spans) = sentences(&d.paras);
                let meta = kfind_core::DocumentMeta { path: Some(d.meta.path.clone()), file_type: file_type.clone() };
                w.add_document_with_meta(*id, d.meta.date, &meta, &sents)?;
                spans_out.push(spans);
            }
            for (_, id) in &rm {
                w.delete_document(*id)?;
            }
            Ok(())
        })?;
        let items = prepared.into_iter().zip(spans_out).map(|((id, d, _), spans)| (d.key, id, d.meta, spans)).collect();
        s.table.put_many(items)?;
        let keys: Vec<String> = rm.into_iter().map(|(k, _)| k).collect();
        Ok(s.table.remove_many(&keys)? as u64)
    }
    /// 본문 일꾼이 한동안 쓰지 않을 때: 밀린 합치기를 하고 쓰기 쪽과 열어 둔 읽기 쪽을 닫아 상주 메모리를 돌려준다
    /// (다음 쓰기·질의가 다시 연다. 앱은 색인 폴더를 직접 메모리 매핑으로 읽으므로 영향 없음).
    pub(crate) fn content_idle(&self, sid: &str) -> Result<()> {
        if let Some(store) = self.stores.lock().map_err(|_| "store registry poisoned")?.get(sid).cloned() {
            let mut s = store.lock().map_err(|_| "store poisoned")?;
            if let Some(w) = s.writer.as_mut() {
                if w.num_segments() > MergePolicy::default().max_segments {
                    if let Err(e) = w.merge(&MergePolicy::default()) {
                        self.note_error(&format!("merge: {e}"));
                    }
                }
                if let Err(e) = w.save_topics() {
                    self.note_error(&format!("topics: {e}"));
                }
            }
            s.writer = None;
        }
        // MONGSPLIT3: 문서 표도 놓는다(다음 쓰기·질의가 다시 읽는다: 위치가 곁 파일로 빠져 3만 문서 표 읽기는 수십 ms).
        // 다른 요청이 지금 쓰고 있으면(참조가 더 있으면) 그대로 둔다.
        {
            let mut stores = self.stores.lock().map_err(|_| "store registry poisoned")?;
            if stores.get(sid).is_some_and(|s| Arc::strong_count(s) == 1) {
                stores.remove(sid);
            }
        }
        self.indices.lock().map_err(|_| "index registry poisoned")?.remove(sid);
        Ok(())
    }
    /// MONGSPLIT3: 사용자 본문 색인을 비운 새 색인으로 바꾼다(전체 다시 만들기).
    pub(crate) fn content_reset(&self, sid: &str) -> Result<()> {
        let dir = self.root.join(sid);
        std::fs::create_dir_all(&dir)?;
        self.indices.lock().map_err(|_| "index registry poisoned")?.remove(sid);
        self.stores.lock().map_err(|_| "store registry poisoned")?.remove(sid);
        match std::fs::remove_file(dir.join(crate::doctable::FILE_NAME)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        drop(Writer::create(&dir, Default::default())?);
        Ok(())
    }
    /// 사용자 색인이 깨졌는지 보고, 깨졌으면 비운 새 색인으로 바꾼다(문서 표도 비움). 새로 만들었으면 true.
    pub(crate) fn content_check(&self, sid: &str) -> Result<bool> {
        let dir = self.root.join(sid);
        if !dir.is_dir() {
            return Ok(false);
        }
        let table_bad = crate::doctable::DocTable::load(&dir).is_err();
        let index_bad = dir.join("MANIFEST.kfm").is_file()
            && match Index::open(&dir) {
                Err(kfind_core::Error::Corrupt(_)) => true,
                // 목록이 가리키는 조각 파일이 없거나 잘림.
                Err(kfind_core::Error::Io(e)) => matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof
                ),
                _ => false,
            };
        let writer_bad = !index_bad
            && dir.join("MANIFEST.kfm").is_file()
            && self.stores.lock().ok().and_then(|m| m.get(sid).cloned()).is_none()
            && matches!(Writer::open(&dir, Default::default()), Err(kfind_core::Error::Corrupt(_)));
        if !(table_bad || index_bad || writer_bad) {
            return Ok(false);
        }
        self.note_error(&format!("rebuilt corrupt index for {sid}"));
        // 열린 읽기·쓰기 쪽을 놓아야 파일을 바꿀 수 있다.
        self.indices.lock().map_err(|_| "index registry poisoned")?.remove(sid);
        self.stores.lock().map_err(|_| "store registry poisoned")?.remove(sid);
        match std::fs::remove_file(dir.join(crate::doctable::FILE_NAME)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        drop(Writer::create(&dir, Default::default())?);
        Ok(true)
    }
    /// FN1 파일명 색인(서비스 시작 때 만들기·멈출 때 USN 따라가기 정리에 쓴다).
    pub fn names(&self) -> &Arc<crate::names::NamesService> {
        &self.names
    }
    fn note_error(&self, e: &str) {
        if let Ok(mut last) = self.last_error.lock() {
            *last = Some(e.to_owned());
        }
    }
    /// 열려 있는 사용자 색인(읽기). 폴더가 없으면 오류(파일을 만들지 않는다).
    fn index(&self, sid: &str) -> Result<Arc<Mutex<Index>>> {
        let dir = self.root.join(sid);
        if !dir.is_dir() {
            return Err("index unavailable".into());
        }
        let mut indices = self.indices.lock().map_err(|_| "index registry poisoned")?;
        if let Some(index) = indices.get(sid) {
            return Ok(index.clone());
        }
        if indices.len() >= 64 {
            return Err("too many user indices".into());
        }
        if is_stale(&dir) {
            // 옛 형식 색인: 목록 잠금을 풀고 문서 표를 열어 즉시 새로 만들게 한 뒤 다시 연다.
            drop(indices);
            if let Some(s) = self.store(sid, false)? {
                // 이미 열려 있던 문서 표면 store()가 새로 만들지 않으므로 여기서 쓰기 쪽을 열어 새로 만든다.
                let mut guard = s.lock().map_err(|_| "store poisoned")?;
                self.writer(sid, &mut guard)?;
            }
            indices = self.indices.lock().map_err(|_| "index registry poisoned")?;
        }
        let index = Arc::new(Mutex::new(Index::open(&dir)?));
        indices.insert(sid.to_owned(), index.clone());
        Ok(index)
    }
    /// 사용자 문서 표. `create`가 거짓이면 폴더가 없을 때 None(파일을 만들지 않는다).
    fn store(&self, sid: &str, create: bool) -> Result<Option<Arc<Mutex<Store>>>> {
        let dir = self.root.join(sid);
        let mut stores = self.stores.lock().map_err(|_| "store registry poisoned")?;
        if let Some(s) = stores.get(sid) {
            return Ok(Some(s.clone()));
        }
        if !dir.is_dir() {
            if !create {
                return Ok(None);
            }
            std::fs::create_dir_all(&dir)?;
        }
        if stores.len() >= 64 {
            return Err("too many user indices".into());
        }
        let mut store = Store {
            table: DocTable::load(&dir)?,
            writer: None,
        };
        // 업데이트로 색인 형식·규칙 판이 바뀌었으면 여는 즉시 새로 만든다(문서 표도 비움 → 앱이 전부 다시 보냄).
        // 쓰기 때까지 미루면 바뀐 문서가 없는 동안 옛 색인이 남아 읽기가 계속 실패한다(v2.2.67 현상).
        if dir.join("MANIFEST.kfm").is_file() && is_stale(&dir) {
            self.writer(sid, &mut store)?;
        }
        let s = Arc::new(Mutex::new(store));
        stores.insert(sid.to_owned(), s.clone());
        Ok(Some(s))
    }
    /// 쓰기 쪽을 연다. 형식·규칙 판이 다르면 색인과 문서 표를 비우고 새로 만든다(앱이 다시 보낸다).
    fn writer<'a>(&self, sid: &str, store: &'a mut Store) -> Result<&'a mut Writer> {
        if store.writer.is_none() {
            let dir = self.root.join(sid);
            // MONGSPLIT3: 주제표는 저장할 때까지 읽지 않는다(쓰기 쪽 열기가 문서 수에 비례하지 않게).
            let w = match Writer::open_deferred(&dir, Default::default()) {
                Ok(w) => w,
                Err(
                    e @ (kfind_core::Error::FormatVersion { .. }
                    | kfind_core::Error::RuleVersion { .. }),
                ) => {
                    self.note_error(&format!("rebuilt index: {e}"));
                    let w = Writer::create(&dir, Default::default())?;
                    store.table.clear()?;
                    w
                }
                Err(e) => return Err(e.into()),
            };
            store.writer = Some(w);
        }
        Ok(store.writer.as_mut().expect("writer was just opened"))
    }
    /// 질의 등록(취소용). 같은 SID·id가 진행 중이면 거절.
    fn lease(&self, sid: &str, id: u64) -> Result<(QueryLease, Arc<AtomicBool>)> {
        let key = (sid.to_owned(), id);
        let flag = Arc::new(AtomicBool::new(false));
        let mut active = self.active.lock().map_err(|_| "query registry poisoned")?;
        if active.contains_key(&key) {
            return Err("query id already active".into());
        }
        if active.len() >= 64 {
            return Err("too many active queries".into());
        }
        active.insert(key.clone(), flag.clone());
        Ok((
            QueryLease {
                active: self.active.clone(),
                key,
            },
            flag,
        ))
    }
    /// 질의 옵션: 나누기·구문·범위(문서 표)·제외어(엔진 문서 집합).
    #[allow(clippy::too_many_arguments)]
    fn options(
        &self,
        sid: &str,
        index: &Index,
        scope: Option<&str>,
        sources: Option<&[String]>,
        split: Option<&str>,
        filters: &Filters,
        flag: Arc<AtomicBool>,
    ) -> Result<SearchOptions> {
        check_filters(filters)?;
        let wants = scope_wants(scope, sources)?;
        let allow = if wants.is_some() || filters.uses_table() {
            match self.store(sid, false)? {
                Some(s) => allow_set(
                    &s.lock().map_err(|_| "store poisoned")?.table,
                    wants.as_deref(),
                    filters,
                ),
                None => Some(RoaringTreemap::new()),
            }
        } else {
            None
        };
        let mut deny = RoaringTreemap::new();
        for w in &filters.exclude {
            deny |= index.doc_set(w)?;
        }
        let file_types = (!filters.ext.is_empty()).then(|| filters.ext.clone());
        Ok(SearchOptions {
            split: split_mode(split)?,
            cancel: Some(flag),
            allow: allow.map(Arc::new),
            deny: (!deny.is_empty()).then(|| Arc::new(deny)),
            phrases: filters.phrases.clone(),
            file_types,
            ..Default::default()
        })
    }
    pub fn handle(&self, sid: &str, request: Request) -> Result<Value> {
        if !valid_sid(sid) {
            return Err("invalid client SID".into());
        }
        match request {
            Request::Status {} => self.status(sid),
            Request::Cancel { id } => {
                let active = self.active.lock().map_err(|_| "query registry poisoned")?;
                let found = active.get(&(sid.to_owned(), id));
                if let Some(flag) = found {
                    flag.store(true, Ordering::Relaxed);
                }
                Ok(json!({"id":id,"cancelled":found.is_some()}))
            }
            Request::Query { id, text, top } => self.query(
                sid,
                id,
                &text,
                top,
                None,
                None,
                default_refs(),
                None,
                &Filters::default(),
            ),
            Request::Find(q) => self.query(
                sid,
                q.id,
                &q.text,
                q.top,
                q.scope.as_deref(),
                q.sources.as_deref(),
                q.refs,
                q.split.as_deref(),
                &q.filters,
            ),
            Request::Count {
                id,
                text,
                scope,
                sources,
                split,
                filters,
            } => {
                let started = std::time::Instant::now();
                let (_lease, flag) = self.lease(sid, id)?;
                let view = self.index(sid)?;
                let mut index = view.lock().map_err(|_| "user index poisoned")?;
                index.reload()?;
                let opts = self.options(
                    sid,
                    &index,
                    scope.as_deref(),
                    sources.as_deref(),
                    split.as_deref(),
                    &filters,
                    flag,
                )?;
                let c = index.count(&text, &opts)?;
                Ok(
                    json!({"id":id,"generation":c.generation,"total_docs":c.total_docs,"total_sentences":c.total_sentences,"words":words_json(&c.words),"dropped":c.dropped,"ms":started.elapsed().as_secs_f64()*1000.0}),
                )
            }
            Request::Ingest {
                doc_key,
                path,
                size,
                mtime,
                date,
                ref_date,
                scopes,
                level_src,
                level_rule,
                paras,
                part,
                parts,
            } => {
                let meta = DocMeta {
                    path,
                    size,
                    mtime,
                    date,
                    ref_date,
                    scopes,
                    level_src,
                    level_rule,
                    meta_rule: META_RULE_VERSION,
                };
                self.ingest(sid, doc_key, meta, paras, part, parts)
            }
            Request::Remove { doc_keys } => self.remove(sid, &doc_keys),
            Request::Stale {
                scope,
                level_rule,
                meta_rule: _,
                after,
                limit,
            } => self.stale(sid, scope.as_deref(), level_rule, after.as_deref(), limit),
            Request::NamesSnapshot { id, text, related, sort } => {
                let (_lease, flag) = self.lease(sid, id)?;
                let mut result = self.names.snapshot(sid, &text, related, sort.as_deref(), flag)?;
                result["id"] = json!(id);
                Ok(result)
            },
            Request::NamesRelated { id, text, limit } => {
                let (_lease,flag)=self.lease(sid,id)?;
                let mut result=self.names.query_related(sid,&text,limit,flag)?;
                result["id"]=json!(id);
                Ok(result)
            },
            Request::NamesQuery {
                id,
                text,
                limit,
                sort,
                hidden,
            } => {
                let (_lease, flag) = self.lease(sid, id)?;
                let mut r = self
                    .names
                    .query(sid, &text, limit, sort.as_deref(), hidden, flag)?;
                r["id"] = json!(id);
                Ok(r)
            }
            Request::NamesSuggest { id, text, limit } => {
                let (_lease, flag) = self.lease(sid, id)?;
                let mut r = self.names.suggest(sid, &text, limit, flag)?;
                r["id"] = json!(id);
                Ok(r)
            }
            Request::NamesList { extensions, roots, exclude, offset, limit } => {
                self.names.list_for(sid, &extensions, &roots, &exclude, offset, limit)
            }
            Request::NamesBuild { roots } => self.names.build(roots),
            Request::NamesStatus {} => self.names.status(),
            Request::ContentRoots { roots } => {
                let allowed = self.content_owner(sid)?;
                let roots = crate::content::validate_roots(&roots, allowed.as_deref())?;
                if !self.content.running() {
                    return Err("content worker not running".into());
                }
                self.content.set_roots(sid, roots)?;
                Ok(self.content_status(sid))
            }
            Request::ContentStatus {} => Ok(self.content_status(sid)),
            Request::ContentPause { paused } => {
                self.content_owner(sid)?;
                self.content.control(sid, crate::content::Control::Pause(paused))?;
                Ok(self.content_status(sid))
            }
            Request::ContentBattery { mode } => {
                self.content_owner(sid)?;
                let mode = crate::content::BatteryMode::parse(&mode).ok_or("battery mode must be live_only, pause_all or ignore")?;
                self.content.control(sid, crate::content::Control::Battery(mode))?;
                Ok(self.content_status(sid))
            }
            Request::ContentRebuild {} => {
                self.content_owner(sid)?;
                self.content.control(sid, crate::content::Control::Rebuild)?;
                Ok(self.content_status(sid))
            }
        }
    }
    /// 본문 색인 설정을 바꿀 수 있는 사용자인지 보고, 등록할 수 있는 폴더 범위를 돌려준다
    /// (서비스: 그 사용자 프로필 안, 사용자 모드: 제한 없음이지만 서비스를 띄운 사용자만).
    fn content_owner(&self, sid: &str) -> Result<Option<PathBuf>> {
        if self.mode == "service" {
            // 서비스(SYSTEM)는 그 사용자 프로필 안 폴더만 읽는다(다른 사용자 파일을 대신 읽지 않게).
            Ok(Some(PathBuf::from(crate::names::profile_path(sid).ok_or("user profile unknown: content roots refused")?)))
        } else {
            // 사용자 모드 서비스는 띄운 사용자의 권한으로 읽으므로 그 사용자만 정할 수 있다.
            if current_sid()? != sid {
                return Err("content roots: only the user running the service may set them".into());
            }
            Ok(None)
        }
    }
    /// 본문 일꾼 상태 + 폴더별 문서 수·건너뜀 수·마지막 갱신(설정 화면용).
    pub fn content_status(&self, sid: &str) -> Value {
        let mut v = self.content.status_json(Some(sid));
        let updated = self.content.settings(sid).root_updated;
        let roots: Vec<String> = v["roots"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_owned)).collect();
        let info: Vec<Value> = roots
            .iter()
            .map(|r| {
                let mut prefix = crate::content::doc_key(std::path::Path::new(r));
                if !prefix.ends_with('\\') {
                    prefix.push('\\');
                }
                let docs = self.content_count_under(sid, &prefix).unwrap_or(0);
                json!({"path": r, "docs": docs, "skipped": self.content.skipped_under(sid, &prefix), "updated_ms": updated.get(r)})
            })
            .collect();
        v["root_info"] = Value::Array(info);
        v
    }
    /// 문서 표에서 `prefix` 아래 문서 수.
    pub(crate) fn content_count_under(&self, sid: &str, prefix: &str) -> Result<usize> {
        let Some(store) = self.store(sid, false)? else {
            return Ok(0);
        };
        let s = store.lock().map_err(|_| "store poisoned")?;
        Ok(s.table.iter_after(Some(prefix)).take_while(|(k, _)| k.starts_with(prefix)).count())
    }
    #[allow(clippy::too_many_arguments)]
    fn query(
        &self,
        sid: &str,
        id: u64,
        text: &str,
        top: usize,
        scope: Option<&str>,
        sources: Option<&[String]>,
        refs: usize,
        split: Option<&str>,
        filters: &Filters,
    ) -> Result<Value> {
        if !(1..=1000).contains(&top) {
            return Err("top must be 1..1000".into());
        }
        if refs > 100 {
            return Err("refs must be 0..100".into());
        }
        let started = std::time::Instant::now();
        let (_lease, flag) = self.lease(sid, id)?;
        let view = self.index(sid)?;
        let mut index = view.lock().map_err(|_| "user index poisoned")?;
        index.reload()?;
        let mut opts = self.options(sid, &index, scope, sources, split, filters, flag)?;
        opts.top = top;
        opts.refs_per_doc = refs;
        let result = index.search(text, &opts)?;
        drop(index);
        let store = self.store(sid, false)?;
        let store = match &store {
            Some(s) => Some(s.lock().map_err(|_| "store poisoned")?),
            None => None,
        };
        let hits: Vec<_> = result
            .hits
            .iter()
            .map(|h| {
                // 문서 표에 없는 문서(표 밖에서 넣었거나 커밋과 표 기록 사이에 꺼진 경우)는 doc_key·path·위치가 null.
                let entry = store.as_ref().and_then(|s| s.table.entry_of(h.doc_id));
                let sentences: Vec<_> = h
                    .sentences
                    .iter()
                    .map(|s| {
                        let span = entry.and_then(|(_, e)| e.span(s.ord)).filter(|sp| sp.0 == s.para);
                        json!({"ord":s.ord,"para":s.para,"level":s.level,"adjacent":s.adjacent,"start":span.map(|x| x.1),"len":span.map(|x| x.2)})
                    })
                    .collect();
                json!({"doc_id":h.doc_id,"doc_key":entry.map(|e| e.0),"path":entry.map(|e| e.1.meta.path.as_str()),"count":h.count,"level":h.level,"adjacent":h.adjacent,"date":h.date,"sentences":sentences})
            })
            .collect();
        Ok(json!({
            "id":id,"generation":result.generation,"total_docs":result.total_docs,"total_sentences":result.total_sentences,
            "adjacent_docs":result.adjacent_docs,"words":words_json(&result.words),"dropped":result.dropped,"hits":hits,
            "ms":started.elapsed().as_secs_f64()*1000.0
        }))
    }
    fn ingest(
        &self,
        sid: &str,
        doc_key: String,
        meta: DocMeta,
        paras: Vec<Para>,
        part: Option<u32>,
        parts: Option<u32>,
    ) -> Result<Value> {
        if !valid_doc_key(&doc_key) {
            return Err("invalid doc_key".into());
        }
        if meta.scopes.len() > 64 || !meta.scopes.iter().all(|s| valid_scope(s)) {
            return Err("invalid scopes".into());
        }
        let store = self.store(sid, true)?.ok_or("store unavailable")?;
        // 위계 출처 전이는 첫 조각에서도 확인한다(거절될 문서의 조각을 모으지 않는다).
        if let Err(e) = check_replace(
            store
                .lock()
                .map_err(|_| "store poisoned")?
                .table
                .get(&doc_key)
                .map(|e| &e.meta),
            &meta,
        ) {
            return Err(format!("rejected: {e}").into());
        }
        let accepted = self
            .uploads
            .lock()
            .map_err(|_| "upload registry poisoned")?
            .accept(
                sid,
                &doc_key,
                meta,
                paras,
                part,
                parts,
                std::time::Instant::now(),
            )?;
        let (meta, paras) = match accepted {
            Accepted::Waiting { received, parts } => {
                return Ok(
                    json!({"doc_key":doc_key,"indexed":false,"received":received,"parts":parts}),
                );
            }
            Accepted::Complete { meta, paras } => (meta, paras),
        };
        let paras = merge_paras(paras)?;
        let (sents, spans) = sentences(&paras);
        let mut guard = store.lock().map_err(|_| "store poisoned")?;
        let s = &mut *guard;
        if let Err(e) = check_replace(s.table.get(&doc_key).map(|e| &e.meta), &meta) {
            return Err(format!("rejected: {e}").into());
        }
        let id = s.table.id_for(&doc_key);
        let n = sents.len();
        let file_type = std::path::Path::new(&meta.path)
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|ext| !ext.is_empty());
        let index_meta = kfind_core::DocumentMeta {
            path: Some(meta.path.clone()),
            file_type,
        };
        let generation = self.write(sid, s, |w| {
            w.add_document_with_meta(id, meta.date, &index_meta, &sents)
        })?;
        s.table.put(&doc_key, id, meta, spans)?;
        Ok(
            json!({"doc_key":doc_key,"indexed":true,"doc_id":id,"sentences":n,"generation":generation}),
        )
    }
    fn remove(&self, sid: &str, doc_keys: &[String]) -> Result<Value> {
        if doc_keys.len() > 1000 {
            return Err("too many doc_keys (max 1000)".into());
        }
        let Some(store) = self.store(sid, false)? else {
            return Ok(json!({"removed":0,"missing":doc_keys.len()}));
        };
        let mut guard = store.lock().map_err(|_| "store poisoned")?;
        let s = &mut *guard;
        let mut ids: Vec<(&str, u64)> = doc_keys
            .iter()
            .filter_map(|k| s.table.get(k).map(|e| (k.as_str(), e.id)))
            .collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(json!({"removed":0,"missing":doc_keys.len()}));
        }
        let generation = self.write(sid, s, |w| {
            ids.iter()
                .try_for_each(|(_, id)| w.delete_document(*id).map(|_| ()))
        })?;
        for (k, _) in &ids {
            s.table.remove(k)?;
        }
        Ok(json!({"removed":ids.len(),"missing":doc_keys.len()-ids.len(),"generation":generation}))
    }
    /// 위계 또는 메타를 다시 보내야 하는 문서(열쇠 순서). 요청의 meta_rule은 호환용으로 무시한다.
    fn stale(
        &self,
        sid: &str,
        scope: Option<&str>,
        level_rule: u32,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Value> {
        if !(1..=10000).contains(&limit) {
            return Err("limit must be 1..10000".into());
        }
        let wants = scope_wants(scope, None)?;
        let Some(store) = self.store(sid, false)? else {
            return Ok(json!({"doc_keys":[],"more":false}));
        };
        let s = store.lock().map_err(|_| "store poisoned")?;
        let mut keys = Vec::new();
        let mut more = false;
        for (k, e) in s.table.iter_after(after) {
            if in_scope(wants.as_deref(), &e.meta.scopes)
                && (e.meta.level_src != LevelSrc::Py
                    || (level_rule != u32::MAX && e.meta.level_rule < level_rule)
                    || e.meta.meta_rule < META_RULE_VERSION)
            {
                if keys.len() == limit {
                    more = true;
                    break;
                }
                keys.push(k.to_owned());
            }
        }
        Ok(json!({"doc_keys":keys,"more":more}))
    }
    /// 쓰기 한 번: 바꾸고 커밋하고(조각이 많으면 합치기) 새 세대를 돌려준다. 실패하면 Writer를 버린다
    /// (디스크의 이전 세대는 그대로이고 다음 쓰기에서 다시 연다).
    fn write(
        &self,
        sid: &str,
        store: &mut Store,
        change: impl FnOnce(&mut Writer) -> kfind_core::Result<()>,
    ) -> Result<u64> {
        self.write_with(sid, store, true, false, change)
    }
    /// `merge` 가 거짓이면 조각이 많아도 합치지 않는다(본문 일꾼의 즉시 반영: 합치기는 쉴 때 [`Self::content_idle`]).
    /// `defer_topics`: 주제표 저장을 쉴 때로 미룬다(본문 일꾼). 앱의 `ingest` 는 예전처럼 커밋마다 저장한다.
    fn write_with(
        &self,
        sid: &str,
        store: &mut Store,
        merge: bool,
        defer_topics: bool,
        change: impl FnOnce(&mut Writer) -> kfind_core::Result<()>,
    ) -> Result<u64> {
        let result = (|| -> Result<u64> {
            let w = self.writer(sid, store)?;
            w.set_defer_topics(defer_topics);
            change(w)?;
            w.commit()?;
            // 즉시 반영이라도 조각이 너무 많아지면(상한의 4배) 합친다(질의가 느려지지 않게).
            let max = MergePolicy::default().max_segments;
            if (merge && w.num_segments() > max) || w.num_segments() > max * 4 {
                w.merge(&MergePolicy::default())?;
            }
            Ok(w.generation())
        })();
        if let Err(e) = &result {
            store.writer = None;
            self.note_error(&e.to_string());
        }
        result
    }
    fn status(&self, sid: &str) -> Result<Value> {
        let available = self.root.join(sid).is_dir();
        let (mut generation, mut sentences) = (0u64, 0u64);
        if available {
            let view = self.index(sid)?;
            let mut index = view.lock().map_err(|_| "user index poisoned")?;
            index.reload()?;
            (generation, sentences) = (index.generation(), index.num_sentences());
        }
        let (docs, counts) = match self.store(sid, false)? {
            Some(s) => {
                let s = s.lock().map_err(|_| "store poisoned")?;
                (s.table.len(), json!(s.table.level_rule_counts()))
            }
            None => (0, json!({})),
        };
        let last_error = self
            .last_error
            .lock()
            .map_err(|_| "status poisoned")?
            .clone();
        let uploads = self
            .uploads
            .lock()
            .map_err(|_| "upload registry poisoned")?
            .len();
        Ok(json!({
            "state":"ready","version":env!("CARGO_PKG_VERSION"),"sid":sid,"index_available":available,
            "mode":self.mode,"generation":generation,"docs":docs,"sentences":sentences,
            "format":kfind_core::FORMAT_VERSION,"fold_rule":kfind_core::FOLD_RULE_VERSION,"sentence_rule":kfind_core::SENTENCE_RULE_VERSION,
            "meta_rule":META_RULE_VERSION,
            "level_rule_counts":counts,"uploads":uploads,"last_error":last_error
        }))
    }
}
fn valid_sid(sid: &str) -> bool {
    sid.starts_with("S-1-")
        && sid.len() < 185
        && sid[4..]
            .split('-')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}
/// 해석 실패 응답. 오류 문구는 앞부분만 싣는다(요청 원문이 길게 되돌아가지 않게).
fn bad_request(e: &str) -> Value {
    let msg: String = e.chars().take(200).collect();
    json!({"ok":false,"error":format!("bad request: {msg}")})
}
pub async fn serve_client(mut pipe: NamedPipeServer, handler: Handler) -> Result<()> {
    let mut pid = 0;
    if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle().cast(), &mut pid) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let sid = process_sid(pid)?;
    let operation = async {
        let size = pipe.read_u32_le().await? as usize;
        if size > MAX_REQUEST {
            return Err("request exceeds 64KB".into());
        }
        let mut bytes = vec![0; size];
        pipe.read_exact(&mut bytes).await?;
        let response = match decode(&bytes) {
            // 해석 못 하는 요청도 연결을 끊지 않고 오류 응답을 돌려준다(MG3).
            Err(e) => bad_request(&e.to_string()),
            Ok(request) => {
                tokio::task::spawn_blocking(move || {
                    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        handler.handle(&sid, request)
                    })) {
                        Ok(Ok(value)) => json!({"ok":true,"result":value}),
                        Ok(Err(e)) => json!({"ok":false,"error":e.to_string()}),
                        Err(_) => json!({"ok":false,"error":"query panic isolated"}),
                    }
                })
                .await?
            }
        };
        let bytes = serde_json::to_vec(&response)?;
        pipe.write_u32_le(bytes.len() as u32).await?;
        pipe.write_all(&bytes).await?;
        Ok(())
    };
    tokio::time::timeout(Duration::from_secs(10), operation).await?
}
pub async fn run(
    name: &str,
    root: PathBuf,
    stop: tokio::sync::watch::Receiver<bool>,
) -> Result<()> {
    let pipe = create(name, true)?;
    run_bound(pipe, name, root, stop).await
}
pub async fn run_bound(
    pipe: NamedPipeServer,
    name: &str,
    root: PathBuf,
    stop: tokio::sync::watch::Receiver<bool>,
) -> Result<()> {
    run_bound_mode(pipe, name, root, stop, "user").await
}
/// `mode`(`service`·`user`)는 `status` 응답에 실린다.
pub async fn run_bound_mode(
    pipe: NamedPipeServer,
    name: &str,
    root: PathBuf,
    stop: tokio::sync::watch::Receiver<bool>,
    mode: &'static str,
) -> Result<()> {
    run_bound_mode_with(pipe, name, root, stop, mode, Vec::new(), None).await
}

/// 사용자 모드(`--user`)로 서버를 돌린다. 서비스 없이도 파일명 검색이 되도록 시작하자마자 `auto_roots`
/// (바탕 화면·문서·다운로드 등)로 파일명 색인을 스스로 만든다. 비어 있으면 만들지 않는다.
pub async fn run_user(
    name: &str,
    root: PathBuf,
    stop: tokio::sync::watch::Receiver<bool>,
    auto_roots: Vec<String>,
) -> Result<()> {
    run_user_with_content(name, root, stop, auto_roots, None).await
}

/// MONGSPLIT2: 사용자 모드 + 본문 일꾼 등록 폴더. `content_roots` 가 Some 이면 이 사용자의 등록 폴더를 그것으로 정한다
/// (None 이면 저장된 등록 폴더, 그것도 없고 `auto_roots` 가 있으면 그 폴더들).
pub async fn run_user_with_content(
    name: &str,
    root: PathBuf,
    stop: tokio::sync::watch::Receiver<bool>,
    auto_roots: Vec<String>,
    content_roots: Option<Vec<String>>,
) -> Result<()> {
    let pipe = create(name, true)?;
    run_bound_mode_with(pipe, name, root, stop, "user", auto_roots, content_roots).await
}

async fn run_bound_mode_with(
    mut pipe: NamedPipeServer,
    name: &str,
    root: PathBuf,
    mut stop: tokio::sync::watch::Receiver<bool>,
    mode: &'static str,
    auto_roots: Vec<String>,
    content_roots: Option<Vec<String>>,
) -> Result<()> {
    let handler = Handler::with_mode(root, mode);
    // 본문 일꾼: 시작 인자로 준 폴더, 아니면 저장된 폴더, 처음이면 자동 폴더(실제 사용자 폴더 금지 환경에서는 없음).
    let initial = match (mode, content_roots) {
        ("user", Some(roots)) => vec![(current_sid()?, crate::content::validate_roots(&roots, None)?)],
        ("user", None) if !auto_roots.is_empty() => {
            let sid = current_sid()?;
            if handler.root().join(&sid).join(crate::content::ROOTS_FILE).is_file() {
                Vec::new()
            } else {
                vec![(sid, auto_roots.clone())]
            }
        }
        _ => Vec::new(),
    };
    if let Err(e) = handler.start_content(initial) {
        handler.note_error(&format!("content worker: {e}"));
    }
    if mode == "service" {
        // 서비스는 시작하자마자 드라이브 전체 이름 색인을 만든다(그동안 names_query는 상태를 알려 줌).
        if let Err(e) = handler.names().build(None) {
            handler.note_error(&e.to_string());
        }
    } else if mode == "user" && !auto_roots.is_empty() {
        // 서비스가 없는 PC: 사용자 모드는 폴더 목록을 받아야만 만들므로 기본 폴더로 스스로 시작한다.
        if let Err(e) = handler.names().build(Some(auto_roots)) {
            handler.note_error(&e.to_string());
        }
    }
    let permits = Arc::new(tokio::sync::Semaphore::new(32));
    let mut clients = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            _=stop.changed()=>break,
            result=pipe.connect()=> {
                result?; let next=create(name,false)?; let connected=std::mem::replace(&mut pipe,next);
                if let Ok(permit)=permits.clone().try_acquire_owned() { let handler=handler.clone(); clients.spawn(async move { let _permit=permit; let _=serve_client(connected,handler).await; }); }
            }
            Some(_)=clients.join_next(), if !clients.is_empty()=>{}
        }
    }
    clients.abort_all();
    while clients.join_next().await.is_some() {}
    handler.names().shutdown();
    handler.content().shutdown();
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protocol_limits() {
        assert!(decode(&vec![b' '; MAX_REQUEST + 1]).is_err());
        let prefix = br#"{"command":"query","id":1,"text":""#;
        let suffix = br#""}"#;
        let mut boundary = prefix.to_vec();
        boundary.extend(vec![b'a'; MAX_REQUEST - prefix.len() - suffix.len()]);
        boundary.extend(suffix);
        assert_eq!(boundary.len(), MAX_REQUEST);
        assert!(decode(&boundary).is_ok());
        assert!(decode(br#"{"command":"status","sid":"S-1-5-18"}"#).is_err());
        assert!(decode(br#"{"command":"unknown"}"#).is_err());
        assert!(decode(br#"{"command":"status"}"#).is_ok());
    }
    #[test]
    fn rejects_path_in_sid() {
        for s in ["../x", "S-1-5/../../x", "S-1--5"] {
            assert!(!valid_sid(s));
        }
        assert!(valid_sid("S-1-5-21-123"));
    }
    #[test]
    fn cancellation_is_sid_scoped() {
        let h = Handler::new(PathBuf::new());
        let flag = Arc::new(AtomicBool::new(false));
        h.active
            .lock()
            .unwrap()
            .insert(("S-1-5-18".into(), 1), flag.clone());
        h.handle("S-1-5-19", Request::Cancel { id: 1 }).unwrap();
        assert!(!flag.load(Ordering::Relaxed));
        h.handle("S-1-5-18", Request::Cancel { id: 1 }).unwrap();
        assert!(flag.load(Ordering::Relaxed));
    }
    #[test]
    fn missing_index_does_not_create_files() {
        let d = tempfile::tempdir().unwrap();
        let h = Handler::new(d.path().to_owned());
        assert!(
            h.handle(
                "S-1-5-18",
                Request::Query {
                    id: 1,
                    text: "예산".into(),
                    top: 20
                }
            )
            .is_err()
        );
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
        assert!(h.active.lock().unwrap().is_empty());
    }
    #[test]
    fn query_reloads_new_generation() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("S-1-5-18");
        let mut w = kfind_core::Writer::create(&dir, Default::default()).unwrap();
        let sentences = [kfind_core::Sentence {
            para: 0,
            level: 0,
            text: "예산 집행",
        }];
        w.add_document(1, 0, &sentences).unwrap();
        w.commit().unwrap();
        let h = Handler::new(d.path().to_owned());
        let query = || Request::Query {
            id: 1,
            text: "예산".into(),
            top: 20,
        };
        assert_eq!(h.handle("S-1-5-18", query()).unwrap()["total_docs"], 1);
        w.add_document(2, 0, &sentences).unwrap();
        w.commit().unwrap();
        assert_eq!(h.handle("S-1-5-18", query()).unwrap()["total_docs"], 2);
        assert!(h.handle("S-1-5-19", query()).is_err());
    }
    #[test]
    fn stale_format_index_is_rebuilt_on_first_query() {
        // 업데이트 직후 옛 형식 색인: 쓰기를 기다리지 않고 첫 질의에서 새로 만들어 오류 대신 빈 결과를 낸다.
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("S-1-5-18");
        let mut w = kfind_core::Writer::create(&dir, Default::default()).unwrap();
        w.add_document(1, 0, &[kfind_core::Sentence { para: 0, level: 0, text: "예산 집행" }]).unwrap();
        w.commit().unwrap();
        drop(w);
        let m = dir.join("MANIFEST.kfm");
        let mut b = std::fs::read(&m).unwrap();
        b[8..12].copy_from_slice(&(kfind_core::FORMAT_VERSION - 1).to_le_bytes());
        std::fs::write(&m, b).unwrap();
        assert!(is_stale(&dir));
        let h = Handler::new(d.path().to_owned());
        let r = h
            .handle("S-1-5-18", Request::Query { id: 1, text: "예산".into(), top: 20 })
            .unwrap();
        assert_eq!(r["total_docs"], 0);
        assert!(!is_stale(&dir));
    }
    #[tokio::test]
    async fn oversized_pipe_frame_is_rejected() {
        let d = tempfile::tempdir().unwrap();
        let name = format!(r"\\.\pipe\kfind-oversize-{}", std::process::id());
        let server = create(&name, true).unwrap();
        let h = Handler::new(d.path().to_owned());
        let task = tokio::spawn(async move {
            server.connect().await.unwrap();
            serve_client(server, h).await
        });
        let mut client = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(&name)
            .unwrap();
        client.write_u32_le((MAX_REQUEST + 1) as u32).await.unwrap();
        assert!(task.await.unwrap().is_err());
    }
    #[tokio::test]
    async fn accept_loop_stops_without_a_client() {
        let d = tempfile::tempdir().unwrap();
        let name = format!(r"\\.\pipe\kfind-stop-{}", std::process::id());
        let server = create(&name, true).unwrap();
        let (send, recv) = tokio::sync::watch::channel(false);
        send.send(true).unwrap();
        tokio::time::timeout(
            Duration::from_secs(1),
            run_bound(server, &name, d.path().to_owned(), recv),
        )
        .await
        .unwrap()
        .unwrap();
    }
    #[tokio::test]
    async fn real_pipe_query_status_cancel() {
        let d = tempfile::tempdir().unwrap();
        let sid = current_sid().unwrap();
        let dir = d.path().join(&sid);
        let mut w = kfind_core::Writer::create(&dir, Default::default()).unwrap();
        w.add_document(
            42,
            0,
            &[kfind_core::Sentence {
                para: 1,
                level: 0,
                text: "예산 집행 계획",
            }],
        )
        .unwrap();
        w.commit().unwrap();
        drop(w);
        let name = format!(r"\\.\pipe\kfind-test-{}-{}", std::process::id(), sid);
        let handler = Handler::new(d.path().to_owned());
        for req in [
            json!({"command":"query","id":1,"text":"예산","top":20}),
            json!({"command":"status"}),
            json!({"command":"cancel","id":1}),
        ] {
            let server = create(&name, true).unwrap();
            let h = handler.clone();
            let task = tokio::spawn(async move {
                server.connect().await.unwrap();
                serve_client(server, h).await.unwrap();
            });
            let mut client = tokio::net::windows::named_pipe::ClientOptions::new()
                .open(&name)
                .unwrap();
            let bytes = serde_json::to_vec(&req).unwrap();
            client.write_u32_le(bytes.len() as u32).await.unwrap();
            client.write_all(&bytes).await.unwrap();
            let n = client.read_u32_le().await.unwrap();
            let mut bytes = vec![0; n as usize];
            client.read_exact(&mut bytes).await.unwrap();
            let response: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(response["ok"], true);
            if req["command"] == "query" {
                assert_eq!(response["result"]["hits"][0]["doc_id"], 42);
            }
            task.await.unwrap();
        }
    }
    async fn pipe_roundtrip(handler: &Handler, name: &str, body: &[u8]) -> Value {
        let server = create(name, true).unwrap();
        let h = handler.clone();
        let task = tokio::spawn(async move {
            server.connect().await.unwrap();
            serve_client(server, h).await
        });
        let mut client = tokio::net::windows::named_pipe::ClientOptions::new()
            .open(name)
            .unwrap();
        client.write_u32_le(body.len() as u32).await.unwrap();
        client.write_all(body).await.unwrap();
        let n = client.read_u32_le().await.unwrap();
        let mut bytes = vec![0; n as usize];
        client.read_exact(&mut bytes).await.unwrap();
        task.await.unwrap().unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
    #[tokio::test]
    async fn undecodable_request_gets_error_response() {
        let d = tempfile::tempdir().unwrap();
        let name = format!(r"\\.\pipe\kfind-badreq-{}", std::process::id());
        let handler = Handler::new(d.path().to_owned());
        for body in [
            &br#"{"command":"status","id":7}"#[..],
            br#"{"command":"names_status","id":7}"#,
            br#"{"command":"names_build","id":7}"#,
            br#"{"command":"no_such"}"#,
            br#"not json"#,
            b"\xff\xfe",
        ] {
            let r = pipe_roundtrip(&handler, &name, body).await;
            assert_eq!(r["ok"], false, "{r}");
            assert!(r["error"].as_str().unwrap().starts_with("bad request:"), "{r}");
        }
        // 같은 처리기로 정상 요청은 계속 된다.
        let r = pipe_roundtrip(&handler, &name, br#"{"command":"status"}"#).await;
        assert_eq!(r["ok"], true, "{r}");
    }
    #[test]
    fn bad_request_message_is_bounded() {
        let r = bad_request(&"x".repeat(5000));
        assert!(r["error"].as_str().unwrap().len() < 220);
    }
    // ---- KFS1: ingest·remove·stale·count, 문서 표, query 응답의 path·문장 위치 ----
    const SID: &str = "S-1-5-21-7";
    fn req(v: Value) -> Request {
        decode(&serde_json::to_vec(&v).unwrap()).unwrap()
    }
    fn ingest(
        h: &Handler,
        key: &str,
        path: &str,
        scopes: &[&str],
        src: &str,
        mtime: i64,
        paras: Value,
    ) -> Result<Value> {
        h.handle(
            SID,
            req(json!({"command":"ingest","doc_key":key,"path":path,"size":10,"mtime":mtime,"date":mtime,"ref_date":"2026-11-13",
                "scopes":scopes,"level_src":src,"level_rule":4,"paras":paras})),
        )
    }
    fn query(h: &Handler, text: &str, extra: Value) -> Value {
        let mut v = json!({"command":"query","id":1,"text":text,"top":20});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        h.handle(SID, req(v)).unwrap()
    }
    fn count(h: &Handler, text: &str, extra: Value) -> Value {
        let mut v = json!({"command":"count","id":2,"text":text});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        h.handle(SID, req(v)).unwrap()
    }
    fn keys(r: &Value) -> Vec<String> {
        r["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["doc_key"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn ingest_then_query_returns_path_and_sentence_positions() {
        let d = tempfile::tempdir().unwrap();
        let h = Handler::new(d.path().to_owned());
        let r = ingest(
            &h,
            "k1",
            r"D:\자료\예산.hwp",
            &["tm"],
            "py",
            1,
            json!([
                {"p":0,"lv":0,"t":"※"},
                {"p":3,"lv":8,"t":"사업 개요. 예산을 집행한다.\n※ - -\n예산 집행 결과"}
            ]),
        )
        .unwrap();
        assert_eq!(r["indexed"], true);
        assert_eq!(r["sentences"], 3, "symbol-only sentences are not indexed");
        let q = query(&h, "예산 집행", json!({"refs":5}));
        assert_eq!(q["total_docs"], 1);
        let hit = &q["hits"][0];
        assert_eq!(hit["doc_key"], "k1");
        assert_eq!(hit["path"], r"D:\자료\예산.hwp");
        assert_eq!(hit["date"], 1);
        let text = "사업 개요. 예산을 집행한다.\n※ - -\n예산 집행 결과";
        let got: Vec<(u64, u64, String)> = hit["sentences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                let (a, n) = (s["start"].as_u64().unwrap(), s["len"].as_u64().unwrap());
                (
                    s["ord"].as_u64().unwrap(),
                    s["para"].as_u64().unwrap(),
                    text.chars().skip(a as usize).take(n as usize).collect(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (1, 3, "예산을 집행한다.".to_owned()),
                (2, 3, "예산 집행 결과".to_owned())
            ]
        );
        assert_eq!(q["words"][0]["text"], "예산");
        assert!(q["ms"].as_f64().unwrap() >= 0.0);
        // 다시 넣으면 같은 ID로 바뀐다.
        let r2 = ingest(
            &h,
            "k1",
            r"D:\자료\예산.hwp",
            &["tm"],
            "py",
            2,
            json!([{"p":0,"lv":0,"t":"결산 보고"}]),
        )
        .unwrap();
        assert_eq!(r2["doc_id"], r["doc_id"]);
        assert_eq!(query(&h, "예산", json!({}))["total_docs"], 0);
        assert_eq!(query(&h, "결산", json!({}))["total_docs"], 1);
    }

    #[test]
    fn ingest_indexes_file_type_and_folder_metadata() {
        let d = tempfile::tempdir().unwrap();
        let h = Handler::new(d.path().to_owned());
        let p = json!([{"p":0,"lv":8,"t":"예산 집행"}]);
        ingest(&h, "txt", r"D:\자료\보고서.txt", &["tm"], "py", 1, p.clone()).unwrap();
        ingest(&h, "pdf", r"D:\자료\하위\보고서.pdf", &["tm"], "py", 2, p).unwrap();
        assert_eq!(keys(&query(&h, "예산", json!({"filters":{"ext":["txt"]}}))), ["txt"]);
        let mut in_folder = keys(&query(&h, "예산", json!({"filters":{"path":["자료"]}})));
        in_folder.sort();
        assert_eq!(in_folder, ["pdf", "txt"]);
        assert_eq!(keys(&query(&h, "예산", json!({"filters":{"path":["하위"]}}))), ["pdf"]);
    }

    #[test]
    fn scopes_sources_and_filters_limit_query_and_count_alike() {
        let d = tempfile::tempdir().unwrap();
        let h = Handler::new(d.path().to_owned());
        let p = |t: &str| json!([{"p":0,"lv":8,"t":t}]);
        ingest(
            &h,
            "a",
            r"C:\x\a.hwp",
            &["tm", "box:1"],
            "py",
            1,
            p("예산 집행 계획"),
        )
        .unwrap();
        ingest(
            &h,
            "b",
            r"C:\y\b.docx",
            &["tm"],
            "py",
            2,
            p("예산 집행 보고"),
        )
        .unwrap();
        ingest(&h, "m", "", &["nb:5:src:7"], "py", 3, p("예산 집행 메모")).unwrap();
        ingest(
            &h,
            "n",
            "",
            &["nb:50:src:7"],
            "py",
            4,
            p("예산 집행 다른 노트"),
        )
        .unwrap();
        let cases = [
            (json!({}), vec!["n", "m", "b", "a"]),
            (json!({"scope":"tm"}), vec!["b", "a"]),
            (json!({"scope":"box:1"}), vec!["a"]),
            (json!({"scope":"box:2"}), vec![]),
            (json!({"scope":"nb:5"}), vec!["m"]),
            (json!({"scope":"nb:5","sources":["7"]}), vec!["m"]),
            (json!({"scope":"nb:5","sources":["8"]}), vec![]),
            (json!({"scope":"tm","filters":{"ext":["docx"]}}), vec!["b"]),
            (json!({"filters":{"path":["\\x\\"]}}), vec!["a"]),
            (
                json!({"scope":"tm","filters":{"exclude":["보고"]}}),
                vec!["a"],
            ),
            (json!({"filters":{"phrases":["집행 계획"]}}), vec!["a"]),
            (json!({"filters":{"after":"2027"}}), vec![]),
        ];
        for (extra, want) in cases {
            let q = query(&h, "예산", extra.clone());
            assert_eq!(keys(&q), want, "{extra}");
            let c = count(&h, "예산", extra.clone());
            assert_eq!(c["total_docs"], want.len(), "{extra}");
            assert_eq!(c["total_sentences"], q["total_sentences"], "{extra}");
        }
        assert!(
            h.handle(
                SID,
                req(json!({"command":"query","id":1,"text":"예산","sources":["7"]}))
            )
            .is_err(),
            "sources without scope"
        );
        assert!(
            h.handle(
                SID,
                req(json!({"command":"query","id":1,"text":"예산","scope":"a b"}))
            )
            .is_err()
        );
        assert!(
            h.handle(
                SID,
                req(json!({"command":"query","id":1,"text":"예산","split":"x"}))
            )
            .is_err()
        );
        assert!(
            h.handle(
                SID,
                req(json!({"command":"query","id":1,"text":"예산","refs":101}))
            )
            .is_err()
        );
        assert!(decode(br#"{"command":"query","id":1,"text":"a","filters":{"near":2}}"#).is_err());
    }

    #[test]
    fn level_source_transitions_through_the_handler() {
        let d = tempfile::tempdir().unwrap();
        let h = Handler::new(d.path().to_owned());
        let p = json!([{"p":0,"lv":1,"t":"예산 집행"}]);
        ingest(&h, "k", "a.txt", &["tm"], "rs", 1, p.clone()).unwrap();
        ingest(&h, "k", "a.txt", &["tm"], "py", 1, p.clone()).unwrap();
        let e = ingest(&h, "k", "a.txt", &["tm"], "rs", 1, p.clone()).unwrap_err();
        assert!(e.to_string().starts_with("rejected:"), "{e}");
        // 거절된 쓰기는 색인·문서 표를 바꾸지 않는다.
        assert_eq!(
            h.handle(SID, Request::Status {}).unwrap()["level_rule_counts"],
            json!({"py4":1})
        );
        // 파일이 바뀌었으면(수정 시각이 다름) rs가 들어간다.
        ingest(&h, "k", "a.txt", &["tm"], "rs", 2, p).unwrap();
        assert_eq!(
            h.handle(SID, Request::Status {}).unwrap()["level_rule_counts"],
            json!({"rs":1})
        );
    }

    #[test]
    fn stale_pages_and_remove_hides_documents() {
        let d = tempfile::tempdir().unwrap();
        let h = Handler::new(d.path().to_owned());
        let p = json!([{"p":0,"lv":8,"t":"예산 집행"}]);
        for (k, src, scope) in [
            ("a", "py", "tm"),
            ("b", "rs", "tm"),
            ("c", "rs", "tm"),
            ("d", "rs", "box:1"),
            ("e", "py", "tm"),
        ] {
            ingest(&h, k, "", &[scope], src, 1, p.clone()).unwrap();
        }
        let stale = |extra: Value| {
            let mut v = json!({"command":"stale","level_rule":4});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            h.handle(SID, req(v)).unwrap()
        };
        assert_eq!(
            stale(json!({})),
            json!({"doc_keys":["b","c","d"],"more":false})
        );
        assert_eq!(
            stale(json!({"scope":"tm","limit":1})),
            json!({"doc_keys":["b"],"more":true})
        );
        assert_eq!(
            stale(json!({"scope":"tm","limit":1,"after":"b"})),
            json!({"doc_keys":["c"],"more":false})
        );
        // 규칙 판이 올라가면 py 문서도 낡았다.
        assert_eq!(
            stale(json!({"scope":"tm","level_rule":5}))["doc_keys"],
            json!(["a", "b", "c", "e"])
        );
        let r = h
            .handle(
                SID,
                req(json!({"command":"remove","doc_keys":["a","b","zz","a"]})),
            )
            .unwrap();
        assert_eq!(
            (r["removed"].as_u64(), r["missing"].as_u64()),
            (Some(2), Some(2))
        );
        assert_eq!(keys(&query(&h, "예산", json!({}))), ["c", "d", "e"]);
        assert_eq!(stale(json!({}))["doc_keys"], json!(["c", "d"]));
        let s = h.handle(SID, Request::Status {}).unwrap();
        assert_eq!(
            (s["docs"].as_u64(), s["sentences"].as_u64()),
            (Some(3), Some(3))
        );
        // 새 Handler(서비스 다시 시작)도 같은 표를 읽는다.
        drop(h);
        let h2 = Handler::new(d.path().to_owned());
        assert_eq!(keys(&query(&h2, "예산", json!({"scope":"tm"}))), ["c", "e"]);
    }

    #[test]
    fn old_documents_are_stale_until_meta_rule_is_current() {
        let d = tempfile::tempdir().unwrap();
        let h = Handler::new(d.path().to_owned());
        ingest(&h, "old", "a.txt", &["tm"], "py", 1, json!([{"p":0,"lv":8,"t":"예산"}])).unwrap();
        let stale = || req(json!({"command":"stale","scope":"tm","level_rule":u32::MAX,"meta_rule":0}));
        ingest(&h, "old", "a.txt", &["tm"], "py", 1, json!([{"p":0,"lv":8,"t":"예산"}])).unwrap();
        let table = d.path().join(SID).join("doctable.jsonl");
        let saved = std::fs::read_to_string(&table).unwrap();
        let old_saved = saved.replace(&format!(",\"meta_rule\":{META_RULE_VERSION}"), "");
        assert_ne!(saved, old_saved, "test fixture must represent a pre-meta_rule table");
        std::fs::write(&table, old_saved).unwrap();
        drop(h);
        let h = Handler::new(d.path().to_owned());
        assert_eq!(h.handle(SID, stale()).unwrap()["doc_keys"], json!(["old"]));
        ingest(&h, "old", "a.txt", &["tm"], "py", 1, json!([{"p":0,"lv":8,"t":"예산"}])).unwrap();
        assert_eq!(h.handle(SID, stale()).unwrap()["doc_keys"], json!([]));
        drop(h);
        let h = Handler::new(d.path().to_owned());
        assert_eq!(h.handle(SID, stale()).unwrap()["doc_keys"], json!([]));
    }

    #[test]
    fn parts_are_assembled_across_requests() {
        let d = tempfile::tempdir().unwrap();
        let h = Handler::new(d.path().to_owned());
        let part = |i: u32, paras: Value| {
            h.handle(
                SID,
                req(json!({"command":"ingest","doc_key":"big","path":"big.txt","size":9,"mtime":1,"date":1,"scopes":["tm"],
                    "level_src":"py","level_rule":4,"paras":paras,"part":i,"parts":3})),
            )
        };
        assert_eq!(
            part(0, json!([{"p":0,"lv":8,"t":"예산 집"}])).unwrap()["received"],
            1
        );
        assert_eq!(
            query(&h, "예산", json!({}))["total_docs"],
            0,
            "not visible until the last part"
        );
        assert_eq!(
            part(
                1,
                json!([{"p":0,"lv":8,"t":"행 계획"}, {"p":1,"lv":8,"t":"둘째"}])
            )
            .unwrap()["indexed"],
            false
        );
        assert_eq!(h.handle(SID, Request::Status {}).unwrap()["uploads"], 1);
        let r = part(2, json!([{"p":2,"lv":8,"t":"셋째 문단"}])).unwrap();
        assert_eq!(
            (r["indexed"].as_bool(), r["sentences"].as_u64()),
            (Some(true), Some(3))
        );
        let q = query(&h, "예산집행", json!({}));
        assert_eq!(q["hits"][0]["sentences"][0]["start"], 0);
        assert_eq!(q["hits"][0]["sentences"][0]["len"], 8);
        assert!(part(2, json!([])).is_err(), "part without part 0");
    }
}

/// 색인 형식·규칙 판이 이 엔진과 다른지(업데이트 직후 옛 색인). 그 밖의 열기 오류는 여기서 판단하지 않는다.
fn is_stale(dir: &std::path::Path) -> bool {
    matches!(
        Index::open(dir),
        Err(kfind_core::Error::FormatVersion { .. } | kfind_core::Error::RuleVersion { .. })
    )
}
