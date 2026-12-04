//! 결과 다루기(KTMACT1)의 판단: 여러 개 선택·클릭/끌기·오른쪽 클릭 메뉴·열기 상한·CF_HDROP 데이터.
//! 창·클립보드를 직접 건드리지 않는 부분이다(실제 호출은 `shell.rs`).
use crate::backend::{Row, unified::path_key};
use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

/// 한 번에 열 수 있는 최대 개수.
pub const OPEN_LIMIT: usize = 20;

/// 줄의 신원. 줄 번호는 정렬·늦은 결과로 바뀌므로 선택은 늘 이 값으로 기억한다.
pub fn row_key(row: &Row) -> String {
    if row.path.is_empty() { format!("id:{}", row.doc_id) } else { path_key(&row.path) }
}

pub fn find_row(rows: &[Row], key: &str) -> Option<usize> {
    rows.iter().position(|r| row_key(r) == key)
}

/// `marked == None` 이면 한 개 선택(= 현재 줄), `Some` 이면 여러 개 선택(비어 있을 수 있다).
#[derive(Clone, Debug, Default)]
pub struct Selection {
    marked: Option<HashSet<String>>,
    anchor: Option<String>,
}

impl Selection {
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    pub fn is_multi(&self) -> bool {
        self.marked.is_some()
    }
    pub fn contains(&self, key: &str, focus: Option<&str>) -> bool {
        match &self.marked {
            Some(marked) => marked.contains(key),
            None => focus == Some(key),
        }
    }
    /// Ctrl+클릭.
    pub fn toggle(&mut self, key: &str, focus: Option<&str>) {
        let marked = self.marked.get_or_insert_with(|| focus.map(str::to_owned).into_iter().collect());
        if !marked.remove(key) {
            marked.insert(key.to_owned());
        }
        self.anchor = Some(key.to_owned());
    }
    /// Shift+클릭·Shift+방향키. `order` 는 화면에 보이는 순서, `keep` 은 Ctrl 을 함께 누른 경우.
    pub fn extend(&mut self, order: &[String], to: &str, focus: Option<&str>, keep: bool) {
        let position = |key: &str| order.iter().position(|k| k == key);
        let Some(end) = position(to) else { return };
        let anchor = self
            .anchor
            .as_deref()
            .filter(|k| position(k).is_some())
            .or(focus.filter(|k| position(k).is_some()))
            .unwrap_or(to)
            .to_owned();
        let start = position(&anchor).unwrap_or(end);
        let mut marked = if keep {
            self.marked.take().unwrap_or_else(|| focus.map(str::to_owned).into_iter().collect())
        } else {
            HashSet::new()
        };
        marked.extend(order[start.min(end)..=start.max(end)].iter().cloned());
        self.marked = Some(marked);
        self.anchor = Some(anchor);
    }
    /// 보이는 줄 가운데 선택된 줄 번호(화면 순서). 숨은 줄은 절대 넣지 않는다.
    pub fn indices(&self, rows: &[Row], visible: &[usize], focus: Option<usize>) -> Vec<usize> {
        visible
            .iter()
            .copied()
            .filter(|&i| {
                rows.get(i).is_some_and(|row| match &self.marked {
                    Some(marked) => marked.contains(&row_key(row)),
                    None => focus == Some(i),
                })
            })
            .collect()
    }
    /// 목록이 바뀌면 사라지거나 숨은 파일의 선택을 버린다. 다른 파일로 옮겨 가지 않는다.
    pub fn retain(&mut self, rows: &[Row], visible: &[usize]) {
        if self.marked.is_none() && self.anchor.is_none() {
            return;
        }
        let present: HashSet<String> = visible.iter().filter_map(|&i| rows.get(i)).map(row_key).collect();
        // 모두 사라져도 `Some(빈 것)` 으로 남긴다: 현재 줄(다른 파일)이 대신 선택되지 않게.
        if let Some(marked) = &mut self.marked {
            marked.retain(|key| present.contains(key));
        }
        if self.anchor.as_ref().is_some_and(|key| !present.contains(key)) {
            self.anchor = None;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gesture {
    pub key: String,
    /// 끌지 않고 놓으면 이 한 개만 선택한다.
    pub collapse: bool,
    /// 끌지 않고 놓으면 연다(한 번 클릭 열기 설정).
    pub open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Press {
    pub open_now: bool,
    pub gesture: Option<Gesture>,
}

/// 결과 줄을 왼쪽 단추로 누른 순간의 판단.
#[allow(clippy::too_many_arguments)]
pub fn press(
    selection: &mut Selection,
    ctrl: bool,
    shift: bool,
    double: bool,
    open_clicks: u8,
    order: &[String],
    key: &str,
    focus: Option<&str>,
) -> Press {
    if ctrl || shift {
        if shift {
            selection.extend(order, key, focus, ctrl);
        } else {
            selection.toggle(key, focus);
        }
        return Press { open_now: false, gesture: None };
    }
    if double {
        selection.reset();
        return Press { open_now: crate::layout::click_opens(open_clicks, true, false), gesture: None };
    }
    // 여러 개 선택 안을 눌렀으면 끌 수 있게 그대로 두고, 놓을 때 한 개로 줄인다.
    let collapse = selection.is_multi() && selection.contains(key, focus);
    if !collapse {
        selection.reset();
    }
    let open = crate::layout::click_opens(open_clicks, false, false);
    Press { open_now: false, gesture: Some(Gesture { key: key.to_owned(), collapse, open }) }
}

/// 화면의 (줄, 칸)에 그려진 항목의 보이는 순번.
pub fn slot_at(top: usize, line: usize, col: usize, grid: bool) -> usize {
    if grid { top + line * 2 + col } else { top + line }
}

/// 끌기로 볼 만큼 움직였는가(`SM_CXDRAG`/`SM_CYDRAG`).
pub fn drag_started(from: (i32, i32), to: (i32, i32), slop: (i32, i32)) -> bool {
    (to.0 - from.0).abs() > slop.0 || (to.1 - from.1).abs() > slop.1
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
}

pub fn targets(rows: &[Row], indices: &[usize]) -> Vec<Target> {
    let mut seen = HashSet::new();
    indices
        .iter()
        .filter_map(|&i| rows.get(i))
        .filter(|row| !row.path.is_empty() && seen.insert(path_key(&row.path)))
        .map(|row| Target { path: row.path.replace('/', "\\"), name: row.name.clone(), is_dir: row.is_dir })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Open,
    OpenFolder,
    CopyFiles,
    CopyPaths,
    CopyNames,
    Properties,
}

impl Command {
    pub const ALL: [Command; 6] = [
        Command::Open,
        Command::OpenFolder,
        Command::CopyFiles,
        Command::CopyPaths,
        Command::CopyNames,
        Command::Properties,
    ];
    /// 팝업 메뉴 항목 번호(0 은 '고르지 않음').
    pub fn id(self) -> u32 {
        self as u32 + 1
    }
    pub fn from_id(id: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.id() == id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub command: Command,
    pub label: String,
    pub enabled: bool,
}

/// 오른쪽 클릭 메뉴. 삭제·이름 바꾸기·이동은 일부러 없다.
pub fn menu_items(targets: &[Target]) -> Vec<MenuItem> {
    let count = targets.len();
    if count == 0 {
        return Vec::new();
    }
    let many = |label: &str| if count == 1 { label.to_owned() } else { format!("{label} ({count}개)") };
    Command::ALL
        .into_iter()
        .map(|command| {
            let label = match command {
                Command::Open => format!("{}\tEnter", many("열기")),
                Command::OpenFolder => "폴더 열기\tCtrl+Enter".into(),
                Command::CopyFiles => many("파일 복사"),
                Command::CopyPaths => many("경로 복사"),
                Command::CopyNames => many("이름 복사"),
                Command::Properties => "속성".into(),
            };
            MenuItem { command, label, enabled: command != Command::Properties || count == 1 }
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    Open,
    /// `DefWindowProc` 이 입력칸 메뉴를 띄우지 않게 삼킨다.
    Swallow,
    Pass,
}

/// 메뉴 키(VK_APPS)·Shift+F10.
pub fn menu_key(message: u32, vk: u16, shift: bool) -> MenuKey {
    const KEYDOWN: u32 = 0x100;
    const KEYUP: u32 = 0x101;
    const SYSKEYDOWN: u32 = 0x104;
    const APPS: u16 = 0x5d;
    const F10: u16 = 0x79;
    match (message, vk) {
        (KEYDOWN, APPS) => MenuKey::Open,
        (KEYUP, APPS) => MenuKey::Swallow,
        (KEYDOWN | SYSKEYDOWN, F10) if shift => MenuKey::Open,
        _ => MenuKey::Pass,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenPlan {
    Nothing,
    Direct,
    Confirm(String),
    Refuse(String),
}

pub fn open_plan(count: usize) -> OpenPlan {
    match count {
        0 => OpenPlan::Nothing,
        1 => OpenPlan::Direct,
        n if n <= OPEN_LIMIT => OpenPlan::Confirm(format!("{n}개를 한꺼번에 열까요?")),
        n => OpenPlan::Refuse(format!("한 번에 {OPEN_LIMIT}개까지만 열 수 있습니다(선택 {n}개)")),
    }
}

/// 열 대상: (있는지 확인할 결과 경로, 실제로 열 경로). 같은 곳은 한 번만 연다.
pub fn open_items(targets: &[Target], folder: bool) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    targets
        .iter()
        .filter_map(|target| {
            let to = if folder {
                let cut = target.path.rfind('\\')?;
                // 드라이브 바로 아래 항목의 상위는 `C:\` 이다.
                let end = if cut == 2 { 3 } else { cut };
                target.path[..end].to_owned()
            } else {
                target.path.clone()
            };
            seen.insert(path_key(&to)).then(|| (target.path.clone(), to))
        })
        .collect()
}

/// `CF_HDROP` 본문: DROPFILES(20바이트, 유니코드) + NUL 로 끝나는 UTF-16 경로들 + NUL.
pub fn hdrop_payload(paths: &[String]) -> Result<Vec<u8>, String> {
    if paths.is_empty() || paths.iter().any(|p| p.is_empty() || p.contains('\0')) {
        return Err("복사할 파일 경로가 올바르지 않습니다".into());
    }
    // DROPFILES { pFiles = 20, pt = (0, 0), fNC = 0, fWide = 1 }
    let mut data: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
    for path in paths {
        data.extend(path.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes));
    }
    data.extend_from_slice(&[0, 0]);
    Ok(data)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathState {
    Ready,
    Missing,
    /// 제한 시간 안에 답이 없다(연결이 끊긴 드라이브 등).
    Unreachable,
}

/// 디스크 확인을 별도 스레드에서 하고 `limit` 까지만 기다린다.
pub fn probe_with_timeout(
    path: &str,
    limit: Duration,
    exists: impl FnOnce(&Path) -> bool + Send + 'static,
) -> PathState {
    let (tx, rx) = std::sync::mpsc::channel();
    let path = std::path::PathBuf::from(path);
    // 끊긴 드라이브의 확인은 취소할 수 없으므로 스레드는 두고 답만 더 기다리지 않는다.
    std::thread::spawn(move || {
        let _ = tx.send(exists(&path));
    });
    match rx.recv_timeout(limit) {
        Ok(true) => PathState::Ready,
        Ok(false) => PathState::Missing,
        Err(_) => PathState::Unreachable,
    }
}

/// 경로들의 상태를 차례로 확인한다. 응답 없는 드라이브의 나머지는 다시 기다리지 않는다.
pub fn check_paths(paths: &[String], mut probe: impl FnMut(&str) -> PathState) -> Vec<PathState> {
    let mut dead = HashSet::new();
    paths
        .iter()
        .map(|path| {
            let root: String = path.chars().take(2).flat_map(char::to_lowercase).collect();
            if dead.contains(&root) {
                return PathState::Unreachable;
            }
            let state = probe(path);
            if state == PathState::Unreachable {
                dead.insert(root);
            }
            state
        })
        .collect()
}

/// 알릴 문구. 실패가 없으면 빈 문자열.
pub fn failure_message(failed: &[(String, String)]) -> String {
    let Some((path, reason)) = failed.first() else { return String::new() };
    let name = path.rsplit(['\\', '/']).find(|part| !part.is_empty()).unwrap_or(path);
    match failed.len() {
        1 => format!("{name}: {reason}"),
        n => format!("{n}개 실패 · {name}: {reason} 등"),
    }
}

pub fn state_reason(state: PathState) -> &'static str {
    match state {
        PathState::Ready => "",
        PathState::Missing => "없는 파일",
        PathState::Unreachable => "연결 안 됨",
    }
}

/// 있는지 확인해 (쓸 수 있는 경로, (경로, 이유))로 나눈다. 로컬 드라이브 절대 경로만 받는다.
pub fn split_existing(
    paths: &[String],
    probe: impl FnMut(&str) -> PathState,
) -> (Vec<String>, Vec<(String, String)>) {
    let mut failed = Vec::new();
    let mut local = Vec::new();
    for path in paths {
        match crate::open::validate_local(path) {
            Ok(()) => local.push(path.clone()),
            Err(reason) => failed.push((path.clone(), reason)),
        }
    }
    let mut ready = Vec::new();
    let states = check_paths(&local, probe);
    for (path, state) in local.into_iter().zip(states) {
        match state {
            PathState::Ready => ready.push(path),
            state => failed.push((path, state_reason(state).into())),
        }
    }
    (ready, failed)
}

/// `open_items` 의 결과를 차례로 연다. 실행 파일·바로가기 차단은 기존 열기와 같다.
pub fn open_all(
    items: &[(String, String)],
    mut probe: impl FnMut(&str) -> PathState,
    mut launch: impl FnMut(&str) -> Result<(), String>,
) -> Vec<(String, String)> {
    let checked: Vec<String> = items
        .iter()
        .filter(|item| crate::open::validate_path(&item.0).is_ok())
        .map(|item| item.0.clone())
        .collect();
    let mut states = check_paths(&checked, &mut probe).into_iter();
    let mut failed = Vec::new();
    for (source, to) in items {
        let result = crate::open::validate_path(source).and_then(|()| match states.next() {
            Some(PathState::Ready) => launch(to),
            state => Err(state_reason(state.unwrap_or(PathState::Missing)).into()),
        });
        if let Err(reason) = result {
            failed.push((source.clone(), reason));
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> Row {
        Row { path: format!("C:\\합성\\{name}"), name: name.into(), ..Row::default() }
    }
    fn rows(names: &[&str]) -> Vec<Row> {
        names.iter().map(|n| row(n)).collect()
    }
    fn keys(rows: &[Row]) -> Vec<String> {
        rows.iter().map(row_key).collect()
    }
    fn all(rows: &[Row]) -> Vec<usize> {
        (0..rows.len()).collect()
    }
    fn target(path: &str, is_dir: bool) -> Target {
        Target { path: path.into(), name: path.rsplit('\\').next().unwrap().into(), is_dir }
    }

    #[test]
    fn single_selection_follows_the_focus_row() {
        let r = rows(&["a", "b", "c"]);
        let s = Selection::default();
        assert!(!s.is_multi());
        assert_eq!(s.indices(&r, &all(&r), Some(1)), vec![1]);
        assert!(s.indices(&r, &all(&r), None).is_empty());
        assert!(s.contains(&row_key(&r[1]), Some(&row_key(&r[1]))));
    }

    #[test]
    fn ctrl_click_adds_and_removes_starting_from_the_focus_row() {
        let r = rows(&["a", "b", "c"]);
        let k = keys(&r);
        let mut s = Selection::default();
        s.toggle(&k[2], Some(&k[0]));
        assert_eq!(s.indices(&r, &all(&r), Some(2)), vec![0, 2]);
        s.toggle(&k[0], Some(&k[2]));
        assert_eq!(s.indices(&r, &all(&r), Some(0)), vec![2]);
        s.toggle(&k[2], Some(&k[0]));
        assert!(s.is_multi());
        assert!(s.indices(&r, &all(&r), Some(2)).is_empty(), "모두 풀면 현재 줄도 선택이 아니다");
        s.reset();
        assert_eq!(s.indices(&r, &all(&r), Some(2)), vec![2]);
    }

    #[test]
    fn shift_selects_a_range_from_a_fixed_anchor() {
        let r = rows(&["a", "b", "c", "d", "e"]);
        let k = keys(&r);
        let mut s = Selection::default();
        s.extend(&k, &k[3], Some(&k[1]), false);
        assert_eq!(s.indices(&r, &all(&r), Some(3)), vec![1, 2, 3]);
        s.extend(&k, &k[0], Some(&k[3]), false);
        assert_eq!(s.indices(&r, &all(&r), Some(0)), vec![0, 1], "기준점은 그대로");
        s.extend(&k, &k[4], Some(&k[0]), false);
        assert_eq!(s.indices(&r, &all(&r), Some(4)), vec![1, 2, 3, 4]);
    }

    #[test]
    fn ctrl_shift_keeps_the_earlier_marks_and_range_follows_screen_order() {
        let r = rows(&["a", "b", "c", "d", "e"]);
        let k = keys(&r);
        let mut s = Selection::default();
        s.toggle(&k[4], Some(&k[0]));
        s.toggle(&k[2], Some(&k[4]));
        // 화면 순서가 줄 번호와 다르다: c 다음에 b.
        let order = vec![k[0].clone(), k[2].clone(), k[1].clone(), k[3].clone(), k[4].clone()];
        s.extend(&order, &k[1], Some(&k[2]), true);
        assert_eq!(s.indices(&r, &all(&r), None), vec![0, 1, 2, 4]);
    }

    #[test]
    fn selection_stays_on_the_same_files_after_reorder_and_late_rows() {
        let r = rows(&["a", "b", "c"]);
        let k = keys(&r);
        let mut s = Selection::default();
        s.toggle(&k[1], Some(&k[0]));
        let later = rows(&["z", "c", "b", "a"]);
        s.retain(&later, &all(&later));
        let names: Vec<_> = s.indices(&later, &all(&later), Some(0)).iter().map(|&i| later[i].name.clone()).collect();
        assert_eq!(names, ["b", "a"]);
    }

    #[test]
    fn vanished_or_hidden_files_are_dropped_not_replaced() {
        let r = rows(&["a", "b", "c"]);
        let k = keys(&r);
        let mut s = Selection::default();
        s.toggle(&k[1], Some(&k[0]));
        assert_eq!(s.indices(&r, &[1, 2], Some(0)), vec![1], "숨은 줄은 대상이 아니다");
        let other = rows(&["x", "y"]);
        s.retain(&other, &all(&other));
        assert!(s.indices(&other, &all(&other), Some(0)).is_empty(), "다른 파일이 선택돼 보이면 안 된다");
        s.reset();
        assert!(s.indices(&r, &[1, 2], Some(0)).is_empty(), "한 개 선택도 숨은 줄은 제외");
    }

    #[test]
    fn plain_press_respects_the_open_clicks_setting_on_release() {
        let k = keys(&rows(&["a", "b"]));
        for (mode, open) in [(1u8, true), (2, false)] {
            let mut s = Selection::default();
            let p = press(&mut s, false, false, false, mode, &k, &k[1], Some(&k[0]));
            assert!(!p.open_now, "누르는 순간에는 열지 않는다(끌 수 있어야 한다)");
            assert_eq!(p.gesture, Some(Gesture { key: k[1].clone(), collapse: false, open }));
        }
        let mut s = Selection::default();
        assert!(press(&mut s, false, false, true, 2, &k, &k[1], Some(&k[1])).open_now);
        assert!(!press(&mut s, false, false, true, 1, &k, &k[1], Some(&k[1])).open_now);
    }

    #[test]
    fn modifier_press_never_opens() {
        let k = keys(&rows(&["a", "b", "c"]));
        for mode in [1u8, 2] {
            for double in [false, true] {
                for (ctrl, shift) in [(true, false), (false, true), (true, true)] {
                    let mut s = Selection::default();
                    let p = press(&mut s, ctrl, shift, double, mode, &k, &k[2], Some(&k[0]));
                    assert_eq!(p, Press { open_now: false, gesture: None });
                    assert!(s.is_multi());
                }
            }
        }
    }

    #[test]
    fn pressing_inside_a_multi_selection_keeps_it_for_dragging() {
        let r = rows(&["a", "b", "c"]);
        let k = keys(&r);
        let mut s = Selection::default();
        s.toggle(&k[1], Some(&k[0]));
        let p = press(&mut s, false, false, false, 2, &k, &k[0], Some(&k[1]));
        assert!(p.gesture.unwrap().collapse);
        assert_eq!(s.indices(&r, &all(&r), Some(0)), vec![0, 1]);
        let p = press(&mut s, false, false, false, 2, &k, &k[2], Some(&k[0]));
        assert!(!p.gesture.unwrap().collapse);
        assert!(!s.is_multi(), "선택 밖을 누르면 그 한 개");
    }

    #[test]
    fn clicked_slot_matches_what_is_drawn() {
        // 그리기: 순번 s 는 줄 (s - top) / 2, 칸 (s - top) % 2 (바둑판), 목록은 줄 s - top.
        for top in [0usize, 1, 4] {
            for offset in 0..8usize {
                assert_eq!(slot_at(top, offset / 2, offset % 2, true), top + offset, "grid top={top}");
                assert_eq!(slot_at(top, offset, 0, false), top + offset);
            }
        }
    }

    #[test]
    fn drag_needs_more_than_the_system_slop() {
        assert!(!drag_started((10, 10), (14, 14), (4, 4)));
        assert!(drag_started((10, 10), (15, 10), (4, 4)));
        assert!(drag_started((10, 10), (10, 5), (4, 4)));
    }

    #[test]
    fn targets_skip_pathless_rows_and_duplicates() {
        let mut r = rows(&["a", "b"]);
        r.push(row("A"));
        r.push(Row { name: "경로 없음".into(), doc_id: 7, ..Row::default() });
        let t = targets(&r, &all(&r));
        assert_eq!(t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn menu_has_only_the_six_safe_commands() {
        assert!(menu_items(&[]).is_empty());
        let one = menu_items(&[target("C:\\합성\\a.hwp", false)]);
        assert_eq!(one.iter().map(|i| i.command).collect::<Vec<_>>(), Command::ALL);
        assert!(one.iter().all(|i| i.enabled));
        let labels: String = one.iter().map(|i| i.label.as_str()).collect();
        for banned in ["삭제", "이름 바꾸기", "이동", "잘라내기"] {
            assert!(!labels.contains(banned), "{banned}");
        }
        let many = menu_items(&[target("C:\\합성\\a.hwp", false), target("C:\\합성\\b.hwp", false)]);
        assert!(many[0].label.contains("2개"));
        for item in &many {
            assert_eq!(item.enabled, item.command != Command::Properties, "{:?}", item.command);
        }
        for c in Command::ALL {
            assert_eq!(Command::from_id(c.id()), Some(c));
        }
        assert_eq!(Command::from_id(0), None);
    }

    #[test]
    fn menu_key_and_shift_f10_open_the_result_menu() {
        const KEYDOWN: u32 = 0x100;
        const KEYUP: u32 = 0x101;
        const SYSKEYDOWN: u32 = 0x104;
        assert_eq!(menu_key(KEYDOWN, 0x5d, false), MenuKey::Open);
        assert_eq!(menu_key(KEYUP, 0x5d, false), MenuKey::Swallow);
        assert_eq!(menu_key(SYSKEYDOWN, 0x79, true), MenuKey::Open);
        assert_eq!(menu_key(KEYDOWN, 0x79, true), MenuKey::Open);
        assert_eq!(menu_key(SYSKEYDOWN, 0x79, false), MenuKey::Pass);
        assert_eq!(menu_key(KEYDOWN, 0x0d, false), MenuKey::Pass);
    }

    #[test]
    fn opening_many_is_confirmed_and_capped() {
        assert_eq!(open_plan(0), OpenPlan::Nothing);
        assert_eq!(open_plan(1), OpenPlan::Direct);
        assert!(matches!(open_plan(2), OpenPlan::Confirm(m) if m.contains("2개")));
        assert!(matches!(open_plan(OPEN_LIMIT), OpenPlan::Confirm(_)));
        assert!(matches!(open_plan(OPEN_LIMIT + 1), OpenPlan::Refuse(m) if m.contains("20개")));
    }

    #[test]
    fn folder_opening_collapses_same_parent() {
        let t = [
            target("C:\\합성\\a.hwp", false),
            target("C:\\합성\\b.hwp", false),
            target("C:\\합성\\하위\\c.hwp", false),
        ];
        let folders = open_items(&t, true);
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0].0, t[0].path);
        assert_eq!(folders[0].1, "C:\\합성");
        assert_eq!(folders[1].1, "C:\\합성\\하위");
        let files = open_items(&t, false);
        assert_eq!(files.len(), 3);
        assert_eq!(files[2], (t[2].path.clone(), t[2].path.clone()));
    }

    #[test]
    fn hdrop_payload_is_a_wide_dropfiles_block() {
        let paths = vec!["C:\\합성\\보고서 1.hwp".to_string(), "D:\\x😀.txt".to_string()];
        let b = hdrop_payload(&paths).unwrap();
        assert_eq!(&b[0..4], &20u32.to_le_bytes());
        assert_eq!(&b[4..16], &[0u8; 12], "pt·fNC");
        assert_eq!(&b[16..20], &1u32.to_le_bytes(), "fWide");
        let units: Vec<u16> = b[20..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(&units[units.len() - 2..], &[0, 0]);
        let got: Vec<String> = units[..units.len() - 2]
            .split(|&u| u == 0)
            .map(|s| String::from_utf16(s).unwrap())
            .collect();
        assert_eq!(got, paths);
        assert!(hdrop_payload(&[]).is_err());
        assert!(hdrop_payload(&[String::new()]).is_err());
        assert!(hdrop_payload(&["C:\\a\0b".to_string()]).is_err());
    }

    #[test]
    fn slow_disk_checks_time_out_without_blocking() {
        let started = std::time::Instant::now();
        let slow = probe_with_timeout("Z:\\x", Duration::from_millis(50), |_| {
            std::thread::sleep(Duration::from_secs(3));
            true
        });
        assert_eq!(slow, PathState::Unreachable);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(probe_with_timeout("Z:\\x", Duration::from_secs(2), |_| false), PathState::Missing);
        assert_eq!(probe_with_timeout("Z:\\x", Duration::from_secs(2), |_| true), PathState::Ready);
    }

    #[test]
    fn a_dead_drive_is_waited_for_only_once() {
        let paths: Vec<String> = ["Z:\\a", "z:\\b", "C:\\c", "Z:\\d"].map(String::from).to_vec();
        let mut asked = Vec::new();
        let states = check_paths(&paths, |p| {
            asked.push(p.to_string());
            if p.starts_with(['Z', 'z']) { PathState::Unreachable } else { PathState::Missing }
        });
        assert_eq!(states, [PathState::Unreachable, PathState::Unreachable, PathState::Missing, PathState::Unreachable]);
        assert_eq!(asked, ["Z:\\a", "C:\\c"]);
    }

    #[test]
    fn missing_and_unsafe_paths_are_reported_not_used() {
        let paths = ["C:\\a.exe", "C:\\gone.hwp", "\\\\host\\x.hwp"].map(String::from).to_vec();
        let (ready, failed) = split_existing(&paths, |p| {
            assert!(!p.starts_with("\\\\"), "UNC 는 확인도 하지 않는다");
            if p.contains("gone") { PathState::Missing } else { PathState::Ready }
        });
        // 복사·끌기는 실행 파일도 허용한다(실행하지 않는다).
        assert_eq!(ready, ["C:\\a.exe"]);
        assert_eq!(failed.len(), 2);
        assert!(failed.contains(&("C:\\gone.hwp".into(), "없는 파일".into())));
    }

    #[test]
    fn open_all_launches_only_safe_existing_items_and_reports_the_rest() {
        let item = |a: &str| (a.to_string(), a.to_string());
        let items = [item("C:\\ok.hwp"), item("C:\\bad.exe"), item("C:\\gone.hwp"), item("C:\\fail.pdf")];
        let mut launched = Vec::new();
        let failed = open_all(
            &items,
            |p| if p.contains("gone") { PathState::Missing } else { PathState::Ready },
            |p| {
                launched.push(p.to_string());
                if p.contains("fail") { Err("연결 앱 없음".into()) } else { Ok(()) }
            },
        );
        assert_eq!(launched, ["C:\\ok.hwp", "C:\\fail.pdf"]);
        assert_eq!(
            failed.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(),
            ["C:\\bad.exe", "C:\\gone.hwp", "C:\\fail.pdf"]
        );
        assert_eq!(failed[1].1, "없는 파일");
        assert_eq!(failed[2].1, "연결 앱 없음");
    }

    #[test]
    fn failures_are_reported_by_name() {
        assert_eq!(failure_message(&[]), "");
        let one = failure_message(&[("C:\\합성\\a.hwp".into(), "없는 파일".into())]);
        assert!(one.contains("a.hwp") && one.contains("없는 파일") && !one.contains("합성"), "{one}");
        let many: Vec<_> = (0..5).map(|i| (format!("C:\\{i}.txt"), "연결 안 됨".to_string())).collect();
        let m = failure_message(&many);
        assert!(m.contains("5개") && m.contains("0.txt"), "{m}");
    }
}
