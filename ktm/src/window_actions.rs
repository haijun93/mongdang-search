//! 결과 다루기(KTMACT1)의 창 쪽: 선택 표시 유지, 클릭·끌기, 오른쪽 클릭 메뉴, 여러 개 열기.
//! 판단은 `ktm::actions`, Windows 호출은 `ktm::shell`. 모달(메뉴·확인 창·끌기)을 띄울 때는 UI 를 빌리지 않는다.
use super::*;
use ktm::{actions, shell};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;

/// 작업 스레드가 끝났다는 알림. 내용은 `DONE` 에 두고 메시지에는 아무것도 싣지 않는다.
pub(super) const DONE_MESSAGE: u32 = WM_APP + 24;
/// 앞 작업이 이 시간 넘게 답이 없으면 새 요청을 받는다.
const BUSY_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);
/// 끌기를 시작할 때 파일 확인을 기다리는 시간(UI 가 멈추지 않게 짧게).
const DRAG_CHECK_LIMIT: std::time::Duration = std::time::Duration::from_millis(500);

enum Outcome {
    Opened { generation: u64, failed: Vec<(String, String)> },
    Checked { command: actions::Command, ready: Vec<String>, failed: Vec<(String, String)> },
}

static DONE: Mutex<Vec<Outcome>> = Mutex::new(Vec::new());

pub(super) fn visible_rows(u: &Ui) -> Vec<usize> {
    ktm::layout::settings_visible_indices(
        &u.rows,
        &u.settings,
        u.state.selected_folder.as_deref(),
        &u.state.options.within_query,
        u.state.options.exclude_filename,
        &u.state.options.file_types,
        u.state.options.collapsed_filename,
        u.state.options.collapsed_body,
    )
}

pub(super) fn focus_key(u: &Ui) -> Option<String> {
    u.state.selected.and_then(|i| u.rows.get(i)).map(actions::row_key)
}

/// 목록·필터가 바뀐 뒤: 사라지거나 숨은 파일의 선택을 버린다.
pub(super) fn reconcile(u: &mut Ui) {
    if u.marks.is_multi() {
        let visible = visible_rows(u);
        u.marks.retain(&u.rows, &visible);
    }
}

/// 줄 순서가 바뀐 뒤 현재 줄을 같은 파일로 옮긴다. 그 파일이 없어졌으면 아무것도 고르지 않는다.
pub(super) fn restore_focus(u: &mut Ui, previous: Option<String>) {
    if let Some(key) = previous {
        u.state.selected = actions::find_row(&u.rows, &key);
    }
    reconcile(u);
}

/// 새 검색·다른 쪽 목록: 선택과 대기 중인 클릭을 비운다.
pub(super) fn clear(u: &mut Ui) {
    u.marks.reset();
    u.gesture = None;
}

pub(super) fn row_selected(u: &Ui, index: usize) -> bool {
    if u.marks.is_multi() {
        u.rows.get(index).is_some_and(|row| u.marks.contains(&actions::row_key(row), None))
    } else {
        u.state.selected == Some(index)
    }
}

fn selected_targets(u: &Ui) -> Vec<actions::Target> {
    if u.state.phase != Phase::Results {
        return Vec::new();
    }
    let visible = visible_rows(u);
    actions::targets(&u.rows, &u.marks.indices(&u.rows, &visible, u.state.selected))
}

/// 여러 개 선택 중의 상태 줄.
pub(super) fn selection_status(u: &Ui) -> Option<String> {
    (u.marks.is_multi() && u.state.phase == Phase::Results)
        .then(|| format!("{}개 선택 · 오른쪽 클릭(Shift+F10): 메뉴", selected_targets(u).len()))
}

fn status(h: HWND, message: impl Into<String>) {
    let message = message.into();
    edit(|u| u.status_text = message);
    unsafe { InvalidateRect(h, null(), 0) };
}

/// 클라이언트 좌표의 결과 줄: (줄 번호, [폴더 열기] 단추 위인지).
pub(super) fn row_at(h: HWND, x: i32, y: i32) -> Option<(usize, bool)> {
    let mut client: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut client) };
    let top_y = with(|u| list_top_coord(h, u));
    let rh = row_height(h);
    let side_w = {
        let full = scale(h, SIDEBAR_W);
        with(|u| ktm::layout::sidebar_width_px(u.state.options.sidebar_open, client.right, full))
    };
    let preview_h = with(|u| {
        fitting_preview_height(client.bottom - top_y - scale(h, STATUS_H), rh, scale(h, PREVIEW_H),
            u.state.selected.is_some() && !u.rows.is_empty())
    });
    if x < side_w || y < top_y || y >= client.bottom - scale(h, STATUS_H) - preview_h {
        return None;
    }
    let (top, grid, ids, len) = with(|u| (u.top, u.state.options.grid_view, visible_rows(u), u.rows.len()));
    let line = (y - top_y) / rh;
    let col = usize::from(x >= side_w + (client.right - side_w) / 2);
    let index = ids.get(actions::slot_at(top, line as usize, col, grid)).copied().filter(|&i| i < len)?;
    let row_top = top_y + line * rh;
    let row_right = if grid {
        let card_w = (client.right - side_w - scale(h, 24)) / 2;
        side_w + scale(h, 8) + col as i32 * (card_w + scale(h, 8)) + card_w
    } else {
        client.right
    };
    let button = calc_folder_button_rect(row_top, row_right, scale(h, 6), scale(h, 4),
        scale(h, ROW_FOLDER_W), scale(h, 22));
    Some((index, hit_folder_button(x, y, button)))
}

/// 결과 줄 왼쪽 단추 누름(두 번 클릭 포함). `flags` 는 마우스 메시지의 wParam.
pub(super) fn left_down(h: HWND, x: i32, y: i32, flags: usize, double: bool) {
    const MK_CONTROL_FLAG: usize = 0x0008;
    const MK_SHIFT_FLAG: usize = 0x0004;
    let Some((index, folder_button)) = row_at(h, x, y) else { return };
    if folder_button {
        edit(clear);
        event(h, Event::Select(index));
        event(h, Event::Open { folder: true });
        return;
    }
    if with(|u| u.state.phase) != Phase::Results {
        return;
    }
    let press = edit(|u| {
        let order: Vec<String> = visible_rows(u).iter().map(|&i| actions::row_key(&u.rows[i])).collect();
        let key = actions::row_key(&u.rows[index]);
        let focus = focus_key(u);
        actions::press(&mut u.marks, flags & MK_CONTROL_FLAG != 0, flags & MK_SHIFT_FLAG != 0, double,
            u.settings.open_clicks, &order, &key, focus.as_deref())
    });
    event(h, Event::Select(index));
    if press.open_now {
        event(h, Event::Open { folder: false });
    }
    if let Some(gesture) = press.gesture {
        edit(|u| u.gesture = Some((gesture, (x, y))));
        unsafe { SetCapture(h) };
    }
}

/// 누른 채 움직이면 선택한 파일을 복사로 끌기 시작한다.
pub(super) fn mouse_move(h: HWND, x: i32, y: i32, flags: usize) {
    const MK_LBUTTON_FLAG: usize = 0x0001;
    let Some(from) = with(|u| u.gesture.as_ref().map(|g| g.1)) else { return };
    if flags & MK_LBUTTON_FLAG == 0 {
        edit(|u| u.gesture = None);
        unsafe { ReleaseCapture() };
        return;
    }
    let slop = unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
    if !actions::drag_started(from, (x, y), slop) {
        return;
    }
    let Some((gesture, _)) = edit(|u| u.gesture.take()) else { return };
    unsafe { ReleaseCapture() };
    let targets = with(selected_targets);
    // 누른 파일이 그사이 목록에서 빠졌으면 다른 파일을 끌지 않는다.
    if !targets.iter().any(|t| ktm::backend::unified::path_key(&t.path) == gesture.key) {
        return;
    }
    let paths: Vec<String> = targets.into_iter().map(|t| t.path).collect();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(actions::split_existing(&paths, shell::probe));
    });
    let Ok((ready, failed)) = rx.recv_timeout(DRAG_CHECK_LIMIT) else {
        status(h, "파일에 연결할 수 없어 끌지 않았습니다");
        return;
    };
    if !failed.is_empty() {
        status(h, actions::failure_message(&failed));
    }
    if !ready.is_empty() {
        if let Err(error) = shell::drag(h as isize, &ready) {
            status(h, format!("끌어 놓기 실패: {error}"));
        }
    }
}

pub(super) fn left_up(h: HWND) {
    // 먼저 꺼낸다: ReleaseCapture 가 WM_CAPTURECHANGED 로 대기 상태를 지운다.
    // 그사이 새 검색이 대기 상태를 지웠어도 마우스 잡기는 놓는다.
    let gesture = edit(|u| u.gesture.take());
    unsafe {
        if GetCapture() == h {
            ReleaseCapture();
        }
    }
    let Some((gesture, _)) = gesture else { return };
    let Some(index) = with(|u| actions::find_row(&u.rows, &gesture.key)) else { return };
    if gesture.collapse {
        edit(|u| u.marks.reset());
        event(h, Event::Select(index));
    }
    if gesture.open {
        // 누른 뒤 늦은 결과로 줄이 옮겨졌어도 누른 파일을 연다.
        event(h, Event::Select(index));
        event(h, Event::Open { folder: false });
    }
}

pub(super) fn right_up(h: HWND, x: i32, y: i32) {
    let Some((index, _)) = row_at(h, x, y) else { return };
    if with(|u| u.state.phase) != Phase::Results {
        return;
    }
    if !with(|u| row_selected(u, index)) {
        edit(|u| u.marks.reset());
        event(h, Event::Select(index));
    }
    let mut point = POINT { x, y };
    unsafe { ClientToScreen(h, &mut point) };
    show_menu(h, point);
}

/// 키보드(메뉴 키·Shift+F10)로 열 때의 위치: 현재 줄 바로 아래.
fn keyboard_menu_point(h: HWND) -> POINT {
    let mut client: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(h, &mut client) };
    let top_y = with(|u| list_top_coord(h, u));
    let rh = row_height(h);
    let (position, top, grid) = with(|u| {
        let visible = visible_rows(u);
        let position = u.state.selected.and_then(|i| visible.iter().position(|&v| v == i));
        (position.unwrap_or(u.top), u.top, u.state.options.grid_view)
    });
    let line = position.saturating_sub(top) / if grid { 2 } else { 1 };
    let mut point = POINT {
        x: client.right / 3,
        y: (top_y + (line as i32 + 1) * rh).min(client.bottom - scale(h, STATUS_H)),
    };
    unsafe { ClientToScreen(h, &mut point) };
    point
}

/// 메뉴 키·Shift+F10 을 처리했으면 true. 고른 결과가 없으면 입력칸 메뉴가 그대로 뜬다.
pub(super) fn menu_key(h: HWND, message: u32, vk: u16) -> bool {
    let shift = unsafe { GetKeyState(VK_SHIFT as i32) } < 0;
    let kind = actions::menu_key(message, vk, shift);
    if kind == actions::MenuKey::Pass || with(|u| u.modal.is_some() || selected_targets(u).is_empty()) {
        return false;
    }
    if kind == actions::MenuKey::Open {
        show_menu(h, keyboard_menu_point(h));
    }
    true
}

fn show_menu(h: HWND, at: POINT) {
    // 메뉴를 띄운 동안 늦은 결과가 와도, 메뉴를 열 때 고른 파일에만 적용한다.
    let targets = with(selected_targets);
    let items = actions::menu_items(&targets);
    if items.is_empty() {
        return;
    }
    unsafe { InvalidateRect(h, null(), 0) };
    let chosen = unsafe {
        UpdateWindow(h);
        let menu = CreatePopupMenu();
        for item in &items {
            if item.command == actions::Command::CopyFiles || item.command == actions::Command::Properties {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
            let flags = MF_STRING | if item.enabled { 0 } else { MF_GRAYED };
            AppendMenuW(menu, flags, item.command.id() as usize, wide(&item.label).as_ptr());
        }
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, 0, h, null());
        DestroyMenu(menu);
        SetFocus(with(|u| u.edit));
        chosen
    };
    if let Some(command) = actions::Command::from_id(chosen as u32) {
        run(h, command, targets);
    }
}

fn run(h: HWND, command: actions::Command, targets: Vec<actions::Target>) {
    use actions::Command;
    match command {
        Command::Open => open(h, targets, false),
        Command::OpenFolder => open(h, targets, true),
        Command::CopyPaths | Command::CopyNames => {
            let names = command == Command::CopyNames;
            let lines: Vec<&str> = targets.iter().map(|t| if names { &t.name } else { &t.path }.as_str()).collect();
            let what = if names { "이름" } else { "경로" };
            status(h, match copy_text_to_clipboard(h, &lines.join("\r\n")) {
                Ok(()) => format!("{what} {}개를 복사했습니다", lines.len()),
                Err(error) => error,
            });
        }
        Command::CopyFiles | Command::Properties => {
            let paths: Vec<String> = targets.into_iter().map(|t| t.path).collect();
            start(h, "파일 확인 중…", move || {
                let (ready, failed) = actions::split_existing(&paths, shell::probe);
                Outcome::Checked { command, ready, failed }
            });
        }
    }
}

/// 디스크를 건드리는 일은 작업 스레드에서 한다(끊긴 드라이브에도 창이 멈추지 않게).
fn start(h: HWND, message: &str, work: impl FnOnce() -> Outcome + Send + 'static) {
    if with(|u| u.busy.is_some_and(|since| since.elapsed() < BUSY_LIMIT)) {
        status(h, "앞 작업을 처리하는 중입니다");
        return;
    }
    edit(|u| u.busy = Some(Instant::now()));
    status(h, message);
    let window = h as usize;
    std::thread::spawn(move || {
        let outcome = work();
        if let Ok(mut done) = DONE.lock() {
            done.push(outcome);
        }
        unsafe { PostMessageW(window as HWND, DONE_MESSAGE, 0, 0) };
    });
}

fn open(h: HWND, targets: Vec<actions::Target>, folder: bool) {
    open_pairs(h, actions::open_items(&targets, folder));
}

fn open_pairs(h: HWND, items: Vec<(String, String)>) {
    match actions::open_plan(items.len()) {
        actions::OpenPlan::Nothing => return status(h, "선택한 결과가 없습니다"),
        actions::OpenPlan::Refuse(message) => return status(h, message),
        actions::OpenPlan::Confirm(message) => {
            let answer = unsafe {
                let answer = MessageBoxW(h, wide(&message).as_ptr(), wide(ktm::APP_NAME).as_ptr(),
                    MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_TOPMOST);
                SetFocus(with(|u| u.edit));
                answer
            };
            if answer != IDOK {
                return;
            }
        }
        actions::OpenPlan::Direct => {}
    }
    let generation = with(|u| u.state.generation);
    start(h, "여는 중…", move || Outcome::Opened { generation, failed: shell::open_items(&items) });
}

/// Enter·Ctrl+Enter·클릭으로 현재 줄 하나를 연다. 화면에서 숨은 줄은 열지 않는다.
pub(super) fn open_row(h: HWND, index: usize, folder: bool) {
    let path = with(|u| visible_rows(u).contains(&index).then(|| u.rows.get(index).map(|r| r.path.clone())).flatten());
    let Some(path) = path else { return status(h, "선택한 결과가 없습니다") };
    let target = actions::Target { path: path.replace('/', "\\"), name: String::new(), is_dir: false };
    open(h, vec![target], folder);
}

/// 여러 개 선택 중의 Enter·Ctrl+Enter. 처리했으면 true.
pub(super) fn enter(h: HWND, folder: bool) -> bool {
    if !with(|u| u.marks.is_multi() && u.state.phase == Phase::Results && u.state.selected_autocomplete.is_none()) {
        return false;
    }
    open(h, with(selected_targets), folder);
    true
}

/// Shift+방향키·Shift+PageUp/Down: 화면 순서로 범위를 넓힌다. 처리했으면 true.
pub(super) fn shift_move(h: HWND, delta: isize) -> bool {
    let next = edit(|u| {
        if u.state.phase != Phase::Results || u.state.query.trim().is_empty() || u.state.selected_autocomplete.is_some() {
            return None;
        }
        let visible = visible_rows(u);
        let order: Vec<String> = visible.iter().map(|&i| actions::row_key(&u.rows[i])).collect();
        let current = u.state.selected.and_then(|i| visible.iter().position(|&v| v == i)).unwrap_or(0);
        let next = current.saturating_add_signed(delta).min(visible.len().checked_sub(1)?);
        let focus = focus_key(u);
        u.marks.extend(&order, &order[next], focus.as_deref(), false);
        Some(visible[next])
    });
    let Some(index) = next else { return false };
    event(h, Event::Select(index));
    true
}

pub(super) fn finished(h: HWND) {
    let outcomes = DONE.lock().map(|mut done| std::mem::take(&mut *done)).unwrap_or_default();
    for outcome in outcomes {
        edit(|u| u.busy = None);
        match outcome {
            Outcome::Opened { generation, failed } => {
                if failed.is_empty() {
                    status(h, "");
                    // 그사이 새 검색을 시작했으면 창을 닫지 않는다.
                    if with(|u| u.state.generation) == generation {
                        event(h, Event::Hide);
                    }
                } else {
                    status(h, "");
                    event(h, Event::OpenFailed(format!("열지 못했습니다 · {}", actions::failure_message(&failed))));
                }
            }
            Outcome::Checked { command, ready, failed } => {
                let note = actions::failure_message(&failed);
                if ready.is_empty() {
                    status(h, note);
                } else if command == actions::Command::CopyFiles {
                    status(h, match shell::copy_files(h as isize, &ready) {
                        Ok(()) if note.is_empty() => format!("파일 {}개를 복사했습니다", ready.len()),
                        Ok(()) => format!("파일 {}개 복사 · {note}", ready.len()),
                        Err(error) => error,
                    });
                } else {
                    match shell::properties(&ready[0]) {
                        // 검색창은 늘 위에 있으므로 속성 창이 가려지지 않게 숨긴다.
                        Ok(()) => {
                            status(h, "");
                            event(h, Event::Hide);
                        }
                        Err(error) => status(h, error),
                    }
                }
            }
        }
    }
}
