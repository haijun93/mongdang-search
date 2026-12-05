//! 순회 원천 볼륨의 갱신(RTWATCH1): 감시 알림·다시 훑기를 색인 변경(`Op`)으로 바꾼다.
//!
//! 순회 원천의 레코드 번호는 순회 순서일 뿐이라, 경로 → 레코드 번호를 찾는 표를 따로 든다.
//! 알림 내용을 그대로 믿지 않고 **지금 디스크에 있는 것**을 확인해 맞춘다(알림이 늦게·겹쳐 와도 결과가 같다).
//! 재분석 지점(정션·심볼 링크) 폴더는 순회와 같이 이름만 넣고 들어가지 않는다(순환 없음).
//! 파일 시스템은 색인 잠금 없이 읽고, 나온 `Op`만 잠깐 잠그고 반영한다.
//!
//! MONGSPLIT5 메모리: 표는 **이름을 따로 들지 않는다**. 레코드 번호로 바로 찾는 칸 배열(부모·이름 해시·첫 자식·
//! 형제 앞뒤, 항목당 20바이트)과 (부모, 이름 해시) → 레코드 번호 열린 주소 표(칸당 4바이트)만 둔다. 해시가 맞은
//! 후보는 색인(`NameSource`, 보통 `Names`)에 적힌 이름으로 확인하고, 아직 색인에 반영하지 않은 이번 묶음의 새
//! 이름은 `pending` 에서 확인한다 — 해시 충돌에도 결과가 정확하다. 예전 표(폴더마다 이름 사본 해시 표)는 합성
//! 10만 항목에서 전용 메모리 약 9.8MB, 지금은 약 2.5MB.
use std::collections::{HashMap, HashSet};
use std::os::windows::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{
    ERROR_BAD_NETPATH, ERROR_FILE_NOT_FOUND, ERROR_INVALID_NAME, ERROR_PATH_NOT_FOUND,
    GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, WIN32_FIND_DATAW,
};

use crate::index::{NONE, Names, SIZE_UNKNOWN, flag};
use crate::source::attr;
use crate::watch::{Event, verbatim};

/// 색인에 반영할 변경 하나. 부모 폴더의 `Upsert`가 자식보다 먼저 온다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Upsert {
        rec: u64,
        parent: u64,
        name: String,
        attrs: u32,
        size: u64,
        mtime: i64,
    },
    Remove {
        rec: u64,
    },
}

impl Names {
    /// `Op` 하나를 반영한다. 바뀌었으면 true.
    pub fn apply_op(&mut self, vol: u16, op: &Op) -> bool {
        match op {
            Op::Upsert { rec, parent, name, attrs, size, mtime } => {
                self.upsert_meta(vol, *rec, *parent, name, *attrs, Some(*size), Some(*mtime))
            }
            Op::Remove { rec } => self.remove(vol, *rec),
        }
    }
}

/// 표가 이름을 확인할 때 묻는 곳: 레코드 `rec` 의 지금 이름이 `key`(소문자꼴)와 같은가. 모르면 None.
pub trait NameSource {
    fn same_name(&self, vol: u16, rec: u64, key: &str) -> Option<bool>;
}

impl NameSource for Names {
    fn same_name(&self, vol: u16, rec: u64, key: &str) -> Option<bool> {
        let idx = self.volumes().get(vol as usize)?.recmap.get(rec as usize)?;
        let v = self.view();
        if idx == NONE || !v.is_live(idx) {
            return None;
        }
        Some(lower(v.name_of(idx)).eq(key.chars()))
    }
}

/// 서비스가 드는 색인(읽기 잠금은 확인 한 번 동안만 쥔다).
impl NameSource for std::sync::RwLock<Option<Names>> {
    fn same_name(&self, vol: u16, rec: u64, key: &str) -> Option<bool> {
        self.read().ok()?.as_ref()?.same_name(vol, rec, key)
    }
}

#[derive(Debug, Clone, Copy)]
struct Node {
    rec: u64,
    /// 들어가 볼 수 있는 폴더(재분석 지점 아님).
    dir: bool,
}

struct Meta {
    name: String,
    attrs: u32,
    size: u64,
    mtime: i64,
}

impl Meta {
    fn walkable(&self) -> bool {
        self.attrs & attr::DIRECTORY != 0 && self.attrs & attr::REPARSE_POINT == 0
    }
}

/// 디스크의 그 항목(실제 저장된 이름 포함). `Ok(None)` = 없음, `Err` = 알 수 없음(권한 등: 옛 값을 둔다).
fn stat(path: &str) -> Result<Option<Meta>, ()> {
    let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
    let mut d: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let h = unsafe {
        FindFirstFileExW(
            wide.as_ptr(),
            FindExInfoBasic,
            &mut d as *mut _ as *mut _,
            FindExSearchNameMatch,
            std::ptr::null(),
            0,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return match unsafe { GetLastError() } {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_NAME => Ok(None),
            _ => Err(()),
        };
    }
    unsafe { FindClose(h) };
    let l = d.cFileName.iter().position(|&c| c == 0).unwrap_or(d.cFileName.len());
    let attrs = d.dwFileAttributes;
    Ok(Some(Meta {
        name: String::from_utf16_lossy(&d.cFileName[..l]),
        attrs,
        size: if attrs & attr::DIRECTORY != 0 {
            SIZE_UNKNOWN
        } else {
            ((d.nFileSizeHigh as u64) << 32) | d.nFileSizeLow as u64
        },
        mtime: ((d.ftLastWriteTime.dwHighDateTime as i64) << 32) | d.ftLastWriteTime.dwLowDateTime as i64,
    }))
}

/// 대소문자 무시 비교꼴(글자마다 소문자). 할당 없이 비교할 수 있게 글자 단위로 정한다.
fn lower(name: &str) -> impl Iterator<Item = char> + '_ {
    name.chars().flat_map(char::to_lowercase)
}

fn key(name: &str) -> String {
    lower(name).collect()
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

fn join(base: &str, name: &str) -> String {
    if base.ends_with('\\') {
        format!("{base}{name}")
    } else {
        format!("{base}\\{name}")
    }
}

/// 알림 묶음 하나를 처리한 결과.
#[derive(Debug, Default)]
pub struct Applied {
    pub ops: Vec<Op>,
    /// 알림만으로는 맞출 수 없는 것이 있다(짧은 이름 등): 뿌리를 다시 훑어야 한다.
    pub rescan: bool,
}

const NIL: u32 = u32::MAX;
/// `Slot::tag`: 쓰는 칸 · 들어갈 수 있는 폴더 · 이름 해시(30비트).
const USED: u32 = 1 << 31;
const DIR: u32 = 1 << 30;
const HASH: u32 = DIR - 1;

/// 레코드 번호 하나의 칸(20바이트). 자식은 형제 앞뒤 고리로 잇는다(지우기·옮기기가 O(1)).
#[derive(Debug, Clone, Copy)]
struct Slot {
    parent: u32,
    tag: u32,
    first: u32,
    next: u32,
    prev: u32,
}

const EMPTY: Slot = Slot { parent: NIL, tag: 0, first: NIL, next: NIL, prev: NIL };

#[cfg(test)]
thread_local! {
    /// 시험: 모든 이름의 해시를 같게(충돌만 나는 표에서도 결과가 정확한지).
    static COLLIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn name_hash(key: &str) -> u32 {
    #[cfg(test)]
    if COLLIDE.with(|c| c.get()) {
        return 7;
    }
    // FNV-1a 64 → 30비트. 충돌은 이름 확인으로 거르므로 품질만 적당하면 된다.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    ((h ^ (h >> 32)) as u32) & HASH
}

/// 순회 원천 볼륨 하나의 경로 표.
pub struct LiveTree {
    /// `\\?\` 꼴 뿌리 경로.
    root: String,
    root_rec: u64,
    vol: u16,
    /// 레코드 번호 → 칸.
    nodes: Vec<Slot>,
    /// (부모, 이름 해시) → 레코드 번호. 선형 탐사, 길이는 2의 거듭제곱(비면 0).
    table: Vec<u32>,
    /// 표에 든 항목 수(뿌리 제외).
    count: usize,
    next: u64,
    /// 지워져 다시 쓸 수 있는 번호(오래 돌아도 색인의 번호 표가 끝없이 커지지 않게).
    free: Vec<u32>,
    /// 이번 묶음에서 새로 붙인 이름(아직 색인에 반영 전). 다음 묶음 처음에 비운다.
    pending: HashMap<u32, Box<str>>,
}

impl LiveTree {
    /// 만든 직후(또는 `compact` 뒤)의 색인에서 볼륨 `vol`의 표를 만든다. `root`는 순회에 준 경로.
    pub fn from_names(names: &Names, vol: u16, root: &str) -> LiveTree {
        let v = names.view();
        let volume = &names.volumes()[vol as usize];
        let next = (volume.recmap.len() as u64).max(volume.root_rec + 1);
        let mut tree = LiveTree {
            root: verbatim(root),
            root_rec: volume.root_rec,
            vol,
            nodes: vec![EMPTY; next as usize],
            table: Vec::new(),
            count: 0,
            next,
            free: Vec::new(),
            pending: HashMap::new(),
        };
        tree.nodes[volume.root_rec as usize].tag = USED | DIR;
        let mut rec_of_idx = vec![u32::MAX; v.len()];
        let mut live = 0usize;
        for (rec, idx) in volume.recmap.iter().enumerate() {
            if idx != NONE && v.is_live(idx) {
                rec_of_idx[idx as usize] = rec as u32;
                live += 1;
            }
        }
        tree.grow_table(live);
        for (idx, &rec) in rec_of_idx.iter().enumerate() {
            if rec == u32::MAX || rec as u64 == volume.root_rec {
                continue;
            }
            let idx = idx as u32;
            let parent_rec = match v.parent_of(idx) {
                NONE => volume.root_rec as u32,
                p => rec_of_idx[p as usize],
            };
            if parent_rec == u32::MAX {
                continue;
            }
            let f = v.flags[idx as usize];
            let dir = f & flag::DIR != 0 && f & flag::REPARSE == 0;
            tree.attach(rec, parent_rec, name_hash(&key(v.name_of(idx))), dir);
        }
        tree.nodes.shrink_to_fit();
        tree
    }

    /// 표의 항목 수.
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 표가 쥔 힙 바이트(어림, 할당기 머리 제외).
    pub fn heap_bytes(&self) -> usize {
        self.nodes.capacity() * std::mem::size_of::<Slot>()
            + self.table.capacity() * 4
            + self.free.capacity() * 4
            + self.pending.capacity() * (std::mem::size_of::<(u32, Box<str>)>() + 1)
            + self.pending.values().map(|k| k.len()).sum::<usize>()
    }

    #[inline]
    fn ideal(&self, parent: u32, h: u32) -> usize {
        let x = (((parent as u64) << 32) | h as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (x >> (64 - self.table.len().trailing_zeros())) as usize
    }

    #[inline]
    fn ideal_of(&self, rec: u32) -> usize {
        let s = &self.nodes[rec as usize];
        self.ideal(s.parent, s.tag & HASH)
    }

    /// 항목 `want` 개가 들어가게 표를 키운다(채움 0.8 이하).
    fn grow_table(&mut self, want: usize) {
        if want * 5 < self.table.len() * 4 {
            return;
        }
        let mut cap = self.table.len().max(1024);
        while want * 5 >= cap * 4 {
            cap *= 2;
        }
        let old = std::mem::replace(&mut self.table, vec![NIL; cap]);
        for rec in old.into_iter().filter(|&r| r != NIL) {
            self.table_put(rec);
        }
    }

    fn table_put(&mut self, rec: u32) {
        let mask = self.table.len() - 1;
        let mut i = self.ideal_of(rec);
        while self.table[i] != NIL {
            i = (i + 1) & mask;
        }
        self.table[i] = rec;
    }

    /// 표에서 뺀다(뒤로 당겨 지우기: 묘비 없음).
    fn table_take(&mut self, rec: u32) {
        let mask = self.table.len() - 1;
        let mut i = self.ideal_of(rec);
        while self.table[i] != rec {
            if self.table[i] == NIL {
                return;
            }
            i = (i + 1) & mask;
        }
        let mut j = i;
        loop {
            j = (j + 1) & mask;
            let r = self.table[j];
            if r == NIL {
                break;
            }
            let k = self.ideal_of(r);
            // k 가 (i, j] 고리 구간 밖이면 i 로 당길 수 있다.
            let inside = if i <= j { i < k && k <= j } else { i < k || k <= j };
            if !inside {
                self.table[i] = r;
                i = j;
            }
        }
        self.table[i] = NIL;
    }

    fn ensure(&mut self, rec: u32) {
        let need = rec as usize + 1;
        if need > self.nodes.len() {
            if self.nodes.capacity() < need {
                let step = (self.nodes.len() / 32).max(1024);
                self.nodes.reserve_exact((need - self.nodes.len()).max(step));
            }
            self.nodes.resize(need, EMPTY);
        }
    }

    /// `rec` 를 `parent` 아래에 붙인다(자식 고리 `first` 는 그대로 둔다).
    fn attach(&mut self, rec: u32, parent: u32, h: u32, dir: bool) {
        self.ensure(rec.max(parent));
        let first = self.nodes[parent as usize].first;
        {
            let s = &mut self.nodes[rec as usize];
            s.parent = parent;
            s.tag = USED | if dir { DIR } else { 0 } | h;
            s.prev = NIL;
            s.next = first;
        }
        if first != NIL {
            self.nodes[first as usize].prev = rec;
        }
        self.nodes[parent as usize].first = rec;
        self.grow_table(self.count + 1);
        self.table_put(rec);
        self.count += 1;
    }

    /// 표와 부모의 자식 고리에서 뗀다(자식은 그대로 달려 있다).
    fn detach(&mut self, rec: u32) {
        self.table_take(rec);
        let Slot { parent, next, prev, .. } = self.nodes[rec as usize];
        if prev != NIL {
            self.nodes[prev as usize].next = next;
        } else if parent != NIL {
            self.nodes[parent as usize].first = next;
        }
        if next != NIL {
            self.nodes[next as usize].prev = prev;
        }
        let s = &mut self.nodes[rec as usize];
        s.next = NIL;
        s.prev = NIL;
        self.count -= 1;
    }

    fn children(&self, rec: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut c = self.nodes.get(rec as usize).map_or(NIL, |s| s.first);
        while c != NIL {
            out.push(c);
            c = self.nodes[c as usize].next;
        }
        out
    }

    /// `parent` 아래 이름 `key`(소문자꼴)의 항목.
    fn find(&self, src: &dyn NameSource, parent: u64, key: &str) -> Option<Node> {
        if self.table.is_empty() {
            return None;
        }
        let (parent, h) = (parent as u32, name_hash(key));
        let mask = self.table.len() - 1;
        let mut i = self.ideal(parent, h);
        loop {
            let r = self.table[i];
            if r == NIL {
                return None;
            }
            let s = &self.nodes[r as usize];
            if s.parent == parent && s.tag & HASH == h && self.verify(src, r, key) {
                return Some(Node { rec: r as u64, dir: s.tag & DIR != 0 });
            }
            i = (i + 1) & mask;
        }
    }

    fn verify(&self, src: &dyn NameSource, rec: u32, key: &str) -> bool {
        match self.pending.get(&rec) {
            Some(k) => **k == *key,
            // 색인이 모르는 번호(이름이 비어 거절된 항목 등)는 해시만으로 믿는다(예전 표와 같은 결과).
            None => src.same_name(self.vol, rec as u64, key).unwrap_or(true),
        }
    }

    /// `rec`(이미 뗀 것)과 그 아래 전부를 지운다.
    fn free_subtree(&mut self, rec: u32, ops: &mut Vec<Op>) {
        let mut stack = vec![rec];
        while let Some(n) = stack.pop() {
            ops.push(Op::Remove { rec: n as u64 });
            for c in self.children(n) {
                self.table_take(c);
                self.count -= 1;
                stack.push(c);
            }
            self.nodes[n as usize] = EMPTY;
            self.pending.remove(&n);
            // `Remove`가 뒤의 재사용 `Upsert`보다 먼저 반영되므로 바로 내놓아도 된다.
            self.free.push(n);
        }
    }

    /// `parent` 아래 `m`을 둔다(같은 이름이 있으면 번호를 이어 쓴다).
    fn set(&mut self, src: &dyn NameSource, parent: u64, m: &Meta, ops: &mut Vec<Op>) -> Node {
        let k = key(&m.name);
        let walkable = m.walkable();
        let node = match self.find(src, parent, &k) {
            Some(n) if n.dir == walkable => n,
            other => {
                if let Some(n) = other {
                    self.detach(n.rec as u32);
                    self.free_subtree(n.rec as u32, ops);
                }
                let rec = self.free.pop().unwrap_or_else(|| {
                    self.next += 1;
                    (self.next - 1) as u32
                });
                self.ensure(rec);
                self.nodes[rec as usize] = EMPTY;
                self.attach(rec, parent as u32, name_hash(&k), walkable);
                self.pending.insert(rec, k.into_boxed_str());
                Node { rec: rec as u64, dir: walkable }
            }
        };
        ops.push(Op::Upsert {
            rec: node.rec,
            parent,
            name: m.name.clone(),
            attrs: m.attrs,
            size: m.size,
            mtime: m.mtime,
        });
        node
    }

    /// 이름으로 항목과 그 아래 전부를 지운다.
    fn remove(&mut self, src: &dyn NameSource, parent: u64, k: &str, ops: &mut Vec<Op>) -> bool {
        let Some(node) = self.find(src, parent, k) else {
            return false;
        };
        self.detach(node.rec as u32);
        self.free_subtree(node.rec as u32, ops);
        true
    }

    /// 상대 경로의 폴더 번호와 그 전체 경로. 표에 없으면 `create`일 때 디스크를 보고 더한다.
    fn dir_of(&mut self, src: &dyn NameSource, parts: &[&str], create: bool, ops: &mut Vec<Op>) -> Option<(u64, String)> {
        let mut rec = self.root_rec;
        let mut path = self.root.clone();
        for part in parts {
            path = join(&path, part);
            let found = self.find(src, rec, &key(part));
            rec = match found {
                Some(n) if n.dir => n.rec,
                _ => {
                    let m = stat(&path).ok().flatten().filter(Meta::walkable)?;
                    // 알림의 이름이 짧은 이름(8.3)일 수 있어 실제 이름으로 한 번 더 찾는다.
                    match self.find(src, rec, &key(&m.name)) {
                        Some(n) if n.dir => n.rec,
                        _ if create => self.set(src, rec, &m, ops).rec,
                        _ => return None,
                    }
                }
            };
        }
        Some((rec, path))
    }

    /// 상대 경로 하나를 디스크 상태에 맞춘다. 새 폴더(`added`)는 아래까지 훑는다. 아래까지 훑었으면 true.
    fn reconcile(&mut self, src: &dyn NameSource, rel: &str, added: bool, out: &mut Applied, stop: &AtomicBool) -> bool {
        let mut parts: Vec<&str> = rel.split('\\').filter(|p| !p.is_empty()).collect();
        let Some(leaf) = parts.pop() else { return false };
        // 부모가 디스크에도 표에도 없으면 맞출 것이 없다(부모의 알림이 따로 온다).
        let Some((parent, base)) = self.dir_of(src, &parts, true, &mut out.ops) else {
            return false;
        };
        let path = join(&base, leaf);
        match stat(&path) {
            Ok(Some(m)) => {
                let node = self.set(src, parent, &m, &mut out.ops);
                if added && node.dir {
                    self.resync_dir(src, node.rec, join(&base, &m.name), &mut out.ops, stop);
                    return true;
                }
            }
            Ok(None) => {
                if !self.remove(src, parent, &key(leaf), &mut out.ops) && leaf.contains('~') {
                    out.rescan = true;
                }
            }
            Err(()) => {}
        }
        false
    }

    /// 같은 폴더 안 이름 바꾸기: 번호를 지켜 옮긴다(하위 폴더를 다시 훑지 않는다).
    fn rename(&mut self, src: &dyn NameSource, from: &str, to: &str, out: &mut Applied, stop: &AtomicBool) {
        let split = |rel: &str| {
            let mut parts: Vec<String> = rel.split('\\').filter(|p| !p.is_empty()).map(str::to_string).collect();
            let leaf = parts.pop().unwrap_or_default();
            (parts, leaf)
        };
        let (from_parts, from_leaf) = split(from);
        let (to_parts, to_leaf) = split(to);
        let old_parent = self.dir_of(src, &strs(&from_parts), false, &mut out.ops).map(|(r, _)| r);
        let node = old_parent.and_then(|p| self.find(src, p, &key(&from_leaf)));
        let Some(node) = node else {
            self.reconcile(src, to, true, out, stop);
            return;
        };
        self.detach(node.rec as u32);
        let Some((parent, base)) = self.dir_of(src, &strs(&to_parts), true, &mut out.ops) else {
            // 새 부모가 이미 사라짐: 옮긴 항목도 지운다.
            self.free_subtree(node.rec as u32, &mut out.ops);
            return;
        };
        let meta = stat(&join(&base, &to_leaf)).ok().flatten();
        let k = key(meta.as_ref().map_or(&to_leaf, |m| &m.name));
        self.remove(src, parent, &k, &mut out.ops);
        self.attach(node.rec as u32, parent as u32, name_hash(&k), node.dir);
        self.pending.insert(node.rec as u32, k.into_boxed_str());
        // 새 이름도 벌써 없으면(연달아 바꿈) 표만 옮기고 다음 알림에서 맞춘다.
        if let Some(m) = meta {
            self.set(src, parent, &m, &mut out.ops);
        }
    }

    /// 폴더 `rec` 아래를 디스크와 대조한다. 읽지 못하는 폴더는 옛 내용을 둔다.
    fn resync_dir(&mut self, src: &dyn NameSource, rec: u64, path: String, ops: &mut Vec<Op>, stop: &AtomicBool) {
        let mut stack = vec![(rec, path)];
        while let Some((rec, path)) = stack.pop() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let entries = match std::fs::read_dir(&path) {
                Ok(e) => Some(e),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(ERROR_BAD_NETPATH as i32) => None,
                Err(_) => continue,
            };
            let mut seen: HashSet<u32> = HashSet::new();
            let mut complete = true;
            for entry in entries.into_iter().flatten() {
                let Ok(entry) = entry else {
                    complete = false;
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(md) = entry.metadata() else {
                    // 속성을 못 읽은 항목은 옛 것을 둔다.
                    if let Some(n) = self.find(src, rec, &key(&name)) {
                        seen.insert(n.rec as u32);
                    }
                    continue;
                };
                let attrs = md.file_attributes();
                let m = Meta {
                    size: if attrs & attr::DIRECTORY != 0 { SIZE_UNKNOWN } else { md.file_size() },
                    mtime: md.last_write_time() as i64,
                    name,
                    attrs,
                };
                let node = self.set(src, rec, &m, ops);
                seen.insert(node.rec as u32);
                if node.dir {
                    stack.push((node.rec, join(&path, &m.name)));
                }
            }
            if complete {
                for g in self.children(rec as u32) {
                    if !seen.contains(&g) {
                        self.detach(g);
                        self.free_subtree(g, ops);
                    }
                }
            }
        }
    }

    /// 뿌리 전체를 대조한다(알림 넘침·감시 재개 뒤). 달라진 것만 색인에서 바뀐다.
    /// 앞 묶음의 `Op` 는 이미 색인에 반영했어야 한다(`src` 로 이름을 확인한다).
    pub fn resync(&mut self, src: &dyn NameSource, stop: &AtomicBool) -> Vec<Op> {
        self.pending.clear();
        let mut ops = Vec::new();
        self.resync_dir(src, self.root_rec, self.root.clone(), &mut ops, stop);
        ops
    }

    /// 감시 알림 묶음 반영. 모든 알림이 도착한 뒤 디스크를 보므로, 한 번 훑은 폴더 아래의 알림은 건너뛴다.
    /// 앞 묶음의 `Op` 는 이미 색인에 반영했어야 한다(`src` 로 이름을 확인한다).
    pub fn apply(&mut self, src: &dyn NameSource, events: &[Event], stop: &AtomicBool) -> Applied {
        self.pending.clear();
        let mut out = Applied::default();
        let mut synced: HashSet<String> = HashSet::new();
        // 이 묶음에서 이미 디스크를 확인한 경로(만들기 뒤의 '고침' 알림을 또 확인하지 않는다).
        let mut checked: HashSet<&str> = HashSet::new();
        let under = |synced: &HashSet<String>, rel: &str| {
            if synced.is_empty() {
                return false;
            }
            let rel = rel.to_lowercase();
            rel.match_indices('\\')
                .map(|(i, _)| &rel[..i])
                .chain([rel.as_str()])
                .any(|p| synced.contains(p))
        };
        for e in events {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            match e {
                Event::Added(p) => {
                    if !under(&synced, p) {
                        checked.insert(p);
                        if self.reconcile(src, p, true, &mut out, stop) {
                            synced.insert(p.to_lowercase());
                        }
                    }
                }
                Event::Removed(p) => {
                    if !under(&synced, p) {
                        self.reconcile(src, p, false, &mut out, stop);
                    }
                    // 같은 묶음에서 지웠다가 다시 쓴 파일의 Modified는 다시 본다.
                    checked.remove(p.as_str());
                }
                Event::Modified(p) => {
                    if !under(&synced, p) && checked.insert(p) {
                        self.reconcile(src, p, false, &mut out, stop);
                    }
                }
                Event::Renamed(from, to) => {
                    if !(under(&synced, from) && under(&synced, to)) {
                        self.rename(src, from, to, &mut out, stop);
                        checked.remove(to.as_str());
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::Builder;
    use crate::query::{Options, parse, search};

    fn index(root: &std::path::Path) -> (Names, LiveTree) {
        let mut b = Builder::new();
        crate::walk::index_tree(&mut b, &root.to_string_lossy());
        let n = b.finish();
        let t = LiveTree::from_names(&n, 0, &root.to_string_lossy());
        (n, t)
    }

    fn found(n: &Names, root: &std::path::Path, text: &str) -> Vec<String> {
        let v = n.view();
        let r = search(&v, &parse(text), &Options { limit: 1000, ..Default::default() }).unwrap();
        let root = root.to_string_lossy();
        let mut out: Vec<String> = r
            .top
            .iter()
            .map(|&i| v.full_path(i).strip_prefix(root.as_ref()).unwrap().trim_start_matches('\\').to_string())
            .collect();
        out.sort();
        out
    }

    fn apply(n: &mut Names, ops: &[Op]) -> usize {
        ops.iter().filter(|op| n.apply_op(0, op)).count()
    }

    /// 알림이 넘쳤을 때: 다시 훑기가 놓친 만들기·지우기·이름 바꾸기·크기를 모두 맞추고, 같으면 아무것도 안 바꾼다.
    #[test]
    fn resync_repairs_missed_changes_and_survives_compact() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        std::fs::create_dir_all(r.join("가").join("나")).unwrap();
        std::fs::write(r.join("가").join("나").join("예전파일.txt"), b"1").unwrap();
        std::fs::write(r.join("지울파일.txt"), b"").unwrap();
        let (mut n, mut tree) = index(r);
        let stop = AtomicBool::new(false);
        // 첫 대조는 NTFS가 상위 목록에 늦게 적는 폴더 시각을 맞출 수 있다. 그 뒤로는 바뀌는 것이 없어야 한다.
        let ops = tree.resync(&n, &stop);
        apply(&mut n, &ops);
        let same = tree.resync(&n, &stop);
        let changed: Vec<&Op> = same.iter().filter(|op| n.apply_op(0, op)).collect();
        assert!(changed.is_empty(), "바뀐 것이 없으면 색인도 그대로: {changed:?}");

        std::fs::rename(r.join("가"), r.join("다")).unwrap();
        std::fs::write(r.join("다").join("새파일.txt"), b"12345").unwrap();
        std::fs::remove_file(r.join("지울파일.txt")).unwrap();
        let ops = tree.resync(&n, &stop);
        assert!(apply(&mut n, &ops) > 0);
        assert_eq!(found(&n, r, "파일"), vec!["다\\나\\예전파일.txt", "다\\새파일.txt"]);

        // 기본판을 다시 만들어도 표의 번호는 그대로 쓸 수 있다.
        let mut n = n.compact();
        std::fs::remove_dir_all(r.join("다").join("나")).unwrap();
        let out = tree.apply(&n, &[Event::Removed("다\\나".into())], &stop);
        apply(&mut n, &out.ops);
        assert_eq!(found(&n, r, "파일"), vec!["다\\새파일.txt"]);
        assert_eq!(tree.len(), 2);
    }

    #[test]
    fn events_are_checked_against_the_disk() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        std::fs::create_dir(r.join("폴더")).unwrap();
        std::fs::write(r.join("폴더").join("속.txt"), b"").unwrap();
        let (mut n, mut tree) = index(r);
        let stop = AtomicBool::new(false);
        // 연달아 두 번 바꾼 이름: 중간 이름은 이미 없다.
        std::fs::rename(r.join("폴더"), r.join("마지막")).unwrap();
        let out = tree.apply(&n,
            &[
                Event::Renamed("폴더".into(), "중간".into()),
                Event::Renamed("중간".into(), "마지막".into()),
            ],
            &stop,
        );
        apply(&mut n, &out.ops);
        assert_eq!(found(&n, r, "속"), vec!["마지막\\속.txt"]);
        assert!(found(&n, r, "폴더").is_empty() && found(&n, r, "중간").is_empty());
        // 늦게 온 '만들기' 알림이지만 파일은 이미 없다.
        let out = tree.apply(&n, &[Event::Added("마지막\\없는.txt".into())], &stop);
        apply(&mut n, &out.ops);
        assert!(found(&n, r, "없는").is_empty());
        // 표에 없는 짧은 이름 꼴의 지우기는 다시 훑기를 청한다.
        assert!(tree.apply(&n, &[Event::Removed("LONGNA~1.TXT".into())], &stop).rescan);
    }

    #[test]
    fn record_numbers_are_reused_under_churn() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        let (mut n, mut tree) = index(r);
        let stop = AtomicBool::new(false);
        for i in 0..50 {
            let name = format!("임시{i}.tmp");
            std::fs::write(r.join(&name), b"").unwrap();
            let ops = tree.apply(&n, &[Event::Added(name.clone())], &stop).ops;
            apply(&mut n, &ops);
            assert_eq!(found(&n, r, "임시"), vec![name.clone()]);
            std::fs::remove_file(r.join(&name)).unwrap();
            let ops = tree.apply(&n, &[Event::Removed(name)], &stop).ops;
            apply(&mut n, &ops);
            assert!(found(&n, r, "임시").is_empty());
        }
        assert!(n.volumes()[0].recmap.len() <= 2, "{}", n.volumes()[0].recmap.len());
    }

    #[test]
    fn removed_root_empties_the_volume() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("뿌리");
        std::fs::create_dir(&r).unwrap();
        std::fs::write(r.join("남은파일.txt"), b"").unwrap();
        let (mut n, mut tree) = index(&r);
        std::fs::remove_dir_all(&r).unwrap();
        let ops = tree.resync(&n, &AtomicBool::new(false));
        apply(&mut n, &ops);
        assert!(found(&n, &r, "남은파일").is_empty());
    }

    /// 디스크를 새로 훑은 색인과 같은 경로 목록인가(살아 있는 항목 전부).
    fn all_paths(n: &Names, root: &std::path::Path) -> Vec<String> {
        let v = n.view();
        let root = root.to_string_lossy();
        let mut out: Vec<String> = (0..v.len() as u32)
            .filter(|&i| v.is_live(i) && v.parent[i as usize] != NONE)
            .map(|i| v.full_path(i).strip_prefix(root.as_ref()).unwrap().trim_start_matches(char::from(92)).to_lowercase())
            .collect();
        out.sort();
        out
    }

    /// 무작위로 만들기·지우기·이름 바꾸기·폴더 옮기기를 하고 알림으로 반영한 색인이 새로 훑은 색인과 같다.
    /// `collide` 면 모든 이름 해시가 같아(표가 한 줄 충돌) 이름 확인만으로 맞혀야 한다.
    const SUB_A: &str = r"가\속";
    const SUB_B: &str = r"나\속";

    fn churn_matches_fresh_walk(collide: bool) {
        COLLIDE.with(|c| c.set(collide));
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        for d in ["가", "나", "Abc"] {
            std::fs::create_dir(r.join(d)).unwrap();
        }
        let (mut n, mut tree) = index(r);
        let stop = AtomicBool::new(false);
        let mut s = 0x1234_5678u64;
        let mut rnd = |m: usize| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as usize % m
        };
        let names = ["보고서", "REPORT", "report2", "계획", "Plan", "자료"];
        for step in 0..300 {
            let dirs: Vec<String> = ["", "가", "나", "abc", SUB_A]
                .iter()
                .filter(|d| d.is_empty() || r.join(d).is_dir())
                .map(|d| d.to_string())
                .collect();
            let d = &dirs[rnd(dirs.len())];
            let rel = |x: &str| if d.is_empty() { x.to_string() } else { format!(r"{d}\{x}") };
            let leaf = format!("{}{}.txt", names[rnd(names.len())], rnd(4));
            let ev = match rnd(5) {
                0 | 1 => {
                    std::fs::write(r.join(rel(&leaf)), b"x").ok();
                    vec![Event::Added(rel(&leaf))]
                }
                2 => {
                    std::fs::remove_file(r.join(rel(&leaf))).ok();
                    vec![Event::Removed(rel(&leaf))]
                }
                3 => {
                    // 대소문자만 바꾸기 또는 다른 이름으로 바꾸기.
                    let to = if rnd(2) == 0 { leaf.to_uppercase() } else { format!("새{leaf}") };
                    if std::fs::rename(r.join(rel(&leaf)), r.join(rel(&to))).is_ok() {
                        vec![Event::Renamed(rel(&leaf), rel(&to))]
                    } else {
                        vec![]
                    }
                }
                _ => {
                    if r.join(SUB_A).is_dir() {
                        std::fs::rename(r.join(SUB_A), r.join(SUB_B)).ok();
                        vec![Event::Removed(SUB_A.into()), Event::Added(SUB_B.into())]
                    } else if r.join(SUB_B).is_dir() {
                        std::fs::rename(r.join(SUB_B), r.join(SUB_A)).ok();
                        vec![Event::Removed(SUB_B.into()), Event::Added(SUB_A.into())]
                    } else {
                        std::fs::create_dir(r.join(SUB_A)).ok();
                        vec![Event::Added(SUB_A.into())]
                    }
                }
            };
            let out = tree.apply(&n, &ev, &stop);
            apply(&mut n, &out.ops);
            if step % 50 == 49 {
                n = n.compact();
            }
        }
        let (fresh, _) = index(r);
        assert_eq!(all_paths(&n, r), all_paths(&fresh, r));
        // 대조도 아무것도 바꾸지 않는다(표와 색인이 디스크와 같음).
        let ops = tree.resync(&n, &stop);
        let changed = ops.iter().filter(|op| matches!(op, Op::Remove { .. })).count();
        assert_eq!(changed, 0, "{ops:?}");
        COLLIDE.with(|c| c.set(false));
    }

    #[test]
    fn churn_keeps_index_equal_to_disk() {
        churn_matches_fresh_walk(false);
    }

    #[test]
    fn churn_is_exact_even_when_every_hash_collides() {
        churn_matches_fresh_walk(true);
    }

    /// MONGSPLIT5: 표는 이름 사본을 들지 않는다 — 항목당 힙 40바이트 이하(예전 표는 약 67바이트 + 이름마다 할당).
    #[test]
    fn live_tree_memory_per_entry_is_small() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        for d in 0..20 {
            let dir = r.join(format!("폴더 이름이 조금 긴 편 {d:02}"));
            std::fs::create_dir(&dir).unwrap();
            for f in 0..500 {
                std::fs::write(dir.join(format!("예산 집행 계획 보고서 {f:04}.hwpx")), b"").unwrap();
            }
        }
        let (n, tree) = index(r);
        assert_eq!(tree.len(), 20 * 501);
        let per = tree.heap_bytes() as f64 / tree.len() as f64;
        assert!(per <= 40.0, "항목당 {per:.1}바이트");
        drop(n);
    }
}
