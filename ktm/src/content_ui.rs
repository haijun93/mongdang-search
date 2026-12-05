//! MONGSPLIT3: 설정 창 '본문 색인' 탭의 화면 모델(순수 함수). 색인 서비스 `content_status` 응답 → 쉬운 한국어 줄,
//! 클릭 위치 → 할 일. 그리기·파이프 호출은 `window.rs`.
//!
//! 화면 배치(위에서부터, `line` = 설정 줄 높이, `list` = 목록 줄 높이):
//! - 줄 0 상태(누르면 새로 고침), 1 일시정지, 2 배터리 절약 모드일 때, 3 폴더 추가, 4 전체 다시 만들기
//! - 그 아래 등록 폴더마다 두 줄(경로 / 문서 수·건너뜀·마지막 갱신 + 오른쪽 [빼기])
//! - 그 아래 '건너뛴 문서' 머리와 한 줄씩(파일 이름 — 이유)
use serde_json::Value;

/// 위쪽 설정 줄 수.
pub const TOP_ROWS: usize = 5;

/// 위쪽 설정 줄 이름.
pub const LABELS: [&str; TOP_ROWS] = ["상태", "일시정지", "배터리 절약 모드일 때", "폴더 추가", "전체 다시 만들기"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RootLine {
    pub path: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContentView {
    /// 위쪽 다섯 줄의 값(오른쪽 글).
    pub values: [String; TOP_ROWS],
    pub roots: Vec<RootLine>,
    /// (파일 이름, 이유)
    pub skipped: Vec<(String, String)>,
    pub skipped_total: usize,
    pub paused: bool,
    pub battery_mode: String,
    /// 등록 폴더 전체 경로(빼기·더하기 요청용).
    pub root_paths: Vec<String>,
    /// 연결 실패 등(있으면 상태 줄에 보인다).
    pub error: Option<String>,
}

/// 클릭이 할 일.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Refresh,
    TogglePause,
    NextBattery,
    AddFolder,
    Rebuild,
    RemoveRoot(usize),
}

fn num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 마지막 갱신 시각(유닉스 밀리초) → `방금`·`N분 전`·`N시간 전`·`N일 전`.
pub fn ago(now_ms: i64, then_ms: Option<i64>) -> String {
    let Some(then) = then_ms.filter(|t| *t > 0) else { return "아직 갱신 없음".into() };
    let s = (now_ms - then).max(0) / 1000;
    match s {
        0..60 => "방금 갱신".into(),
        60..3600 => format!("{}분 전 갱신", s / 60),
        3600..86_400 => format!("{}시간 전 갱신", s / 3600),
        _ => format!("{}일 전 갱신", s / 86_400),
    }
}

pub fn battery_label(mode: &str) -> &'static str {
    match mode {
        "pause_all" => "모두 멈춤",
        "ignore" => "평소처럼 모두 색인",
        _ => "저장한 파일만 바로 반영(기본)",
    }
}

/// 배터리 모드 차례: 기본 → 모두 멈춤 → 평소처럼 → 기본.
pub fn next_battery(mode: &str) -> &'static str {
    match mode {
        "live_only" | "" => "pause_all",
        "pause_all" => "ignore",
        _ => "live_only",
    }
}

fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_owned()
}

/// `content_status` 결과 → 화면 모델.
pub fn view(status: &Value, now_ms: i64) -> ContentView {
    let u = |k: &str| status[k].as_u64().unwrap_or(0);
    let paused = status["paused"].as_bool().unwrap_or(false);
    let battery_mode = status["battery_mode"].as_str().unwrap_or("live_only").to_owned();
    let state = match (status["state"].as_str().unwrap_or(""), status["pause_reason"].as_str()) {
        (_, Some("user")) => "일시정지됨",
        ("paused", _) => "배터리 절약 모드라 밀린 작업을 멈춤",
        ("indexing", _) => "색인하는 중",
        ("idle", _) => "최신 상태",
        ("stopped", _) => "꺼져 있음",
        _ => "알 수 없음",
    };
    let infos = status["root_info"].as_array().cloned().unwrap_or_default();
    let total: u64 = infos.iter().map(|r| r["docs"].as_u64().unwrap_or(0)).sum();
    let left = u("backlog") + u("pending");
    let skipped_total = u("skipped_count") as usize;
    let mut first = format!("{state} · 문서 {}개", num(total));
    if left > 0 {
        first.push_str(&format!(" · 남은 작업 {}개", num(left)));
    }
    let roots: Vec<RootLine> = infos
        .iter()
        .map(|r| {
            let path = r["path"].as_str().unwrap_or("").to_owned();
            let mut detail = format!("문서 {}개", num(r["docs"].as_u64().unwrap_or(0)));
            let sk = r["skipped"].as_u64().unwrap_or(0);
            if sk > 0 {
                detail.push_str(&format!(" · 건너뜀 {}개", num(sk)));
            }
            detail.push_str(&format!(" · {}", ago(now_ms, r["updated_ms"].as_i64())));
            RootLine { path, detail }
        })
        .collect();
    let root_paths = status["roots"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(str::to_owned)).collect();
    let skipped = status["skipped"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| (file_name(s["path"].as_str().unwrap_or("")), s["reason"].as_str().unwrap_or("").to_owned()))
        .collect();
    ContentView {
        values: [
            format!("{first} · 누르면 새로 고침"),
            if paused { "멈춤 · 누르면 다시 시작".into() } else { "켜짐 · 누르면 잠시 멈춤".into() },
            format!("{} · 누르면 바꾸기", battery_label(&battery_mode)),
            if roots.is_empty() { "본문을 찾을 폴더를 골라 주세요".into() } else { "누르면 폴더 고르기".into() },
            "누르면 본문 색인을 지우고 처음부터 다시 만들어요".into(),
        ],
        roots,
        skipped,
        skipped_total,
        paused,
        battery_mode,
        root_paths,
        error: None,
    }
}

/// 색인 서비스에 닿지 못했을 때.
pub fn unreachable(message: &str) -> ContentView {
    ContentView {
        values: [
            format!("{message} · 누르면 다시 시도"),
            "—".into(),
            "—".into(),
            "—".into(),
            "—".into(),
        ],
        error: Some(message.to_owned()),
        ..ContentView::default()
    }
}

/// 색인 서비스 오류 글 → 쉬운 말.
pub fn plain_error(e: &str) -> String {
    let l = e.to_lowercase();
    if l.contains("only the user running the service") {
        "색인 서비스를 띄운 사용자만 바꿀 수 있습니다".into()
    } else if l.contains("not a folder") {
        "폴더를 찾을 수 없습니다".into()
    } else if l.contains("inside the user's profile") {
        "서비스 모드에서는 내 사용자 폴더 안의 폴더만 등록할 수 있습니다".into()
    } else if l.contains("too many content roots") {
        "폴더는 64개까지 등록할 수 있습니다".into()
    } else if l.contains("not running") {
        "본문 색인이 꺼져 있습니다".into()
    } else if l.contains("busy") {
        "색인 서비스가 바빠 잠시 뒤 다시 시도해 주세요".into()
    } else {
        "색인 서비스에 연결하지 못했습니다. 서비스가 실행 중인지 확인해 주세요".into()
    }
}

/// 내용 영역 안 클릭(`y` 는 내용 영역 위에서부터, `right_part` 는 오른쪽 3분의 1인가).
pub fn hit(y: i32, right_part: bool, line: i32, list: i32, roots: usize) -> Option<Action> {
    if y < 0 || line <= 0 || list <= 0 {
        return None;
    }
    let top = line * TOP_ROWS as i32;
    if y < top {
        return Some(match y / line {
            0 => Action::Refresh,
            1 => Action::TogglePause,
            2 => Action::NextBattery,
            3 => Action::AddFolder,
            _ => Action::Rebuild,
        });
    }
    let k = ((y - top) / (2 * list)) as usize;
    (k < roots && right_part).then_some(Action::RemoveRoot(k))
}

/// 등록 폴더에 하나 더하기(같은 폴더는 한 번, 대소문자 무시).
pub fn with_root(roots: &[String], add: &str) -> Vec<String> {
    let mut out = roots.to_vec();
    if !out.iter().any(|r| r.eq_ignore_ascii_case(add)) {
        out.push(add.to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_becomes_plain_korean_lines() {
        let now = 1_796_428_800_000;
        let s = json!({
            "state":"indexing","paused":false,"pause_reason":null,"battery_mode":"live_only","backlog":12,"pending":1,
            "skipped_count":2,"roots":["D:\\업무","E:\\보고"],
            "root_info":[{"path":"D:\\업무","docs":12345,"skipped":2,"updated_ms":now-180_000},{"path":"E:\\보고","docs":0,"skipped":0,"updated_ms":null}],
            "skipped":[{"path":"d:\\업무\\암호.hwp","reason":"암호가 걸린 문서라 본문을 읽지 않았습니다"},{"path":"d:\\업무\\스캔.pdf","reason":"글자가 없는 그림(스캔) 문서라 본문을 읽지 않았습니다"}]
        });
        let v = view(&s, now);
        assert_eq!(v.values[0], "색인하는 중 · 문서 12,345개 · 남은 작업 13개 · 누르면 새로 고침");
        assert_eq!(v.skipped_total, 2);
        assert_eq!(v.values[1], "켜짐 · 누르면 잠시 멈춤");
        assert_eq!(v.values[2], "저장한 파일만 바로 반영(기본) · 누르면 바꾸기");
        assert_eq!(v.roots[0], RootLine { path: "D:\\업무".into(), detail: "문서 12,345개 · 건너뜀 2개 · 3분 전 갱신".into() });
        assert_eq!(v.roots[1].detail, "문서 0개 · 아직 갱신 없음");
        assert_eq!(v.skipped[0], ("암호.hwp".into(), "암호가 걸린 문서라 본문을 읽지 않았습니다".into()));
        assert_eq!(v.root_paths, ["D:\\업무", "E:\\보고"]);
        let paused = view(&json!({"state":"paused","paused":true,"pause_reason":"user","battery_mode":"pause_all"}), now);
        assert!(paused.values[0].starts_with("일시정지됨 · 문서 0개"));
        assert_eq!(paused.values[1], "멈춤 · 누르면 다시 시작");
        assert_eq!(paused.values[2], "모두 멈춤 · 누르면 바꾸기");
        assert_eq!(view(&json!({"state":"paused","pause_reason":"battery"}), now).values[0], "배터리 절약 모드라 밀린 작업을 멈춤 · 문서 0개 · 누르면 새로 고침");
        assert!(view(&json!({}), now).values[3].contains("골라 주세요"));
    }

    #[test]
    fn clicks_map_to_actions_and_battery_cycles() {
        let (line, list) = (38, 26);
        assert_eq!(hit(5, false, line, list, 2), Some(Action::Refresh));
        assert_eq!(hit(line + 1, false, line, list, 2), Some(Action::TogglePause));
        assert_eq!(hit(line * 2 + 1, true, line, list, 2), Some(Action::NextBattery));
        assert_eq!(hit(line * 3 + 1, false, line, list, 2), Some(Action::AddFolder));
        assert_eq!(hit(line * 4 + 37, false, line, list, 2), Some(Action::Rebuild));
        let roots_top = line * 5;
        assert_eq!(hit(roots_top + 2 * list + 30, true, line, list, 2), Some(Action::RemoveRoot(1)));
        assert_eq!(hit(roots_top + 2 * list + 30, false, line, list, 2), None, "왼쪽(경로)은 누르기 없음");
        assert_eq!(hit(roots_top + 4 * list + 1, true, line, list, 2), None, "폴더 목록 밖");
        assert_eq!((next_battery("live_only"), next_battery("pause_all"), next_battery("ignore")), ("pause_all", "ignore", "live_only"));
        assert_eq!(with_root(&["C:\\A".into()], "c:\\a").len(), 1);
        assert_eq!(with_root(&["C:\\A".into()], "D:\\B"), ["C:\\A", "D:\\B"]);
    }

    #[test]
    fn service_errors_are_plain() {
        assert_eq!(plain_error("content roots: only the user running the service may set them"), "색인 서비스를 띄운 사용자만 바꿀 수 있습니다");
        assert!(plain_error("pipe open failed: 2").contains("연결하지 못했습니다"));
        assert!(unreachable("연결 실패").values[0].contains("다시 시도"));
        assert_eq!(ago(10_000, Some(9_000)), "방금 갱신");
        assert_eq!(ago(100 * 86_400_000, Some(1)), "99일 전 갱신");
    }
}
