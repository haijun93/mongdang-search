//! 화면 캡처 모드(`ktm --capture-dir <폴더> [--dpi 96|120|144|192] [--scenario <이름>|all]`).
//!
//! 전역 단축키·트레이·단일 인스턴스 뮤텍스·검색 스레드를 만들지 않고, 고정(가짜) 결과로 창을 장면별로
//! 만들어 PNG로 저장한 뒤 끝난다. 같은 `draw` 함수를 메모리 DC에 그리므로 화면에 창이 보이거나
//! 가려지는 것과 무관하다. 장면 뒤에는 실제 창 프로시저에 가짜 클릭을 보내 단추가 작동하는지
//! 확인한 결과를 `capture-report.txt`에 적는다(수동 점검 도구이며 `cargo test`에는 들어가지 않는다).
use super::*;
use std::path::Path;

const SCENARIOS: &[&str] = &[
    "01_empty",
    "02_empty_history",
    "03_results",
    "04_related_chips",
    "05_date_7d",
    "06_date_30d",
    "07_ext_pdf",
    "08_options_open",
    "09_autocomplete",
    "10_error",
    "11_searching",
    "12_stats",
    "13_stats_history",
    "14_settings",
    "15_sidebar",
    "16_grid",
    "17_collapsed",
    "18_no_results",
    "19_within_open",
    "20_status_text",
    "21_mixed_names",
    "22_date_today",
    "23_date_year",
    "24_error_incomplete",
    "25_long_labels",
    "26_preview",
    "27_period_custom",
    "28_period_6months",
    "29_sidebar_index",
    "30_content_index",
];

/// MONGSPLIT3: '본문 색인' 탭 장면용 고정 상태(합성 경로).
fn content_fixture() -> ktm::content_ui::ContentView {
    let now = 1_796_428_800_000i64;
    let status = serde_json::json!({
        "state": "indexing", "paused": false, "pause_reason": null, "battery_mode": "live_only",
        "backlog": 120, "pending": 1, "skipped_count": 3,
        "roots": [r"D:\업무\2026 사업", r"E:\보고서 모음"],
        "root_info": [
            {"path": r"D:\업무\2026 사업", "docs": 12345, "skipped": 2, "updated_ms": now - 180_000},
            {"path": r"E:\보고서 모음", "docs": 870, "skipped": 1, "updated_ms": now - 7_200_000}
        ],
        "skipped": [
            {"path": r"D:\업무\2026 사업\비밀 계획.hwp", "reason": "암호가 걸린 문서라 본문을 읽지 않았습니다"},
            {"path": r"D:\업무\2026 사업\배포 공문.hwp", "reason": "배포용(보호) 문서라 본문을 읽지 않았습니다"},
            {"path": r"E:\보고서 모음\스캔 결재.pdf", "reason": "글자가 없는 그림(스캔) 문서라 본문을 읽지 않았습니다"}
        ]
    });
    ktm::content_ui::view(&status, now)
}

fn rows() -> Vec<Row> {
    use tm_state::ResultKind::*;
    let mk = |i: u64, name: &str, parent: &str, snippet: &str, location: &str, kinds: Vec<tm_state::ResultKind>| Row {
        doc_id: i,
        path: format!("{parent}\\{name}"),
        name: name.into(),
        parent: parent.into(),
        snippet: snippet.into(),
        location: location.into(),
        match_kinds: kinds,
        date: 20261100 + i as i64,
        rank: i as usize,
        snippet_tried: true,
        preview: snippet.into(),
        ..Row::default()
    };
    vec![
        mk(1, "2026년 예산 편성 계획.hwp", "C:\\문서\\기획", "", "", vec![Names]),
        mk(2, "예산 집행 지침.hwpx", "C:\\문서\\재정", "2026년도 예산 집행은 분기별 계획에 따라 추진한다.", "3쪽", vec![Hierarchy, Body]),
        mk(3, "예산안 검토보고서.pdf", "D:\\보고\\2026", "예산 편성 기준과 우선순위를 검토한 결과 다음과 같다.", "문단 4", vec![Body]),
        mk(4, "사업비 정산표.xlsx", "D:\\회계", "예산 대비 집행률 82.4%", "시트1 12행", vec![Names, Body]),
        mk(5, "공사 계약 변경 기안문.docx", "C:\\문서\\계약", "계약금액 조정에 따른 예산 반영 필요", "5쪽", vec![Body]),
        mk(6, "업무 메모.txt", "C:\\문서\\메모", "예산 관련 메모", "2행", vec![Body]),
        mk(7, "아주 아주 긴 파일 이름이 들어간 사업 추진 계획서 최종 수정본 v3.hwp", "C:\\문서\\아주\\깊은\\폴더\\경로\\예시", "긴 이름의 파일에서도 글자가 겹치지 않아야 한다", "7쪽", vec![Hierarchy]),
    ]
}

/// 한글·영문·숫자가 섞인 이름과 경로 장면용 고정 자료.
fn mixed_rows() -> Vec<Row> {
    use tm_state::ResultKind::*;
    let mk = |i: u64, name: &str, parent: &str, snippet: &str| Row {
        doc_id: i,
        path: format!("{parent}\\{name}"),
        name: name.into(),
        parent: parent.into(),
        snippet: snippet.into(),
        location: "1쪽".into(),
        match_kinds: vec![Body, Names],
        date: 20261100 + i as i64,
        rank: i as usize,
        snippet_tried: true,
        preview: snippet.into(),
        ..Row::default()
    };
    vec![
        mk(1, "FY2026_budget_plan_v2 최종본(수정).xlsx", "D:\\Reports\\2026 예산\\Q4", "Budget 항목별 집행액 and 예산 잔액 합계 1,234,567원"),
        mk(2, "Meeting_Minutes_2026-11-19 회의록.docx", "C:\\Users\\kim\\Documents\\회의", "다음 budget review 일정을 확정하고 예산 담당자에게 공유한다."),
        mk(3, "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_abcdefghijklmnopqrstuvwxyz_no_space_long_name.pdf", "E:\\아카이브", "공백 없는 긴 영문 이름"),
        mk(4, "예산.hwp", "C:\\a", ""),
    ]
}

unsafe fn pump(ms: u32) {
    unsafe {
        let end = Instant::now() + std::time::Duration::from_millis(ms as u64);
        while Instant::now() < end {
            MsgWaitForMultipleObjects(0, null(), 0, 10, QS_ALLINPUT);
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// 한 장면의 상태를 처음부터 다시 만든다.
unsafe fn setup(h: HWND, name: &str) {
    unsafe {
        let ed = with(|u| u.edit);
        edit(|u| {
            u.state = State { phase: Phase::Visible, ..State::default() };
            u.rows.clear();
            u.terms.clear();
            u.top = 0;
            u.modal = None;
            u.modal_tab = 0;
            u.status_text.clear();
            u.hotkey_error.clear();
            u.hotkey_notice.clear();
            u.within_open = false;
            u.days_open = false;
            u.index_docs = None;
            u.index_folders = None;
            u.timing = None;
            u.elapsed_secs = None;
            u.coverage = None;
            u.hidden_by_settings = false;
            u.content_view = None;
        });
        let long_query = (1..=4).map(|i|format!("{i}번 아주 긴 한글 검색어와 공사 계약 안전관리계획 ").repeat(4)).collect::<Vec<_>>().join("; ");
        let query = match name {
            "25_long_labels" => long_query.as_str(),
            "03_results" | "05_date_7d" | "06_date_30d" | "07_ext_pdf" | "08_options_open" | "09_autocomplete"
            | "12_stats" | "13_stats_history" | "14_settings" | "15_sidebar" | "16_grid" | "17_collapsed"
            | "19_within_open" | "20_status_text" | "10_error" | "11_searching" | "22_date_today" | "23_date_year"
            | "24_error_incomplete" | "26_preview" | "27_period_custom" | "28_period_6months" | "29_sidebar_index" => "예산",
            "21_mixed_names" => "budget 예산",
            "04_related_chips" => "예산; 공사 계약; 안전관리계획",
            "18_no_results" => "존재하지않는검색어",
            _ => "",
        };
        // 입력칸 글자를 바꾸면 EN_CHANGE가 상태를 건드리므로 먼저 쓰고, 아래에서 상태를 다시 덮어쓴다.
        SetWindowTextW(ed, wide(query).as_ptr());
        pump(30);
        let fixtures = rows();
        let result_phase = |u: &mut Ui| {
            u.state = State {
                phase: Phase::Results,
                query: query.to_string(),
                result_count: fixtures.len(),
                selected: Some(0),
                folder_counts: vec![("기획".into(), 3), ("재정".into(), 2), ("계약".into(), 2)],
                ..State::default()
            };
            u.rows = fixtures.clone();
            if name == "04_related_chips" {
                if let Some(row) = u.rows.get_mut(1) {
                    row.snippet = "2026년도 예산 집행은 공사 계약과 안전관리계획에 맞춰 추진한다.".into();
                    row.preview = row.snippet.clone();
                }
            }
            u.terms = vec!["예산".into()];
            u.timing = Some(Instant::now());
            u.elapsed_secs = Some(0.01);
            // 합성 색인 개요(상태줄 '전체 문서·폴더', 사이드바 폴더별 문서 수).
            u.index_docs = Some(12_345);
            u.index_folders = Some(vec![("C:/문서/기획".into(), 3_210), ("C:/문서/재정".into(), 1_204),
                ("D:/보고/2026".into(), 88), ("D:/회계".into(), 7)]);
        };
        edit(|u| {
            u.state.recent_queries = vec!["예산".into(), "공사 계약".into(), "안전관리계획".into()];
            u.state.favorite_queries = vec![ktm::settings::FavoriteQuery::new("예산", "예산 업무")];
            u.state.top_topics = vec!["예산".into(), "공사".into(), "계약".into(), "계획".into(), "안전".into()];
            u.recent_query_times = vec![0, 0, 0];
            match name {
                "01_empty" => {
                    u.state.recent_queries.clear();
                    u.state.favorite_queries.clear();
                }
                "02_empty_history" => {}
                "25_long_labels" => {
                    result_phase(u);
                    u.state.options.within_query="아주 긴 한글 결과 내 검색어와 검토 결과".into();
                    u.state.selected_folder=Some("아주 긴 한글 폴더 이름과 세부 추진 일정 및 검토 결과 ".repeat(3));
                    u.state.options.options_open=true;
                    u.state.autocompletes.clear();
                }
                "03_results" => result_phase(u),
                "26_preview" => {
                    result_phase(u);
                    u.state.selected = Some(1);
                }
                "04_related_chips" => {
                    result_phase(u);
                    u.state.autocompletes.clear();
                }
                "05_date_7d" => {
                    result_phase(u);
                    u.state.date_filter = DateFilter::Last7Days;
                }
                "06_date_30d" => {
                    result_phase(u);
                    u.state.date_filter = DateFilter::Last30Days;
                }
                "07_ext_pdf" => {
                    result_phase(u);
                    u.state.selected_ext = Some("pdf".into());
                }
                "08_options_open" => {
                    result_phase(u);
                    u.state.options.options_open = true;
                }
                "09_autocomplete" => {
                    result_phase(u);
                    u.state.autocompletes = vec!["예산안".into(), "예산서".into(), "예산 편성".into()];
                }
                "10_error" => {
                    u.state.phase = Phase::Error;
                    u.state.query = query.into();
                    u.state.error = Some("검색 서비스(색인 서비스)에 연결할 수 없습니다. 서비스가 실행 중인지 확인해 주세요.".into());
                }
                "11_searching" => {
                    u.state.phase = Phase::Searching;
                    u.state.query = query.into();
                }
                "12_stats" => {
                    result_phase(u);
                    u.modal = Some(ktm::layout::ModalKind::Statistics);
                }
                "13_stats_history" => {
                    result_phase(u);
                    u.modal = Some(ktm::layout::ModalKind::Statistics);
                    u.modal_tab = 1;
                }
                "14_settings" => {
                    result_phase(u);
                    u.modal = Some(ktm::layout::ModalKind::Settings);
                }
                "15_sidebar" => {
                    result_phase(u);
                    u.state.options.sidebar_open = true;
                }
                "16_grid" => {
                    result_phase(u);
                    u.state.options.grid_view = true;
                }
                "17_collapsed" => {
                    result_phase(u);
                    u.state.options.collapsed_body = true;
                }
                "18_no_results" => {
                    result_phase(u);
                    u.rows.clear();
                    u.state.result_count = 0;
                    u.state.folder_counts.clear();
                    u.state.selected = None;
                }
                "19_within_open" => {
                    result_phase(u);
                    u.within_open = true;
                    u.state.options.within_query = "집행".into();
                }
                "20_status_text" => {
                    result_phase(u);
                    u.status_text = "표시 결과를 클립보드에 복사했습니다".into();
                }
                "21_mixed_names" => {
                    result_phase(u);
                    u.rows = mixed_rows();
                    u.state.result_count = u.rows.len();
                    u.terms = vec!["budget".into(), "예산".into()];
                }
                "22_date_today" => {
                    result_phase(u);
                    u.state.date_filter = DateFilter::Today;
                }
                "23_date_year" => {
                    result_phase(u);
                    u.state.date_filter = DateFilter::ThisYear;
                }
                "27_period_custom" => {
                    result_phase(u);
                    u.state.date_filter = DateFilter::Custom;
                    u.state.options.days = Some(45);
                    u.state.custom_date_range = Some((20261019, 20261203));
                    u.days_open = true;
                }
                "28_period_6months" => {
                    result_phase(u);
                    u.state.date_filter = DateFilter::Custom;
                    u.state.options.days = Some(180);
                    u.state.custom_date_range = Some((20260603, 20261203));
                }
                "30_content_index" => {
                    result_phase(u);
                    u.modal = Some(ktm::layout::ModalKind::Settings);
                    u.modal_tab = 4;
                    u.content_view = Some(content_fixture());
                }
                "29_sidebar_index" => {
                    result_phase(u);
                    u.state.options.sidebar_open = true;
                    u.smart_presets = vec![ktm::settings::SmartPreset { name: "한글 문서 30일".into(), file_types: vec!["hwp".into()], days: Some(30), exclude_filename: false, within_query: String::new() }];
                }
                "24_error_incomplete" => {
                    u.state.phase = Phase::Error;
                    u.state.query = query.into();
                    u.state.error = Some("색인이 아직 완료되지 않아 일부 폴더를 검색하지 못했습니다. 잠시 뒤 다시 시도해 주세요.".into());
                }
                _ => {}
            }
        });
        // 실제 앱처럼 사이드바가 열려 있으면 창 폭을 사이드바 폭만큼 넓힌다.
        let (bw, bh) = BASE_SIZE.with(|c| c.get());
        let extra = if with(|u| u.state.options.sidebar_open) { scale(h, ktm::layout::SIDEBAR_W) } else { 0 };
        SetWindowPos(h, null_mut(), -32000, -32000, bw + extra, bh, SWP_NOZORDER | SWP_NOACTIVATE);
        layout(h);
        if name == "19_within_open" {
            SetWindowTextW(with(|u| u.within_edit), wide("집행").as_ptr());
        }
        if with(|u| u.days_open) {
            // 입력칸 글자를 쓰면 EN_CHANGE 가 같은 기간(45일)을 다시 정할 뿐 상태는 바뀌지 않는다.
            SetWindowTextW(with(|u| u.days_edit), wide("45").as_ptr());
        }
        pump(30);
    }
}

thread_local! {
    /// 사이드바가 닫힌 기본 창 크기(물리 화소). `run`이 정한다.
    static BASE_SIZE: std::cell::Cell<(i32, i32)> = const { std::cell::Cell::new((0, 0)) };
}

fn crc_table() -> [u32; 256] {
    std::array::from_fn(|n| {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        c
    })
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8], table: &[u32; 256]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut crc = 0xFFFF_FFFFu32;
    for b in kind.iter().chain(data.iter()) {
        crc = table[((crc ^ *b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&(crc ^ 0xFFFF_FFFF).to_be_bytes());
}

/// 외부 크레이트 없이 압축 없는(저장 블록) PNG를 쓴다. `bgra`는 위에서 아래로의 32비트 화소.
fn write_png(path: &Path, width: i32, height: i32, bgra: &[u8]) -> Result<(), String> {
    let (w, h) = (width as usize, height as usize);
    let mut raw = Vec::with_capacity(h * (w * 3 + 1));
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let i = (y * w + x) * 4;
            raw.extend_from_slice(&[bgra[i + 2], bgra[i + 1], bgra[i]]);
        }
    }
    let mut z = vec![0x78, 0x01];
    let mut chunks = raw.chunks(65535).peekable();
    while let Some(chunk) = chunks.next() {
        z.push(if chunks.peek().is_none() { 1 } else { 0 });
        z.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(chunk.len() as u16)).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &raw {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let table = crc_table();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr, &table);
    png_chunk(&mut out, b"IDAT", &z, &table);
    png_chunk(&mut out, b"IEND", &[], &table);
    std::fs::write(path, out).map_err(|e| e.to_string())
}

/// 지금 상태를 `draw`로 메모리 DC에 그리고(+입력칸), PNG로 저장한다.
unsafe fn snapshot(h: HWND, path: &Path) -> Result<(), String> {
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let screen = GetDC(null_mut());
        let mem = CreateCompatibleDC(screen);
        let bm = CreateCompatibleBitmap(screen, r.right, r.bottom);
        let old = SelectObject(mem, bm);
        draw(h, mem, r, r);
        // 입력칸과 결과 내 검색칸은 자식 창이라 draw에 없다: 같은 자리에 WM_PRINT로 합성한다.
        for (ed, visible) in [
            (with(|u| u.edit), true),
            (with(|u| u.within_edit), with(|u| u.within_open && u.modal.is_none())),
            (with(|u| u.days_edit), with(|u| u.days_open && u.modal.is_none())),
        ] {
            if !visible || ed.is_null() {
                continue;
            }
            let mut er: RECT = std::mem::zeroed();
            GetWindowRect(ed, &mut er);
            let mut pt = POINT { x: er.left, y: er.top };
            ScreenToClient(h, &mut pt);
            SetViewportOrgEx(mem, pt.x, pt.y, null_mut());
            SendMessageW(ed, WM_PRINT, mem as usize, (PRF_CLIENT | PRF_ERASEBKGND) as isize);
            SetViewportOrgEx(mem, 0, 0, null_mut());
        }
        SelectObject(mem, old);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = r.right;
        info.bmiHeader.biHeight = -r.bottom;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut pixels = vec![0u8; (r.right * r.bottom * 4) as usize];
        let got = GetDIBits(screen, bm, 0, r.bottom as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        DeleteObject(bm);
        DeleteDC(mem);
        ReleaseDC(null_mut(), screen);
        if got == 0 {
            return Err("캡처 실패".into());
        }
        write_png(path, r.right, r.bottom, &pixels)
    }
}

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32;
}

/// 틀·자식 창까지 포함한 실제 창 전체를 PrintWindow 로 찍는다(메모리 DC 캡처에는 틀이 없다).
/// '오른쪽 위 세로 막대' 같은 틀·자식 창 문제를 보려는 것이다.
unsafe fn snapshot_window(h: HWND, path: &Path) -> Result<(), String> {
    unsafe {
        let mut wr: RECT = std::mem::zeroed();
        GetWindowRect(h, &mut wr);
        let (w, ht) = (wr.right - wr.left, wr.bottom - wr.top);
        let screen = GetDC(null_mut());
        let mem = CreateCompatibleDC(screen);
        let bm = CreateCompatibleBitmap(screen, w, ht);
        let old = SelectObject(mem, bm);
        // 창은 화면 밖(-32000)이라 DWM 합성본(PW_RENDERFULLCONTENT)은 검게 나온다: 창이 직접 그리게 한다(0).
        let printed = PrintWindow(h, mem, 0);
        SelectObject(mem, old);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -ht;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut pixels = vec![0u8; (w * ht * 4).max(0) as usize];
        let got = GetDIBits(screen, bm, 0, ht as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS);
        DeleteObject(bm);
        DeleteDC(mem);
        ReleaseDC(null_mut(), screen);
        if printed == 0 || got == 0 {
            return Err("PrintWindow 실패".into());
        }
        write_png(path, w, ht, &pixels)
    }
}

/// 보이는 자식 창 목록. 검색칸·결과 내 칸·직접 일수 칸 말고 보이는 것이 있으면 이상한 막대의 후보다.
unsafe fn visible_children(h: HWND) -> Vec<String> {
    unsafe {
        let known = with(|u| [u.edit, u.within_edit, u.days_edit]);
        let mut out = Vec::new();
        let mut child = GetWindow(h, GW_CHILD);
        while !child.is_null() {
            if IsWindowVisible(child) != 0 {
                let mut rc: RECT = std::mem::zeroed();
                GetWindowRect(child, &mut rc);
                let mut pt = POINT { x: rc.left, y: rc.top };
                ScreenToClient(h, &mut pt);
                let name = if child == known[0] { "검색칸" } else if child == known[1] { "결과 내 칸" } else if child == known[2] { "직접 일수 칸" } else { "알 수 없는 자식 창" };
                out.push(format!("{name} {},{} {}x{}", pt.x, pt.y, rc.right - rc.left, rc.bottom - rc.top));
            }
            child = GetWindow(child, GW_HWNDNEXT);
        }
        out
    }
}

fn lparam(x: i32, y: i32) -> isize {
    ((y as u32 as isize) << 16) | (x as u32 as isize & 0xFFFF)
}

unsafe fn click(h: HWND, x: i32, y: i32) {
    unsafe {
        SendMessageW(h, WM_LBUTTONDOWN, 1, lparam(x, y));
        SendMessageW(h, WM_LBUTTONUP, 0, lparam(x, y));
    }
}

unsafe fn hit_code(h: HWND, x: i32, y: i32) -> isize {
    unsafe {
        let mut pt = POINT { x, y };
        ClientToScreen(h, &mut pt);
        SendMessageW(h, WM_NCHITTEST, 0, lparam(pt.x, pt.y))
    }
}

/// 실행 중에 바꾼 테마가 바로 반영되는지 확인한다. 쓰는 파일은 캡처 폴더 안의 것뿐이다
/// (`--app-settings`로 받은 파일은 읽기만 한다).
unsafe fn theme_checks(h: HWND, dir: &Path) -> Vec<String> {
    unsafe {
        use ui_theme::Kind;
        if ui_theme::high_contrast_on() {
            return vec!["SKIP 테마 검사: 고대비 켜짐".into()];
        }
        let mut log = Vec::new();
        let mut check = |name: &str, ok: bool| {
            log.push(format!("{} {name}: kind={:?}", if ok { "PASS" } else { "FAIL" }, ui_theme::theme().kind));
        };
        let app = dir.join(".theme-check.json");
        let previous = edit(|u| {
            u.forced_theme = None;
            u.settings.ui_theme = "system".into();
            u.app_settings.replace(app.clone())
        });
        let message = RegisterWindowMessageW(wide(ui_theme::CHANGED_MESSAGE_NAME).as_ptr());
        let mut followed = true;
        for (mode, kind) in [("light", Kind::Light), ("dark", Kind::Dark), ("light", Kind::Light)] {
            followed &= std::fs::write(&app, format!("{{\"theme_mode\":\"{mode}\"}}")).is_ok();
            SendMessageW(h, message, 0, 0);
            followed &= ui_theme::theme().kind == kind;
        }
        check("테마 알림 반영", followed);

        // 설정 창 첫 줄(테마)을 누르면 '앱 설정 따름' → '밝게' → '어둡게'.
        edit(|u| {
            u.modal = Some(ktm::layout::ModalKind::Settings);
            u.modal_tab = 0;
        });
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let content = ktm::layout::modal_rects(r.right, r.bottom, 4).content;
        let (x, y) = (content.left + 10, content.top + scale(h, 38) / 2);
        click(h, x, y);
        let light = ui_theme::theme().kind == Kind::Light;
        click(h, x, y);
        check("설정 창 테마 즉시 반영", light && ui_theme::theme().kind == Kind::Dark);
        edit(|u| u.modal = None);

        toggle_theme(h);
        let path = with(|u| u.settings_path.clone());
        let saved = Settings::load(&path).map(|s| s.ui_theme).unwrap_or_default();
        check("Ctrl+L 테마 저장", saved == "light" && ui_theme::theme().kind == Kind::Light);

        edit(|u| u.app_settings = previous);
        let _ = std::fs::remove_file(&app);
        log
    }
}

/// MONGSPLIT3: '본문 색인' 탭 배치(이 배율·창 크기에서 위 다섯 줄과 폴더 두 개가 내용 영역 안에 들어가는지)와
/// 줄 가운데를 누르면 맞는 일이 되는지(순수 판정 함수로, 서비스 호출 없이).
unsafe fn content_tab_checks(h: HWND) -> Vec<String> {
    unsafe {
        use ktm::content_ui::{Action, hit};
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let c = ktm::layout::modal_rects(r.right, r.bottom, 5).content;
        let (line, list) = (scale(h, 38), scale(h, 26).max(1));
        let view = with(|u| u.content_view.clone()).unwrap_or_default();
        let rows_bottom = c.top + line * ktm::content_ui::TOP_ROWS as i32;
        let roots_bottom = rows_bottom + 2 * list * view.roots.len() as i32;
        let mut log = vec![format!(
            "{} 본문 색인 배치: 위 줄 끝 {rows_bottom}, 폴더 끝 {roots_bottom}, 내용 아래 {} (줄 {line}, 목록 {list})",
            if roots_bottom <= c.bottom { "PASS" } else { "FAIL" },
            c.bottom
        )];
        let want = [Action::Refresh, Action::TogglePause, Action::NextBattery, Action::AddFolder, Action::Rebuild];
        let rows_ok = want.iter().enumerate().all(|(i, a)| hit(line * i as i32 + line / 2, false, line, list, view.roots.len()).as_ref() == Some(a));
        let remove_ok = hit(line * 5 + 2 * list + list + list / 2, true, line, list, view.roots.len()) == Some(Action::RemoveRoot(1));
        log.push(format!("{} 본문 색인 누르기: 줄 {rows_ok}, 폴더 빼기 {remove_ok}", if rows_ok && remove_ok { "PASS" } else { "FAIL" }));
        log
    }
}

/// 실제 창 프로시저로 가짜 클릭·히트 테스트를 보내 단추가 작동하는지 확인한다.
unsafe fn interaction_checks(h: HWND) -> Vec<String> {
    unsafe {
        let mut log = Vec::new();
        let mut check = |name: &str, ok: bool, detail: String| {
            log.push(format!("{} {name}: {detail}", if ok { "PASS" } else { "FAIL" }));
        };
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let head = scale(h, HEAD_H);
        let bw = scale(h, CAPTION_W);
        let chips = header_chip_rects(r.right, bw);
        let cy = head / 2;
        let mid = |c: (i32, i32)| (c.0 + c.1) / 2;
        // 히트 테스트: 칩과 캡션 단추는 클라이언트(HTCLIENT=1), 제목 줄 빈 곳은 캡션(HTCAPTION=2).
        for (name, x) in [("통계 칩", mid(chips[0])), ("설정 칩", mid(chips[1])), ("최소화", r.right - bw - bw / 2), ("닫기", r.right - bw / 2)] {
            let code = hit_code(h, x, cy);
            check(&format!("히트 {name}"), code == 1, format!("x={x} y={cy} code={code}"));
        }
        let code = hit_code(h, scale(h, 140), cy);
        check("히트 제목 줄 빈 곳", code == 2, format!("code={code}"));

        // 통계·설정 칩 클릭 → 해당 화면이 열린다.
        edit(|u| u.modal = None);
        click(h, mid(chips[0]), cy);
        check("통계 칩 클릭", with(|u| u.modal) == Some(ktm::layout::ModalKind::Statistics), format!("modal={:?}", with(|u| u.modal)));
        edit(|u| u.modal = None);
        click(h, mid(chips[1]), cy);
        check("설정 칩 클릭", with(|u| u.modal) == Some(ktm::layout::ModalKind::Settings), format!("modal={:?}", with(|u| u.modal)));
        edit(|u| u.modal = None);
        layout(h);

        // 기간 칩 클릭 → 기간 상태가 바뀌고 검색창 글자는 그대로다.
        let bands = with(|u| quick_layout(h, u));
        let pad = scale(h, 12);
        let side_w = { let full = scale(h, SIDEBAR_W); with(|u| ktm::layout::sidebar_width_px(u.state.options.sidebar_open, r.right, full)) };
        let before = with(|u| u.state.query.clone());
        for (i, label) in DATE_LABELS.iter().enumerate().skip(1).take(7) {
            let rc = with(|u| quick_controls(h,u).dates[i]);
            click(h, (rc.left+rc.right)/2, (rc.top+rc.bottom)/2);
            let (chip, days, query) = with(|u| (tm_state::active_period_chip(&u.state), u.state.options.days, u.state.query.clone()));
            check(&format!("기간 칩 {label}"), chip == Some(i - 1) && days == tm_state::DATE_RANGE_CHOICES[i - 1] && query == before,
                format!("chip={chip:?} days={days:?} query={query:?}"));
        }
        // '직접 일수' 칩 → 칩 자리에 입력칸이 뜨고, 숫자를 넣으면 그 일수로 기간이 정해진다.
        let rc = with(|u| quick_controls(h,u).dates[8]);
        click(h, (rc.left+rc.right)/2, (rc.top+rc.bottom)/2);
        let days_ed = with(|u| u.days_edit);
        let mut er: RECT = std::mem::zeroed();
        GetWindowRect(days_ed, &mut er);
        let mut pt = POINT { x: er.left, y: er.top };
        ScreenToClient(h, &mut pt);
        let inside = pt.x >= rc.left && pt.y >= rc.top && pt.x + (er.right - er.left) <= rc.right && pt.y + (er.bottom - er.top) <= rc.bottom;
        check("직접 일수 칩 입력칸", with(|u| u.days_open) && IsWindowVisible(days_ed) != 0 && inside,
            format!("edit={},{} chip={},{}..{},{}", pt.x, pt.y, rc.left, rc.top, rc.right, rc.bottom));
        SetWindowTextW(days_ed, wide("45").as_ptr());
        let (chip, days, range) = with(|u| (tm_state::active_period_chip(&u.state), u.state.options.days, u.state.custom_date_range));
        check("직접 일수 45일", chip == Some(7) && days == Some(45) && range.is_some(), format!("chip={chip:?} days={days:?} range={range:?}"));
        let rc = with(|u| quick_controls(h,u).dates[1]);
        click(h, (rc.left+rc.right)/2, (rc.top+rc.bottom)/2);
        check("없음 칩이 입력칸 닫음", !with(|u| u.days_open) && IsWindowVisible(days_ed) == 0, String::new());
        for (i, ext) in [None,Some("hwp"),Some("pdf"),Some("docx"),Some("xlsx")].into_iter().enumerate() {
            edit(|u| u.state.selected_ext=None);
            let rc = with(|u| quick_controls(h,u).extensions[i+1]);
            click(h,(rc.left+rc.right)/2,(rc.top+rc.bottom)/2);
            check(&format!("형식 칩 {}", EXT_LABELS[i+1]),with(|u|u.state.selected_ext.as_deref()==ext),format!("ext={ext:?}"));
        }
        let rc=with(|u|quick_controls(h,u).folders[2]);
        click(h,(rc.left+rc.right)/2,(rc.top+rc.bottom)/2);
        check("폴더 칩",with(|u|u.state.selected_folder.as_deref()==Some("기획")),"기획".into());
        // 요약 줄의 접기 영역이 기간·형식 클릭을 가로채지 않는지도 실제 상태로 확인한다.
        let summary=with(|u|quick_controls(h,u).bands.summary);
        let cells=ktm::layout::summary_rects(side_w,pad,r.right,summary.top,summary.bottom,scale(h,100));
        let mid=|c: RECT| ((c.left+c.right)/2,(c.top+c.bottom)/2);
        let old=with(|u|u.state.options.collapsed_filename);
        let (x,y)=mid(cells.filename); click(h,x,y);
        check("요약 파일명 접기",with(|u|u.state.options.collapsed_filename)!=old,"상태 전이".into());
        let old=with(|u|u.state.options.collapsed_body);
        let (x,y)=mid(cells.body); click(h,x,y);
        check("요약 본문 접기",with(|u|u.state.options.collapsed_body)!=old,"상태 전이".into());
        let old=with(|u|u.state.options.grid_view);
        let (x,y)=mid(cells.view); click(h,x,y);
        check("요약 보기 전환",with(|u|u.state.options.grid_view)!=old,"상태 전이".into());
        click(h,x,y);
        edit(|u|{u.state.options.collapsed_filename=false;u.state.options.collapsed_body=false;});
        // 결과 내 칸을 열어도 '결과 내:' 제목이 입력칸에 가려지지 않는다(입력칸은 제목 오른쪽).
        {
            let spans = option_spans(pad + side_w, r.right - pad);
            let top = with(|u| quick_controls(h, u).bands.options.top);
            let oy = top + with(|u| quick_controls(h, u).option_line_height) / 2;
            click(h, (spans[5].0 + spans[5].1) / 2, oy);
            let ed = with(|u| u.within_edit);
            let mut er: RECT = std::mem::zeroed();
            GetWindowRect(ed, &mut er);
            let mut pt = POINT { x: er.left, y: er.top };
            ScreenToClient(h, &mut pt);
            let dc = GetDC(h);
            let old = SelectObject(dc, with(|u| u.small));
            let prefix = frame::text_width(dc, "결과 내:");
            SelectObject(dc, old);
            ReleaseDC(h, dc);
            let ok = with(|u| u.within_open) && IsWindowVisible(ed) != 0 && pt.x >= spans[5].0 + prefix
                && pt.x + (er.right - er.left) <= spans[5].1;
            check("결과 내 제목 보임", ok, format!("edit_left={} span={:?} prefix={prefix}", pt.x, spans[5]));
            edit(|u| u.within_open = false);
            layout(h);
            SetFocus(with(|u| u.edit));
        }
        // 옵션 단추([옵션])를 누르면 팝업(모두 포함 등)이 열렸다 닫힌다.
        let spans = option_spans(pad + side_w, r.right - pad);
        let oy = bands.options.top + with(|u|quick_controls(h,u).option_line_height)/2;
        let ox = (spans[6].0 + spans[6].1) / 2;
        let was = with(|u| u.state.options.options_open);
        click(h, ox, oy);
        let now = with(|u| u.state.options.options_open);
        check("[옵션] 단추", was != now, format!("{was} -> {now}"));
        if with(|u| u.state.options.options_open) {
            let rc = with(|u|quick_controls(h,u).modes[1]);
            click(h,(rc.left+rc.right)/2,(rc.top+rc.bottom)/2);
            let mode = with(|u| u.state.options.match_mode);
            check("옵션 팝업 '하나 이상'", mode == tm_state::MatchMode::AnyTerm, format!("{mode:?}"));
            click(h, ox, oy);
        }
        // 사이드바: 그린 줄(sidebar_model)의 가운데를 실제 창 프로시저로 눌러 그 줄의 동작이 일어나는지.
        edit(|u| {
            u.state.options.sidebar_open = true;
            u.state.selected_folder = None;
            u.state.recent_queries = vec!["예산".into(), "공사 계약".into(), "안전관리계획".into()];
            u.recent_query_times = vec![0, 0, 0];
        });
        let (bw0, bh0) = BASE_SIZE.with(|c| c.get());
        SetWindowPos(h, null_mut(), -32000, -32000, bw0 + scale(h, SIDEBAR_W), bh0, SWP_NOZORDER | SWP_NOACTIVATE);
        layout(h);
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(h, &mut r);
        let side_w = ktm::layout::sidebar_width_px(true, r.right, scale(h, SIDEBAR_W));
        let rows = with(|u| sidebar_model(u));
        let row_mid = |want: SidebarHit| rows.iter().position(|row| row.hit == Some(want)).map(|i| {
            let rc = ktm::layout::sidebar_row_rect(i, side_w, scale(h, 100));
            // 가운데가 상태줄 위면 보이는 줄(눌려야 함), 아니면 가려진 줄(눌리면 안 됨).
            let y = (rc.top + rc.bottom) / 2;
            (side_w / 3, y, y < r.bottom - scale(h, STATUS_H))
        });
        if let Some((x, y, visible)) = row_mid(SidebarHit::IndexedFolder(1)) {
            click(h, x, y);
            let got = with(|u| u.state.selected_folder.clone());
            check("사이드바 폴더 줄", (got.as_deref() == Some("C:\\문서\\재정")) == visible, format!("visible={visible} folder={got:?}"));
        }
        if let Some((x, y, visible)) = row_mid(SidebarHit::History(1)) {
            click(h, x, y);
            let got = with(|u| u.state.query.clone());
            check("사이드바 최근 검색 줄", (got == "공사 계약") == visible, format!("visible={visible} query={got:?}"));
        }
        if let Some((x, y, visible)) = row_mid(SidebarHit::ClearHistory) {
            click(h, x, y);
            let left = with(|u| u.state.recent_queries.len());
            check("사이드바 전체 지우기 줄", (left == 0) == visible, format!("visible={visible} recent={left}"));
        }
        edit(|u| u.state.options.sidebar_open = false);
        SetWindowPos(h, null_mut(), -32000, -32000, bw0, bh0, SWP_NOZORDER | SWP_NOACTIVATE);
        layout(h);
        log
    }
}

pub unsafe fn run(h: HWND, dir: &Path, dpi: i32, scenario: &str) -> Result<(), String> {
    unsafe {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        std::panic::set_hook(Box::new(|info| {
            eprintln!("{info}
{}", std::backtrace::Backtrace::force_capture());
        }));
        frame::set_dpi_override(dpi);
        if std::env::args().any(|a| a == "high-contrast") {
            // 시스템 설정을 바꾸지 않고 '고대비 검정' 시스템 색으로 고대비 테마를 흉내 낸다(캡처 전용).
            let sys = ui_theme::SysColors { window: 0x000000, window_text: 0xFFFFFF, highlight: 0xFFEB1A,
                highlight_text: 0x000000, btn_face: 0x000000, gray_text: 0x3FF23F, hotlight: 0x00FFFF };
            ui_theme::store(ui_theme::Theme::derive(ui_theme::ThemePref::System, false, true, &sys));
            frame::apply_theme(h);
        }
        create_fonts(h);
        // `--size 520x300` 처럼 논리 크기(96dpi 기준)를 주면 그 크기로 만든다(최소 창 크기 점검용).
        let (lw, lh) = std::env::args()
            .collect::<Vec<_>>()
            .windows(2)
            .find(|a| a[0] == "--size")
            .and_then(|a| a[1].split_once('x').and_then(|(x, y)| Some((x.parse::<i32>().ok()?, y.parse::<i32>().ok()?))))
            .unwrap_or((700, 510));
        let (w, ht) = (lw * dpi / 96, lh * dpi / 96);
        BASE_SIZE.with(|c| c.set((w, ht)));
        SetWindowPos(h, null_mut(), -32000, -32000, w, ht, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        layout(h);
        pump(100);
        let names: Vec<&str> = if scenario == "all" {
            SCENARIOS.to_vec()
        } else {
            SCENARIOS.iter().copied().filter(|n| *n == scenario || n.ends_with(scenario)).collect()
        };
        if names.is_empty() {
            return Err(format!("알 수 없는 장면: {scenario}"));
        }
        let mut report = Vec::new();
        for name in &names {
            setup(h, name);
            let file = dir.join(format!("{name}_{dpi}dpi.png"));
            snapshot(h, &file)?;
            let m=with(|u|quick_controls(h,u));
            let b=m.bands;
            let sequential = [b.related,b.options,b.filters,b.summary,b.autocomplete]
                .windows(2).all(|p|p[0].bottom<=p[1].top);
            let controls: Vec<_> = m.related.iter().chain(&m.dates).chain(&m.extensions).chain(&m.folders)
                .filter(|r|r.right>r.left && r.bottom>r.top).collect();
            let disjoint = controls.iter().enumerate().all(|(i,a)|controls.iter().skip(i+1).all(|other|
                a.right<=other.left || other.right<=a.left || a.bottom<=other.top || other.bottom<=a.top));
            report.push(format!("{} 배치 {name}: 띠 순서={sequential}, 칩 교차 없음={disjoint}",
                if sequential && disjoint { "PASS" } else { "FAIL" }));
            let mut geometry=Vec::new();
            for (label,rc) in [("related",b.related),("options",b.options),("filters",b.filters),("summary",b.summary),("autocomplete",b.autocomplete)] {
                geometry.push(format!("{label}: {},{}..{},{}",rc.left,rc.top,rc.right,rc.bottom));
            }
            for (label,rects) in [("related",&m.related),("dates",&m.dates),("extensions",&m.extensions),("folders",&m.folders)] {
                for (i,rc) in rects.iter().enumerate() {
                    geometry.push(format!("{label}[{i}]: {},{}..{},{}",rc.left,rc.top,rc.right,rc.bottom));
                }
            }
            std::fs::write(file.with_extension("txt"),geometry.join("\n")).map_err(|e|e.to_string())?;

            report.push(format!("장면 {name}: {}", file.file_name().unwrap().to_string_lossy()));
            if *name == "30_content_index" {
                report.extend(content_tab_checks(h));
            }
            let children = visible_children(h);
            let stray = children.iter().any(|c| c.starts_with("알 수 없는"));
            report.push(format!("{} 자식 창 {name}: {}", if stray { "FAIL" } else { "PASS" }, children.join(" / ")));
            if *name == "03_results" || *name == "19_within_open" || *name == "27_period_custom" {
                let whole = dir.join(format!("{name}_{dpi}dpi_window.png"));
                match snapshot_window(h, &whole) {
                    Ok(()) => report.push(format!("창 전체 {name}: {}", whole.file_name().unwrap().to_string_lossy())),
                    Err(e) => report.push(format!("창 전체 {name}: 찍지 못함({e})")),
                }
            }
        }
        setup(h, "03_results");
        report.extend(interaction_checks(h));
        report.extend(theme_checks(h, dir));
        std::fs::write(dir.join(format!("capture-report_{dpi}dpi.txt")), report.join("\n")).map_err(|e| e.to_string())?;
        if report.iter().any(|line|line.starts_with("FAIL")) { return Err("캡처 상호작용 검사 실패".into()); }
        Ok(())
    }
}
