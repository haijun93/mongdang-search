//! 순회 원천 볼륨의 갱신(RTWATCH1): 감시 알림·다시 훑기를 색인 변경(`Op`)으로 바꾼다.
//!
//! 순회 원천의 레코드 번호는 순회 순서일 뿐이라, 경로 → 레코드 번호를 찾는 표(폴더마다 자식 이름)를 따로 든다.
//! 알림 내용을 그대로 믿지 않고 **지금 디스크에 있는 것**을 확인해 맞춘다(알림이 늦게·겹쳐 와도 결과가 같다).
//! 재분석 지점(정션·심볼 링크) 폴더는 순회와 같이 이름만 넣고 들어가지 않는다(순환 없음).
//! 파일 시스템은 색인 잠금 없이 읽고, 나온 `Op`만 잠깐 잠그고 반영한다.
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

fn key(name: &str) -> Box<str> {
    name.to_lowercase().into_boxed_str()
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

/// 순회 원천 볼륨 하나의 경로 표.
pub struct LiveTree {
    /// `\\?\` 꼴 뿌리 경로.
    root: String,
    root_rec: u64,
    dirs: HashMap<u64, HashMap<Box<str>, Node>>,
    next: u64,
    /// 지워져 다시 쓸 수 있는 번호(오래 돌아도 색인의 번호 표가 끝없이 커지지 않게).
    free: Vec<u64>,
}

impl LiveTree {
    /// 만든 직후(또는 `compact` 뒤)의 색인에서 볼륨 `vol`의 표를 만든다. `root`는 순회에 준 경로.
    pub fn from_names(names: &Names, vol: u16, root: &str) -> LiveTree {
        let v = names.view();
        let volume = &names.volumes()[vol as usize];
        let mut tree = LiveTree {
            root: verbatim(root),
            root_rec: volume.root_rec,
            dirs: HashMap::new(),
            next: (volume.recmap.len() as u64).max(volume.root_rec + 1),
            free: Vec::new(),
        };
        tree.dirs.insert(volume.root_rec, HashMap::new());
        let mut rec_of_idx = vec![u64::MAX; v.len()];
        for (rec, idx) in volume.recmap.iter().enumerate() {
            if idx != NONE && v.is_live(idx) {
                rec_of_idx[idx as usize] = rec as u64;
            }
        }
        for (idx, &rec) in rec_of_idx.iter().enumerate() {
            if rec == u64::MAX || rec == volume.root_rec {
                continue;
            }
            let idx = idx as u32;
            let parent = v.parent_of(idx);
            let parent_rec = match parent {
                NONE => volume.root_rec,
                p => rec_of_idx[p as usize],
            };
            if parent_rec == u64::MAX {
                continue;
            }
            let f = v.flags[idx as usize];
            let dir = f & flag::DIR != 0 && f & flag::REPARSE == 0;
            tree.dirs
                .entry(parent_rec)
                .or_default()
                .insert(key(v.name_of(idx)), Node { rec, dir });
            if dir {
                tree.dirs.entry(rec).or_default();
            }
        }
        tree
    }

    /// 표의 항목 수.
    pub fn len(&self) -> usize {
        self.dirs.values().map(|d| d.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `parent` 아래에 `m`을 둔다(같은 이름이 있으면 번호를 이어 쓴다).
    fn set(&mut self, parent: u64, m: &Meta, ops: &mut Vec<Op>) -> Node {
        let k = key(&m.name);
        let walkable = m.walkable();
        let node = match self.dirs.get(&parent).and_then(|d| d.get(&k)).copied() {
            Some(n) if n.dir == walkable => n,
            other => {
                if other.is_some() {
                    self.remove(parent, &k, ops);
                }
                let rec = self.free.pop().unwrap_or_else(|| {
                    self.next += 1;
                    self.next - 1
                });
                let n = Node { rec, dir: walkable };
                self.dirs.entry(parent).or_default().insert(k, n);
                if walkable {
                    self.dirs.entry(n.rec).or_default();
                }
                n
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

    /// 항목과 그 아래 전부를 지운다.
    fn remove(&mut self, parent: u64, k: &str, ops: &mut Vec<Op>) -> bool {
        let Some(node) = self.dirs.get_mut(&parent).and_then(|d| d.remove(k)) else {
            return false;
        };
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            ops.push(Op::Remove { rec: n.rec });
            // `Remove`가 뒤의 재사용 `Upsert`보다 먼저 반영되므로 바로 내놓아도 된다.
            self.free.push(n.rec);
            if let Some(children) = self.dirs.remove(&n.rec) {
                stack.extend(children.into_values());
            }
        }
        true
    }

    /// 상대 경로의 폴더 번호와 그 전체 경로. 표에 없으면 `create`일 때 디스크를 보고 더한다.
    fn dir_of(&mut self, parts: &[&str], create: bool, ops: &mut Vec<Op>) -> Option<(u64, String)> {
        let mut rec = self.root_rec;
        let mut path = self.root.clone();
        for part in parts {
            path = join(&path, part);
            let found = self.dirs.get(&rec).and_then(|d| d.get(&key(part))).copied();
            rec = match found {
                Some(n) if n.dir => n.rec,
                _ => {
                    let m = stat(&path).ok().flatten().filter(Meta::walkable)?;
                    // 알림의 이름이 짧은 이름(8.3)일 수 있어 실제 이름으로 한 번 더 찾는다.
                    match self.dirs.get(&rec).and_then(|d| d.get(&key(&m.name))).copied() {
                        Some(n) if n.dir => n.rec,
                        _ if create => self.set(rec, &m, ops).rec,
                        _ => return None,
                    }
                }
            };
        }
        Some((rec, path))
    }

    /// 상대 경로 하나를 디스크 상태에 맞춘다. 새 폴더(`added`)는 아래까지 훑는다. 아래까지 훑었으면 true.
    fn reconcile(&mut self, rel: &str, added: bool, out: &mut Applied, stop: &AtomicBool) -> bool {
        let mut parts: Vec<&str> = rel.split('\\').filter(|p| !p.is_empty()).collect();
        let Some(leaf) = parts.pop() else { return false };
        // 부모가 디스크에도 표에도 없으면 맞출 것이 없다(부모의 알림이 따로 온다).
        let Some((parent, base)) = self.dir_of(&parts, true, &mut out.ops) else {
            return false;
        };
        let path = join(&base, leaf);
        match stat(&path) {
            Ok(Some(m)) => {
                let node = self.set(parent, &m, &mut out.ops);
                if added && node.dir {
                    self.resync_dir(node.rec, join(&base, &m.name), &mut out.ops, stop);
                    return true;
                }
            }
            Ok(None) => {
                if !self.remove(parent, &key(leaf), &mut out.ops) && leaf.contains('~') {
                    out.rescan = true;
                }
            }
            Err(()) => {}
        }
        false
    }

    /// 같은 폴더 안 이름 바꾸기: 번호를 지켜 옮긴다(하위 폴더를 다시 훑지 않는다).
    fn rename(&mut self, from: &str, to: &str, out: &mut Applied, stop: &AtomicBool) {
        let split = |rel: &str| {
            let mut parts: Vec<String> = rel.split('\\').filter(|p| !p.is_empty()).map(str::to_string).collect();
            let leaf = parts.pop().unwrap_or_default();
            (parts, leaf)
        };
        let (from_parts, from_leaf) = split(from);
        let (to_parts, to_leaf) = split(to);
        let old_parent = self.dir_of(&strs(&from_parts), false, &mut out.ops).map(|(r, _)| r);
        let node = old_parent.and_then(|p| self.dirs.get_mut(&p)?.remove(&key(&from_leaf)));
        let Some(node) = node else {
            self.reconcile(to, true, out, stop);
            return;
        };
        let Some((parent, base)) = self.dir_of(&strs(&to_parts), true, &mut out.ops) else {
            // 새 부모가 이미 사라짐: 옮긴 항목도 지운다.
            self.dirs.entry(old_parent.unwrap_or(self.root_rec)).or_default().insert(key(&from_leaf), node);
            self.remove(old_parent.unwrap_or(self.root_rec), &key(&from_leaf), &mut out.ops);
            return;
        };
        let meta = stat(&join(&base, &to_leaf)).ok().flatten();
        let k = key(meta.as_ref().map_or(&to_leaf, |m| &m.name));
        self.remove(parent, &k, &mut out.ops);
        self.dirs.entry(parent).or_default().insert(k, node);
        // 새 이름도 벌써 없으면(연달아 바꿈) 표만 옮기고 다음 알림에서 맞춘다.
        if let Some(m) = meta {
            self.set(parent, &m, &mut out.ops);
        }
    }

    /// 폴더 `rec` 아래를 디스크와 대조한다. 읽지 못하는 폴더는 옛 내용을 둔다.
    fn resync_dir(&mut self, rec: u64, path: String, ops: &mut Vec<Op>, stop: &AtomicBool) {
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
            let mut seen: HashSet<Box<str>> = HashSet::new();
            let mut complete = true;
            for entry in entries.into_iter().flatten() {
                let Ok(entry) = entry else {
                    complete = false;
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                seen.insert(key(&name));
                let Ok(md) = entry.metadata() else { continue };
                let attrs = md.file_attributes();
                let m = Meta {
                    size: if attrs & attr::DIRECTORY != 0 { SIZE_UNKNOWN } else { md.file_size() },
                    mtime: md.last_write_time() as i64,
                    name,
                    attrs,
                };
                let node = self.set(rec, &m, ops);
                if node.dir {
                    stack.push((node.rec, join(&path, &m.name)));
                }
            }
            if complete {
                let gone: Vec<Box<str>> = self
                    .dirs
                    .get(&rec)
                    .into_iter()
                    .flat_map(|d| d.keys())
                    .filter(|k| !seen.contains(*k))
                    .cloned()
                    .collect();
                for k in gone {
                    self.remove(rec, &k, ops);
                }
            }
        }
    }

    /// 뿌리 전체를 대조한다(알림 넘침·감시 재개 뒤). 달라진 것만 색인에서 바뀐다.
    pub fn resync(&mut self, stop: &AtomicBool) -> Vec<Op> {
        let mut ops = Vec::new();
        self.resync_dir(self.root_rec, self.root.clone(), &mut ops, stop);
        ops
    }

    /// 감시 알림 묶음 반영. 모든 알림이 도착한 뒤 디스크를 보므로, 한 번 훑은 폴더 아래의 알림은 건너뛴다.
    pub fn apply(&mut self, events: &[Event], stop: &AtomicBool) -> Applied {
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
                        if self.reconcile(p, true, &mut out, stop) {
                            synced.insert(p.to_lowercase());
                        }
                    }
                }
                Event::Removed(p) => {
                    if !under(&synced, p) {
                        self.reconcile(p, false, &mut out, stop);
                    }
                    // 같은 묶음에서 지웠다가 다시 쓴 파일의 Modified는 다시 본다.
                    checked.remove(p.as_str());
                }
                Event::Modified(p) => {
                    if !under(&synced, p) && checked.insert(p) {
                        self.reconcile(p, false, &mut out, stop);
                    }
                }
                Event::Renamed(from, to) => {
                    if !(under(&synced, from) && under(&synced, to)) {
                        self.rename(from, to, &mut out, stop);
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
        apply(&mut n, &tree.resync(&stop));
        let same = tree.resync(&stop);
        let changed: Vec<&Op> = same.iter().filter(|op| n.apply_op(0, op)).collect();
        assert!(changed.is_empty(), "바뀐 것이 없으면 색인도 그대로: {changed:?}");

        std::fs::rename(r.join("가"), r.join("다")).unwrap();
        std::fs::write(r.join("다").join("새파일.txt"), b"12345").unwrap();
        std::fs::remove_file(r.join("지울파일.txt")).unwrap();
        assert!(apply(&mut n, &tree.resync(&stop)) > 0);
        assert_eq!(found(&n, r, "파일"), vec!["다\\나\\예전파일.txt", "다\\새파일.txt"]);

        // 기본판을 다시 만들어도 표의 번호는 그대로 쓸 수 있다.
        let mut n = n.compact();
        std::fs::remove_dir_all(r.join("다").join("나")).unwrap();
        let out = tree.apply(&[Event::Removed("다\\나".into())], &stop);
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
        let out = tree.apply(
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
        let out = tree.apply(&[Event::Added("마지막\\없는.txt".into())], &stop);
        apply(&mut n, &out.ops);
        assert!(found(&n, r, "없는").is_empty());
        // 표에 없는 짧은 이름 꼴의 지우기는 다시 훑기를 청한다.
        assert!(tree.apply(&[Event::Removed("LONGNA~1.TXT".into())], &stop).rescan);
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
            apply(&mut n, &tree.apply(&[Event::Added(name.clone())], &stop).ops);
            assert_eq!(found(&n, r, "임시"), vec![name.clone()]);
            std::fs::remove_file(r.join(&name)).unwrap();
            apply(&mut n, &tree.apply(&[Event::Removed(name)], &stop).ops);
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
        let ops = tree.resync(&AtomicBool::new(false));
        apply(&mut n, &ops);
        assert!(found(&n, &r, "남은파일").is_empty());
    }
}
