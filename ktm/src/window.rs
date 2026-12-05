//! Win32 입력/IME + GDI 이중 버퍼. 검색 스레드는 이벤트로만 깨며 창 상태는 step으로만 바꾼다.
//! 퀵몽땅클립보드(kagent/src/popup.rs)와 ui-core/ui_theme 스타일을 적용한 재디자인.
#[path = "frame.rs"]
pub(crate) mod frame;
#[path = "window_probe.rs"]
mod probe;
#[path = "window_capture.rs"]
mod capture;
#[path = "window_actions.rs"]
mod result_actions;

use ktm::{
    backend::{Answer, Backend, Row},
    layout::*,
    settings::Settings,
    tm_state::{self, DateFilter, Effect, Event, Phase, State, Tab},
    tray,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::*,
        Input::{Ime::*, KeyboardAndMouse::*},
        WindowsAndMessaging::*,
    },
};

const READY: u32 = WM_APP + 21;
const WARMED: u32 = WM_APP + 22;
/// 통합 검색의 빈 중간 화면만 한 번 미룬다. 결과 도착·숨김 때 해제한다.
const LOADING_PAINT_TIMER: usize = 1;
/// 창 클래스(원본 앱과 겹치지 않음, [`ktm::WINDOW_CLASS`]).
pub(crate) const CLASS: &str = ktm::WINDOW_CLASS;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// (세대, 검색어, 칸, 시작 시각, 취소, 파일명 정렬, 기간 필터, 커스텀 기간, 폴더 필터, 확장자 필터).
type Job = (
    u64,
    String,
    Tab,
    Instant,
    Arc<AtomicBool>,
    &'static str,
    DateFilter,
    Option<(i64, i64)>,
    Option<String>,
    Option<String>,
    tm_state::MatchMode,
    usize,
    bool,
);
/// 스크롤로 새로 보이게 된 줄의 원문 찾기: (세대, [(줄 번호, 줄)], 강조 낱말).
type SnipJob = (u64, Vec<(usize, Row)>, Vec<String>, bool);

fn should_hide_on_close(minimize_to_tray: bool) -> bool {
    minimize_to_tray
}

#[cfg(test)]
mod close_policy_tests {
    use super::should_hide_on_close;

    #[test]
    fn close_policy_follows_tray_setting() {
        assert!(should_hide_on_close(true));
        assert!(!should_hide_on_close(false));
    }
}

/// 일꾼 대기열: 검색은 늘 최신 하나, 원문 찾기도 최신 하나(검색 먼저).
#[derive(Default)]
struct Pending {
    search: Vec<Job>,
    snippets: Option<SnipJob>,
    export: Option<(Job, ktm::export::ExportFormat)>,
}

#[derive(Clone, Copy)]
struct WorkTimes {
    picked: Instant,
    done: Instant,
}

enum Reply {
    UnifiedSession(u64, ktm::backend::unified::Session),
    Unified(u64, ktm::backend::unified::Snapshot, Instant, WorkTimes),
    Search(u64, Tab, Result<Answer, String>, Instant, WorkTimes),
    Snippets(u64, Vec<(usize, Row)>),
    TopTopics(Vec<String>),
    /// 색인 개요: 전체 문서 수와 문서가 든 폴더별 문서 수(QMSUI3).
    Overview(u64, Vec<(String, u32)>),
    /// 파일명 0건일 때 확인한 검색 범위.
    Coverage(u64, ktm::notice::NameCoverage),
    /// SEARCHQ3: 파일명 0건일 때 서비스가 계산한 오타 제안(고친 검색어).
    Suggest(u64, Vec<String>),
}

struct Ui {
    state: State,
    rows: Vec<Row>,
    /// 여러 개 선택(경로 기준). 비어 있으면 `state.selected` 한 개.
    marks: ktm::actions::Selection,
    /// 결과 줄을 누른 채인 상태: (놓을 때 할 일, 누른 좌표).
    gesture: Option<(ktm::actions::Gesture, (i32, i32))>,
    /// 파일 확인·열기 작업을 시작한 시각.
    busy: Option<Instant>,
    combined_batches: Vec<(tm_state::ResultKind, Vec<Row>)>,
    unified_session: Option<ktm::backend::unified::Session>,
    unified_cursors: Vec<ktm::backend::unified::Cursor>,
    unified_page: usize,
    terms: Vec<String>,
    edit: HWND,
    within_edit: HWND,
    days_edit: HWND,
    within_open: bool,
    /// '직접 일수' 입력칸을 띄웠는가.
    days_open: bool,
    /// 색인 전체 문서 수와 문서가 든 폴더별 문서 수(색인 개요를 받았을 때만).
    index_docs: Option<u64>,
    index_folders: Option<Vec<(String, u32)>>,
    font: HFONT,
    font_bold: HFONT,
    small: HFONT,
    small_bold: HFONT,
    title_font: HFONT,
    glyph: HFONT,
    glyph_big: HFONT,
    brush: HBRUSH,
    /// `--theme` 인자로 고정한 테마. 사용자가 창에서 바꾸면 풀린다.
    forced_theme: Option<String>,
    /// 연동한 원본 앱 설정 파일(`theme_mode`를 읽기만 한다). 독립 모드면 None.
    app_settings: Option<PathBuf>,
    /// 원본 연동 모드(MONGSPLIT1). 색인 서비스 파이프를 고른다.
    link: ktm::link::Mode,
    tx: Arc<(Mutex<Pending>, Condvar)>,
    rx: mpsc::Receiver<Reply>,
    status: mpsc::Sender<String>,
    top: usize,
    timing: Option<Instant>,
    first_input_paint: Option<Instant>,
    last_input_paint_ms: Option<f64>,
    unified_paint: Option<(Instant, bool)>,
    /// 마지막으로 그린 옵션 줄의 아래 끝. 연관 검색어 칩 줄이 늘거나 줄어 옵션 줄이 움직였으면
    /// 결과 영역만 다시 그리지 않고 창 전체를 그린다(UNIFIED3).
    painted_options_bottom: i32,
    unified_names_painted: bool,
    loading_painted: bool,
    loading_timer_fires: usize,
    /// External input clock, populated only by the isolated measurement probe.
    probe_input: Option<Instant>,
    ready_at: Option<Instant>,
    /// 이번 검색의 소요 시간. `timing`은 첫 그림 뒤 비우므로 요약 줄은 이 값을 쓴다.
    elapsed_secs: Option<f64>,
    coverage: Option<ktm::notice::NameCoverage>,
    /// SEARCHQ3: '이것을 찾으셨나요?' 제안과 그린 자리(누르기 확인용).
    suggestions: Vec<String>,
    /// SEARCHQ3: 사용자 약어 목록(설정 폴더의 abbreviations.tsv).
    user_abbreviations: ktm::abbrev::UserList,
    /// 받은 결과가 설정(제외 폴더·하위 폴더)에서 모두 빠졌다.
    hidden_by_settings: bool,
    hotkey: String,
    hotkey_error: String,
    /// MONGSPLIT2: 고른 단축키를 다른 앱이 써서 대안 단축키로 열 때의 안내(빈 검색 창에 보인다).
    hotkey_notice: String,
    cancel: Arc<AtomicBool>,
    settings_path: PathBuf,
    warmed: bool,
    name_sort: usize,
    body_sort: ktm::backend::BodySort,
    // 호버 상태
    hover_head_btn: Option<HeadButton>,
    hover_row: Option<usize>,
    hover_folder_btn: Option<usize>,
    hover_tab: Option<usize>,
    status_text: String,
    /// 통합 검색 갈래(파일명·위계·본문) 중 실패한 것의 오류 문구(한 검색 동안).
    leg_errors: Vec<String>,
    smart_presets: Vec<ktm::settings::SmartPreset>,
    recent_query_times: Vec<u64>,
    modal: Option<ktm::layout::ModalKind>,
    modal_tab: usize,
    pending_ui_scale: u32,
    settings: Settings,
    /// MONGSPLIT3: 설정 창 '본문 색인' 탭 화면(탭을 열 때·누른 뒤 색인 서비스에서 새로 받음).
    content_view: Option<ktm::content_ui::ContentView>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// SEARCHQ3: 마지막으로 그린 '이것을 찾으셨나요?' 제안 자리와 글(누르기 확인용).
    static SUGGESTION_RECTS: RefCell<Vec<(RECT, String)>> = const { RefCell::new(Vec::new()) };
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn local_drives() -> Vec<PathBuf> {
    ('A'..='G')
        .filter_map(|c| {
            let path = PathBuf::from(format!("{c}:\\"));
            path.is_dir().then_some(path)
        })
        .collect()
}

/// MONGSPLIT3: 설정 창 '본문 색인' 탭 번호.
const CONTENT_TAB: usize = 4;

fn settings_tab_count(kind: ktm::layout::ModalKind) -> usize {
    if kind == ktm::layout::ModalKind::Statistics { 2 } else { 5 }
}

/// 색인 서비스 파이프 이름(`--pipe-name` 이 있으면 그것).
fn service_pipe() -> String {
    let args: Vec<String> = std::env::args().collect();
    args.windows(2)
        .find(|w| w[0] == "--pipe-name")
        .map(|w| w[1].clone())
        .unwrap_or_else(|| with(|u| u.link).pipe().to_owned())
}

/// '본문 색인' 탭 상태를 색인 서비스에서 새로 받는다(가벼운 파이프 호출 하나).
fn refresh_content_view() {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    let view = match ktm::backend::pipe_content(&service_pipe(), &serde_json::json!({"command":"content_status"})) {
        Ok(v) => ktm::content_ui::view(&v, now),
        Err(e) => ktm::content_ui::unreachable(&e),
    };
    edit(|u| u.content_view = Some(view));
}

/// '본문 색인' 탭 안 클릭.
unsafe fn content_click(h: HWND, x: i32, y: i32, content: RECT) {
    use ktm::content_ui::Action;
    let line = scale(h, 38);
    let list = scale(h, 26).max(1);
    let view = with(|u| u.content_view.clone());
    let roots = view.as_ref().map_or(0, |v| v.roots.len());
    let right_third = content.left + (content.right - content.left) * 2 / 3;
    let Some(action) = ktm::content_ui::hit(y - content.top, x >= right_third, line, list, roots) else { return };
    let offline = view.as_ref().is_none_or(|v| v.error.is_some());
    let pipe = service_pipe();
    let paths = view.as_ref().map(|v| v.root_paths.clone()).unwrap_or_default();
    let send = |req: serde_json::Value, done: &str| ktm::backend::pipe_content(&pipe, &req).map(|_| Some(done.to_owned()));
    let result: Result<Option<String>, String> = match action {
        Action::Refresh => Ok(None),
        _ if offline => Ok(None),
        Action::TogglePause => {
            let paused = view.as_ref().is_some_and(|v| v.paused);
            send(serde_json::json!({"command":"content_pause","paused":!paused}), if paused { "본문 색인을 다시 시작했어요" } else { "본문 색인을 잠시 멈췄어요" })
        }
        Action::NextBattery => {
            let next = ktm::content_ui::next_battery(view.as_ref().map_or("", |v| v.battery_mode.as_str()));
            send(serde_json::json!({"command":"content_battery","mode":next}), &format!("배터리 절약 모드일 때: {}", ktm::content_ui::battery_label(next)))
        }
        Action::AddFolder => match pick_folder(h) {
            Some(p) => send(serde_json::json!({"command":"content_roots","roots":ktm::content_ui::with_root(&paths, &p)}), "폴더를 더했어요. 본문을 색인합니다"),
            None => Ok(None),
        },
        Action::Rebuild => {
            let answer = unsafe {
                MessageBoxW(h, wide("본문 색인을 지우고 처음부터 다시 만들까요?\n문서가 많으면 시간이 걸리고, 그동안 본문 검색 결과가 줄어듭니다.").as_ptr(),
                    wide(ktm::APP_NAME).as_ptr(), MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_TOPMOST)
            };
            if answer == IDOK { send(serde_json::json!({"command":"content_rebuild"}), "본문 색인을 처음부터 다시 만들고 있어요") } else { Ok(None) }
        }
        Action::RemoveRoot(k) => {
            let rest: Vec<String> = paths.iter().enumerate().filter(|(i, _)| *i != k).map(|(_, p)| p.clone()).collect();
            send(serde_json::json!({"command":"content_roots","roots":rest}), "폴더를 뺐어요(그 폴더 문서는 본문 검색에서 빠집니다)")
        }
    };
    match result {
        Ok(Some(m)) => edit(|u| u.status_text = m),
        Ok(None) => {}
        Err(e) => edit(|u| u.status_text = e),
    }
    refresh_content_view();
}

fn pick_folder(owner: HWND) -> Option<String> {
    unsafe {
        use windows_sys::Win32::UI::Shell::{
            BIF_RETURNONLYFSDIRS, BROWSEINFOW, ILFree, SHBrowseForFolderW, SHGetPathFromIDListW,
        };
        let mut display = [0u16; 260];
        let title = wide("검색 범위에 추가할 폴더를 선택하세요");
        let info = BROWSEINFOW {
            hwndOwner: owner,
            pidlRoot: null_mut(),
            pszDisplayName: display.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS,
            lpfn: None,
            lParam: 0,
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&info);
        if pidl.is_null() {
            return None;
        }
        let mut path = [0u16; 32768];
        let selected = SHGetPathFromIDListW(pidl, path.as_mut_ptr()) != 0;
        ILFree(pidl);
        if selected {
            Some(String::from_utf16_lossy(
                &path[..path.iter().position(|c| *c == 0).unwrap_or(path.len())],
            ))
        } else {
            None
        }
    }
}

fn with<R>(f: impl FnOnce(&Ui) -> R) -> R {
    UI.with(|u| f(u.borrow().as_ref().unwrap()))
}

fn edit<R>(f: impl FnOnce(&mut Ui) -> R) -> R {
    UI.with(|u| f(u.borrow_mut().as_mut().unwrap()))
}

fn scale(h: HWND, n: i32) -> i32 {
    frame::scale(h, n) * with(|u| u.settings.bounded_ui_scale() as i32) / 100
}

/// `edit(|u| ...)` 안에서는 `scale()`이 쓰는 `with()`가 이미 빌려진 RefCell을 다시 빌려 죽으므로
/// (RefCell already mutably borrowed), 같은 계산을 Ui를 직접 받아 한다.
fn scale_u(h: HWND, n: i32, u: &Ui) -> i32 {
    frame::scale(h, n) * u.settings.bounded_ui_scale() as i32 / 100
}

fn folder_chips(u: &Ui) -> Vec<(String, Option<String>)> {
    if u.state.folder_counts.is_empty() && u.state.selected_folder.is_none() { return Vec::new(); }
    let mut labels = vec![("폴더:".into(), None), ("전체".into(), None)];
    if let Some(sel) = &u.state.selected_folder {
        if !u.state.folder_counts.iter().any(|(f, _)| f == sel) {
            labels.push((sel.clone(), Some(sel.clone())));
        }
    }
    labels.extend(u.state.folder_counts.iter().map(|(f, c)| (format!("{f}({c})"), Some(f.clone()))));
    labels
}

/// 상태줄 오른쪽 '전체 문서·폴더' 값. 폴더 수를 모르면(파이프 서비스) 문서 수만 아는 것으로 보지 않고 숨긴다.
fn index_totals(u: &Ui) -> Option<(u64, usize)> {
    Some((u.index_docs?, u.index_folders.as_ref()?.len()))
}

/// '결과 내' 제목·입력칸 사각형(그리기와 자식 창 배치가 같은 값을 쓴다).
fn within_layout(h: HWND, u: &Ui, span: (i32, i32), top: i32, height: i32) -> (RECT, RECT) {
    unsafe {
        let dc = GetDC(h);
        let old = SelectObject(dc, u.small);
        let prefix_w = frame::text_width(dc, WITHIN_PREFIX);
        SelectObject(dc, old);
        ReleaseDC(h, dc);
        ktm::layout::within_rects(span, top, height, prefix_w, scale_u(h, 100, u))
    }
}

const WITHIN_PREFIX: &str = "결과 내:";

fn today_ymd() -> i64 {
    let (y, m, d) = ktm::backend::current_kst_ymd();
    (y * 10000 + m * 100 + d) as i64
}

/// 기간 칩·기간 메뉴 i번(0=없음 … 6=1년, 7=직접 일수)을 고른다.
unsafe fn choose_period(h: HWND, i: usize) {
    unsafe {
        if let Some(days) = tm_state::DATE_RANGE_CHOICES.get(i).copied() {
            edit(|u| u.days_open = false);
            event(h, Event::SetPeriodDays { days, today: today_ymd() });
        } else {
            let (ed, current) = with(|u| (u.days_edit, u.state.options.days.filter(|d| *d > 0)));
            edit(|u| u.days_open = true);
            layout(h);
            SetWindowTextW(ed, wide(&current.map(|d| d.to_string()).unwrap_or_default()).as_ptr());
            SendMessageW(ed, 0x00B1, 0, -1); // EM_SETSEL: 전체 선택
            SetFocus(ed);
        }
        layout(h);
        InvalidateRect(h, null(), 0);
    }
}

/// 사이드바 '인덱싱된 폴더': 색인 개요(폴더별 문서 수)가 있으면 그것, 없으면 이번 결과의 폴더 수.
/// (표시 이름, 필터에 쓸 경로, 문서 수)
fn sidebar_folders(u: &Ui) -> Vec<(String, String, u32)> {
    match &u.index_folders {
        Some(folders) => folders.iter().take(8).map(|(path, count)| {
            let full = path.replace('/', "\\");
            let name = full.rsplit('\\').find(|s| !s.is_empty()).unwrap_or(&full).to_string();
            (name, full, *count)
        }).collect(),
        None => u.state.folder_counts.iter().map(|(f, c)| (f.clone(), f.clone(), *c)).collect(),
    }
}

/// 그리기와 클릭 판정이 함께 쓰는 사이드바 줄 목록.
fn sidebar_model(u: &Ui) -> Vec<ktm::layout::SidebarRow> {
    let folders: Vec<(String, u32)> = sidebar_folders(u).into_iter().map(|(name, _, c)| (name, c)).collect();
    let drives: Vec<String> = local_drives().iter().map(|d| d.display().to_string()).collect();
    let presets: Vec<String> = u.smart_presets.iter().map(|p| p.name.clone()).collect();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let history: Vec<String> = u.state.history_entries().iter().map(|e| {
        let relative = u.state.recent_queries.iter().position(|q| q == &e.query)
            .map(|i| u.recent_query_times.get(i).map(|t| ktm::settings::relative_time_label(now, *t)).unwrap_or_else(|| "이전".into()))
            .unwrap_or_else(|| "즐겨찾기".into());
        format!("{} {}  ·  {relative}", if e.is_favorite { "★" } else { "🕒" }, if e.name.is_empty() { &e.query } else { &e.name })
    }).collect();
    ktm::layout::sidebar_rows(&folders, &drives, &presets, &history)
}

fn quick_controls(h: HWND, u: &Ui) -> MeasuredQuickLayout {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let dc = GetDC(h);
        let old = SelectObject(dc, u.small);
        let mut metrics: TEXTMETRICW = std::mem::zeroed();
        GetTextMetricsW(dc, &mut metrics);
        let scale = scale_u(h, 100, u);
        let side = sidebar_width_px(u.state.options.sidebar_open, r.right, scale_u(h, SIDEBAR_W, u));
        let groups = ktm::backend::display_query_groups(&u.state.query, u.settings.related_queries);
        let related: Vec<String> = if groups.len() > 1 {
            groups.iter().take(8).enumerate().map(|(i,g)| format!("{}. {}", i+1, g.trim())).collect()
        } else { Vec::new() };
        let folders: Vec<String> = folder_chips(u).into_iter().map(|(label,_)| label).collect();
        let result = measured_quick_search_layout(scale, r.right, (r.bottom-scale_u(h,STATUS_H,u)).max(0),
            side + scale_u(h, 12, u), metrics.tmHeight + metrics.tmExternalLeading,
            &related, &folders, u.state.options.options_open, !u.state.autocompletes.is_empty(),
            |text| frame::text_width(dc, text));
        SelectObject(dc, old);
        ReleaseDC(h, dc);
        result
    }
}

fn quick_layout(h: HWND, u: &Ui) -> QuickSearchLayout {
    quick_controls(h, u).bands
}

fn row_height(h: HWND) -> i32 {
    let compact = with(|u| u.settings.result_density == "compact");
    scale(h, ktm::layout::result_card_height(100, compact)).max(1)
}

fn palette() -> ui_theme::Palette {
    ui_theme::palette()
}

/// 설정·앱 설정·Windows 상태를 다시 읽어 테마를 맞춘다. 창을 열 때마다, 설정을 바꿨을 때,
/// 테마 알림을 받았을 때 부른다. 색이 바뀌었을 때만 틀과 입력칸까지 다시 칠한다.
unsafe fn apply_current_theme(h: HWND) {
    let (forced, quick, app, edits) = with(|u| {
        (u.forced_theme.clone(), u.settings.ui_theme.clone(), u.app_settings.clone(),
         [u.edit, u.within_edit, u.days_edit])
    });
    let pref = match forced {
        Some(value) => ui_theme::ThemePref::parse(&value),
        None => ktm::theme::decide(&quick, app.as_deref().and_then(ktm::theme::app_theme_mode).as_deref()),
    };
    if ui_theme::refresh(pref).look {
        unsafe {
            frame::apply_theme(h);
            for window in [h].into_iter().chain(edits) {
                InvalidateRect(window, null(), 1);
            }
        }
    }
}

/// Ctrl+L: 지금 보이는 색의 반대를 `ui_theme`에 저장한다.
unsafe fn toggle_theme(h: HWND) {
    let Some(next) = ktm::theme::toggled(ui_theme::theme().kind) else { return };
    let path = edit(|u| {
        u.forced_theme = None;
        u.settings.ui_theme = next.into();
        u.settings_path.clone()
    });
    // 디스크의 다른 값(최근 검색어 등)은 그대로 두고 테마만 바꿔 저장한다.
    // 읽지 못하면 파일은 두고 화면 색만 바꾼다.
    if let Err(error) = Settings::save_theme(&path, next) {
        edit(|u| u.status_text = format!("테마를 저장하지 않았습니다 · {error}"));
        unsafe { InvalidateRect(h, null(), 0) };
    }
    unsafe { apply_current_theme(h) };
}

/// 프로그램이 검색/결과-내-검색 입력칸 텍스트를 반영할 때 한글 IME 조합을 끊지 않고 내용이 다를 때만 갱신한다.
fn sync_edit_text(ed: HWND, text: &str) {
    if ed.is_null() {
        return;
    }
    let q = wide(text);
    let caret = q.len().saturating_sub(1);
    unsafe {
        let imc = ImmGetContext(ed);
        let composing =
            !imc.is_null() && ImmGetCompositionStringW(imc, GCS_COMPSTR, null_mut(), 0) > 0;
        if !imc.is_null() {
            ImmReleaseContext(ed, imc);
        }
        if composing {
            return;
        }
        let mut cur = vec![0u16; caret + 2];
        let n = GetWindowTextW(ed, cur.as_mut_ptr(), cur.len() as i32) as usize;
        if !(n == caret && cur[..n] == q[..caret]) {
            SendMessageW(ed, 0x00b1, 0, -1);
            SendMessageW(ed, 0x00c2, 1, q.as_ptr() as isize);
            SendMessageW(ed, 0x00b1, caret, caret as isize);
        }
    }
}

fn default_mode(mode: &str) -> tm_state::SearchMode {
    if mode == "filename" {
        tm_state::SearchMode::Filename
    } else {
        tm_state::SearchMode::Keyword
    }
}

#[allow(dead_code)]
fn edit_text(ed: HWND, capacity: usize) -> String {
    unsafe {
        let mut buf = vec![0u16; capacity.max(2)];
        let n = GetWindowTextW(ed, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        String::from_utf16_lossy(&buf[..n])
    }
}

fn event(h: HWND, e: Event) {
    let user_input = matches!(e, Event::Input(_));
    // UNIFIED3: 통합 검색의 결과 도착은 결과 영역만 다시 그린다(머리글·검색칸·옵션 줄은 그대로).
    let results_only = matches!(e, Event::SearchPartFinished { .. });
    let need_body_snippets = matches!(&e, Event::SetExcludeFilename(true));
    let record_recent_search = matches!(&e, Event::Submit | Event::ApplyHistory(_) | Event::ApplySuggestion(_));
    let (effects, query_changed, within_changed, history_changed) = edit(|u| {
        let previous_generation = u.state.generation;
        let prev_query = u.state.query.clone();
        let prev_within = u.state.options.within_query.clone();
        let prev_recent = u.state.recent_queries.clone();
        let prev_fav = u.state.favorite_queries.clone();
        let (s, fx) = tm_state::step(&u.state, e);
        // 진행 중인 검색은 새 세대가 생길 때만 취소한다. 대신할 검색 없이 취소하면
        // 같은 세대의 구간이 오류가 되거나 '검색 중'에 멈춘다.
        if s.generation != u.state.generation {
            u.cancel.store(true, Ordering::Relaxed);
            u.elapsed_secs = None;
            u.coverage = None;
            u.suggestions.clear();
            SUGGESTION_RECTS.with(|r| r.borrow_mut().clear());
            u.hidden_by_settings = false;
            u.status_text.clear();
            result_actions::clear(u);
        }
        let changed = !user_input && s.query != prev_query;
        let within_changed = s.options.within_query != prev_within;
        let hist_changed = s.recent_queries != prev_recent
            || s.favorite_queries != prev_fav
            || (record_recent_search && !s.query.trim().is_empty());
        u.state = s;
        if u.state.generation != previous_generation || u.state.phase == Phase::Hidden {
            u.unified_session = None;
            u.unified_cursors.clear();
            u.unified_page = 0;
            u.unified_names_painted = false;
            u.loading_painted = false;
            u.loading_timer_fires = 0;
        }
        if need_body_snippets {
            let count = u.rows.len();
            request_snippets(u, count);
        }
        if u.state.result_count == 0 {
            u.rows.clear();
            u.terms.clear();
            u.top = 0;
        }
        (fx, changed, within_changed, hist_changed)
    });
    if history_changed {
        let path = with(|u| u.settings_path.clone());
        let (recent, favorites) = with(|u| {
            (
                u.state.recent_queries.clone(),
                u.state.favorite_queries.clone(),
            )
        });
        let mut s = with(|u| u.settings.clone());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let old_recent = s.recent_queries.clone();
        let old_times = s.recent_query_times.clone();
        s.recent_queries = recent;
        s.recent_query_times = s
            .recent_queries
            .iter()
            .enumerate()
            .map(|(index, q)| {
                if record_recent_search && index == 0 {
                    return now;
                }
                old_recent
                    .iter()
                    .position(|old| old == q)
                    .and_then(|i| old_times.get(i).copied())
                    .unwrap_or(now)
            })
            .collect();
        s.favorite_queries = favorites;
        edit(|u| u.recent_query_times = s.recent_query_times.clone());
        let _ = s.save(&path);
    }
    if query_changed {
        let (ed, text) = with(|u| (u.edit, u.state.query.clone()));
        sync_edit_text(ed, &text);
    }
    if within_changed {
        let (ed, text) = with(|u| (u.within_edit, u.state.options.within_query.clone()));
        sync_edit_text(ed, &text);
    }
    let mut search_cancel: Option<Arc<AtomicBool>> = None;
    for fx in effects {
        unsafe {
            match fx {
                Effect::Show => {
                    // 숨어 있는 동안 바뀐 앱·Windows 테마를 보이기 전에 반영한다.
                    apply_current_theme(h);
                    let t = Instant::now();
                    let mut p = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut p);
                    let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
                    let mut mi: MONITORINFO = std::mem::zeroed();
                    mi.cbSize = std::mem::size_of_val(&mi) as u32;
                    GetMonitorInfoW(mon, &mut mi);
                    // 사이드바가 열려 있으면 그 폭만큼 넓혀 내용 영역(칩·단추 줄)이 좁아지지 않게 한다.
                    let side_extra = if with(|u| u.state.options.sidebar_open) { scale(h, ktm::layout::SIDEBAR_W) } else { 0 };
                    let w = (scale(h, 700) + side_extra).min(mi.rcWork.right - mi.rcWork.left);
                    let hh = scale(h, 510).min(mi.rcWork.bottom - mi.rcWork.top);
                    SetWindowPos(
                        h,
                        HWND_TOPMOST,
                        (p.x + 12).min(mi.rcWork.right - w).max(mi.rcWork.left),
                        (p.y + 12).min(mi.rcWork.bottom - hh).max(mi.rcWork.top),
                        w,
                        hh,
                        SWP_SHOWWINDOW,
                    );
                    let t1 = Instant::now();
                    SetForegroundWindow(h);
                    let t2 = Instant::now();
                    SetFocus(with(|u| u.edit));
                    phase("show_setwindowpos_ms", t1 - t);
                    phase("show_foreground_ms", t2 - t1);
                    phase("show_focus_ms", t2.elapsed());
                }
                Effect::Hide => {
                    ShowWindow(h, SW_HIDE);
                    trim_memory();
                }
                Effect::Search {
                    generation,
                    query,
                    tab,
                    date_filter,
                    custom_date_range,
                    folder,
                    ext,
                    match_mode,
                } => {
                    let tx = with(|u| u.tx.clone());
                    let cancel = search_cancel.get_or_insert_with(|| Arc::new(AtomicBool::new(false))).clone();
                    edit(|u| u.cancel = cancel.clone());
                    let sort = with(|u| ktm::backend::NAME_SORTS[u.name_sort % 4].0);
                    let max_results = with(|u| u.settings.bounded_max_results());
                    let skip_cloud_network = with(|u| u.settings.skip_cloud_network);
                    {
                        let mut p = tx.0.lock().unwrap();
                        if tab == Tab::All {
                            edit(|u| { u.combined_batches.clear(); u.leg_errors.clear(); });
                            p.search.clear();
                            let parts = ktm::backend::unified::search_jobs(with(|u| u.settings.unified_search), max_results);
                            for (part, limit) in parts {
                                p.search.push((generation, query.clone(), part, Instant::now(), cancel.clone(), sort,
                                    date_filter, custom_date_range, folder.clone(), ext.clone(), match_mode,
                                    max_results.min(limit), skip_cloud_network));
                            }
                        } else {
                            p.search.clear();
                            p.search.push((generation, query, tab, Instant::now(), cancel, sort,
                                date_filter, custom_date_range, folder, ext, match_mode, max_results, skip_cloud_network));
                        }
                        p.snippets = None;
                    }
                    tx.1.notify_one();
                }
                Effect::Open { index, folder } => result_actions::open_row(h, index, folder),
            }
        }
    }
    edit(|u| {
        result_actions::reconcile(u);
        if let Some(index) = u.state.selected {
            let mut rc: RECT = unsafe { std::mem::zeroed() };
            unsafe {
                GetClientRect(h, &mut rc);
            }
            let top_y = list_top_coord(h, u);
            let compact = u.settings.result_density == "compact";
            let rh = scale_u(h, ktm::layout::result_card_height(100, compact), u).max(1);
            let preview_h = fitting_preview_height(rc.bottom-top_y-scale_u(h,STATUS_H,u),rh,
                scale_u(h,PREVIEW_H,u),u.state.selected.is_some() && !u.rows.is_empty());
            let count = ((rc.bottom - top_y - scale_u(h, STATUS_H, u) - preview_h).max(0) / rh)
                .max(1) as usize;
            if index < u.top {
                u.top = index;
            } else if index >= u.top + count {
                u.top = index + 1 - count;
            }
            request_snippets(u, count);
        }
    });
    let (s, path) = with(|u| {
        (
            serde_json::json!({
                "pid": std::process::id(),
                "state": format!("{:?}", u.state.phase),
                "generation": u.state.generation,
                "results": u.state.result_count,
                "error": u.state.error,
                "hotkey_error": u.hotkey_error
            }),
            u.status.clone(),
        )
    });
    let _ = path.send(s.to_string());
    unsafe {
        let defer_loading = user_input && with(|u| u.settings.unified_search && u.state.phase == Phase::Searching);
        if defer_loading {
            // 빠른 파일명이 도착하면 Results 이벤트가 타이머를 해제하고 즉시 그린다.
            // 느린 원천은 단발 타이머 이후 기존 검색 중 화면을 보여 준다.
            if SetTimer(h, LOADING_PAINT_TIMER, 10, None) == 0 { InvalidateRect(h, null(), 0); }
        } else {
            KillTimer(h, LOADING_PAINT_TIMER);
            if results_only && with(|u| u.settings.unified_search) {
                let area = results_area(h);
                InvalidateRect(h, &area, 0);
            } else {
                InvalidateRect(h, null(), 0);
            }
        }
    }
}

/// 검색 결과가 바꾸는 곳: 연관 검색어 칩(입력에 따라 바뀜, 없으면 옵션 줄 아래)부터 창 아래까지.
/// 머리글·검색칸 테두리·옵션 줄은 결과와 무관하다.
fn results_area(h: HWND) -> RECT {
    unsafe {
        let mut area: RECT = std::mem::zeroed();
        GetClientRect(h, &mut area);
        let (bands, painted) = with(|u| (quick_controls(h, u).bands, u.painted_options_bottom));
        // 옵션 줄이 움직였으면(연관 검색어 칩 줄 변화) 위쪽도 다시 그린다.
        if bands.options.bottom != painted {
            return area;
        }
        let top = if bands.related.bottom > bands.related.top { bands.related.top } else { bands.options.bottom };
        area.top = top.clamp(0, area.bottom);
        area
    }
}

fn list_top_coord(h: HWND, u: &Ui) -> i32 {
    quick_layout(h, u).list_top
}

fn request_snippets(u: &mut Ui, count: usize) {
    let end = (u.top + count + 1).min(u.rows.len());
    let mut want = Vec::new();
    for i in u.top..end {
        if !u.rows[i].snippet_tried {
            u.rows[i].snippet_tried = true;
            let mut r = u.rows[i].clone();
            r.snippet_tried = false;
            want.push((i, r));
        }
    }
    if !want.is_empty() {
        u.tx.0.lock().unwrap().snippets = Some((
            u.state.generation,
            want,
            u.terms.clone(),
            u.settings.skip_cloud_network,
        ));
        u.tx.1.notify_one();
    }
}

fn trim_memory() {
    if !std::env::args().any(|a| a == "--trim-on-hide") {
        return;
    }
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
        );
    }
}

fn copy_text_to_clipboard(owner: HWND, value: &str) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
        };
        let mut text: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        if OpenClipboard(owner) == 0 {
            return Err("클립보드를 열지 못했습니다".into());
        }
        let handle = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2);
        if handle.is_null() {
            CloseClipboard();
            return Err("클립보드 메모리를 만들지 못했습니다".into());
        }
        let ptr = GlobalLock(handle) as *mut u16;
        if ptr.is_null() {
            CloseClipboard();
            return Err("클립보드 메모리를 잠그지 못했습니다".into());
        }
        std::ptr::copy_nonoverlapping(text.as_mut_ptr(), ptr, text.len());
        GlobalUnlock(handle);
        EmptyClipboard();
        if SetClipboardData(13, handle as _).is_null() {
            CloseClipboard();
            return Err("클립보드에 복사하지 못했습니다".into());
        }
        CloseClipboard();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (owner, value);
        Err("클립보드 복사는 Windows에서만 지원합니다".into())
    }
}

/// 정렬을 다음 방식으로 돌린다(옵션 줄의 '정렬' 단추와 Ctrl+S가 같은 동작).
fn cycle_sort(h: HWND) {
    let next = with(|u| u.state.options.sort.next());
    event(h, Event::SetSort(next));
    edit(|u| {
        u.body_sort = match next {
            tm_state::SortMode::Relevance => ktm::backend::BodySort::Relevance,
            tm_state::SortMode::Confidence => ktm::backend::BodySort::Confidence,
            tm_state::SortMode::Newest => ktm::backend::BodySort::Date,
            tm_state::SortMode::Oldest => ktm::backend::BodySort::Oldest,
            tm_state::SortMode::Name => ktm::backend::BodySort::Name,
        };
        u.name_sort = match next {
            tm_state::SortMode::Name => 1,
            tm_state::SortMode::Newest | tm_state::SortMode::Oldest => 3,
            _ => 0,
        };
        let focus = result_actions::focus_key(u);
        if u.settings.unified_search && u.state.tab == Tab::All {
            ktm::backend::unified::sort_within_tiers(&mut u.rows, u.body_sort);
        } else {
            ktm::backend::sort_rows(&mut u.rows, u.body_sort);
        }
        result_actions::restore_focus(u, focus);
    });
    unsafe { InvalidateRect(h, null(), 0) };
}

/// 페이지는 같은 전역 스냅샷만 사용한다. 세대를 올려 이전 페이지의 발췌 응답을 차단한다.
fn unified_page(h: HWND, forward: bool) {
    let changed = edit(|u| {
        if u.state.pending_parts != 0 || u.state.phase != Phase::Results { return false; }
        let Some(session) = &u.unified_session else { return false; };
        let target = if forward {
            let Ok(page) = session.page(u.unified_cursors[u.unified_page], u.settings.bounded_max_results()) else { return false; };
            let Some(next) = page.next else { return false; };
            if u.unified_cursors.len() == u.unified_page + 1 { u.unified_cursors.push(next); }
            u.unified_page + 1
        } else if u.unified_page > 0 { u.unified_page - 1 } else { return false; };
        let Ok(mut page) = session.page(u.unified_cursors[target], u.settings.bounded_max_results()) else { return false; };
        let allowed = ktm::layout::filter_row_indices(&page.answer.rows, &u.settings, u.state.selected_folder.as_deref());
        page.answer.rows = allowed.into_iter().map(|i|page.answer.rows[i].clone()).collect();
        ktm::backend::unified::sort_within_tiers(&mut page.answer.rows, u.body_sort);
        u.cancel.store(true, Ordering::Relaxed);
        u.cancel = Arc::new(AtomicBool::new(false));
        u.state.generation += 1;
        u.rows = page.answer.rows;
        u.state.result_count = u.rows.len();
        u.state.selected = (!u.rows.is_empty()).then_some(0);
        u.unified_page = target;
        u.top = 0;
        result_actions::clear(u);
        request_snippets(u, ktm::backend::SNIPPET_PREFETCH);
        true
    });
    if changed { unsafe { InvalidateRect(h, null(), 0); } }
}

fn key(h: HWND, key: usize) -> bool {
    unsafe {
        if with(|u| u.modal.is_some()) {
            match key as u16 {
                VK_ESCAPE => {
                    edit(|u| u.modal = None);
                    InvalidateRect(h, null(), 0);
                    return true;
                }
                VK_TAB | VK_LEFT | VK_RIGHT => {
                    edit(|u| {
                        let n = if u.modal == Some(ktm::layout::ModalKind::Statistics) {
                            2
                        } else {
                            4
                        };
                        u.modal_tab = (u.modal_tab + 1) % n;
                    });
                    InvalidateRect(h, null(), 0);
                    return true;
                }
                _ => return true,
            }
        }
        let ed = with(|u| u.edit);
        let imc = ImmGetContext(ed);
        let composing = if !imc.is_null() {
            let n = ImmGetCompositionStringW(imc, GCS_COMPSTR, null_mut(), 0);
            ImmReleaseContext(ed, imc);
            n > 0
        } else {
            false
        };
        if composing {
            return false;
        }
        let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
        let alt = GetKeyState(VK_MENU as i32) < 0;
        match key as u16 {
            VK_NEXT if ctrl && with(|u| u.unified_session.is_some()) => { unified_page(h, true); }
            VK_PRIOR if ctrl && with(|u| u.unified_session.is_some()) => { unified_page(h, false); }
            VK_ESCAPE => event(h, Event::Hide),
            VK_RETURN => {
                if result_actions::enter(h, ctrl) {
                } else if ctrl {
                    event(h, Event::Open { folder: true });
                } else {
                    event(h, Event::Submit);
                }
            }
            VK_DOWN | VK_UP | VK_NEXT | VK_PRIOR => {
                let delta = match key as u16 {
                    VK_DOWN => 1,
                    VK_UP => -1,
                    VK_NEXT => 5,
                    _ => -5,
                };
                if !(GetKeyState(VK_SHIFT as i32) < 0 && result_actions::shift_move(h, delta)) {
                    edit(|u| u.marks.reset());
                    event(h, Event::MoveSelection(delta));
                    InvalidateRect(h, null(), 0);
                }
            }
            // 탭 줄이 없어졌으므로 Tab 키는 검색창 포커스를 그대로 둔다.
            VK_TAB => {}
            _ if ctrl && key == b'S' as usize => cycle_sort(h),
            _ if ctrl && key == b'L' as usize => toggle_theme(h),
            _ if ctrl && (key == b'D' as usize || key == b'd' as usize) => {
                event(h, Event::ToggleFavorite);
                InvalidateRect(h, null(), 0);
            }
            _ if ctrl && key == b'F' as usize => {
                edit(|u| u.within_open = true);
                layout(h);
                let within = with(|u| u.within_edit);
                SetFocus(within);
                SendMessageW(within, 0x00b1, 0, -1);
            }
            _ if ctrl && key == b'E' as usize => {
                let chosen = {
                    #[cfg(windows)]
                    {
                        use windows_sys::Win32::UI::WindowsAndMessaging::*;
                        let menu = CreatePopupMenu();
                        let csv_label = wide("CSV로 내보내기 (Excel 호환, UTF-8 BOM)");
                        let tsv_label = wide("TSV로 내보내기 (탭 구분 텍스트, UTF-8 BOM)");
                        AppendMenuW(menu, MF_STRING, 1, csv_label.as_ptr());
                        AppendMenuW(menu, MF_STRING, 2, tsv_label.as_ptr());
                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        let cmd = TrackPopupMenu(
                            menu,
                            TPM_RETURNCMD | TPM_NONOTIFY,
                            pt.x,
                            pt.y,
                            0,
                            h,
                            null(),
                        );
                        DestroyMenu(menu);
                        SetFocus(with(|u| u.edit));
                        match cmd {
                            1 => Some(ktm::export::ExportFormat::Csv),
                            2 => Some(ktm::export::ExportFormat::Tsv),
                            _ => None,
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        Some(ktm::export::ExportFormat::Csv)
                    }
                };

                if let Some(format) = chosen {
                    let (tx, job) = with(|u| {
                        let cancel = Arc::new(AtomicBool::new(false));
                        let sort = ktm::backend::NAME_SORTS[u.name_sort % 4].0;
                        let job = (
                            u.state.generation,
                            u.state.query.clone(),
                            u.state.tab,
                            Instant::now(),
                            cancel,
                            sort,
                            u.state.date_filter,
                            u.state.custom_date_range,
                            u.state.selected_folder.clone(),
                            u.state.selected_ext.clone(),
                            u.state.options.match_mode,
                            u.settings.bounded_max_results(),
                            u.settings.skip_cloud_network,
                        );
                        (u.tx.clone(), job)
                    });
                    {
                        let mut p = tx.0.lock().unwrap();
                        p.export = Some((job, format));
                        tx.1.notify_one();
                    }
                }
            }
            0x31..=0x39 if alt || with(|u| u.state.query.is_empty()) => {
                let n = (key as u16 - 0x31) as usize;
                let top = with(|u| u.top);
                let total = with(|u| u.rows.len());
                // SEARCHQ3: 결과가 없고 제안이 보이면 Alt+1~3이 그 제안을 고른다.
                let shown = SUGGESTION_RECTS.with(|r| r.borrow().get(n).map(|(_, s)| s.clone()));
                if let (0, Some(s)) = (total, shown) {
                    event(h, Event::ApplySuggestion(s));
                    InvalidateRect(h, null(), 0);
                    return true;
                }
                if top + n < total {
                    edit(|u| u.marks.reset());
                    event(h, Event::Select(top + n));
                }
            }
            _ => {
                return false;
            }
        }
        true
    }
}

unsafe fn create_fonts(h: HWND) {
    unsafe {
        let mk = |px: i32, weight: i32, face: &str| {
            CreateFontW(
                -scale(h, px),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                5,
                0,
                wide(face).as_ptr(),
            )
        };
        let font = mk(14, 400, "맑은 고딕");
        let font_bold = mk(14, 700, "맑은 고딕");
        let small = mk(12, 400, "맑은 고딕");
        let small_bold = mk(12, 700, "맑은 고딕");
        let title_font = mk(13, 700, "맑은 고딕");
        let glyph = mk(10, 400, "Segoe MDL2 Assets");
        let glyph_big = mk(14, 400, "Segoe MDL2 Assets");

        let (old_f, old_fb, old_s, old_sb, old_t, old_g, old_gb, ed) = edit(|u| {
            let olds = (
                u.font,
                u.font_bold,
                u.small,
                u.small_bold,
                u.title_font,
                u.glyph,
                u.glyph_big,
                u.edit,
            );
            u.font = font;
            u.font_bold = font_bold;
            u.small = small;
            u.small_bold = small_bold;
            u.title_font = title_font;
            u.glyph = glyph;
            u.glyph_big = glyph_big;
            olds
        });
        SendMessageW(ed, WM_SETFONT, font as usize, 1);
        // 결과 내 검색칸·직접 일수 칸도 옵션 줄과 같은 작은 글꼴(예전에는 시스템 기본 글꼴이라 칩과 어긋났다).
        for child in with(|u| [u.within_edit, u.days_edit]) {
            SendMessageW(child, WM_SETFONT, with(|u| u.small) as usize, 1);
        }
        for f in [old_f, old_fb, old_s, old_sb, old_t, old_g, old_gb] {
            if !f.is_null() {
                DeleteObject(f);
            }
        }
    }
}

/// 사이드바를 열고 닫을 때 창 폭을 사이드바 폭만큼 늘리고 줄인다(작업 영역을 넘지 않는 범위에서).
unsafe fn resize_for_sidebar(h: HWND, opened: bool) {
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        GetWindowRect(h, &mut rc);
        let mon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of_val(&mi) as u32;
        GetMonitorInfoW(mon, &mut mi);
        let delta = scale(h, ktm::layout::SIDEBAR_W);
        let min_w = scale(h, 520);
        let work_w = mi.rcWork.right - mi.rcWork.left;
        let width = rc.right - rc.left;
        let new_w = if opened { (width + delta).min(work_w.max(width)) } else { (width - delta).max(min_w.min(width)) };
        let left = if opened { rc.left.min(mi.rcWork.right - new_w).max(mi.rcWork.left) } else { rc.left };
        SetWindowPos(h, null_mut(), left, rc.top, new_w, rc.bottom - rc.top, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

unsafe fn layout(h: HWND) {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let modal_open = with(|u| u.modal.is_some());
        let head = scale(h, HEAD_H);
        let pad = scale(h, 12);
        let box_y = head + scale(h, 6);
        let box_h = scale(h, SEARCH_BOX_H);
        let ed_margin_x = scale(h, 8);
        let ed_margin_y = scale(h, 4);
        let side_w = { let full = scale(h, SIDEBAR_W); with(|u| ktm::layout::sidebar_width_px(u.state.options.sidebar_open, r.right, full)) };

        MoveWindow(
            with(|u| u.edit),
            side_w + pad + ed_margin_x,
            box_y + ed_margin_y,
            r.right - side_w - 2 * pad - 2 * ed_margin_x,
            box_h - 2 * ed_margin_y,
            1,
        );
        ShowWindow(with(|u| u.edit), if modal_open { SW_HIDE } else { SW_SHOW });
        let spans = option_spans(pad + side_w, r.right - pad);
        let controls = with(|u| quick_controls(h, u));
        let option_top = controls.bands.options.top;
        let within_hwnd = with(|u| u.within_edit);
        // 닫힌 칸은 숨기므로 글자 폭을 잴 필요가 없다(입력마다 부르는 배치 비용을 늘리지 않는다).
        let within = if with(|u| u.within_open) {
            with(|u| within_layout(h, u, spans[5], option_top, controls.option_line_height)).1
        } else {
            RECT { left: spans[5].0, top: option_top, right: spans[5].1, bottom: option_top + controls.option_line_height }
        };
        MoveWindow(
            within_hwnd,
            within.left,
            within.top,
            (within.right - within.left).max(1),
            (within.bottom - within.top).max(1),
            1,
        );
        ShowWindow(
            within_hwnd,
            if !modal_open && with(|u| u.within_open) {
                SW_SHOW
            } else {
                SW_HIDE
            },
        );
        // 직접 일수 입력칸은 '직접 일수' 칩 자리에 겹쳐 띄운다(그리기·클릭과 같은 칩 사각형).
        let days = with(|u| u.days_edit);
        let chip = controls.dates.get(8).copied().unwrap_or(RECT { left: 0, top: 0, right: 1, bottom: 1 });
        let inset = scale(h, 2);
        MoveWindow(days, chip.left + inset, chip.top + inset,
            (chip.right - chip.left - 2 * inset).max(1), (chip.bottom - chip.top - 2 * inset).max(1), 1);
        let show_days = !modal_open && with(|u| u.days_open) && chip.bottom > chip.top;
        ShowWindow(days, if show_days { SW_SHOW } else { SW_HIDE });
    }
}

unsafe fn highlighted(dc: HDC, s: &str, terms: &[String], rc: RECT, fg: u32) {
    unsafe {
        let (mark_bg, mark_fg) = ktm::theme::term_mark(ui_theme::theme().kind, &palette());
        let saved = SaveDC(dc);
        // 한 줄에 다 들어가지 않는 이름은 칸 끝을 '…'로 표시한다(예전에는 글자가 중간에서 뚝 잘렸다).
        let full = wide(s);
        let mut full_size: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(dc, full.as_ptr(), (full.len() - 1) as i32, &mut full_size);
        let ellipsis = wide("…");
        let mut ell_size: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(dc, ellipsis.as_ptr(), 1, &mut ell_size);
        let truncated = full_size.cx > rc.right - rc.left;
        let text_right = if truncated { (rc.right - ell_size.cx).max(rc.left) } else { rc.right };
        IntersectClipRect(dc, rc.left, rc.top, text_right, rc.bottom);
        let mut offset = 0;
        let mut x = rc.left;
        for (start, end) in ktm::highlight::ranges_terms(s, terms)
            .into_iter()
            .chain(Some((s.len(), s.len())))
        {
            for (part, marked) in [(&s[offset..start], false), (&s[start..end], true)] {
                if part.is_empty() {
                    continue;
                }
                let w = wide(part);
                let mut size: SIZE = std::mem::zeroed();
                GetTextExtentPoint32W(dc, w.as_ptr(), (w.len() - 1) as i32, &mut size);
                SetTextColor(dc, if marked { mark_fg } else { fg });
                SetBkColor(dc, mark_bg);
                SetBkMode(
                    dc,
                    if marked {
                        OPAQUE as i32
                    } else {
                        TRANSPARENT as i32
                    },
                );
                TextOutW(
                    dc,
                    x,
                    rc.top + (rc.bottom - rc.top - size.cy) / 2,
                    w.as_ptr(),
                    (w.len() - 1) as i32,
                );
                x += size.cx;
            }
            offset = end;
        }
        if truncated {
            SelectClipRgn(dc, null_mut());
            IntersectClipRect(dc, rc.left, rc.top, rc.right, rc.bottom);
            SetTextColor(dc, fg);
            SetBkMode(dc, TRANSPARENT as i32);
            TextOutW(dc, text_right, rc.top + (rc.bottom - rc.top - ell_size.cy) / 2, ellipsis.as_ptr(), 1);
        }
        RestoreDC(dc, saved);
    }
}

unsafe fn highlighted_groups(dc: HDC, s: &str, groups: &[Vec<String>], rc: RECT, fg: u32, palette: ui_theme::Palette) {
    unsafe {
        let mut spans: Vec<(usize, usize, usize)> = groups.iter().enumerate().flat_map(|(g, terms)|
            ktm::highlight::ranges_terms(s, terms).into_iter().map(move |(a,b)| (a,b,g))
        ).collect();
        spans.sort_by_key(|x| (x.0, x.1));
        let mut merged: Vec<(usize, usize, usize)> = Vec::new();
        for (a,b,g) in spans {
            if let Some(last) = merged.last_mut().filter(|x| a < x.1) { last.1 = last.1.max(b); }
            else { merged.push((a,b,g)); }
        }
        let saved = SaveDC(dc);
        let mut offset = 0usize;
        let mut x = rc.left;
        for (start,end,group) in merged.into_iter().chain(std::iter::once((s.len(),s.len(),0))) {
            let pieces = if start == end { vec![(start,end,None)] } else { vec![(offset,start,None),(start,end,Some(group))] };
            for (a,b,g) in pieces {
                if a >= b { continue; }
                let w = wide(&s[a..b]); let mut size: SIZE = std::mem::zeroed();
                GetTextExtentPoint32W(dc,w.as_ptr(),(w.len()-1) as i32,&mut size);
                if let Some(i) = g { let (bg,fg2)=palette.group_highlight(i, ui_theme::theme().kind == ui_theme::Kind::Dark); SetTextColor(dc,fg2); SetBkColor(dc,bg); SetBkMode(dc,OPAQUE as i32); }
                else { SetTextColor(dc,fg); SetBkMode(dc,TRANSPARENT as i32); }
                TextOutW(dc,x,rc.top+(rc.bottom-rc.top-size.cy)/2,w.as_ptr(),(w.len()-1) as i32); x+=size.cx;
            }
            offset=end;
        }
        RestoreDC(dc,saved);
    }
}

fn query_group_terms(query: &str, enabled: bool) -> Vec<Vec<String>> {
    if enabled {
        return kfind_core::related_query::parse_related_query(query).unwrap_or_default().into_iter().take(8).map(|g|g.terms).collect();
    }
    kfind_core::split_semicolon_groups(query).into_iter().take(8).map(|g| {
        g.split_whitespace().filter(|w| !w.starts_with("ext:") && !w.starts_with("path:") && !w.starts_with("file:") && !w.starts_with('-'))
            .map(|w| w.trim_matches(['"','“','”']).to_owned()).filter(|w| !w.is_empty()).collect()
    }).collect()
}

unsafe fn draw_preview_lines(
    dc: HDC,
    text_content: &str,
    terms: &[String],
    rc: RECT,
    line_step: i32,
    fg: u32,
) {
    unsafe {
        let max_w = (rc.right - rc.left).max(10);
        let lines = split_into_lines(dc, text_content, max_w, 3);
        for (i, line) in lines.iter().enumerate().take(3) {
            let line_top = rc.top + i as i32 * line_step;
            let line_bottom = line_top + line_step;
            let line_rc = RECT {
                left: rc.left,
                top: line_top,
                right: rc.right,
                bottom: line_bottom,
            };
            highlighted(dc, line, terms, line_rc, fg);
        }
    }
}

unsafe fn split_into_lines(dc: HDC, text: &str, max_w: i32, max_lines: usize) -> Vec<String> {
    unsafe {
        let mut lines = Vec::new();
        let words: Vec<&str> = text.split_whitespace().collect();
        if words.is_empty() {
            return lines;
        }
        let mut current = String::new();
        for (i, word) in words.iter().enumerate() {
            let test = if current.is_empty() {
                (*word).to_string()
            } else {
                format!("{current} {word}")
            };
            let w_wide = wide(&test);
            let mut size: SIZE = std::mem::zeroed();
            GetTextExtentPoint32W(dc, w_wide.as_ptr(), (w_wide.len() - 1) as i32, &mut size);
            if size.cx > max_w && !current.is_empty() {
                lines.push(current);
                if lines.len() == max_lines - 1 {
                    let remainder = words[i..].join(" ");
                    lines.push(remainder);
                    return lines;
                }
                current = (*word).to_string();
            } else {
                current = test;
            }
        }
        if !current.is_empty() && lines.len() < max_lines {
            lines.push(current);
        }
        lines
    }
}

/// `DT_PATH_ELLIPSIS`와 같은 모양(앞부분 + "..." + 마지막 칸)을 글자 폭을 한 번만 재서 만든다. 결과 행마다
/// DrawText의 경로 줄임이 폭을 거듭 재서 첫 표시 시간의 큰 몫을 차지했다(UNIFIED3).
unsafe fn fit_path(dc: HDC, s: &str, max_w: i32) -> String {
    unsafe {
        let w: Vec<u16> = s.encode_utf16().collect();
        if w.is_empty() || max_w <= 0 {
            return String::new();
        }
        let mut dx = vec![0i32; w.len()];
        let mut size: SIZE = std::mem::zeroed();
        if GetTextExtentExPointW(dc, w.as_ptr(), w.len() as i32, 0, null_mut(), dx.as_mut_ptr(), &mut size) == 0
            || size.cx <= max_w
        {
            return s.to_owned();
        }
        let dots: Vec<u16> = "...".encode_utf16().collect();
        let mut dots_size: SIZE = std::mem::zeroed();
        GetTextExtentPoint32W(dc, dots.as_ptr(), dots.len() as i32, &mut dots_size);
        let (head, tail) = ktm::layout::path_ellipsis_cut(&w, &dx, max_w - dots_size.cx);
        let mut out = w[..head].to_vec();
        out.extend(dots);
        out.extend_from_slice(&w[tail..]);
        String::from_utf16_lossy(&out)
    }
}

unsafe fn draw_open_icon(hdc: HDC, r: RECT, color: u32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, color);
        if pen.is_null() {
            return;
        }
        let old_pen = SelectObject(hdc, pen);
        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH as i32));

        let cx = (r.left + r.right) / 2;
        let cy = (r.top + r.bottom) / 2;

        let left = cx - 5;
        let top = cy - 2;
        let right = cx + 2;
        let bottom = cy + 5;

        MoveToEx(hdc, left, top, null_mut());
        LineTo(hdc, cx - 1, top);

        MoveToEx(hdc, left, top, null_mut());
        LineTo(hdc, left, bottom);

        LineTo(hdc, right, bottom);
        LineTo(hdc, right, cy + 1);

        MoveToEx(hdc, cx - 1, cy + 1, null_mut());
        LineTo(hdc, cx + 5, cy - 5);

        MoveToEx(hdc, cx + 2, cy - 5, null_mut());
        LineTo(hdc, cx + 5, cy - 5);
        LineTo(hdc, cx + 5, cy - 2);

        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        DeleteObject(pen);
    }
}

unsafe fn paint(h: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(h, &mut ps);
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        if r.right > 0 && r.bottom > 0 {
            draw(h, dc, r, ps.rcPaint);
        }
        EndPaint(h, &ps);
        if with(|u| u.settings.unified_search && u.state.phase == Phase::Searching) {
            edit(|u| u.loading_painted = true);
        }
        if let Some(start)=edit(|u|u.first_input_paint.take()) {
            let elapsed=start.elapsed().as_secs_f64()*1000.0;
            edit(|u|u.last_input_paint_ms=Some(elapsed));
            log("first_input_paint_ms",elapsed);
        }
        if let Some((start, complete)) = edit(|u| u.unified_paint.take()) {
            if !complete { edit(|u| u.unified_names_painted = true); }
            phase(if complete { "unified_complete_to_paint_ms" } else { "unified_names_to_paint_ms" }, start.elapsed());
            if let Some(input) = with(|u| u.probe_input) {
                phase(if complete { "probe_input_to_complete_paint_ms" } else { "probe_input_to_names_paint_ms" }, input.elapsed());
            }
        }
        if let Some(start) = edit(|u| u.timing.take()) {
            log("input_to_paint_ms", start.elapsed().as_secs_f64() * 1000.0);
            if let Some(ready) = edit(|u| u.ready_at.take()) {
                phase("search_ready_to_paint_ms", ready.elapsed());
            }
        }
    }
}

unsafe fn prerender(h: HWND) {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let dc = GetDC(h);
        if r.right > 0 && r.bottom > 0 {
            edit(|u| {
                u.rows = vec![Row {
                    name: "퀵몽땅검색 미리 그리기.hwp".into(),
                    parent: "C:\\문서".into(),
                    snippet: "…가나다 예산 ABC 123 문서".into(),
                    ..Row::default()
                }];
                u.terms = vec!["예산".into()];
            });
            draw(h, dc, r, r);
            let ed = with(|u| u.edit);
            let mem = CreateCompatibleDC(dc);
            let bm = CreateCompatibleBitmap(dc, r.right, scale(h, 40));
            let old = SelectObject(mem, bm);
            SendMessageW(
                ed,
                WM_PRINT,
                mem as usize,
                (PRF_CLIENT | PRF_NONCLIENT | PRF_ERASEBKGND) as isize,
            );
            SelectObject(mem, old);
            DeleteObject(bm);
            DeleteDC(mem);
            edit(|u| {
                u.rows.clear();
                u.terms.clear();
            });
        }
        ReleaseDC(h, dc);
    }
}

/// `clip`(그릴 곳, 보통 `PAINTSTRUCT.rcPaint`) 밖의 머리글·검색칸·옵션 줄은 건너뛴다. 결과가 도착했을 때는 결과 영역만
/// 무효화하므로 바뀌지 않은 위쪽을 다시 그리지 않는다(UNIFIED3 첫 표시 단축).
unsafe fn draw(h: HWND, dc: HDC, r: RECT, clip: RECT) {
    unsafe {
        let mem = CreateCompatibleDC(dc);
        if mem.is_null() {
            return;
        }
        let bitmap = CreateCompatibleBitmap(dc, r.right, r.bottom);
        if bitmap.is_null() {
            DeleteDC(mem);
            return;
        }
        let old = SelectObject(mem, bitmap);
        let oldfont = SelectObject(mem, with(|u| u.font));
        SetBkMode(mem, TRANSPARENT as i32);

        let p = palette();
        // 칠할 때마다 붓을 만들고 지우지 않고 DC 붓의 색만 바꾼다(UNIFIED3).
        let fill = |rc: RECT, c: u32| {
            SetDCBrushColor(mem, c);
            FillRect(mem, &rc, GetStockObject(DC_BRUSH as i32));
        };
        let text = |s: &str, mut rc: RECT, c: u32, flags: u32| {
            if rc.right <= rc.left || rc.bottom <= rc.top { return; }
            SetTextColor(mem, c);
            let ws = wide(s);
            DrawTextW(
                mem,
                ws.as_ptr(),
                (ws.len() - 1) as i32,
                &mut rc,
                DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | flags,
            );
        };

        // 그릴 곳 밖은 화면에 옮기지 않으므로 바탕도 그곳만 칠한다.
        fill(RECT { top: clip.top.max(r.top), bottom: clip.bottom.min(r.bottom), ..r }, p.bg);

        let side_w = { let full = scale(h, SIDEBAR_W); with(|u| ktm::layout::sidebar_width_px(u.state.options.sidebar_open, r.right, full)) };
        if side_w > 0 {
            fill(
                RECT {
                    left: 0,
                    top: 0,
                    right: side_w,
                    bottom: r.bottom,
                },
                p.tab_bg,
            );
            // 그리기와 클릭 판정이 같은 줄 목록·사각형(layout::sidebar_rows/sidebar_row_rect)을 쓴다.
            let side = with(|u| sidebar_model(u));
            let ui_scale = scale(h, 100);
            for (i, row) in side.iter().enumerate() {
                let rc = ktm::layout::sidebar_row_rect(i, side_w, ui_scale);
                SelectObject(mem, if row.header { with(|u| u.small_bold) } else { with(|u| u.small) });
                let count_w = if row.count.is_empty() { 0 } else { scale(h, 44) };
                text(
                    &row.label,
                    RECT { left: scale(h, 12), right: side_w - scale(h, 8) - count_w, ..rc },
                    if row.header && i > 0 { p.text_sub } else { p.text },
                    DT_END_ELLIPSIS,
                );
                if !row.count.is_empty() {
                    let is_add = row.count == "+";
                    let count_rc = if is_add {
                        RECT { right: side_w - scale(h, 8), ..ktm::layout::sidebar_add_rect(side_w, ui_scale) }
                    } else {
                        RECT { left: side_w - scale(h, 8) - count_w, right: side_w - scale(h, 8), ..rc }
                    };
                    text(&row.count, count_rc, if is_add { p.accent } else { p.text_faint }, if is_add { DT_CENTER } else { DT_RIGHT });
                }
            }
        }

        let head = scale(h, HEAD_H);
        let pad = scale(h, 12);
        let bw = scale(h, CAPTION_W);

        // 결과만 바뀐 그리기(clip이 검색칸 아래에서 시작)에서는 ①②를 건너뛴다.
        let top_band_bottom = head + scale(h, 6) + scale(h, SEARCH_BOX_H) + 1;
        if clip.top < top_band_bottom {
        // ① 상단 메뉴바
        fill(
            RECT {
                left: 0,
                top: 0,
                right: r.right,
                bottom: head,
            },
            p.head_bg,
        );
        let hover_btn = with(|u| u.hover_head_btn);
        for b in HEAD_BUTTONS {
            let (l, right) = head_button_span(b, r.right, bw);
            let br = RECT {
                left: l,
                top: 0,
                right,
                bottom: head,
            };
            let hovered = hover_btn == Some(b);
            if hovered {
                fill(
                    br,
                    if b == HeadButton::Close {
                        p.close_hover
                    } else {
                        p.head_button_hover
                    },
                );
            }
            SetTextColor(
                mem,
                if hovered && b == HeadButton::Close {
                    p.on_close_hover
                } else {
                    p.head_glyph
                },
            );
            SelectObject(mem, with(|u| u.glyph));
            text(
                &head_button_glyph(b).to_string(),
                br,
                if hovered && b == HeadButton::Close {
                    p.on_close_hover
                } else {
                    p.head_glyph
                },
                DT_CENTER,
            );
        }

        let chip_y = scale(h, 3);
        let chip_h = (head - scale(h, 6)).max(1);
        let chips = header_chip_rects(r.right, bw);
        let stats_rc = RECT {
            left: chips[0].0,
            top: chip_y,
            right: chips[0].1,
            bottom: chip_y + chip_h,
        };
        let settings_rc = RECT {
            left: chips[1].0,
            top: chip_y,
            right: chips[1].1,
            bottom: chip_y + chip_h,
        };
        fill(stats_rc, p.head_button_hover);
        fill(settings_rc, p.head_button_hover);
        SelectObject(mem, with(|u| u.small_bold));
        text("◷ 통계", stats_rc, p.head_glyph, DT_CENTER);
        text("⚙ 설정", settings_rc, p.head_glyph, DT_CENTER);

        let buttons_left = head_button_span(HEAD_BUTTONS[0], r.right, bw).0;
        SelectObject(mem, with(|u| u.title_font));
        let title_left = side_w + scale(h, 12);
        let title_text = ktm::APP_NAME;
        text(
            title_text,
            RECT {
                left: title_left,
                top: 0,
                right: buttons_left - scale(h, 4),
                bottom: head,
            },
            p.text,
            DT_END_ELLIPSIS,
        );

        SelectObject(mem, with(|u| u.small));
        let hint_left = title_left + scale(h, 85);
        // 힌트는 [통계]·[설정] 칩 왼쪽까지만(사이드바가 열려 제목이 밀리면 칩 위로 번졌다).
        let hint_right = (chips[0].0 - scale(h, 8)).min(buttons_left - scale(h, 8));
        if hint_left + scale(h, 60) < hint_right {
            let hotkey = with(|u| u.hotkey.clone());
            let hotkey = if hotkey.is_empty() { "단축키 없음".to_owned() } else { hotkey };
            text(
                &format!("{hotkey} · Esc 숨김 · Ctrl+L 테마"),
                RECT {
                    left: hint_left,
                    top: 0,
                    right: hint_right,
                    bottom: head,
                },
                p.text_sub,
                DT_END_ELLIPSIS,
            );
        }

        // ② 검색칸 외곽 박스
        let box_y = head + scale(h, 6);
        let box_h = scale(h, SEARCH_BOX_H);
        let box_r = RECT {
            left: side_w + pad,
            top: box_y,
            right: r.right - pad,
            bottom: box_y + box_h,
        };
        let border_brush = CreateSolidBrush(p.accent);
        if !border_brush.is_null() {
            FrameRect(mem, &box_r, border_brush);
            DeleteObject(border_brush);
        }
        }

        // ③ 통합 검색: 탭 줄은 없다(본문·위계·파일명을 한 번에 찾는다).
        let options_bottom = with(|u| {
            let controls = quick_controls(h, u);
            let bands = controls.bands;
            let lpad = pad + side_w;

            // ③a 옵션 바: 모드, 필터, 제외, 저장 프리셋. 결과만 바뀐 그리기에서는 건너뛴다.
            if clip.top < bands.options.bottom {
            let oy = bands.options.top;
            let oh = bands.options.bottom - bands.options.top;
            fill(
                RECT {
                    left: side_w,
                    top: oy,
                    right: r.right,
                    bottom: oy + oh,
                },
                p.bg,
            );
            SelectObject(mem, u.small);
            // 본문·위계·파일명을 한 번에 찾으므로 첫 칸은 모드 전환이 아닌 안내 글자다.
            let option_labels = [
                "통합 검색".to_string(),
                format!(
                    "정렬:{}",
                    u.state.options.sort.label()
                ),
                format!(
                    "형식:{}",
                    if u.state.options.file_types.is_empty() {
                        "전체".into()
                    } else {
                        u.state.options.file_types.join(",")
                    }
                ),
                format!("기간:{}", tm_state::period_label(&u.state)),
                format!(
                    "제외:{}",
                    if u.state.options.exclude_filename {
                        "✓"
                    } else {
                        "□"
                    }
                ),
                format!(
                    "결과 내:{}",
                    if u.state.options.within_query.is_empty() {
                        "Ctrl+F"
                    } else {
                        &u.state.options.within_query
                    }
                ),
                if u.state.options.options_open {
                    "[옵션 ▾]".into()
                } else {
                    "[옵션]".into()
                },
            ];
            let spans = option_spans(pad + side_w, r.right - pad);
            let within_open = u.within_open && u.modal.is_none();
            if within_open {
                // 결과 내 칸이 열리면 제목만 왼쪽에 쓰고, 입력칸 자리에 테두리를 그린다(입력칸은 자식 창).
                let (label_rc, edit_rc) = within_layout(h, u, spans[5], oy, controls.option_line_height);
                text(WITHIN_PREFIX, label_rc, p.text_sub, 0);
                let frame_rc = RECT { left: edit_rc.left - 1, top: edit_rc.top - 1, right: edit_rc.right + 1, bottom: edit_rc.bottom + 1 };
                let brush = CreateSolidBrush(p.accent);
                FrameRect(mem, &frame_rc, brush);
                DeleteObject(brush);
            }
            for (i, (label, (left, right))) in option_labels.iter().zip(spans).enumerate() {
                if within_open && i == 5 {
                    continue;
                }
                text(
                    label,
                    // 첫 줄은 옵션 띠의 위쪽 절반에만 그린다. 아래 절반은 옵션 팝업 줄이라
                    // 세로 가운데 맞춤으로 전체 높이에 그리면 팝업 글자와 겹쳤다.
                    RECT {
                        left: left + scale(h, 2),
                        top: oy,
                        right: (right - scale(h, 4)).max(left + scale(h, 2)),
                        bottom: oy + controls.option_line_height,
                    },
                    p.text_sub,
                    DT_END_ELLIPSIS,
                );
            }

            if u.state.options.options_open {
                let modes = [
                    (tm_state::MatchMode::AllTerms, "모두 포함"),
                    (tm_state::MatchMode::AnyTerm, "하나 이상"),
                    (tm_state::MatchMode::Exact, "정확히 일치"),
                ];
                for ((mode, label), rc) in modes.into_iter().zip(controls.modes.iter().copied()) {
                    fill(
                        rc,
                        if u.state.options.match_mode == mode {
                            p.accent
                        } else {
                            p.tab_hover
                        },
                    );
                    text(
                        label,
                        rc,
                        if u.state.options.match_mode == mode {
                            p.bg
                        } else {
                            p.tab_text
                        },
                        DT_CENTER,
                    );
                }
            }
            }

            let sy = bands.summary.top;
            let sh = bands.summary.bottom - bands.summary.top;
            fill(
                RECT {
                    left: side_w,
                    top: sy,
                    right: r.right,
                    bottom: sy + sh,
                },
                p.tab_bg,
            );
            let display_ids = ktm::layout::settings_visible_indices(
                &u.rows,
                &u.settings,
                u.state.selected_folder.as_deref(),
                &u.state.options.within_query,
                u.state.options.exclude_filename,
                &u.state.options.file_types,
                u.state.options.collapsed_filename,
                u.state.options.collapsed_body,
            );
            let group_ids = ktm::layout::filter_rows_within_query(
                &u.rows,
                &u.state.options.within_query,
                u.state.options.exclude_filename,
                &u.state.options.file_types,
            );
            let displayed: Vec<&Row> = group_ids.iter().filter_map(|i| u.rows.get(*i)).collect();
            let groups = if u.settings.unified_search && u.state.tab == Tab::All {
                ktm::backend::unified::match_groups(&displayed)
            } else { ktm::layout::match_groups(
                &displayed.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
                &displayed
                    .iter()
                    .map(|r| r.snippet.clone())
                    .collect::<Vec<_>>(),
            ) };
            let view = if u.state.options.grid_view {
                "▦"
            } else {
                "☷"
            };
            // 파일명·본문 매치 수는 오른쪽 접기 단추(group_left~)에 따로 그리므로 여기에 또 쓰면 겹친다.
            let facts = ktm::notice::Facts {
                phase: u.state.phase,
                pending: u.state.parts_pending(),
                error: u.state.error.as_deref(),
                found: u.rows.len(),
                visible: display_ids.len(),
                hidden_by_settings: u.hidden_by_settings,
                coverage: u.coverage.as_ref(),
                scoped: u.state.date_filter != DateFilter::All
                    || u.state.selected_ext.is_some()
                    || u.state.selected_folder.is_some(),
            };
            // 요약 줄 칸은 클릭 판정과 같은 layout::summary_rects 로 나눈다.
            let cells = ktm::layout::summary_rects(side_w, pad, r.right, sy, sy + sh, scale(h, 100));
            text(view, cells.view, p.text_sub, DT_CENTER);
            let mut summary = ktm::notice::summary(facts, u.elapsed_secs);
            // SEARCHQ3: 약어·비슷한 표기로 함께 찾았으면 결과 위 요약 줄에 쉬운 말로 알린다(자리가 모자라면 줄임).
            if !display_ids.is_empty() {
                let shown: Vec<&str> = display_ids.iter().take(200).flat_map(|&i| [u.rows[i].name.as_str(), u.rows[i].snippet.as_str()]).collect();
                if let Some(note) = ktm::abbrev::note(&u.state.query, ktm::abbrev::active().as_deref(), &shown) {
                    let avail = (cells.text.right - cells.text.left).max(0);
                    let candidates = [format!("{summary}  ·  {note}"), format!("{summary}  ·  비슷한 말도 함께 찾았어요"), summary.clone()];
                    summary = ktm::layout::pick_fitting_label(&candidates, avail, |t| {
                        let w = wide(t);
                        let mut sz: SIZE = std::mem::zeroed();
                        GetTextExtentPoint32W(mem, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
                        sz.cx
                    });
                }
            }
            text(&summary, cells.text, p.text_sub, DT_END_ELLIPSIS);
            let fit_label = |full: String, short: String, avail: i32| -> String {
                ktm::layout::pick_fitting_label(&[full, short], avail, |t| {
                    let w = wide(t);
                    let mut sz: SIZE = std::mem::zeroed();
                    GetTextExtentPoint32W(mem, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
                    sz.cx
                })
            };
            let arrow_f = if u.state.options.collapsed_filename { " ▸" } else { " ▾" };
            let arrow_b = if u.state.options.collapsed_body { " ▸" } else { " ▾" };
            text(
                &fit_label(
                    format!("파일명 매치 {}{}", groups.filename, arrow_f),
                    format!("이름 {}{}", groups.filename, arrow_f),
                    cells.filename.right - cells.filename.left,
                ),
                cells.filename,
                p.text_sub,
                DT_END_ELLIPSIS,
            );
            text(
                &fit_label(
                    format!("본문 매치 {}{}", groups.body, arrow_b),
                    format!("본문 {}{}", groups.body, arrow_b),
                    cells.body.right - cells.body.left,
                ),
                cells.body,
                p.text_sub,
                DT_END_ELLIPSIS,
            );
            fill(cells.copy, p.tab_hover);
            fill(cells.csv, p.tab_hover);
            text("[복사]", cells.copy, p.text, DT_CENTER);
            text("[CSV]", cells.csv, p.text, DT_CENTER);

            // 기간·형식·폴더를 독립된 줄에 쌓는다. 그리기와 클릭은 같은 측정 사각형을 쓴다.
            let active_period = tm_state::active_period_chip(&u.state);
            let extensions = [None, Some("hwp"), Some("pdf"), Some("docx"), Some("xlsx")];
            let folder_labels = folder_chips(u);
            for (kind, rects) in [&controls.dates, &controls.extensions, &controls.folders].into_iter().enumerate() {
                for (i, rc) in rects.iter().enumerate() {
                    let label = match kind { 0 => DATE_LABELS[i], 1 => EXT_LABELS[i], _ => &folder_labels[i].0 };
                    let active = i > 0 && match kind {
                        0 => active_period == Some(i - 1),
                        1 => match extensions[i-1] {
                            None => u.state.selected_ext.is_none(),
                            Some(ext) => u.state.selected_ext.as_deref().is_some_and(|s|s.contains(ext)),
                        },
                        _ => u.state.selected_folder == folder_labels[i].1,
                    };
                    if i > 0 { fill(*rc, if active { p.accent } else { p.tab_hover }); }
                    text(label, *rc, if active { p.bg } else { p.text_sub }, DT_CENTER | DT_END_ELLIPSIS);
                }
            }

            // ⑤ 자동완성 칩 (입력 중일 때)
            if !u.state.autocompletes.is_empty() {
                let ay = bands.autocomplete.top;
                let ah = bands.autocomplete.bottom - bands.autocomplete.top;
                let mut ax = lpad;
                text(
                    "자동완성:",
                    RECT {
                        left: ax,
                        top: ay,
                        right: ax + scale(h, 60),
                        bottom: ay + ah,
                    },
                    p.text_sub,
                    0,
                );
                ax += scale(h, 62);
                for (i, term) in u.state.autocompletes.iter().take(5).enumerate() {
                    let cw = scale(h, 85).min(r.right - ax - pad);
                    if cw < scale(h, 35) {
                        break;
                    }
                    let rc = RECT {
                        left: ax,
                        top: ay,
                        right: ax + cw,
                        bottom: ay + ah,
                    };
                    let active = u.state.selected_autocomplete == Some(i);
                    if active {
                        fill(rc, p.selected);
                        text(
                            term,
                            rc,
                            p.row_text(true, p.accent),
                            DT_CENTER | DT_END_ELLIPSIS,
                        );
                    } else {
                        fill(rc, p.tab_hover);
                        text(term, rc, p.text, DT_CENTER | DT_END_ELLIPSIS);
                    }
                    ax += cw + scale(h, 6);
                }
            }

            // ⑥ 빈 검색어 첫 화면 최근/즐겨찾기 목록 또는 주요 주제 1~10위
            if u.state.query.trim().is_empty() && u.rows.is_empty() {
                // 요약 줄(filters 아래)과 겹치지 않도록 결과 목록 시작선 아래에서 그린다.
                let ty = bands.list_top + scale(h, 8);
                let entries = u.state.history_entries();
                if !entries.is_empty() {
                    SelectObject(mem, u.small_bold);
                    text(
                        "최근 및 즐겨찾기 검색  (↑↓ 선택 · Enter 불러오기 · Ctrl+D 즐겨찾기 토글)",
                        RECT {
                            left: lpad,
                            top: ty,
                            right: r.right - pad,
                            bottom: ty + scale(h, 20),
                        },
                        p.text_sub,
                        0,
                    );
                    let btn_y = ty + scale(h, 24);
                    let rh = scale(h, 28);
                    let status_h = scale(h, STATUS_H);
                    let max_visible = ((r.bottom - status_h - btn_y).max(0) / rh).max(0) as usize;
                    SelectObject(mem, u.font);
                    for (i, entry) in entries.iter().take(max_visible).enumerate() {
                        let top = btn_y + i as i32 * rh;
                        let rc = RECT {
                            left: lpad,
                            top,
                            right: r.right - pad,
                            bottom: top + rh,
                        };
                        let active = u.state.selected_history == Some(i);
                        if active {
                            fill(rc, p.selected);
                            let b_brush = CreateSolidBrush(p.accent);
                            FrameRect(mem, &rc, b_brush);
                            DeleteObject(b_brush);
                        } else {
                            fill(rc, p.tab_hover);
                        }
                        let prefix = if entry.is_favorite { "★ " } else { "🕒 " };
                        let label = if entry.is_favorite
                            && !entry.name.is_empty()
                            && entry.name != entry.query
                        {
                            format!("{prefix}{}: {}", entry.name, entry.query)
                        } else {
                            format!("{prefix}{}", entry.query)
                        };
                        let pad_x = scale(h, 8);
                        let text_rc = RECT {
                            left: lpad + pad_x,
                            top,
                            right: r.right - pad - pad_x,
                            bottom: top + rh,
                        };
                        text(
                            &label,
                            text_rc,
                            if active { p.accent } else { p.text },
                            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
                        );
                    }
                } else {
                    SelectObject(mem, u.small_bold);
                    text(
                        "주요 주제 1~10위",
                        RECT {
                            left: lpad,
                            top: ty,
                            right: r.right - pad,
                            bottom: ty + scale(h, 20),
                        },
                        p.text_sub,
                        0,
                    );
                    let btn_y = ty + scale(h, 24);
                    let btn_h = scale(h, 32);
                    let col_w = (r.right - side_w - 2 * pad - scale(h, 16)) / 2;
                    SelectObject(mem, u.font);
                    for (i, topic) in u.state.top_topics.iter().take(10).enumerate() {
                        let col = (i % 2) as i32;
                        let row = (i / 2) as i32;
                        let left = lpad + col * (col_w + scale(h, 16));
                        let top = btn_y + row * (btn_h + scale(h, 6));
                        let rc = RECT {
                            left,
                            top,
                            right: left + col_w,
                            bottom: top + btn_h,
                        };
                        let active = u.state.selected_top_topic == Some(i);
                        if active {
                            fill(rc, p.selected);
                            let b_brush = CreateSolidBrush(p.accent);
                            FrameRect(mem, &rc, b_brush);
                            DeleteObject(b_brush);
                        } else {
                            fill(rc, p.tab_hover);
                        }
                        let label = format!("{}. {}", i + 1, topic);
                        text(
                            &label,
                            rc,
                            if active { p.accent } else { p.text },
                            DT_CENTER | DT_END_ELLIPSIS,
                        );
                    }
                }
            }

            // ⑥ 목록이 비면 이유를 목록 자리에 크게 보인다: 결과 없음 / 검색 못함·색인 준비 중 /
            // 일부만 검색 / 조건 때문에 숨김. 상태줄 한 줄로만 보이면 놓친다.
            SUGGESTION_RECTS.with(|r| r.borrow_mut().clear());
            if !u.state.query.trim().is_empty() {
                if let Some(note) = ktm::notice::notice(facts) {
                    let ey = bands.list_top + scale(h, 12);
                    SelectObject(mem, u.title_font);
                    text(note.title, RECT { left: lpad, top: ey, right: r.right - pad, bottom: ey + scale(h, 26) }, p.text, 0);
                    SelectObject(mem, u.font);
                    SetTextColor(mem, p.text_sub);
                    let ws = wide(&note.detail);
                    let mut rc = RECT { left: lpad, top: ey + scale(h, 30), right: r.right - pad, bottom: ey + scale(h, 130) };
                    DrawTextW(mem, ws.as_ptr(), (ws.len() - 1) as i32, &mut rc, DT_WORDBREAK | DT_NOPREFIX);
                    // SEARCHQ3: 결과가 정말 없을 때만 '이것을 찾으셨나요?' 제안(누르거나 Alt+1~3).
                    let mut spots: Vec<(RECT, String)> = Vec::new();
                    if note.title == "검색 결과가 없습니다" && !u.suggestions.is_empty() {
                        let mut calc = RECT { left: lpad, top: ey + scale(h, 30), right: r.right - pad, bottom: ey + scale(h, 130) };
                        DrawTextW(mem, ws.as_ptr(), (ws.len() - 1) as i32, &mut calc, DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT);
                        let sy = calc.bottom.max(ey + scale(h, 50)) + scale(h, 12);
                        let lh = scale(h, 26);
                        let measure = |t: &str| {
                            let w = wide(t);
                            let mut sz: SIZE = std::mem::zeroed();
                            GetTextExtentPoint32W(mem, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
                            sz.cx
                        };
                        let title = ktm::notice::suggestion_title();
                        SelectObject(mem, u.font_bold);
                        let tw = measure(title);
                        text(title, RECT { left: lpad, top: sy, right: lpad + tw + 1, bottom: sy + lh }, p.text, 0);
                        SelectObject(mem, u.font);
                        let mut x = lpad + tw + scale(h, 14);
                        for (i, s) in u.suggestions.iter().take(3).enumerate() {
                            let label = format!("{s}  (Alt+{})", i + 1);
                            let w = measure(&label).min((r.right - pad - x).max(0));
                            if w <= 0 {
                                break;
                            }
                            let spot = RECT { left: x, top: sy, right: x + w, bottom: sy + lh };
                            text(&label, spot, p.accent, DT_END_ELLIPSIS);
                            spots.push((spot, s.clone()));
                            x += w + scale(h, 18);
                        }
                    }
                    SUGGESTION_RECTS.with(|r| *r.borrow_mut() = spots);
                }
            }

            // ⑦ 결과 목록 (클립보드 popup.rs 행 스타일)
            // 이미 잰 배치를 쓴다(같은 상태의 `list_top_coord`와 같다).
            let top_y = bands.list_top;
            let rh = row_height(h);
            let status_h = scale(h, STATUS_H);
            let preview_h = fitting_preview_height(r.bottom-top_y-status_h,rh,scale(h,PREVIEW_H),
                u.state.selected.is_some() && !u.rows.is_empty());
            let visible = ((r.bottom - top_y - status_h - preview_h).max(0) / rh).max(0) as usize;
            let visible_indices = display_ids;

            let line_h1 = scale(h, 20);
            let line_h2 = scale(h, 24);
            let folder_w = scale(h, ROW_FOLDER_W);

            // 배지 높이의 기준 글자 크기는 행마다 같다(굵은 본문 글꼴).
            SelectObject(mem, u.font_bold);
            let mut badge_ts: SIZE = std::mem::zeroed();
            let badge_probe = wide("가");
            GetTextExtentPoint32W(mem, badge_probe.as_ptr(), 1, &mut badge_ts);
            for (slot, &n) in visible_indices
                .iter()
                .enumerate()
                .skip(u.top)
                .take(visible * if u.state.options.grid_view { 2 } else { 1 })
            {
                let row = &u.rows[n];
                if (row.snippet.is_empty() && u.state.options.collapsed_filename)
                    || (!row.snippet.is_empty() && u.state.options.collapsed_body)
                {
                    continue;
                }
                let y = top_y + (slot - u.top) as i32 * rh;
                let grid = u.state.options.grid_view;
                let card_w = (r.right - side_w - scale(h, 24)) / 2;
                let gx =
                    side_w + scale(h, 8) + ((slot - u.top) % 2) as i32 * (card_w + scale(h, 8));
                let gy = if grid {
                    top_y + ((slot - u.top) / 2) as i32 * rh
                } else {
                    y
                };
                let row_rc = if grid {
                    RECT {
                        left: gx,
                        top: gy,
                        right: gx + card_w,
                        bottom: gy + rh - scale(h, 6),
                    }
                } else {
                    RECT {
                        left: side_w,
                        top: y,
                        right: r.right,
                        bottom: y + rh,
                    }
                };
                let sel = result_actions::row_selected(u, n);
                let hovered = u.hover_row == Some(n);

                if sel {
                    fill(row_rc, p.selected);
                } else if hovered {
                    fill(row_rc, p.hover);
                }
                // 여러 개 선택 중에는 현재 줄(미리보기·Shift 기준)을 테두리로 구분한다.
                if u.marks.is_multi() && u.state.selected == Some(n) {
                    for edge in [
                        RECT { bottom: row_rc.top + 1, ..row_rc },
                        RECT { top: row_rc.bottom - 1, ..row_rc },
                        RECT { right: row_rc.left + scale(h, 3), ..row_rc },
                    ] {
                        fill(edge, p.accent);
                    }
                }

                // 왼쪽 번호 (1~9)
                // 바둑판(grid) 카드에는 왼쪽 번호·종류 칸이 없다(예전엔 카드 위에 겹쳐 엉뚱한 높이에 그려졌다).
                let num_str = if grid {
                    String::new()
                } else if n - u.top < 9 {
                    format!("{}", n - u.top + 1)
                } else {
                    String::new()
                };
                SelectObject(mem, u.small);
                text(
                    &num_str,
                    RECT {
                        left: side_w + scale(h, 8),
                        top: y + scale(h, 2),
                        right: side_w + scale(h, 24),
                        bottom: y + line_h1,
                    },
                    p.row_text(sel, p.number),
                    // 짧은 글자라 칸 안에 들어간다. 자르지 않으면 DrawText가 조금 빠르다(UNIFIED3).
                    DT_CENTER | DT_NOCLIP,
                );

                // 종류 태그/아이콘
                let tag = if grid { "" } else { ktm::layout::row_kind_tag(&row.name, row.is_dir) };
                SelectObject(mem, u.small_bold);
                text(
                    tag,
                    RECT {
                        left: side_w + scale(h, 28),
                        top: y + scale(h, 2),
                        right: side_w + scale(h, 66),
                        bottom: y + line_h1,
                    },
                    p.row_text(sel, p.text_faint),
                    0,
                );

                // 첫 줄: 파일명 (굵게)
                SelectObject(mem, u.font_bold);
                let text_right =
                    (if grid { row_rc.right } else { r.right }) - folder_w - scale(h, 8);
                let name_left = if grid {
                    row_rc.left + scale(h, 8)
                } else {
                    side_w + scale(h, 68)
                };
                let badge_w = scale(h, 48);
                let reason_label = if u.state.tab == Tab::All {
                    let labels = row.match_kinds.iter().map(|kind| match kind {
                        tm_state::ResultKind::Names => "이름",
                        tm_state::ResultKind::Hierarchy => "위계",
                        tm_state::ResultKind::Body => "본문",
                    }).collect::<Vec<_>>().join("·");
                    labels
                } else { String::new() };
                let reason_w = if reason_label.is_empty() { 0 } else { scale(h, 66) };
                // 바둑판 카드에서도 [폴더 열기] 단추 왼쪽에서 끝내 확장자 꼬리표와 겹치지 않게 한다.
                let badge_right = text_right;
                let ext = if row.is_dir { "폴더" } else { ktm::backend::extension_label(&row.name) };
                // 배지 사각형은 글자 높이 기준으로 첫 줄 한가운데에 맞춘다(고배율에서 글자가 아래로 치우치지 않게).
                let badge_h = (badge_ts.cy + scale(h, 4)).min(line_h1);
                let badge_top = gy + scale(h, 1) + (line_h1 - scale(h, 1) - badge_h) / 2;
                let ext_rc = RECT {
                    left: badge_right - badge_w,
                    top: badge_top,
                    right: badge_right,
                    bottom: badge_top + badge_h,
                };
                fill(ext_rc, p.tab_hover);
                text(ext, ext_rc, p.text_sub, DT_CENTER | DT_NOCLIP);
                if !reason_label.is_empty() {
                    let reason_rc = RECT { left: badge_right - badge_w - reason_w - scale(h, 4), top: badge_top, right: badge_right - badge_w - scale(h, 4), bottom: badge_top + badge_h };
                    fill(reason_rc, p.selected);
                    // 바탕이 '선택' 색이므로 고대비에서는 선택 글자색(밝게·어둡게 테마는 그대로 강조색).
                    text(&reason_label, reason_rc, p.row_text(true, p.accent), DT_CENTER | DT_NOCLIP);
                }
                // 첫 줄: 파일명 오른쪽에 흐린 폴더 경로를 이어 붙인다(둘째 줄은 발췌 문장 전용이라
                // 예전처럼 경로와 발췌가 같은 줄에 겹쳐 그려지지 않는다).
                let badges_left = badge_right - badge_w - reason_w - scale(h, 4);
                // 첫 줄 오른쪽(배지 왼쪽)에 수정 날짜·시각을 흐리게 쓴다. 이름 칸이 너무 좁아지면 생략.
                let modified = if u.settings.show_modified { ktm::backend::modified_label(row.date) } else { None };
                SelectObject(mem, u.small);
                let modified_w = modified.as_deref().map_or(0, |t| {
                    let w = wide(t);
                    let mut sz: SIZE = std::mem::zeroed();
                    GetTextExtentPoint32W(mem, w.as_ptr(), (w.len() - 1) as i32, &mut sz);
                    sz.cx + scale(h, 10)
                });
                let modified_w = if badges_left - name_left >= modified_w + scale(h, 90) { modified_w } else { 0 };
                if let (Some(label), true) = (modified.as_deref(), modified_w > 0) {
                    text(label, RECT { left: badges_left - modified_w, top: gy + scale(h, 2), right: badges_left - scale(h, 4), bottom: gy + line_h1 },
                        p.row_text(sel, p.text_faint), DT_RIGHT);
                }
                SelectObject(mem, u.font_bold);
                let name_limit = badges_left - modified_w;
                let name_wide = wide(&row.name);
                let mut name_size: SIZE = std::mem::zeroed();
                GetTextExtentPoint32W(mem, name_wide.as_ptr(), (name_wide.len() - 1) as i32, &mut name_size);
                let has_second_line_text = !row.snippet.is_empty() || !row.location.is_empty();
                let path_text = if u.settings.show_location { row.parent.as_str() } else { "" };
                let (name_right, path_left) = result_first_line_split(
                    name_left,
                    name_limit,
                    name_size.cx + scale(h, 4),
                    scale(h, 70),
                    has_second_line_text && !path_text.is_empty(),
                );
                if u.settings.related_queries {
                    highlighted_groups(mem,&row.name,&query_group_terms(&u.state.query,true),
                        RECT { left:name_left,top:gy+scale(h,2),right:name_right,bottom:gy+line_h1 },p.row_text(sel,p.text),p);
                } else { highlighted(
                    mem,
                    &row.name,
                    &u.terms,
                    RECT {
                        left: name_left,
                        top: gy + scale(h, 2),
                        right: name_right,
                        bottom: gy + line_h1,
                    },
                    p.row_text(sel, p.text),
                ); }
                if let Some(path_left) = path_left {
                    SelectObject(mem, u.small);
                    let path_rc = RECT {
                        left: path_left,
                        top: gy + scale(h, 2),
                        right: name_limit - scale(h, 8),
                        bottom: gy + line_h1,
                    };
                    text(
                        &fit_path(mem, path_text, path_rc.right - path_rc.left),
                        path_rc,
                        p.row_text(sel, p.text_faint),
                        // `fit_path`가 칸 폭에 맞춰 줄였다.
                        DT_NOCLIP,
                    );
                }

                // 오른쪽: 작은 단추 [폴더 열기]
                let folder_rc = calc_folder_button_rect(
                    gy,
                    if grid { row_rc.right } else { r.right },
                    scale(h, 6),
                    scale(h, 4),
                    folder_w,
                    scale(h, 22),
                );
                let folder_hovered = u.hover_folder_btn == Some(n);
                if folder_hovered {
                    fill(folder_rc, p.head_button_hover);
                }
                draw_open_icon(mem, folder_rc, p.row_text(sel, p.icon));

                // 둘째 줄: 경로 (흐리게)
                SelectObject(mem, u.small);
                // 수정 시각은 첫 줄 오른쪽에 있으므로 둘째 줄은 경로만 쓴다(날짜만 아는 색인에 '오전 12:00'을 붙이던 것 정리).
                let meta = if u.settings.show_location { row.parent.clone() } else { String::new() };
                // 발췌·위치 문장이 있으면 둘째 줄은 그쪽이 쓴다(경로는 첫 줄 오른쪽에 있음).
                let second_line_taken = !row.snippet.is_empty() || !row.location.is_empty();
                if !second_line_taken {
                let meta_rc = RECT {
                    left: if grid {
                        row_rc.left + scale(h, 8)
                    } else {
                        side_w + scale(h, 68)
                    },
                    top: gy + line_h1,
                    right: if grid {
                        row_rc.right - scale(h, 8)
                    } else {
                        text_right
                    },
                    bottom: gy + rh,
                };
                text(
                    &fit_path(mem, &meta, meta_rc.right - meta_rc.left),
                    meta_rc,
                    p.row_text(sel, p.text_faint),
                    DT_NOCLIP,
                );
                }

                // 둘째 줄: 발췌 문장 (강조 하이라이트) 및 일치 문장 옆 위치 배지
                let snippet: &str = if row.snippet.is_empty() {
                    &row.location
                } else {
                    &row.snippet
                };
                SelectObject(mem, u.small);

                let mut snip_left = side_w + scale(h, 68);
                if grid {
                    snip_left = row_rc.left + scale(h, 8);
                }
                let line_top = gy + line_h1;
                let line_bottom = line_top + line_h2;

                let group_terms = query_group_terms(&u.state.query, u.settings.related_queries);
                if !row.snippet.is_empty() || row.group_matches.iter().any(|m|m.filename) {
                    for (gi, terms) in group_terms.iter().enumerate() {
                        if row.group_matches.is_empty() {
                            if ktm::highlight::ranges_terms(snippet, terms).is_empty() { continue; }
                        } else if !row.group_matches.iter().any(|m|m.group_index==gi && (m.filename || !m.paragraphs.is_empty())) { continue; }
                        let label = format!("{}", gi + 1);
                        let (bg, fg) = p.group_highlight(gi, ui_theme::theme().kind == ui_theme::Kind::Dark);
                        let bw = scale(h, 18);
                        let badge = RECT { left: snip_left, top: line_top + scale(h, 1), right: snip_left + bw, bottom: line_bottom - scale(h, 1) };
                        fill(badge, bg);
                        text(&label, badge, fg, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                        snip_left += bw + scale(h, 4);
                    }
                }

                // ① 일치 문장 옆 위치 배지 (쪽·시트·행 등 kfind 위치 메타가 있는 것만, 없으면 생략)
                if u.settings.show_location {
                    if let Some(badge) = ktm::backend::compute_location_badge(&row.location) {
                        let bw_wide = wide(&badge);
                        let mut bsize: SIZE = std::mem::zeroed();
                        GetTextExtentPoint32W(
                            mem,
                            bw_wide.as_ptr(),
                            (bw_wide.len() - 1) as i32,
                            &mut bsize,
                        );
                        let badge_pad_x = scale(h, 4);
                        let badge_w = bsize.cx + badge_pad_x * 2;
                        let badge_h = bsize.cy + scale(h, 2);
                        let badge_top = line_top + (line_h2 - badge_h) / 2;
                        let badge_rc = RECT {
                            left: snip_left,
                            top: badge_top,
                            right: snip_left + badge_w,
                            bottom: badge_top + badge_h,
                        };
                        fill(badge_rc, p.tab_hover);
                        let b_brush = CreateSolidBrush(p.divider);
                        FrameRect(mem, &badge_rc, b_brush);
                        DeleteObject(b_brush);
                        text(
                            &badge,
                            badge_rc,
                            p.text_sub,
                            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                        );
                        snip_left += badge_w + scale(h, 6);
                    }
                }

                highlighted_groups(
                    mem,
                    snippet,
                    &group_terms,
                    RECT {
                        left: snip_left,
                        top: line_top,
                        right: if grid {
                            row_rc.right - scale(h, 8)
                        } else {
                            r.right - pad
                        },
                        bottom: line_bottom,
                    },
                    p.row_text(sel, p.text),
                    p,
                );
            }

            // ② 검색창 아래 연관 검색어 묶음 칩
            let related_groups = ktm::backend::display_query_groups(&u.state.query, u.settings.related_queries);
            let chip_labels: Vec<String> = if u.settings.related_queries && related_groups.len()<2 { Vec::new() }
                else { related_groups.iter().enumerate().take(8).map(|(i,g)| format!("{}. {}", i+1, g.trim())).collect() };
            // 위에서 잰 배치를 그대로 쓴다(그리기마다 글꼴 측정을 한 번 더 하지 않게).
            let chip_rects = &controls.related;
            SelectObject(mem, u.small);
            for (i, (group, chip)) in chip_labels.iter().zip(chip_rects.iter()).enumerate() {
                let (bg, fg) = p.group_highlight(i, ui_theme::theme().kind == ui_theme::Kind::Dark);
                fill(*chip, bg);
                text(group, *chip, fg, DT_CENTER | DT_END_ELLIPSIS | DT_SINGLELINE);
            }

            // ③ 결과 선택 시 미리보기 줄 (선택 행의 일치 문단 전체 3줄)
            if let Some(sel_idx) = u.state.selected.filter(|_|preview_h>0) {
                if let Some(sel_r) = u.rows.get(sel_idx) {
                    let prev_y = r.bottom - status_h - preview_h;
                    let prev_rc = RECT {
                        left: side_w,
                        top: prev_y,
                        right: r.right,
                        bottom: r.bottom - status_h,
                    };
                    fill(prev_rc, p.tab_bg);
                    fill(
                        RECT {
                            left: side_w,
                            top: prev_y,
                            right: r.right,
                            bottom: prev_y + 1,
                        },
                        p.divider,
                    );

                    // 문단 전체 본문
                    let preview_text = if !sel_r.preview.is_empty() {
                        &sel_r.preview
                    } else if !sel_r.snippet.is_empty() {
                        &sel_r.snippet
                    } else {
                        &sel_r.location
                    };

                    let no_preview = preview_text.is_empty();
                    let preview_text: &str = if no_preview {
                        "본문 발췌가 없습니다"
                    } else {
                        preview_text
                    };
                    let pad_l = side_w + scale(h, 12);
                    let pad_r = r.right - scale(h, 12);
                    let line_step = scale(h, 18);
                    let content_top = prev_y + scale(h, 6);

                    SelectObject(mem, u.small);
                    draw_preview_lines(
                        mem,
                        preview_text,
                        &u.terms,
                        RECT {
                            left: pad_l,
                            top: content_top,
                            right: pad_r,
                            bottom: r.bottom - status_h - scale(h, 4),
                        },
                        line_step,
                        if no_preview { p.text_faint } else { p.text },
                    );
                }
            }

            // ⑧ 하단 상태 표시줄
            let status_y = r.bottom - status_h;
            fill(
                RECT {
                    left: 0,
                    top: status_y,
                    right: r.right,
                    bottom: r.bottom,
                },
                p.tab_bg,
            );
            fill(
                RECT {
                    left: 0,
                    top: status_y,
                    right: r.right,
                    bottom: status_y + 1,
                },
                p.divider,
            );

            let (status_left, status_right) = if !u.status_text.is_empty() {
                (u.status_text.clone(), String::new())
            } else if !u.hotkey_error.is_empty() {
                (u.hotkey_error.clone(), String::new())
            } else if let Some(e) = &u.state.error {
                (e.clone(), String::new())
            } else if let Some(selected) = result_actions::selection_status(u) {
                (selected, String::new())
            } else {
                match u.state.phase {
                    Phase::Searching => ("검색 중…".into(), String::new()),
                    // UNIFIED3: 통합 검색에서 문법 항목은 파일명 단에만 적용했다고 알린다.
                    Phase::Results if u.settings.unified_search
                        && ktm::backend::unified::content_query(&u.state.query).dropped => (
                        format!("문서 {}건", u.rows.len()),
                        ktm::backend::unified::SYNTAX_NAMES_ONLY_SHORT.into(),
                    ),
                    Phase::Results if kfind_core::name_syntax::has_value_conditions(&u.state.query) => (
                        format!("문서 {}건", u.rows.len()),
                        kfind_core::name_syntax::VALUE_GUIDE.into(),
                    ),
                    Phase::Results if u.unified_session.is_some() => (
                        format!("문서 {}건 · {}쪽", u.rows.len(), u.unified_page + 1),
                        "Ctrl+PgUp 이전 · Ctrl+PgDn 이어보기".into(),
                    ),
                    // 왼쪽은 이번 결과 수·폴더 수, 오른쪽은 색인 전체 문서·폴더 수(QMSUI3).
                    Phase::Results => ktm::layout::results_status(
                        u.rows.len(),
                        u.state.folder_counts.len(),
                        index_totals(u),
                    ),
                    _ if u.state.query.trim().is_empty() && !u.hotkey_notice.is_empty() => {
                        (u.hotkey_notice.clone(), String::new())
                    }
                    _ if u.state.query.trim().is_empty()
                        && !u.state.history_entries().is_empty() =>
                    {
                        (
                            QUICK_SEARCH_EMPTY_HINT.into(),
                            kfind_core::name_syntax::HELP.into(),
                        )
                    }
                    _ if u.state.query.trim().is_empty() => {
                        ("주제나 검색어를 입력하세요".into(), kfind_core::name_syntax::HELP.into())
                    }
                    _ => (
                        "2글자부터 바로 검색 · 1글자는 Enter".into(),
                        String::new(),
                    ),
                }
            };
            SelectObject(mem, u.small);
            text(
                &status_left,
                RECT {
                    left: pad,
                    top: status_y,
                    // 오른쪽 글자가 없으면 전체 폭을 쓴다(오류 문구가 반쯤에서 잘렸다).
                    right: if status_right.is_empty() { r.right - pad } else { r.right / 2 },
                    bottom: r.bottom,
                },
                p.text_sub,
                DT_END_ELLIPSIS,
            );
            text(
                &status_right,
                RECT {
                    left: r.right / 2,
                    top: status_y,
                    right: r.right - pad,
                    bottom: r.bottom,
                },
                p.text_sub,
                DT_RIGHT | DT_END_ELLIPSIS,
            );
            bands.options.bottom
        });
        edit(|u| u.painted_options_bottom = options_bottom);

        // 틀 없는 창 테두리 1px
        frame::own_border(mem, r);

        if let Some(kind) = with(|u| u.modal) {
            // 모달 뒤 화면을 어둡게 한다. `fill`은 알파를 무시해 검은 면이 되므로 반투명 합성을 쓴다.
            {
                let dim_dc = CreateCompatibleDC(mem);
                let dim_bmp = CreateCompatibleBitmap(mem, 1, 1);
                let old_bmp = SelectObject(dim_dc, dim_bmp);
                let black = CreateSolidBrush(0);
                FillRect(dim_dc, &RECT { left: 0, top: 0, right: 1, bottom: 1 }, black);
                DeleteObject(black);
                let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 112, AlphaFormat: 0 };
                AlphaBlend(mem, r.left, r.top, r.right - r.left, r.bottom - r.top, dim_dc, 0, 0, 1, 1, blend);
                SelectObject(dim_dc, old_bmp);
                DeleteObject(dim_bmp);
                DeleteDC(dim_dc);
            }
            let count = settings_tab_count(kind);
            let mr = modal_rects(r.right, r.bottom, count);
            fill(mr.panel, p.bg);
            let frame_brush = CreateSolidBrush(p.divider);
            FrameRect(mem, &mr.panel, frame_brush);
            DeleteObject(frame_brush);
            SelectObject(mem, with(|u| u.title_font));
            let title = if kind == ktm::layout::ModalKind::Statistics {
                "문서 통계"
            } else {
                "설정"
            };
            text(
                title,
                RECT {
                    left: mr.panel.left + 16,
                    top: mr.panel.top,
                    right: mr.close.left,
                    bottom: mr.panel.top + 48,
                },
                p.text,
                0,
            );
            let close_rc = mr.close;
            fill(close_rc, p.tab_hover);
            SelectObject(mem, with(|u| u.glyph));
            text("✕", close_rc, p.text, DT_CENTER);
            let labels: [&str; 5] = if kind == ktm::layout::ModalKind::Statistics {
                ["문서 통계", "검색 히스토리", "", "", ""]
            } else {
                ["일반", "검색", "시스템", "진단", "본문 색인"]
            };
            let active = with(|u| u.modal_tab);
            for i in 0..count {
                let rc = mr.tabs[i];
                fill(rc, if i == active { p.bg } else { p.tab_bg });
                SelectObject(
                    mem,
                    with(|u| if i == active { u.small_bold } else { u.small }),
                );
                text(
                    labels[i],
                    rc,
                    if i == active { p.accent } else { p.text_sub },
                    DT_CENTER,
                );
            }
            SelectObject(mem, with(|u| u.small));
            if kind == ktm::layout::ModalKind::Statistics {
                if active == 0 {
                    let rows = with(|u| u.rows.clone());
                    let s = ktm::backend::document_stats(&rows);
                    let line = scale(h, 26);
                    let left = mr.content.left;
                    let right = mr.content.right;
                    let summary = format!(
                        "현재 결과 {}건    색인된 결과 {}건    전체 인덱스 요약은 미제공",
                        s.total, s.indexed
                    );
                    text(
                        &summary,
                        RECT {
                            left,
                            top: mr.content.top,
                            right,
                            bottom: mr.content.top + line,
                        },
                        p.text,
                        DT_END_ELLIPSIS,
                    );
                    let mut y = mr.content.top + line + scale(h, 8);
                    // 아래 안내 문구 줄(content.bottom 쪽 28px)과 패널 밖으로 넘치지 않도록 그릴 한계선을 둔다.
                    let limit = mr.content.bottom - scale(h, 30);
                    text(
                        "파일 유형",
                        RECT {
                            left,
                            top: y,
                            right,
                            bottom: y + line,
                        },
                        p.text,
                        0,
                    );
                    y += line;
                    for (label, count) in s.by_type.iter().take(6) {
                        if y + line > limit {
                            break;
                        }
                        let ratio = if s.total == 0 {
                            0.0
                        } else {
                            *count as f64 * 100.0 / s.total as f64
                        };
                        let bar_w = ((right - left - scale(h, 150)) as f64 * ratio / 100.0) as i32;
                        fill(
                            RECT {
                                left: left + scale(h, 142),
                                top: y + scale(h, 8),
                                right: left + scale(h, 142) + bar_w,
                                bottom: y + scale(h, 18),
                            },
                            p.accent,
                        );
                        text(
                            &format!("{label}  {count}  ({ratio:.0}%)"),
                            RECT {
                                left,
                                top: y,
                                right: left + scale(h, 138),
                                bottom: y + line,
                            },
                            p.text_sub,
                            DT_END_ELLIPSIS,
                        );
                        y += line;
                    }
                    y += scale(h, 4);
                    if y + 2 * line <= limit {
                    text(
                        "연도별 문서",
                        RECT {
                            left,
                            top: y,
                            right,
                            bottom: y + line,
                        },
                        p.text,
                        0,
                    );
                    }
                    y += line;
                    for (year, count) in s.by_year.iter().take(5) {
                        if y + line > limit {
                            break;
                        }
                        text(
                            &format!("{year}  {count}건"),
                            RECT {
                                left,
                                top: y,
                                right,
                                bottom: y + line,
                            },
                            p.text_sub,
                            0,
                        );
                        y += line;
                    }
                    y += scale(h, 4);
                    if y + 2 * line <= limit {
                    text(
                        "최근 수정 상위 문서",
                        RECT {
                            left,
                            top: y,
                            right,
                            bottom: y + line,
                        },
                        p.text,
                        0,
                    );
                    }
                    y += line;
                    for row in s.recent.iter().take(5) {
                        if y + line > limit {
                            break;
                        }
                        text(
                            &format!("{}  {}", row.name, row.date),
                            RECT {
                                left,
                                top: y,
                                right,
                                bottom: y + line,
                            },
                            p.text_sub,
                            DT_END_ELLIPSIS,
                        );
                        y += line;
                    }
                    text(
                        "전체 폴더별 수·크기 및 최근/최대 문서는 인덱스 메타데이터에 없습니다.",
                        RECT {
                            left,
                            top: mr.content.bottom - scale(h, 28),
                            right,
                            bottom: mr.content.bottom,
                        },
                        p.text_faint,
                        DT_END_ELLIPSIS,
                    );
                } else {
                    let (queries, times) =
                        with(|u| (u.state.recent_queries.clone(), u.recent_query_times.clone()));
                    let left = mr.content.left;
                    let right = mr.content.right;
                    let line = scale(h, 28);
                    text(
                        &format!(
                            "총 검색 {}회    고유 검색어 {}개",
                            queries.len(),
                            queries
                                .iter()
                                .collect::<std::collections::HashSet<_>>()
                                .len()
                        ),
                        RECT {
                            left,
                            top: mr.content.top,
                            right,
                            bottom: mr.content.top + line,
                        },
                        p.text,
                        0,
                    );
                    for (i, q) in queries.iter().enumerate().take(20) {
                        let ts = times.get(i).copied().unwrap_or(0);
                        let when = if ts == 0 {
                            String::new()
                        } else {
                            ktm::settings::relative_time_label(
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_secs(),
                                ts,
                            )
                        };
                        text(
                            &format!("{q}    {when}"),
                            RECT {
                                left,
                                top: mr.content.top + line * (i as i32 + 1),
                                right,
                                bottom: mr.content.top + line * (i as i32 + 2),
                            },
                            p.text_sub,
                            DT_END_ELLIPSIS,
                        );
                    }
                }
            } else if active == CONTENT_TAB {
                // MONGSPLIT3: 본문 색인 탭(상태·일시정지·배터리 모드·폴더 추가·다시 만들기, 등록 폴더, 건너뛴 문서).
                let view = with(|u| u.content_view.clone())
                    .unwrap_or_else(|| ktm::content_ui::unreachable("상태를 불러오는 중"));
                let line = scale(h, 38);
                let list = scale(h, 26).max(1);
                let c = mr.content;
                let mid = c.left + (c.right - c.left) * 3 / 10;
                let right_third = c.left + (c.right - c.left) * 2 / 3;
                for (i, label) in ktm::content_ui::LABELS.iter().enumerate() {
                    let y = c.top + line * i as i32;
                    if y + line > c.bottom {
                        break;
                    }
                    text(label, RECT { left: c.left, top: y, right: mid, bottom: y + line }, p.text, DT_END_ELLIPSIS);
                    let color = if i == 0 && view.error.is_some() { p.text_sub } else { p.accent };
                    text(&view.values[i], RECT { left: mid, top: y, right: c.right, bottom: y + line }, color, DT_END_ELLIPSIS);
                }
                let mut y = c.top + line * ktm::content_ui::TOP_ROWS as i32;
                for root in &view.roots {
                    if y + 2 * list > c.bottom {
                        break;
                    }
                    text(&root.path, RECT { left: c.left, top: y, right: c.right, bottom: y + list }, p.text, DT_END_ELLIPSIS);
                    text(&root.detail, RECT { left: c.left + scale(h, 12), top: y + list, right: right_third, bottom: y + 2 * list }, p.text_sub, DT_END_ELLIPSIS);
                    text("[빼기]", RECT { left: right_third, top: y + list, right: c.right, bottom: y + 2 * list }, p.accent, DT_RIGHT);
                    y += 2 * list;
                }
                if !view.skipped.is_empty() && y + list <= c.bottom {
                    text(&format!("건너뛴 문서 {}개", view.skipped_total), RECT { left: c.left, top: y, right: c.right, bottom: y + list }, p.text, 0);
                    y += list;
                    for (name, reason) in &view.skipped {
                        if y + list > c.bottom {
                            break;
                        }
                        text(&format!("{name} — {reason}"), RECT { left: c.left + scale(h, 12), top: y, right: c.right, bottom: y + list }, p.text_sub, DT_END_ELLIPSIS);
                        y += list;
                    }
                }
            } else {
                let (s, excluded_directories) =
                    with(|u| (u.settings.clone(), u.settings.excluded_directories.clone()));
                let labels: &[&str] = match active {
                    0 => &[
                        "테마",
                        "기본 검색 모드",
                        "최대 검색 결과",
                        "UI 크기",
                        "결과 밀도",
                        "파일 열기 방식",
                    ],
                    1 => &[
                        "저장 위치 표시",
                        "날짜 표시",
                        "하위 폴더 포함",
                        "제외 디렉터리 추가",
                        "문서 버전 그룹핑",
                    ],
                    2 => &[
                        "Windows 로그인 자동 실행",
                        "트레이 최소화",
                        "시작 시 숨김",
                        "최대 파일 크기 MB",
                        "클라우드/네트워크 본문 스킵",
                        "시스템 폴더 허용",
                        "약어 함께 찾기(기재부 → 기획재정부)",
                        "내 약어 추가",
                    ],
                    _ => &["설정과 인덱스 상태", "오류 로그 폴더 열기", "파일명 색인 지금 다시 만들기(시작·초기화)"],
                };
                let vals: Vec<String> = match active {
                    0 => vec![
                        match s.ui_theme.as_str() {
                            "light" => "밝게".to_string(),
                            "dark" => "어둡게".to_string(),
                            _ => "앱 설정 따름".to_string(),
                        },
                        if s.default_search_mode == "filename" {
                            "파일명".to_string()
                        } else {
                            "키워드".to_string()
                        },
                        format!("{}건", s.bounded_max_results()),
                        format!("{}%", s.bounded_ui_scale()),
                        if s.result_density == "compact" {
                            "컴팩트".to_string()
                        } else {
                            "넓게".to_string()
                        },
                        if s.open_clicks == 1 {
                            "한 번 클릭".to_string()
                        } else {
                            "두 번 클릭".to_string()
                        },
                    ],
                    1 => vec![
                        if s.show_location {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        if s.show_modified {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        if s.include_subfolders {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        if s.excluded_directories.is_empty() {
                            "클릭하여 폴더 추가".into()
                        } else {
                            format!("{}개 폴더 · 클릭하여 추가", s.excluded_directories.len())
                        },
                        if s.version_grouping {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                    ],
                    2 => vec![
                        if s.autostart {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        if s.minimize_to_tray {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        if s.start_hidden {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        s.max_file_size_mb.to_string(),
                        if s.skip_cloud_network {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        if s.allow_system_folders {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        if s.abbreviations {
                            "켬".to_string()
                        } else {
                            "끔".to_string()
                        },
                        with(|u| match &u.user_abbreviations.problem {
                            Some(p) if !u.user_abbreviations.writable => p.clone(),
                            _ => format!(
                                "{}개 · 검색창에 '약어=본딧말' 적고 클릭",
                                u.user_abbreviations.entries.len()
                            ),
                        }),
                    ],
                    _ => vec![
                        format!(
                            "인덱스 준비: {} · 최근 검색 {}",
                            with(|u| u.warmed),
                            s.recent_queries.len()
                        ),
                        "클릭하여 로그 폴더 열기".into(),
                        "클릭하면 서비스가 드라이브 전체 이름을 새로 훑어요".into(),
                    ],
                };
                let line = scale(h, 38);
                for (i, label) in labels.iter().enumerate() {
                    let y = mr.content.top + line * i as i32;
                    text(
                        label,
                        RECT {
                            left: mr.content.left,
                            top: y,
                            right: mr.content.left + (mr.content.right - mr.content.left) / 2,
                            bottom: y + line,
                        },
                        p.text,
                        0,
                    );
                    text(
                        vals.get(i).map(String::as_str).unwrap_or(""),
                        RECT {
                            left: mr.content.left + (mr.content.right - mr.content.left) / 2,
                            top: y,
                            right: mr.content.right,
                            bottom: y + line,
                        },
                        p.accent,
                        DT_END_ELLIPSIS,
                    );
                }
                if active == 2 {
                    // SEARCHQ3: 사용자 약어 목록(끝의 [삭제]를 누르면 지움).
                    let list_top = mr.content.top + line * 8;
                    let list_line = scale(h, 26).max(1);
                    let entries = with(|u| u.user_abbreviations.entries.clone());
                    for (i, e) in entries.iter().enumerate() {
                        let y = list_top + i as i32 * list_line;
                        if y + list_line > mr.content.bottom {
                            break;
                        }
                        text(
                            &format!("{} → {}", e.short, e.long),
                            RECT { left: mr.content.left, top: y, right: mr.content.right * 2 / 3, bottom: y + list_line },
                            p.text_sub,
                            DT_END_ELLIPSIS,
                        );
                        text(
                            "[삭제]",
                            RECT { left: mr.content.right * 2 / 3, top: y, right: mr.content.right, bottom: y + list_line },
                            p.accent,
                            DT_RIGHT,
                        );
                    }
                }
                if active == 1 {
                    let list_top = mr.content.top + line * 4;
                    let list_line = scale(h, 26).max(1);
                    for (i, path) in excluded_directories.iter().enumerate() {
                        let y = list_top + i as i32 * list_line;
                        if y + list_line > mr.content.bottom {
                            break;
                        }
                        text(
                            path,
                            RECT {
                                left: mr.content.left,
                                top: y,
                                right: mr.content.right * 2 / 3,
                                bottom: y + list_line,
                            },
                            p.text_sub,
                            DT_END_ELLIPSIS,
                        );
                        text(
                            "[Delete]",
                            RECT {
                                left: mr.content.right * 2 / 3,
                                top: y,
                                right: mr.content.right,
                                bottom: y + list_line,
                            },
                            p.accent,
                            DT_RIGHT,
                        );
                    }
                }
            }
        }

        BitBlt(dc, 0, 0, r.right, r.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, oldfont);
        SelectObject(mem, old);
        DeleteObject(bitmap);
        DeleteDC(mem);
    }
}

fn client_bottom(h: HWND) -> i32 {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        r.bottom
    }
}

thread_local! {
    static METRICS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn phase(name: &'static str, d: std::time::Duration) {
    log(name, d.as_secs_f64() * 1000.0);
}

fn log(name: &str, value: f64) {
    log_line(format!("{{\"metric\":\"{name}\",\"ms\":{value:.4}}}"));
}

fn log_line(line: String) {
    if std::env::var_os("KTM_METRICS").is_some() {
        if METRICS.with(|m| {
            let mut m = m.borrow_mut();
            m.push(line);
            m.len() >= 1000
        }) {
            flush_metrics();
        }
    }
}

fn flush_metrics() {
    let lines = METRICS.with(|m| std::mem::take(&mut *m.borrow_mut()));
    if let (Some(path), false) = (std::env::var_os("KTM_METRICS"), lines.is_empty()) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = f.write_all((lines.join("\n") + "\n").as_bytes());
        }
    }
}

unsafe extern "system" fn proc(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        match msg {
            // Windows 어두운 모드·고대비·시스템 색 변경, 다른 창의 MongdangSearchThemeChanged 알림.
            m if ui_theme::is_theme_message(m, w, l) => {
                // 틀에 테마를 입히는 중 같은 알림이 되돌아와도 한 번만 처리한다.
                thread_local!(static APPLYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
                if !APPLYING.replace(true) {
                    apply_current_theme(h);
                    APPLYING.set(false);
                }
                DefWindowProcW(h, msg, w, l)
            }
            WM_NCCALCSIZE => {
                // WS_THICKFRAME의 기본 계산이 남긴 우측 비클라이언트 띠가 자체 그리기와 겹쳤다.
                0
            }
            WM_NCHITTEST => {
                let mut p = POINT {
                    x: l as i16 as i32,
                    y: (l >> 16) as i16 as i32,
                };
                ScreenToClient(h, &mut p);
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(h, &mut r);
                let head = scale(h, HEAD_H);
                let bw = scale(h, CAPTION_W);
                // 캡션 단추뿐 아니라 [통계]·[설정] 칩도 클릭이 클라이언트로 와야 한다
                // (예전엔 칩이 HTCAPTION이라 눌러도 창 끌기로만 처리되어 작동하지 않았다).
                let on_btn = ktm::layout::header_is_client_button(p.x, p.y, r.right, bw, head);
                let grip = scale(h, frame::GRIP);
                frame::frame_hit(
                    p.x, p.y, r.right, r.bottom, grip, head, on_btn, false, false,
                )
                .code() as isize
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(l as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: scale(h, 520),
                    y: scale(h, 300),
                };
                0
            }
            WM_PAINT => {
                paint(h);
                0
            }
            WM_TIMER if w == LOADING_PAINT_TIMER => {
                KillTimer(h, LOADING_PAINT_TIMER);
                if with(|u| u.state.phase == Phase::Searching) {
                    edit(|u| u.loading_timer_fires += 1);
                    InvalidateRect(h, null(), 0);
                }
                0
            }
            WM_ERASEBKGND => 1,
            WM_HOTKEY => {
                let start = Instant::now();
                event(h, Event::Show);
                let t = Instant::now();
                UpdateWindow(h);
                phase("show_update_ms", t.elapsed());
                phase("hotkey_to_paint_ms", start.elapsed());
                0
            }
            WM_SIZE => {
                layout(h);
                0
            }
            WM_DPICHANGED => {
                let r = &*(l as *const RECT);
                SetWindowPos(
                    h,
                    null_mut(),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                create_fonts(h);
                layout(h);
                0
            }
            WM_COMMAND if (w >> 16) as u16 == EN_CHANGE as u16 => {
                edit(|u| { if u.settings.related_queries { u.first_input_paint=Some(Instant::now()); u.last_input_paint_ms=None; } });
                let ed = with(|u| u.edit);
                let within_ed = with(|u| u.within_edit);
                let source = l as HWND;
                if source == with(|u| u.days_edit) {
                    // 직접 일수: 숫자를 바꿀 때마다 기간을 다시 정한다(1~36,500일).
                    let mut buf = [0u16; 8];
                    let n = GetWindowTextW(source, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
                    if let Ok(days) = String::from_utf16_lossy(&buf[..n]).trim().parse::<u32>() {
                        if days > 0 {
                            event(h, Event::SetPeriodDays { days: Some(days), today: today_ymd() });
                        }
                    }
                    InvalidateRect(h, null(), 0);
                    return 0;
                }
                if source == within_ed {
                    let len = GetWindowTextLengthW(within_ed).min(1024);
                    let mut s = vec![0u16; len as usize + 1];
                    GetWindowTextW(within_ed, s.as_mut_ptr(), s.len() as i32);
                    event(
                        h,
                        Event::SetWithinQuery(String::from_utf16_lossy(&s[..len as usize])),
                    );
                    InvalidateRect(h, null(), 0);
                    return 0;
                }
                let len = GetWindowTextLengthW(ed).min(4096);
                let mut s = vec![0u16; len as usize + 1];
                GetWindowTextW(ed, s.as_mut_ptr(), s.len() as i32);
                event(
                    h,
                    Event::Input(String::from_utf16_lossy(&s[..len as usize])),
                );
                0
            }
            WM_CTLCOLOREDIT => {
                let p = palette();
                SetBkColor(w as HDC, p.bg);
                SetTextColor(w as HDC, p.text);
                edit(|u| {
                    if !u.brush.is_null() {
                        DeleteObject(u.brush);
                    }
                    u.brush = CreateSolidBrush(p.bg);
                    u.brush as isize
                })
            }
            WM_KEYDOWN => {
                if key(h, w) {
                    0
                } else {
                    DefWindowProcW(h, msg, w, l)
                }
            }
            WM_MOUSEMOVE => {
                let x = l as i16 as i32;
                let y = (l >> 16) as i16 as i32;
                if with(|u| u.modal.is_some()) {
                    return 0;
                }
                result_actions::mouse_move(h, x, y, w);
                let mut r: RECT = std::mem::zeroed();
                GetClientRect(h, &mut r);
                let head = scale(h, HEAD_H);
                let bw = scale(h, CAPTION_W);
                let folder_w = scale(h, ROW_FOLDER_W);
                let new_head_btn = head_button_hit(x, y, r.right, bw, head);

                let top_y = with(|u| list_top_coord(h, u));
                let rh = row_height(h);
                let preview_h = with(|u| {
                    if u.state.selected.is_some() && !u.rows.is_empty() {
                        scale(h, PREVIEW_H)
                    } else {
                        0
                    }
                });
                let (new_row, new_folder_btn) =
                    if y >= top_y && y < client_bottom(h) - scale(h, STATUS_H) - preview_h {
                        let row_idx =
                            frame::row_index(y, top_y, rh, with(|u| u.top), with(|u| u.rows.len()));
                        let is_folder = if let Some(idx) = row_idx {
                            let row_top = top_y + (idx.saturating_sub(with(|u| u.top))) as i32 * rh;
                            let btn_rc = calc_folder_button_rect(
                                row_top,
                                r.right,
                                scale(h, 6),
                                scale(h, 4),
                                folder_w,
                                scale(h, 22),
                            );
                            hit_folder_button(x, y, btn_rc)
                        } else {
                            false
                        };
                        (row_idx, if is_folder { row_idx } else { None })
                    } else {
                        (None, None)
                    };

                let changed = edit(|u| {
                    let c = u.hover_head_btn != new_head_btn
                        || u.hover_row != new_row
                        || u.hover_folder_btn != new_folder_btn;
                    u.hover_head_btn = new_head_btn;
                    u.hover_tab = None;
                    u.hover_row = new_row;
                    u.hover_folder_btn = new_folder_btn;
                    c
                });

                if changed {
                    InvalidateRect(h, null(), 0);
                }

                let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
                tme.cbSize = std::mem::size_of_val(&tme) as u32;
                tme.dwFlags = TME_LEAVE;
                tme.hwndTrack = h;
                TrackMouseEvent(&mut tme);
                0
            }
            WM_MOUSELEAVE => {
                edit(|u| {
                    u.hover_head_btn = None;
                    u.hover_tab = None;
                    u.hover_row = None;
                    u.hover_folder_btn = None;
                });
                InvalidateRect(h, null(), 0);
                0
            }
            WM_LBUTTONUP => {
                result_actions::left_up(h);
                0
            }
            WM_CAPTURECHANGED => {
                edit(|u| u.gesture = None);
                0
            }
            WM_RBUTTONUP => {
                if with(|u| u.modal.is_none()) {
                    result_actions::right_up(h, l as i16 as i32, (l >> 16) as i16 as i32);
                }
                0
            }
            result_actions::DONE_MESSAGE => {
                result_actions::finished(h);
                0
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let x = l as i16 as i32;
                let y = (l >> 16) as i16 as i32;
                edit(|u| u.gesture = None);
                let mut rc_w: RECT = std::mem::zeroed();
                GetClientRect(h, &mut rc_w);
                if let Some(kind) = with(|u| u.modal) {
                    let count = settings_tab_count(kind);
                    let hit = hit_modal(x, y, rc_w.right, rc_w.bottom, count);
                    match hit {
                        ModalHit::Outside | ModalHit::Close => {
                            edit(|u| u.modal = None);
                            layout(h);
                            SetFocus(with(|u| u.edit));
                        }
                        ModalHit::Tab(i) => {
                            edit(|u| u.modal_tab = i);
                            if kind == ktm::layout::ModalKind::Settings && i == CONTENT_TAB {
                                refresh_content_view();
                            }
                        }
                        ModalHit::Content
                            if kind == ktm::layout::ModalKind::Statistics
                                && with(|u| u.modal_tab == 1) =>
                        {
                            let top = modal_rects(rc_w.right, rc_w.bottom, count).content.top;
                            let line = scale(h, 28);
                            let idx = ((y - top) / line - 1).max(0) as usize;
                            if let Some(q) = with(|u| u.state.recent_queries.get(idx).cloned()) {
                                edit(|u| u.modal = None);
                                layout(h);
                                event(h, Event::Input(q));
                                event(h, Event::Submit);
                            }
                        }
                        ModalHit::Content if kind == ktm::layout::ModalKind::Settings && with(|u| u.modal_tab) == CONTENT_TAB => {
                            content_click(h, x, y, modal_rects(rc_w.right, rc_w.bottom, count).content);
                        }
                        ModalHit::Content if kind == ktm::layout::ModalKind::Settings => {
                            let top = modal_rects(rc_w.right, rc_w.bottom, count).content.top;
                            let idx = ((y - top) / scale(h, 38)).max(0) as usize;
                            let current_tab = with(|u| u.modal_tab);
                            let previous_ui_scale = with(|u| u.pending_ui_scale);
                            if current_tab == 1 {
                                let excluded = with(|u| u.settings.excluded_directories.clone());
                                let list_top = top + scale(h, 38) * 4;
                                let list_line = scale(h, 26).max(1);
                                let row = (y - list_top) / list_line;
                                if row >= 0
                                    && (row as usize) < excluded.len()
                                    && x >= rc_w.right * 2 / 3
                                {
                                    let removed = excluded[row as usize].clone();
                                    edit(|u| {
                                        ktm::layout::remove_excluded_directory(
                                            &mut u.settings.excluded_directories,
                                            &removed,
                                        );
                                    });
                                    let (settings, path) =
                                        with(|u| (u.settings.clone(), u.settings_path.clone()));
                                    let _ = settings.save(&path);
                                    let roots = with(|u| {
                                        u.rows
                                            .iter()
                                            .map(|r| r.parent.clone())
                                            .filter(|p| !p.is_empty())
                                            .collect::<Vec<_>>()
                                    });
                                    let selected = with(|u| u.state.selected_folder.clone());
                                    let settings = with(|u| u.settings.clone());
                                    edit(|u| {
                                        let keep = ktm::layout::filter_row_indices_with_roots(
                                            &u.rows,
                                            &settings,
                                            selected.as_deref(),
                                            &roots,
                                        );
                                        let allowed: std::collections::HashSet<usize> =
                                            keep.into_iter().collect();
                                        u.rows = std::mem::take(&mut u.rows)
                                            .into_iter()
                                            .enumerate()
                                            .filter_map(|(i, row)| {
                                                allowed.contains(&i).then_some(row)
                                            })
                                            .collect();
                                        u.state.result_count = u.rows.len();
                                        u.state.selected = None;
                                        result_actions::clear(u);
                                    });
                                    InvalidateRect(h, null(), 0);
                                    return 0;
                                }
                            }
                            if current_tab == 2 && idx >= 6 {
                                // SEARCHQ3: 약어 켬/끔, 내 약어 더하기(검색창 글 '약어=본딧말'), 목록의 [삭제].
                                let path = with(|u| ktm::abbrev::user_path(&u.settings_path));
                                let list_top = top + scale(h, 38) * 8;
                                let list_line = scale(h, 26).max(1);
                                let message = if idx == 6 {
                                    edit(|u| u.settings.abbreviations = !u.settings.abbreviations);
                                    let (s, sp) = with(|u| (u.settings.clone(), u.settings_path.clone()));
                                    let _ = s.save(&sp);
                                    None
                                } else if idx == 7 && y < list_top {
                                    let typed = with(|u| u.state.query.clone());
                                    let mut list = with(|u| u.user_abbreviations.clone());
                                    let r = ktm::abbrev::add(&path, &mut list, &typed);
                                    edit(|u| u.user_abbreviations = list);
                                    Some(r.unwrap_or_else(|e| e))
                                } else if y >= list_top && x >= rc_w.right * 2 / 3 {
                                    let row = ((y - list_top) / list_line) as usize;
                                    let mut list = with(|u| u.user_abbreviations.clone());
                                    if row < list.entries.len() {
                                        let r = ktm::abbrev::remove(&path, &mut list, row);
                                        edit(|u| u.user_abbreviations = list);
                                        Some(r.unwrap_or_else(|e| e))
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                let active = with(|u| ktm::abbrev::synonyms(u.settings.abbreviations, &u.user_abbreviations));
                                ktm::abbrev::set_active(active);
                                if let Some(m) = message {
                                    edit(|u| u.status_text = m);
                                }
                                InvalidateRect(h, null(), 0);
                                return 0;
                            }
                            if current_tab == 3 && idx == 2 {
                                // 파일명 색인 수동 시작·초기화: 서비스에 names_build 요청(바로 돌아오는 가벼운 호출).
                                let message = match ktm::backend::pipe_names_build(with(|u| u.link).pipe()) {
                                    Ok(done) | Err(done) => done,
                                };
                                edit(|u| u.status_text = message);
                                InvalidateRect(h, null(), 0);
                                return 0;
                            }
                            if current_tab == 3 && idx == 1 {
                                let log_dir = std::env::var_os("LOCALAPPDATA")
                                    .map(PathBuf::from)
                                    .unwrap_or_else(std::env::temp_dir)
                                    .join(ktm::ids::DATA_DIR)
                                    .join("logs");
                                let _ = std::fs::create_dir_all(&log_dir);
                                let _ = ktm::open::open(log_dir.to_string_lossy().as_ref(), false);
                            }
                            if current_tab == 1 && idx == 3 {
                                let excluded = with(|u| u.settings.excluded_directories.clone());
                                let list_top = top + scale(h, 38) * 4;
                                let list_line = scale(h, 26).max(1);
                                let remove_index = if excluded.is_empty() {
                                    None
                                } else {
                                    let n = ((y - list_top) / list_line) as usize;
                                    let left = rc_w.right * 2 / 3;
                                    (n < excluded.len() && x >= left).then_some(n)
                                };
                                if let Some(index) = remove_index {
                                    let removed = excluded[index].clone();
                                    edit(|u| {
                                        ktm::layout::remove_excluded_directory(
                                            &mut u.settings.excluded_directories,
                                            &removed,
                                        );
                                    });
                                    let (s, path) =
                                        with(|u| (u.settings.clone(), u.settings_path.clone()));
                                    let _ = s.save(&path);
                                    let roots = with(|u| {
                                        u.rows
                                            .iter()
                                            .map(|r| r.parent.clone())
                                            .filter(|p| !p.is_empty())
                                            .collect::<Vec<_>>()
                                    });
                                    let (rows, selected) =
                                        with(|u| (u.rows.clone(), u.state.selected_folder.clone()));
                                    let settings = with(|u| u.settings.clone());
                                    let visible = ktm::layout::filter_row_indices_with_roots(
                                        &rows,
                                        &settings,
                                        selected.as_deref(),
                                        &roots,
                                    );
                                    edit(|u| {
                                        let visible_set: std::collections::HashSet<usize> =
                                            visible.iter().copied().collect();
                                        u.rows = rows
                                            .into_iter()
                                            .enumerate()
                                            .filter_map(|(i, row)| {
                                                visible_set.contains(&i).then_some(row)
                                            })
                                            .collect();
                                        u.state.result_count = u.rows.len();
                                        u.state.selected = None;
                                        result_actions::clear(u);
                                    });
                                    InvalidateRect(h, null(), 0);
                                    return 0;
                                }
                                if let Some(path) = pick_folder(h) {
                                    edit(|u| {
                                        if !u
                                            .settings
                                            .excluded_directories
                                            .iter()
                                            .any(|p| p.eq_ignore_ascii_case(&path))
                                        {
                                            u.settings.excluded_directories.push(path);
                                        }
                                    });
                                    let (s, path) =
                                        with(|u| (u.settings.clone(), u.settings_path.clone()));
                                    let _ = s.save(&path);
                                }
                                InvalidateRect(h, null(), 0);
                                return 0;
                            }
                            let settings_tab = with(|u| u.modal_tab);
                            edit(|u| {
                                let s = &mut u.settings;
                                match (u.modal_tab, idx) {
                                    (0, 0) => {
                                        s.ui_theme = match s.ui_theme.as_str() {
                                            "system" => "light",
                                            "light" => "dark",
                                            _ => "system",
                                        }
                                        .into()
                                    }
                                    (0, 1) => {
                                        s.default_search_mode =
                                            if s.default_search_mode == "keyword" {
                                                "filename"
                                            } else {
                                                "keyword"
                                            }
                                            .into()
                                    }
                                    (0, 2) => {
                                        s.max_results = match s.bounded_max_results() {
                                            50 => 100,
                                            100 => 200,
                                            _ => 50,
                                        }
                                    }
                                    (0, 3) => {
                                        s.ui_scale = match s.bounded_ui_scale() {
                                            90 => 100,
                                            100 => 110,
                                            110 => 125,
                                            _ => 90,
                                        }
                                    }
                                    (0, 4) => {
                                        s.result_density = if s.result_density == "compact" {
                                            "comfortable"
                                        } else {
                                            "compact"
                                        }
                                        .into()
                                    }
                                    (0, 5) => {
                                        s.open_clicks = if s.open_clicks == 1 { 2 } else { 1 }
                                    }
                                    (1, 0) => s.show_location = !s.show_location,
                                    (1, 1) => s.show_modified = !s.show_modified,
                                    (1, 2) => s.include_subfolders = !s.include_subfolders,
                                    (1, 4) => s.version_grouping = !s.version_grouping,
                                    (2, 0) => s.autostart = !s.autostart,
                                    (2, 1) => s.minimize_to_tray = !s.minimize_to_tray,
                                    (2, 2) => s.start_hidden = !s.start_hidden,
                                    (2, 3) => {
                                        s.max_file_size_mb =
                                            if s.max_file_size_mb == 0 { 100 } else { 0 }
                                    }
                                    (2, 4) => s.skip_cloud_network = !s.skip_cloud_network,
                                    (2, 5) => s.allow_system_folders = !s.allow_system_folders,
                                    _ => {}
                                }
                            });
                            let (s, path) = with(|u| (u.settings.clone(), u.settings_path.clone()));
                            let _ = s.save(&path);
                            if settings_tab == 0 && idx == 0 {
                                edit(|u| u.forced_theme = None);
                                apply_current_theme(h);
                            }
                            if settings_tab == 2 && idx == 0 {
                                let exe = std::env::current_exe().unwrap_or_default();
                                let enabled = with(|u| u.settings.autostart);
                                if let Err(error) = ktm::install::set_autostart(&exe, enabled) {
                                    edit(|u| u.status_text = error);
                                }
                            }
                            if settings_tab == 0 && matches!(idx, 3 | 4) {
                                create_fonts(h);
                                if idx == 3 {
                                    let mut client: RECT = std::mem::zeroed();
                                    GetClientRect(h, &mut client);
                                    let new_scale = with(|u| u.settings.bounded_ui_scale());
                                    let (new_width, new_height) = ktm::layout::scaled_window_size(
                                        client.right,
                                        client.bottom,
                                        previous_ui_scale,
                                        new_scale,
                                    );
                                    SetWindowPos(
                                        h,
                                        null_mut(),
                                        0,
                                        0,
                                        new_width,
                                        new_height,
                                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                                    );
                                    edit(|u| u.pending_ui_scale = new_scale);
                                    layout(h);
                                    InvalidateRect(h, null(), 0);
                                }
                            }
                        }
                        _ => {}
                    }
                    layout(h);
                    InvalidateRect(h, null(), 0);
                    return 0;
                }
                // SEARCHQ3: '이것을 찾으셨나요?' 제안을 누르면 그 검색어로 다시 찾는다.
                let picked = SUGGESTION_RECTS.with(|r| {
                    r.borrow()
                        .iter()
                        .find(|(rc, _)| x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom)
                        .map(|(_, s)| s.clone())
                });
                if let Some(s) = picked {
                    event(h, Event::ApplySuggestion(s));
                    InvalidateRect(h, null(), 0);
                    return 0;
                }
                let head = scale(h, HEAD_H);
                let bw = scale(h, CAPTION_W);
                let pad = scale(h, 12);
                if y < head {
                    if let Some(chip) = hit_header_chip(x, y, rc_w.right, bw, head) {
                        edit(|u| {
                            u.modal = Some(if chip == 0 {
                                ktm::layout::ModalKind::Statistics
                            } else {
                                ktm::layout::ModalKind::Settings
                            });
                            u.modal_tab = 0;
                        });
                        layout(h);
                        InvalidateRect(h, null(), 0);
                        return 0;
                    }
                }
                let side_w = { let full = scale(h, SIDEBAR_W); with(|u| ktm::layout::sidebar_width_px(u.state.options.sidebar_open, rc_w.right, full)) };
                // 사이드바는 그린 줄 목록·사각형과 같은 계산으로 판정한다(예전에는 스마트 폴더 머리글이
                // 그리기에 없어 최근 검색·전체 지우기 클릭이 한 줄씩 어긋났다).
                // 상태줄에 가려진 줄은 누를 수 없다(그려 보이지 않는 줄이 눌리던 것).
                let sidebar_hit = if side_w > 0 && x < side_w && y < rc_w.bottom - scale(h, STATUS_H) {
                    with(|u| ktm::layout::hit_sidebar_rows(&sidebar_model(u), x, y, side_w, scale(h, 100)))
                } else { None };
                if sidebar_hit == Some(SidebarHit::AddFolder) {
                    if let Some(path) = pick_folder(h) {
                        event(h, Event::SetFolderFilter(Some(path)));
                    }
                    return 0;
                }

                // ① 상단 캡션 단추 클릭
                if let Some(btn) = head_button_hit(x, y, rc_w.right, bw, head) {
                    match btn {
                        HeadButton::Minimize | HeadButton::Close => {
                            event(h, Event::Hide);
                            return 0;
                        }
                    }
                }

                if y < head && x >= side_w && x < side_w + scale(h, 30) {
                    event(h, Event::ToggleSidebar);
                    resize_for_sidebar(h, with(|u| u.state.options.sidebar_open));
                    layout(h);
                    InvalidateRect(h, null(), 0);
                    return 0;
                }

                if side_w > 0 && x < side_w {
                    match sidebar_hit {
                        Some(SidebarHit::Toggle) => {
                            event(h, Event::ToggleSidebar);
                            resize_for_sidebar(h, with(|u| u.state.options.sidebar_open));
                            layout(h);
                        }
                        Some(SidebarHit::AddFolder) => {}
                        Some(SidebarHit::IndexedFolder(i)) => {
                            if let Some((_, path, _)) = with(|u| sidebar_folders(u)).get(i) {
                                event(h, Event::SetFolderFilter(Some(path.clone())));
                            }
                        }
                        Some(SidebarHit::Recommended(i)) => {
                            // 앞 세 칸은 사용자 폴더(바탕 화면·문서·다운로드), 그 뒤는 그린 드라이브 순서.
                            let path = if let Some((korean, part)) = ktm::layout::RECOMMENDED_FOLDERS.get(i) {
                                std::env::var_os("USERPROFILE").map(|profile| {
                                    let english = PathBuf::from(&profile).join(part);
                                    if english.is_dir() { english } else { PathBuf::from(profile).join(korean) }
                                })
                            } else {
                                local_drives().get(i - ktm::layout::RECOMMENDED_FOLDERS.len()).cloned()
                            };
                            if let Some(path) = path {
                                event(h, Event::SetFolderFilter(Some(path.to_string_lossy().into_owned())));
                            }
                        }
                        Some(SidebarHit::Preset(i)) => {
                            if let Some(preset) = with(|u| u.smart_presets.get(i).cloned()) {
                                let old = with(|u| u.state.options.file_types.clone());
                                for t in old {
                                    event(h, Event::ToggleFileType(t));
                                }
                                for t in preset.file_types.clone() {
                                    event(h, Event::ToggleFileType(t));
                                }
                                event(h, Event::SetDays(preset.days));
                                event(h, Event::SetExcludeFilename(preset.exclude_filename));
                                event(h, Event::SetWithinQuery(preset.within_query));
                                if let Some(days) = preset.days {
                                    let today = ktm::backend::current_kst_ymd();
                                    let end = (today.0 * 10000 + today.1 * 100 + today.2) as i64;
                                    if days == 0 {
                                        event(h, Event::SetDateFilter(DateFilter::Today));
                                    } else {
                                        event(
                                            h,
                                            Event::SetCustomDate(
                                                ktm::backend::shift_ymd(end, -(days as i64)),
                                                end,
                                            ),
                                        );
                                    }
                                } else {
                                    event(h, Event::SetDateFilter(DateFilter::All));
                                }
                                event(h, Event::Refresh);
                            }
                        }
                        Some(SidebarHit::History(i)) => event(h, Event::ApplyHistory(i)),
                        Some(SidebarHit::ClearHistory) => event(h, Event::ClearHistory),
                        None => {}
                    }
                    InvalidateRect(h, null(), 0);
                    return 0;
                }

                let controls = with(|u| quick_controls(h,u));
                let bands = controls.bands;

                if hit_quick_band(x, y, bands.options) {
                    let hit = if y >= bands.options.top + controls.option_line_height {
                        controls.modes.iter().any(|rc|hit_quick_band(x,y,*rc)).then_some(OptionControl::MatchMode)
                    } else { hit_option(x,y,bands.options.top,2*controls.option_line_height,pad+side_w,rc_w.right-pad) };
                    match hit {
                        Some(OptionControl::MatchMode) => {
                            let modes = [
                                (tm_state::MatchMode::AllTerms, "모두 포함"),
                                (tm_state::MatchMode::AnyTerm, "하나 이상"),
                                (tm_state::MatchMode::Exact, "정확히 일치"),
                            ];
                            let idx = controls.modes.iter().position(|rc|hit_quick_band(x,y,*rc)).unwrap_or(0);
                            event(h, Event::SetMatchMode(modes[idx].0));
                        }
                        // 직접 일수 입력은 없앴다. 옵션 팝업에는 검색어 결합 방식만 남는다.
                        Some(OptionControl::CustomDays) => {}
                        // 첫 칸('통합 검색')은 안내 글자라 누를 일이 없다.
                        Some(OptionControl::SearchMode) => {}
                        Some(OptionControl::Sort) => cycle_sort(h),
                        Some(OptionControl::FileTypes) => {
                            let labels = ["hwp", "hwpx", "docx", "pptx", "xlsx", "pdf", "txt"];
                            let menu = CreatePopupMenu();
                            let selected = with(|u| u.state.options.file_types.clone());
                            for (i, t) in labels.iter().enumerate() {
                                AppendMenuW(
                                    menu,
                                    MF_STRING
                                        | if selected.iter().any(|s| s == t) {
                                            MF_CHECKED
                                        } else {
                                            0
                                        },
                                    100 + i,
                                    wide(t).as_ptr(),
                                );
                            }
                            AppendMenuW(menu, MF_SEPARATOR, 0, null());
                            AppendMenuW(menu, MF_STRING, 199, wide("전체 해제").as_ptr());
                            let mut pt = POINT { x: 0, y: 0 };
                            GetCursorPos(&mut pt);
                            let cmd = TrackPopupMenu(
                                menu,
                                TPM_RETURNCMD | TPM_NONOTIFY,
                                pt.x,
                                pt.y,
                                0,
                                h,
                                null(),
                            );
                            DestroyMenu(menu);
                            if (100..107).contains(&cmd) {
                                event(
                                    h,
                                    Event::ToggleFileType(labels[(cmd - 100) as usize].into()),
                                );
                            } else if cmd == 199 {
                                for t in selected {
                                    event(h, Event::ToggleFileType(t));
                                }
                            }
                        }
                        Some(OptionControl::Period) => {
                            // 기간 메뉴는 기간 칩과 같은 목록·같은 처리(choose_period)를 쓴다.
                            let menu = CreatePopupMenu();
                            let active = with(|u| tm_state::active_period_chip(&u.state));
                            for (i, label) in DATE_LABELS.iter().skip(1).enumerate() {
                                let flags = MF_STRING | if active == Some(i) { MF_CHECKED } else { 0 };
                                AppendMenuW(menu, flags, 300 + i, wide(label).as_ptr());
                            }
                            let mut pt = POINT { x: 0, y: 0 };
                            GetCursorPos(&mut pt);
                            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, pt.x, pt.y, 0, h, null());
                            DestroyMenu(menu);
                            if (300..300 + DATE_LABELS.len() as i32 - 1).contains(&cmd) {
                                choose_period(h, (cmd - 300) as usize);
                            }
                        }
                        Some(OptionControl::ExcludeFilename) => {
                            let v = with(|u| !u.state.options.exclude_filename);
                            event(h, Event::SetExcludeFilename(v));
                        }
                        Some(OptionControl::WithinQuery) => {
                            edit(|u| u.within_open = true);
                            layout(h);
                            SetFocus(with(|u| u.within_edit));
                        }
                        Some(OptionControl::Preset) => {
                            event(h, Event::ToggleOptions);
                            layout(h);
                            if with(|u| u.state.options.options_open) {
                                SetFocus(with(|u| u.edit));
                            } else {
                                SetFocus(with(|u| u.edit));
                            }
                        }
                        None => {}
                    }
                } else if hit_quick_band(x, y, bands.summary) {
                    let cells = ktm::layout::summary_rects(side_w, pad, rc_w.right, bands.summary.top, bands.summary.bottom, scale(h, 100));
                    let hit = ktm::layout::hit_summary(x, y, &cells);
                    if hit == Some(SummaryHit::Copy) {
                        let rows = with(|u| {
                            let idx = ktm::layout::display_result_indices(
                                &u.rows,
                                &u.state.options.within_query,
                                u.state.options.exclude_filename,
                                &u.state.options.file_types,
                                u.state.options.collapsed_filename,
                                u.state.options.collapsed_body,
                            );
                            let shown = idx
                                .into_iter()
                                .filter_map(|i| u.rows.get(i))
                                .collect::<Vec<_>>();
                            ktm::layout::copy_result_text(
                                &shown.iter().map(|r| r.name.clone()).collect::<Vec<_>>(),
                                &shown.iter().map(|r| r.path.clone()).collect::<Vec<_>>(),
                            )
                        });
                        let message = if rows.is_empty() {
                            "복사할 결과가 없습니다".to_string()
                        } else {
                            copy_text_to_clipboard(h, &rows)
                                .map(|_| "표시 결과를 클립보드에 복사했습니다".to_string())
                                .unwrap_or_else(|e| e)
                        };
                        edit(|u| u.status_text = message);
                    } else if hit == Some(SummaryHit::Csv) {
                        let rows = with(|u| {
                            let idx = ktm::layout::display_result_indices(
                                &u.rows,
                                &u.state.options.within_query,
                                u.state.options.exclude_filename,
                                &u.state.options.file_types,
                                u.state.options.collapsed_filename,
                                u.state.options.collapsed_body,
                            );
                            idx.into_iter()
                                .filter_map(|i| u.rows.get(i))
                                .cloned()
                                .collect::<Vec<_>>()
                        });
                        let tab = with(|u| u.state.tab);
                        match ktm::export::export_results(
                            ktm::export::ExportFormat::Csv,
                            ktm::export::ExportKind::from(tab),
                            &rows,
                        ) {
                            Ok(path) => {
                                edit(|u| u.status_text = format!("CSV 저장: {}", path.display()))
                            }
                            Err(e) => edit(|u| u.status_text = format!("CSV 저장 실패: {e}")),
                        }
                    } else if hit == Some(SummaryHit::FilenameGroup) || hit == Some(SummaryHit::BodyGroup) {
                        event(h, Event::ToggleGroup(hit == Some(SummaryHit::FilenameGroup)));
                    } else if hit == Some(SummaryHit::View) {
                        event(h, Event::ToggleView);
                    }
                } else if hit_quick_band(x, y, bands.filters) {
                    if let Some(i) = controls.dates.iter().skip(1).position(|rc| hit_quick_band(x,y,*rc)) {
                        choose_period(h, i);
                    } else if let Some(i) = controls.extensions.iter().skip(1).position(|rc| hit_quick_band(x,y,*rc)) {
                        let exts = [None, Some("hwp"), Some("pdf"), Some("docx"), Some("xlsx")];
                        let ext = exts[i].map(str::to_owned);
                        let selected = with(|u| u.state.selected_ext.clone());
                        event(h, Event::SetExtFilter(if selected == ext { None } else { ext }));
                    } else if let Some(i) = controls.folders.iter().skip(1).position(|rc| hit_quick_band(x,y,*rc)) {
                        let folder = with(|u| folder_chips(u)[i+1].1.clone());
                        let selected = with(|u| u.state.selected_folder.clone());
                        event(h, Event::SetFolderFilter(if selected == folder { None } else { folder }));
                    }
                } else if with(|u| u.state.query.trim().is_empty() && u.rows.is_empty()) {
                    let entries = with(|u| u.state.history_entries());
                    if !entries.is_empty() {
                        let btn_y = bands.list_top + scale(h, 8) + scale(h, 24);
                        let rh = scale(h, 28);
                        let status_h = scale(h, STATUS_H);
                        let max_visible =
                            ((rc_w.bottom - status_h - btn_y).max(0) / rh).max(0) as usize;
                        let n_hist = entries.len().min(max_visible);
                        for i in 0..n_hist {
                            let top = btn_y + i as i32 * rh;
                            let left = pad;
                            let right = rc_w.right - pad;
                            let bottom = top + rh;
                            if x >= left && x < right && y >= top && y < bottom {
                                event(h, Event::ApplyHistory(i));
                                break;
                            }
                        }
                    } else {
                        // ④ 빈 검색어 첫 화면 주제 1~10위 단추
                        let ty = bands.list_top + scale(h, 8) + scale(h, 24);
                        let btn_h = scale(h, 32);
                        let col_w = (rc_w.right - side_w - 2 * pad - scale(h, 16)) / 2;
                        let n_topics = with(|u| u.state.top_topics.len().min(10));
                        for i in 0..n_topics {
                            let col = (i % 2) as i32;
                            let row = (i / 2) as i32;
                            let left = pad + side_w + col * (col_w + scale(h, 16));
                            let top = ty + row * (btn_h + scale(h, 6));
                            if x >= left && x < left + col_w && y >= top && y < top + btn_h {
                                event(h, Event::ApplyTopTopic(i));
                                break;
                            }
                        }
                    }
                } else if !with(|u| u.state.autocompletes.is_empty())
                    && hit_quick_band(x, y, bands.autocomplete)
                {
                    // ⑤ 자동 완성 칩 클릭
                    let mut ax = pad + side_w + scale(h, 62);
                    let n_ac = with(|u| u.state.autocompletes.len().min(5));
                    for i in 0..n_ac {
                        let cw = scale(h, 85);
                        if x >= ax && x < ax + cw {
                            event(h, Event::ApplyAutocomplete(i));
                            break;
                        }
                        ax += cw + scale(h, 6);
                    }
                } else if hit_quick_band(x, y, bands.related)
                {
                    let groups = with(|u| ktm::backend::display_query_groups(&u.state.query, u.settings.related_queries));
                    let rects = controls.related;
                    if let Some(index) = rects.iter().position(|rc| x >= rc.left && x < rc.right && y >= rc.top && y < rc.bottom) {
                        if let Some(group) = groups.get(index) { event(h, Event::Input(group.clone())); }
                    }
                } else {
                    // ⑥ 결과 행 클릭 또는 [폴더 열기] 단추 클릭
                    result_actions::left_down(h, x, y, w, msg == WM_LBUTTONDBLCLK);
                }
                SetFocus(with(|u| if u.within_open { u.within_edit } else { u.edit }));
                0
            }
            WM_MOUSEWHEEL => {
                event(
                    h,
                    Event::MoveSelection(if (w >> 16) as i16 > 0 { -1 } else { 1 }),
                );
                0
            }
            WM_CLOSE => {
                if should_hide_on_close(with(|u| u.settings.minimize_to_tray)) {
                    event(h, Event::Hide);
                } else {
                    DestroyWindow(h);
                }
                0
            }
            READY => {
                let answers = with(|u| u.rx.try_iter().collect::<Vec<_>>());
                // 통합 검색 결과는 도착할 때 결과 영역을 바로 그린다. 그것만 온 경우 창 전체를 다시 그리지 않는다.
                let painted_each = !answers.is_empty() && answers.iter().all(|r| matches!(r, Reply::Unified(..)));
                for reply in answers {
                    match reply {
                        Reply::TopTopics(topics) => {
                            edit(|u| {
                                u.state.top_topics = topics;
                            });
                            continue;
                        }
                        Reply::Overview(docs, folders) => {
                            edit(|u| {
                                u.index_docs = Some(docs);
                                u.index_folders = Some(folders);
                            });
                            InvalidateRect(h, null(), 0);
                            continue;
                        }
                        Reply::UnifiedSession(g, session) => {
                            if g == with(|u| u.state.generation) && with(|u| u.state.phase) != Phase::Hidden {
                                edit(|u| {
                                    u.unified_cursors = vec![ktm::backend::unified::Cursor::default()];
                                    u.unified_page = 0;
                                    u.unified_session = Some(session);
                                });
                                InvalidateRect(h, null(), 0);
                            }
                            continue;
                        }
                        Reply::Coverage(g, coverage) => {
                            edit(|u| {
                                if g == u.state.generation {
                                    u.coverage = Some(coverage);
                                }
                            });
                            continue;
                        }
                        Reply::Suggest(g, list) => {
                            edit(|u| {
                                if g == u.state.generation {
                                    u.suggestions = list;
                                }
                            });
                            InvalidateRect(h, null(), 0);
                            continue;
                        }
                        Reply::Snippets(g, rows) => {
                            edit(|u| {
                                if g == u.state.generation {
                                    for (i, r) in rows {
                                        if let Some(slot) = u.rows.get_mut(i) {
                                            slot.snippet = r.snippet;
                                            slot.preview = r.preview;
                                            if !r.location.is_empty() {
                                                slot.location = r.location;
                                            }
                                        }
                                    }
                                }
                            });
                            continue;
                        }
                        Reply::Unified(g, snapshot, start, times) => {
                            if g != with(|u| u.state.generation) || with(|u| u.state.phase) == Phase::Hidden {
                                continue;
                            }
                            phase("search_queue_ms", times.picked - start);
                            phase("search_work_ms", times.done - times.picked);
                            phase("search_deliver_ms", times.done.elapsed());
                            let mut answer = snapshot.answer;
                            let (settings, folder, selected_key) = with(|u| (
                                u.settings.clone(), u.state.selected_folder.clone(),
                                result_actions::focus_key(u),
                            ));
                            let allowed = ktm::layout::filter_row_indices(&answer.rows, &settings, folder.as_deref());
                            let all_hidden = !answer.rows.is_empty() && allowed.is_empty();
                            answer.rows = allowed.into_iter().map(|i| answer.rows[i].clone()).collect();
                            ktm::backend::unified::sort_within_tiers(&mut answer.rows, with(|u| u.body_sort));
                            event(h, Event::SearchPartFinished {
                                generation: g, kind: snapshot.completed,
                                count: answer.rows.len(), final_part: snapshot.final_part,
                            });
                            edit(|u| {
                                u.rows = answer.rows;
                                u.hidden_by_settings = all_hidden;
                                u.elapsed_secs = Some(start.elapsed().as_secs_f64());
                                u.terms = answer.terms;
                                u.state.folder_counts = answer.folder_counts;
                                u.state.autocompletes = answer.autocompletes;
                                u.leg_errors = snapshot.errors;
                                u.state.error = (!u.leg_errors.is_empty()).then(|| u.leg_errors.join(" · "));
                                result_actions::restore_focus(u, selected_key);
                                u.timing.get_or_insert(start);
                                u.ready_at.get_or_insert_with(Instant::now);
                                if (snapshot.completed == tm_state::ResultKind::Names && !u.unified_names_painted) || snapshot.final_part {
                                    u.unified_paint = Some((start, snapshot.final_part));
                                }
                            });
                            // Paint each published state even if faster later sources
                            // are already queued in rx; the first filenames stay observable.
                            // UNIFIED3: 무효화는 위 SearchPartFinished가 결과 영역(형식·폴더 칩부터 아래)만 했다.
                            UpdateWindow(h);
                        }
                        Reply::Search(g, tab, result, start, times) => {
                            phase("search_queue_ms", times.picked - start);
                            phase("search_work_ms", times.done - times.picked);
                            phase("search_deliver_ms", times.done.elapsed());
                            if g != with(|u| u.state.generation) {
                                continue;
                            }
                            match result {
                                Ok(Answer {
                                    rows,
                                    terms,
                                    groups: _,
                                    folder_counts,
                                    autocompletes,
                                }) => {
                                    let (settings, folder) = with(|u| {
                                        (u.settings.clone(), u.state.selected_folder.clone())
                                    });
                                    let allowed = ktm::layout::filter_row_indices(
                                        &rows,
                                        &settings,
                                        folder.as_deref(),
                                    );
                                    let all_hidden = !rows.is_empty() && allowed.is_empty();
                                    edit(|u| {
                                        u.hidden_by_settings |= all_hidden;
                                        u.elapsed_secs = Some(start.elapsed().as_secs_f64());
                                    });
                                    let rows = allowed
                                        .into_iter()
                                        .filter_map(|i| rows.get(i).cloned())
                                        .collect::<Vec<_>>();
                                    let count = rows.len();
                                    let current_tab = with(|u| u.state.tab);
                                    if current_tab == Tab::All {
                                        let kind = match tab { Tab::Names => tm_state::ResultKind::Names, Tab::Hierarchy => tm_state::ResultKind::Hierarchy, _ => tm_state::ResultKind::Body };
                                        let batches = edit(|u| { u.combined_batches.retain(|(k, _)| *k != kind); u.combined_batches.push((kind, rows.clone())); u.combined_batches.clone() });
                                        let merged = tm_state::combine_results(&batches, |r| if r.path.is_empty() { format!("id:{}", r.doc_id) } else { r.path.replace('/', "\\").to_lowercase() });
                                        let mut combined_rows = merged.into_iter().map(|r| { let mut row = r.row; row.match_kinds = r.kinds; row }).collect::<Vec<_>>();
                                        combined_rows.truncate(80);
                                        let focus = with(result_actions::focus_key);
                                        event(h, Event::SearchPartFinished { generation: g, kind, count: combined_rows.len(), final_part: false });
                                        edit(|u| { u.rows = combined_rows; u.terms = terms.clone(); u.state.folder_counts = folder_counts; u.state.autocompletes = autocompletes; u.timing.get_or_insert(start); u.ready_at.get_or_insert_with(Instant::now); result_actions::restore_focus(u, focus); });
                                    } else {
                                        event(h, Event::SearchFinished { generation: g, count });
                                        edit(|u| {
                                        u.rows = rows;
                                        if u.state.tab == Tab::Body || u.state.tab == Tab::Hierarchy
                                        {
                                            ktm::backend::sort_rows(&mut u.rows, u.body_sort);
                                        }
                                        u.terms = terms;
                                        u.state.folder_counts = folder_counts;
                                        u.state.autocompletes = autocompletes;
                                        u.timing = Some(start);
                                        u.ready_at = Some(Instant::now());
                                        });
                                    }
                                }
                                Err(message) => {
                                    if with(|u| u.state.tab) == Tab::All {
                                        eprintln!("combined search leg failed: {message}");
                                        let kind = match tab { Tab::Names => tm_state::ResultKind::Names, Tab::Hierarchy => tm_state::ResultKind::Hierarchy, _ => tm_state::ResultKind::Body };
                                        let message = format!("{}: {message}", ktm::backend::unified::label(kind));
                                        edit(|u| { u.leg_errors.push(message.clone()); u.elapsed_secs = Some(start.elapsed().as_secs_f64()); });
                                        event(h, Event::SearchFailed { generation: g, message });
                                    } else {
                                        event(h, Event::SearchFailed { generation: g, message });
                                    }
                                }
                            }
                        }
                    }
                }
                if !painted_each {
                    InvalidateRect(h, null(), 0);
                }
                0
            }
            WARMED => {
                log("startup_warm_ms", w as f64 / 1000.0);
                edit(|u| u.warmed = true);
                if with(|u| u.state.phase) == Phase::Hidden {
                    trim_memory();
                }
                0
            }
            m if m == tray::MESSAGE => {
                if l as u32 == WM_RBUTTONUP {
                    let exe = std::env::current_exe().unwrap_or_default();
                    let autostart = ktm::install::autostart_points_to(
                        ktm::install::autostart_command().as_deref(),
                        &exe,
                    );
                    // 숨어 있는 동안 바뀐 테마를 트레이 메뉴에도 반영한다.
                    apply_current_theme(h);
                    let line = with(|u| tray::status_line(&u.hotkey, &u.hotkey_error));
                    match tray::menu(h, &line, autostart) {
                        tray::SHOW => event(h, Event::Show),
                        tray::QUIT => {
                            DestroyWindow(h);
                        }
                        tray::AUTOSTART => {
                            let enabled = !autostart;
                            if let Err(e) = ktm::install::set_autostart(&exe, enabled) {
                                event(h, Event::OpenFailed(e));
                            } else {
                                edit(|u| u.settings.autostart = enabled);
                                let (s, path) =
                                    with(|u| (u.settings.clone(), u.settings_path.clone()));
                                let _ = s.save(&path);
                            }
                        }
                        _ => {}
                    }
                } else if l as u32 == WM_LBUTTONUP {
                    event(h, Event::Show);
                }
                0
            }
            m if m == crate::lifecycle::QUIT => {
                DestroyWindow(h);
                0
            }
            WM_DESTROY => {
                flush_metrics();
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(h, msg, w, l),
        }
    }
}

pub fn run() -> Result<(), String> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let args: Vec<String> = std::env::args().collect();
        let arg = |name: &str| args.windows(2).find(|a| a[0] == name).map(|a| a[1].clone());
        // 화면 캡처 모드: 단축키·트레이·단일 인스턴스 뮤텍스·검색 스레드를 만들지 않고, 설정도
        // 캡처 폴더 안의 임시 자료 폴더를 써서 설치본(사용자 PC)에 영향을 주지 않는다.
        let capture_dir = arg("--capture-dir").map(PathBuf::from);
        let data = std::env::var_os("KTM_TEST_ROOT")
            .map(PathBuf::from)
            .or_else(|| capture_dir.as_ref().map(|d| d.join(".ktm-capture-data")))
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
                    .join(ktm::ids::DATA_DIR)
                    .join("ktm")
            });
        std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
        let settings = Settings::load(&data.join("settings.json"))?;
        // MONGSPLIT1 C: 원본 HWP_AutoDocFit 연동은 선택(기본 독립). 연동이면 원본 색인·문단 표·테마를 읽기만 한다.
        let link = ktm::link::Mode::resolve(&args, settings.link_docfit);
        let source = std::env::current_exe().map_err(|e| e.to_string())?;
        let destination = arg("--install-path")
            .map(PathBuf::from)
            .unwrap_or_else(|| data.join("bin").join(ktm::ids::APP_EXE));
        if capture_dir.is_none() && crate::lifecycle::run(&args, &data, &source, &destination) {
            return Ok(());
        }
        let pipe_mode_early = arg("--backend").as_deref() == Some("pipe");
        let previous = FindWindowW(wide(CLASS).as_ptr(), null());
        if capture_dir.is_none() && !previous.is_null() && std::env::var_os("KTM_TEST_ROOT").is_none() {
            if !args.iter().any(|a| a == "--hidden") {
                PostMessageW(previous, WM_HOTKEY, 0, 0);
            }
            return Ok(());
        }
        let root = match arg("--index-root") {
            Some(p) => PathBuf::from(p),
            None => ktm::paths::default_index(link)?,
        };
        // SEARCHQ3: 약어 사전(내장 + 사용자 파일). 읽지 못하면 내장만 쓰고 파일은 건드리지 않는다.
        let user_abbreviations = ktm::abbrev::load(&ktm::abbrev::user_path(&data.join("settings.json")));
        ktm::abbrev::set_active(ktm::abbrev::synonyms(settings.abbreviations, &user_abbreviations));
        let started = Instant::now();
        let pending = Arc::new((Mutex::new(Pending::default()), Condvar::new()));
        let (tx, rx) = mpsc::channel();
        let (status_tx, status_rx) = mpsc::channel::<String>();
        let status_path = data.join("status.json");
        std::thread::spawn(move || {
            let mut previous = String::new();
            while let Ok(mut value) = status_rx.recv() {
                for latest in status_rx.try_iter() {
                    value = latest;
                }
                if value != previous {
                    let _ = std::fs::write(&status_path, &value);
                    previous = value;
                }
            }
        });
        // 끌어 놓기에 필요하다(UI 스레드 한 번).
        ktm::shell::init_ole();
        let inst = GetModuleHandleW(null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.style = CS_DBLCLKS;
        wc.lpfnWndProc = Some(DefWindowProcW);
        wc.hInstance = inst;
        wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        let class = wide(CLASS);
        wc.lpszClassName = class.as_ptr();
        if RegisterClassW(&wc) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }

        // 창 생성: WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            wide(ktm::APP_NAME).as_ptr(),
            WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN,
            0,
            0,
            700,
            510,
            null_mut(),
            null_mut(),
            inst,
            null(),
        );
        if h.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }

        let ed = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            20,
            44,
            660,
            24,
            h,
            1 as _,
            inst,
            null(),
        );
        SendMessageW(ed, 0x00c5, 4096, 0);
        let within_ed = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | ES_AUTOHSCROLL as u32,
            0,
            0,
            1,
            1,
            h,
            2 as _,
            inst,
            null(),
        );
        SendMessageW(within_ed, 0x00c5, 1024, 0);
        let days_ed = CreateWindowExW(
            0,
            wide("EDIT").as_ptr(),
            wide("").as_ptr(),
            WS_CHILD | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            0,
            0,
            1,
            1,
            h,
            3 as _,
            inst,
            null(),
        );
        SendMessageW(days_ed, 0x00c5, 5, 0);

        // 캡처·시험 모드는 사용자의 앱 설정을 읽지 않는다.
        let app_settings = arg("--app-settings").map(PathBuf::from).or_else(|| {
            if capture_dir.is_some() || std::env::var_os("KTM_TEST_ROOT").is_some() {
                Some(data.join("app-settings.json"))
            } else {
                link.app_settings()
            }
        });

        UI.with(|u| {
            *u.borrow_mut() = Some(Ui {
                state: State {
                    recent_queries: settings.recent_queries.clone(),
                    favorite_queries: settings.favorite_queries.clone(),
                    options: tm_state::UiOptions {
                        search_mode: default_mode(&settings.default_search_mode),
                        ..Default::default()
                    },
                    ..State::default()
                },
                rows: Vec::new(),
                marks: Default::default(),
                gesture: None,
                busy: None,
                combined_batches: Vec::new(),
                unified_session: None,
                unified_cursors: Vec::new(),
                unified_page: 0,
                terms: Vec::new(),
                edit: ed,
                within_edit: within_ed,
                days_edit: days_ed,
                within_open: false,
                days_open: false,
                index_docs: None,
                index_folders: None,
                font: null_mut(),
                font_bold: null_mut(),
                small: null_mut(),
                small_bold: null_mut(),
                title_font: null_mut(),
                glyph: null_mut(),
                glyph_big: null_mut(),
                brush: null_mut(),
                forced_theme: arg("--theme"),
                app_settings,
                link,
                tx: pending.clone(),
                rx,
                status: status_tx,
                top: 0,
                timing: None,
                first_input_paint: None,
                last_input_paint_ms: None,
                unified_paint: None,
                painted_options_bottom: -1,
                unified_names_painted: false,
                loading_painted: false,
                loading_timer_fires: 0,
                probe_input: None,
                ready_at: None,
                elapsed_secs: None,
                coverage: None,
                suggestions: Vec::new(),
                user_abbreviations,
                hidden_by_settings: false,
                hotkey: String::new(),
                hotkey_error: String::new(),
                hotkey_notice: String::new(),
                cancel: Arc::new(AtomicBool::new(false)),
                settings_path: data.join("settings.json"),
                warmed: pipe_mode_early,
                name_sort: 0,
                body_sort: ktm::backend::BodySort::default(),
                hover_head_btn: None,
                hover_row: None,
                hover_folder_btn: None,
                hover_tab: None,
                status_text: String::new(),
                leg_errors: Vec::new(),
                smart_presets: settings.smart_presets.clone(),
                recent_query_times: settings.recent_query_times.clone(),
                modal: None,
                modal_tab: 0,
                pending_ui_scale: settings.bounded_ui_scale(),
                settings: settings.clone(),
                content_view: None,
            })
        });

        SetWindowLongPtrW(h, GWLP_WNDPROC, proc as *const () as isize);
        apply_current_theme(h);
        frame::style_frame(h);
        create_fonts(h);
        layout(h);

        if let Some(dir) = capture_dir {
            let dpi = arg("--dpi").and_then(|v| v.parse::<i32>().ok()).unwrap_or(96);
            let scenario = arg("--scenario").unwrap_or_else(|| "all".into());
            let result = capture::run(h, &dir, dpi, &scenario);
            DestroyWindow(h);
            return result;
        }

        let worker_pending = pending;
        let handle = h as usize;
        let pipe_name = arg("--pipe-name").unwrap_or(link.pipe().into());
        let pipe_mode = arg("--backend").as_deref() == Some("pipe");
        let para_path = arg("--content-db")
            .map(PathBuf::from)
            .or_else(|| link.paragraphs());
        let related_queries = settings.related_queries;
        let rebuild_pipe = pipe_name.clone();

        std::thread::spawn(move || {
            let open = |root: &PathBuf| {
                Backend::open_with_pipe(root, &rebuild_pipe).map(|b| {
                    let mut b = b.with_paragraphs(para_path.clone()).with_related_queries(related_queries);
                    b.set_expansion(ktm::abbrev::active());
                    b
                })
            };
            let mut backend: Option<Backend> = None;
            if !pipe_mode {
                let t = Instant::now();
                backend = open(&root).ok();
                if let Some(b) = backend.as_mut() {
                    let _ = b.warm();
                    let top_topics = b.top_topics(10).into_iter().map(|item| item.term).collect();
                    let _ = tx.send(Reply::TopTopics(top_topics));
                    if let Some(o) = b.folder_overview() {
                        let folders = o.folders.into_iter().map(|f| (f.folder, f.doc_count)).collect();
                        let _ = tx.send(Reply::Overview(o.total_docs, folders));
                    }
                    PostMessageW(handle as HWND, READY, 0, 0);
                }
                PostMessageW(handle as HWND, WARMED, t.elapsed().as_micros() as usize, 0);
            }
            loop {
                enum Work {
                    Search(Job),
                    Snippets(SnipJob),
                    Export(Job, ktm::export::ExportFormat),
                }
                let work = {
                    let mut slot = worker_pending.0.lock().unwrap();
                    loop {
                        if !slot.search.is_empty() {
                            let j = slot.search.remove(0);
                            break Work::Search(j);
                        }
                        if let Some(j) = slot.snippets.take() {
                            break Work::Snippets(j);
                        }
                        if let Some(j) = slot.export.take() {
                            break Work::Export(j.0, j.1);
                        }
                        slot = worker_pending.1.wait(slot).unwrap();
                    }
                };
                let reply = match work {
                    Work::Search((
                        g,
                        q,
                        tab,
                        start,
                        cancel,
                        sort,
                        date_filter,
                        custom_date_range,
                        folder,
                        ext,
                        match_mode,
                        max_results,
                        skip_cloud_network,
                    )) => {
                        let picked = Instant::now();
                        // 파일명이 0건이면 색인 상태를 읽어(변경 없음) '없음'과 '못 찾아봄'을 구분한다.
                        let cancelled = cancel.clone();
                        let report_coverage = |found: usize| {
                            if found == 0 {
                                let status = ktm::backend::pipe_names_status(&pipe_name);
                                let coverage = ktm::notice::name_coverage(
                                    status.as_ref().map_err(String::as_str),
                                );
                                let _ = tx.send(Reply::Coverage(g, coverage));
                                // SEARCHQ3: 파일명 0건일 때만 오타 제안을 묻는다(서비스 30ms 상한). 옛 서비스·오류는 제안 없음.
                                if !cancelled.load(Ordering::Relaxed) {
                                    if let Ok(list) = ktm::backend::pipe_names_suggest(&pipe_name, &q, 3) {
                                        if !list.is_empty() {
                                            let _ = tx.send(Reply::Suggest(g, list));
                                            PostMessageW(handle as HWND, READY, 0, 0);
                                        }
                                    }
                                }
                            }
                        };
                        if let Some(b) = backend.as_mut() {
                            b.set_expansion(ktm::abbrev::active());
                        }
                        if tab == Tab::All {
                            // Only the opt-in adapter queues All as one job. The legacy
                            // path continues to queue the original three independent jobs.
                            let date_range = ktm::backend::date_range_for_filter(date_filter, custom_date_range);
                            // UNIFIED3: 파일명 문법 항목은 위계·본문 단에 낱말로 보내지 않는다.
                            let content = ktm::backend::unified::content_query(&q);
                            let session = ktm::backend::unified::collect(max_results, &cancel, |kind, top| {
                                use ktm::backend::unified::{source, Source};
                                let source = source(kind, related_queries, pipe_mode);
                                if source == Source::NamesRelated {
                                    let answer = if top == 0 {
                                        ktm::backend::pipe_names_snapshot(&pipe_name, &q, sort, true)?
                                    } else {
                                        ktm::backend::pipe_names_related(&pipe_name, &q, top)?
                                    };
                                    report_coverage(answer.rows.len());
                                    return Ok(answer);
                                }
                                if source == Source::Names {
                                    let rows = ktm::backend::unified::fetch_names_expanded(&pipe_name, &q, date_range,
                                        folder.as_deref(), ext.as_deref(), sort, top, ext.is_none(),
                                        ktm::abbrev::active().as_deref())?;
                                    report_coverage(rows.len());
                                    return Ok(Answer { rows,
                                        terms: ktm::backend::unified::query_terms(&q),
                                        groups: kfind_core::split_semicolon_groups(&q),
                                        ..Answer::default() });
                                }
                                let hierarchy = kind == tm_state::ResultKind::Hierarchy;
                                let Some(q) = content.text.as_deref() else { return Ok(Answer::default()) };
                                if source == Source::ContentPipe && top != 0 {
                                    let text = ktm::backend::unified::scoped_query(q, date_range, folder.as_deref(), ext.as_deref(), match_mode);
                                    let rows = ktm::backend::pipe_search_limit(&pipe_name, &text, hierarchy, top)?;
                                    return Ok(Answer { rows,
                                        terms: ktm::backend::unified::query_terms(q),
                                        groups: kfind_core::split_semicolon_groups(q),
                                        ..Answer::default() });
                                }
                                if backend.is_none() { backend = Some(open(&root)?); }
                                if top == 0 {
                                    return backend.as_mut().unwrap().search_snapshot(
                                        q, hierarchy, date_range, folder.as_deref(), ext.as_deref(), match_mode,
                                        Some(cancel.clone()), skip_cloud_network);
                                }
                                backend.as_mut().unwrap().search_with_scope_ext_limit_cloud(
                                    q, hierarchy, date_range, folder.as_deref(), ext.as_deref(), match_mode,
                                    top, Some(cancel.clone()), skip_cloud_network,
                                )
                            }, |snapshot| {
                                let _ = tx.send(Reply::Unified(g, snapshot, start, WorkTimes { picked, done: Instant::now() }));
                                PostMessageW(handle as HWND, READY, 0, 0);
                            });
                            if let Ok(session) = session {
                                if !cancel.load(Ordering::Relaxed) {
                                    let _ = tx.send(Reply::UnifiedSession(g, session));
                                    PostMessageW(handle as HWND, READY, 0, 0);
                                }
                            }
                            continue;
                        }
                        let hierarchy = tab == Tab::Hierarchy;
                        let answer = (|| {
                            if tab == Tab::Names {
                                if related_queries {
                                    let answer = ktm::backend::pipe_names_related(&pipe_name, &q, max_results)?;
                                    report_coverage(answer.rows.len());
                                    return Ok(answer);
                                }
                                let rows = ktm::backend::pipe_names_limit_expanded(
                                    &pipe_name,
                                    &q,
                                    sort,
                                    max_results,
                                    ktm::abbrev::active().as_deref(),
                                )?;
                                report_coverage(rows.len());
                                let terms = if kfind_core::name_syntax::uses_name_syntax(&q) {
                                    ktm::backend::unified::query_terms(&q)
                                } else {
                                    q.split_whitespace().map(str::to_owned).collect()
                                };
                                return Ok(Answer {
                                    rows,
                                    terms,
                                    groups: kfind_core::split_semicolon_groups(&q),
                                    folder_counts: Vec::new(),
                                    autocompletes: Vec::new(),
                                });
                            }
                            if pipe_mode && !related_queries {
                                let rows = ktm::backend::pipe_search_limit(
                                    &pipe_name,
                                    &q,
                                    hierarchy,
                                    max_results,
                                )?;
                                let terms = q.split_whitespace().map(str::to_owned).collect();
                                return Ok(Answer {
                                    rows,
                                    terms,
                                    groups: kfind_core::split_semicolon_groups(&q),
                                    folder_counts: Vec::new(),
                                    autocompletes: Vec::new(),
                                });
                            }
                            if backend.is_none() {
                                backend = Some(open(&root)?);
                            }
                            let b = backend.as_mut().unwrap();
                            let date_range =
                                ktm::backend::date_range_for_filter(date_filter, custom_date_range);
                            b.search_with_scope_ext_limit_cloud(
                                &q,
                                hierarchy,
                                date_range,
                                folder.as_deref(),
                                ext.as_deref(),
                                match_mode,
                                max_results,
                                Some(cancel),
                                skip_cloud_network,
                            )
                        })();
                        Reply::Search(
                            g,
                            tab,
                            answer,
                            start,
                            WorkTimes {
                                picked,
                                done: Instant::now(),
                            },
                        )
                    }
                    Work::Export(
                        (
                            _g,
                            q,
                            tab,
                            _start,
                            cancel,
                            sort,
                            date_filter,
                            custom_date_range,
                            folder,
                            ext,
                            match_mode,
                            max_results,
                            skip_cloud_network,
                        ),
                        format,
                    ) => {
                        let hierarchy = tab == Tab::Hierarchy;
                        let kind = ktm::export::ExportKind::from(tab);
                        let rows_result: Result<Vec<Row>, String> = (|| {
                            if q.trim().is_empty() {
                                return Ok(Vec::new());
                            }
                            if tab == Tab::Names {
                                return ktm::backend::pipe_names_limit_expanded(
                                    &pipe_name,
                                    &q,
                                    sort,
                                    max_results.min(ktm::export::EXPORT_LIMIT),
                                    ktm::abbrev::active().as_deref(),
                                );
                            }
                            if pipe_mode {
                                return ktm::backend::pipe_search_limit(
                                    &pipe_name,
                                    &q,
                                    hierarchy,
                                    max_results.min(ktm::export::EXPORT_LIMIT),
                                );
                            }
                            if backend.is_none() {
                                backend = Some(open(&root)?);
                            }
                            let b = backend.as_mut().unwrap();
                            let date_range =
                                ktm::backend::date_range_for_filter(date_filter, custom_date_range);
                            let ans = b.search_with_scope_ext_limit(
                                &q,
                                hierarchy,
                                date_range,
                                folder.as_deref(),
                                ext.as_deref(),
                                match_mode,
                                max_results.min(ktm::export::EXPORT_LIMIT),
                                Some(cancel),
                            )?;
                            let mut rows = ans.rows;
                            b.fill_snippets_with_cloud_policy(
                                &mut rows,
                                &ans.terms,
                                skip_cloud_network,
                            );
                            Ok(rows)
                        })();

                        if let Ok(rows) = rows_result {
                            if let Ok(saved_path) =
                                ktm::export::export_to_file(format, kind, &rows, None, None)
                            {
                                let _ = ktm::export::open_export_folder(&saved_path);
                            }
                        }
                        continue;
                    }
                    Work::Snippets((g, mut rows, terms, skip_cloud_network)) => {
                        if let Some(b) = backend.as_mut() {
                            let mut only: Vec<Row> = rows.iter().map(|r| r.1.clone()).collect();
                            b.fill_snippets_with_cloud_policy(
                                &mut only,
                                &terms,
                                skip_cloud_network,
                            );
                            for (slot, r) in rows.iter_mut().zip(only) {
                                slot.1 = r;
                            }
                        }
                        Reply::Snippets(g, rows)
                    }
                };
                if tx.send(reply).is_err() {
                    break;
                }
                PostMessageW(handle as HWND, READY, 0, 0);
            }
        });

        let hotkey = arg("--hotkey").unwrap_or(settings.hotkey);
        edit(|u| u.hotkey = hotkey.clone());
        let _tray = match tray::Tray::new(h, &hotkey) {
            Ok(t) => {
                if let Some(error) = &t.error {
                    edit(|u| u.hotkey_error = error.clone());
                }
                // 대안 단축키로 등록했으면 그 단축키를 보이고 알린다(설정 값은 바꾸지 않는다).
                if let Some(active) = &t.active {
                    edit(|u| u.hotkey = active.clone());
                }
                if let Some(notice) = &t.notice {
                    edit(|u| u.hotkey_notice = notice.clone());
                }
                Some(t)
            }
            Err(e) => {
                edit(|u| u.hotkey_error = e);
                event(h, Event::Show);
                None
            }
        };

        event(
            h,
            if args.iter().any(|a| a == "--show")
                || with(|u| !u.settings.start_hidden && u.hotkey_error.is_empty())
            {
                Event::Show
            } else {
                Event::Hide
            },
        );

        if with(|u| u.state.phase) == Phase::Hidden {
            prerender(h);
            let fg = GetForegroundWindow();
            SetWindowPos(
                h,
                null_mut(),
                -32000,
                -32000,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            UpdateWindow(h);
            if std::env::var_os("KTM_EXP_NO_FOCUS").is_none() {
                SetFocus(ed);
            }
            ShowWindow(h, SW_HIDE);
            if GetForegroundWindow() != fg {
                log("startup_foreground_changed", 1.0);
            }
            log(
                "startup_prerender_ms",
                started.elapsed().as_secs_f64() * 1000.0,
            );
        }

        if let Some(query) = arg("--show-query") {
            event(h, Event::Show);
            sync_edit_text(ed, &query);
        }

        if let Some(output)=arg("--semi1-probe") {
            probe::semi1(h,std::path::Path::new(&output))?;
        } else if let Some(output) = arg("--self-test").or_else(|| arg("--measure")) {
            probe::smoke(h, std::path::Path::new(&output), arg("--measure").is_some())?;
        }

        if let Some(output) = arg("--unified-measure") {
            probe::unified_measure(h, std::path::Path::new(&output))?;
        }
        if let Some(output) = arg("--unified-pages") {
            probe::unified_pages(h, std::path::Path::new(&output))?;
        }
        if let Some(output) = arg("--unified-loading") {
            probe::unified_loading(h, std::path::Path::new(&output))?;
        }

        let mut msg: MSG = std::mem::zeroed();
        loop {
            let got = GetMessageW(&mut msg, null_mut(), 0, 0);
            if got <= 0 {
                break;
            }
            // 속성 창처럼 이 스레드의 다른 창에 가는 키는 가로채지 않는다.
            let ours = msg.hwnd == h || IsChild(h, msg.hwnd) != 0;
            if ours && result_actions::menu_key(h, msg.message, msg.wParam as u16) {
                continue;
            }
            if ours && msg.message == WM_KEYDOWN && key(h, msg.wParam) {
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        edit(|u| {
            for f in [
                u.font,
                u.font_bold,
                u.small,
                u.small_bold,
                u.title_font,
                u.glyph,
                u.glyph_big,
            ] {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
            if !u.brush.is_null() {
                DeleteObject(u.brush);
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod message_id_tests {
    #[test]
    fn private_window_messages_do_not_collide() {
        let ids = [super::READY, super::WARMED, super::result_actions::DONE_MESSAGE, crate::lifecycle::QUIT, ktm::tray::MESSAGE];
        let unique: std::collections::HashSet<u32> = ids.into_iter().collect();
        assert_eq!(unique.len(), ids.len(), "{ids:?}");
    }
}
