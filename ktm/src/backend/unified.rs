//! Opt-in, bounded, streaming composition of the existing three search sources.
//! No handles, index copies, background threads or persistent caches live here.
use super::{Answer, MAX_SEARCH_RESULTS, Result, Row};
use crate::tm_state::ResultKind;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

pub const TIERS: [(ResultKind, usize); 3] = [
    (ResultKind::Names, 20),
    (ResultKind::Hierarchy, 20),
    (ResultKind::Body, 40),
];
pub const OUTPUT_LIMIT: usize = 80;

/// 본문 색인의 위계 수준 중 일반 본문(docfit_core `LEVEL_ORDER`의 `body`, 표 칸 포함). 0~7은 제목·장·절·항과
/// □·○·-·* 항목이다. UNIFIED3: 통합 검색의 위계 단에는 일치 문장의 가장 높은 위계가 이보다 높은(값이 작은)
/// 문서만 두고, 일반 본문에서만 일치한 문서는 본문 단으로 보낸다.
pub const BODY_LEVEL: u8 = 8;

/// UNIFIED3: 파일명 단 맨 앞에 두는 폴더 수. 나머지 일치 폴더는 일치 파일 뒤에 온다.
pub const LEADING_FOLDERS: usize = 3;

/// UNIFIED3: 새 파일명 문법(QSYNTAX1)의 항목(`*`·`?`·`(a|b)`·`size:`·`dm:`)은 파일명 단에만 적용한다.
/// 위계·본문 단에는 나머지 낱말만 보낸다. 낱말이 남지 않으면 위계·본문은 찾지 않는다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentQuery {
    /// 위계·본문 색인에 보낼 질의. `None`이면 위계·본문을 찾지 않는다.
    pub text: Option<String>,
    /// 문법 항목을 뺐는가.
    pub dropped: bool,
}

pub const SYNTAX_NAMES_ONLY: &str = "검색 문법(*·(a|b)·size:·dm:)은 파일명에만 적용했습니다. 위계·본문은 나머지 낱말로 찾았습니다.";
pub const SYNTAX_NAMES_ONLY_NO_WORDS: &str = "검색 문법(*·(a|b)·size:·dm:)은 파일명에만 적용했습니다. 남은 낱말이 없어 위계·본문은 찾지 않았습니다.";
/// 퀵몽땅검색 상태 줄용(짧게).
pub const SYNTAX_NAMES_ONLY_SHORT: &str = "문법 조건은 파일명에만 적용";

impl ContentQuery {
    pub fn note(&self) -> Option<&'static str> {
        match (&self.text, self.dropped) {
            (_, false) => None,
            (Some(_), true) => Some(SYNTAX_NAMES_ONLY),
            (None, true) => Some(SYNTAX_NAMES_ONLY_NO_WORDS),
        }
    }
}

/// 따옴표를 남긴 낱말로 나누고, 파일명 문법처럼 `a | b`의 갈래를 한 낱말로 붙인다.
fn syntax_tokens(group: &str) -> Vec<String> {
    let group = group.replace(['“', '”'], "\"");
    let mut merged: Vec<String> = Vec::new();
    for token in quoted_tokens(&group) {
        let open_bar = |t: &str| t.matches('"').count() % 2 == 0 && t.ends_with('|');
        match merged.last_mut() {
            Some(prev) if open_bar(prev) || token.starts_with('|') => {
                prev.push(' ');
                prev.push_str(token);
            }
            _ => merged.push(token.to_owned()),
        }
    }
    merged
}

/// 위계·본문 단에 보낼 질의. 문법 항목이 없는 묶음은 그대로 둔다.
pub fn content_query(query: &str) -> ContentQuery {
    use kfind_core::name_syntax::{Item, parse_name_syntax, uses_name_syntax};
    if !uses_name_syntax(query) {
        return ContentQuery { text: Some(query.to_owned()), dropped: false };
    }
    let mut groups = Vec::new();
    let mut words_left = true;
    for group in kfind_core::split_semicolon_groups(query) {
        let kept: Vec<String> = if uses_name_syntax(&group) {
            syntax_tokens(&group)
                .into_iter()
                .filter(|token| {
                    parse_name_syntax(token, (2000, 1, 1)).iter().all(|item| matches!(item, Item::Plain(_)))
                })
                .collect()
        } else {
            vec![group.trim().to_owned()]
        };
        let text = kept.join(" ");
        let syntax = kfind_core::parse_query_syntax(&text);
        words_left &= !syntax.clean_text.trim().is_empty() || !syntax.phrases.is_empty();
        groups.push(text);
    }
    ContentQuery { text: words_left.then(|| groups.join("; ")), dropped: true }
}

/// 파일명 단의 폴더·파일 순서: 폴더 [`LEADING_FOLDERS`]개, 파일, 나머지 폴더. `top == 0`은 자르지 않는다.
pub fn arrange_names(mut folders: Vec<Row>, files: Vec<Row>, top: usize) -> Vec<Row> {
    let rest = folders.split_off(folders.len().min(LEADING_FOLDERS));
    folders.extend(files);
    folders.extend(rest);
    if top != 0 {
        folders.truncate(top);
    }
    folders
}

/// 한 페이지의 단별 수: 먼저 단별 몫(20/20/40)을 주고, 짧은 단이 남긴 칸은 파일명 → 위계 → 본문 순서로 채운다.
fn quotas(available: [usize; 3], limit: usize) -> [usize; 3] {
    let limit = limit.min(OUTPUT_LIMIT);
    let mut counts = [0; 3];
    let mut left = limit;
    for (i, (_, cap)) in TIERS.into_iter().enumerate() {
        counts[i] = cap.min(left).min(available[i]);
        left -= counts[i];
    }
    for i in 0..3 {
        let extra = left.min(available[i] - counts[i]);
        counts[i] += extra;
        left -= extra;
    }
    counts
}

/// 연관 검색은 파일명 전용 명령과 원문 문단 backend를 함께 사용한다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Names,
    NamesRelated,
    ContentPipe,
    ContentLocal,
}

pub fn source(kind: ResultKind, related_queries: bool, pipe_mode: bool) -> Source {
    match kind {
        ResultKind::Names if related_queries => Source::NamesRelated,
        ResultKind::Names => Source::Names,
        _ if pipe_mode && !related_queries => Source::ContentPipe,
        _ => Source::ContentLocal,
    }
}

pub fn search_jobs(enabled: bool, limit: usize) -> Vec<(crate::tm_state::Tab, usize)> {
    use crate::tm_state::Tab;
    if enabled {
        vec![(Tab::All, limit)]
    } else {
        vec![(Tab::Names, 20), (Tab::Hierarchy, 20), (Tab::Body, 40)]
    }
}

fn tier(row: &Row) -> usize {
    match row.match_kinds.first() {
        Some(ResultKind::Names) => 0,
        Some(ResultKind::Hierarchy) => 1,
        _ => 2,
    }
}

/// Presentation sorting may reorder rows only inside their winning tier.
pub fn sort_within_tiers(rows: &mut [Row], sort: super::BodySort) {
    super::sort_rows(rows, sort);
    rows.sort_by_key(tier);
}

pub fn match_groups(rows: &[&Row]) -> crate::layout::MatchGroups {
    crate::layout::MatchGroups {
        filename: rows.iter().filter(|r| tier(r) == 0).count(),
        body: rows.iter().filter(|r| tier(r) != 0).count(),
    }
}

// The name parser accepts ext:hwp;pdf while the content syntax parser accepts
// comma lists. Protect that existing filename syntax before using the latter.
fn normalize_ext_lists(query: &str) -> String {
    let mut output = String::with_capacity(query.len());
    let mut quoted = false;
    let mut start = 0;
    for (i, c) in query.char_indices() {
        if c == '"' {
            quoted = !quoted;
        }
        if !quoted && c.is_whitespace() {
            start = i + c.len_utf8();
        }
        let ext = query.get(start..i).is_some_and(|token| {
            token
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case("ext:"))
        });
        output.push(if c == ';' && !quoted && ext { ',' } else { c });
    }
    output
}

pub fn query_terms(query: &str) -> Vec<String> {
    if kfind_core::name_syntax::uses_name_syntax(query) {
        return kfind_core::name_syntax::name_highlight_terms(query);
    }
    let mut terms = Vec::new();
    for group in kfind_core::split_semicolon_groups(query) {
        let syntax = kfind_core::parse_query_syntax(&group);
        terms.extend(syntax.clean_text.split_whitespace().map(str::to_owned));
        terms.extend(syntax.phrases);
    }
    terms.sort();
    terms.dedup();
    terms
}

/// Serialize common scope options for the legacy pipe query protocol.
pub fn scoped_query(
    query: &str,
    dates: Option<(i64, i64)>,
    folder: Option<&str>,
    ext: Option<&str>,
    mode: crate::tm_state::MatchMode,
) -> String {
    let mut parts: Vec<String> = kfind_core::split_semicolon_groups(query)
        .into_iter()
        .map(|group| super::query_for_match_mode(&group, mode))
        .collect();
    let mut suffix = Vec::new();
    if let Some((start, end)) = dates {
        suffix.push(format!(
            "after:{} before:{}",
            crate::tm_state::format_ymd(start),
            crate::tm_state::format_ymd(end)
        ));
    }
    if let Some(folder) = folder {
        suffix.push(format!("path:\"{folder}\""));
    }
    if let Some(ext) = ext {
        suffix.push(format!("ext:{ext}"));
    }
    if !suffix.is_empty() {
        for group in &mut parts {
            *group = format!("{} {group}", suffix.join(" "));
        }
    }
    parts.join("; ")
}

/// 공백으로 나누되 따옴표는 남긴다.
fn quoted_tokens(group: &str) -> Vec<&str> {
    let mut quoted = false;
    group
        .split(|c: char| {
            quoted ^= c == '"';
            !quoted && c.is_whitespace()
        })
        .filter(|t| !t.is_empty())
        .collect()
}

/// 확장 문법(QSYNTAX1) 묶음은 낱말을 다시 조립하지 않고 그대로 넘긴다. 날짜 거름(`after:`·`before:`)만 뺀다.
fn passthrough_group(group: &str, start: &mut Option<i64>, end: &mut Option<i64>) -> String {
    let group = group.replace(['“', '”'], "\"");
    let value = |token: &str, prefix: &str, is_after: bool| {
        token
            .get(..prefix.len())
            .filter(|head| head.eq_ignore_ascii_case(prefix))
            .and_then(|_| kfind_core::parse_query_syntax(token).start_date.filter(|_| is_after)
                .or_else(|| kfind_core::parse_query_syntax(token).end_date.filter(|_| !is_after)))
    };
    let mut kept = Vec::new();
    for token in quoted_tokens(&group) {
        if let Some(day) = value(token, "after:", true) {
            *start = Some(day);
        } else if let Some(day) = value(token, "before:", false) {
            *end = Some(day);
        } else {
            kept.push(token);
        }
    }
    kept.join(" ")
}

/// Names use FILETIME metadata and a separate parser; do not send after:/before:
/// as filename words. Keep quoted groups and exclusions when rebuilding the request.
pub fn names_query(
    query: &str,
    dates: Option<(i64, i64)>,
    folder: Option<&str>,
    ext: Option<&str>,
) -> (String, Option<(i64, i64)>) {
    let mut groups = Vec::new();
    let mut start = dates.map(|d| d.0);
    let mut end = dates.map(|d| d.1);
    for group in kfind_core::split_semicolon_groups(query) {
        let (mut parts, mut types) = if kfind_core::name_syntax::uses_name_syntax(&group) {
            (vec![passthrough_group(&group, &mut start, &mut end)], Vec::new())
        } else {
            let syntax = kfind_core::parse_query_syntax(&normalize_ext_lists(&group));
            // apply_syntax lets an explicit query date override a UI preset too.
            if syntax.start_date.is_some() {
                start = syntax.start_date;
            }
            if syntax.end_date.is_some() {
                end = syntax.end_date;
            }
            let mut parts = vec![syntax.clean_text];
            parts.extend(syntax.phrases.into_iter().map(|p| format!("\"{p}\"")));
            parts.extend(syntax.excludes.into_iter().map(|p| format!("-\"{p}\"")));
            if let Some(path) = syntax.folder {
                parts.push(format!("path:\"{path}\""));
            }
            (parts, syntax.file_types.unwrap_or_default())
        };
        if let Some(path) = folder {
            parts.push(format!("path:\"{path}\""));
        }
        if let Some(ext) = ext {
            types.extend(kfind_core::parse_ext_term(ext).unwrap_or_default());
        }
        if !types.is_empty() {
            parts.push(format!("ext:{}", types.join(",")));
        }
        parts.push("file:".into());
        groups.push(parts.join(" "));
    }
    let dates = if start.is_some() || end.is_some() {
        Some((start.unwrap_or(0), end.unwrap_or(99991231)))
    } else {
        None
    };
    (groups.join("; "), dates)
}

pub fn filter_name_dates(rows: &mut Vec<Row>, dates: Option<(i64, i64)>) {
    let Some((start, end)) = dates else { return };
    rows.retain(|row| {
        super::format_filetime(row.date)
            .and_then(|s| s.get(..10).map(|d| d.replace('-', "")))
            .and_then(|d| d.parse::<i64>().ok())
            .is_some_and(|d| start <= d && d <= end)
    });
}

/// 폴더 이름만 묻는 질의(v2.2.119 폴더 이름 검색). 입력에 `ext:` 조건이 있으면 파일을 고르는 것이라
/// 폴더를 묻지 않는다. `names_query`가 만든 묶음의 `file:`만 `folder:`로 바꾼다.
pub fn folder_names_query(
    query: &str,
    dates: Option<(i64, i64)>,
    folder: Option<&str>,
) -> Option<String> {
    let typed = kfind_core::split_semicolon_groups(query).iter().any(|group| {
        kfind_core::parse_query_syntax(&normalize_ext_lists(group))
            .file_types
            .is_some_and(|types| !types.is_empty())
    });
    // 폴더는 크기를 몰라 `size:` 조건에 맞지 않는다.
    if typed || kfind_core::name_syntax::has_size_condition(query) {
        return None;
    }
    let (files, _) = names_query(query, dates, folder, None);
    let groups: Vec<String> = kfind_core::split_semicolon_groups(&files)
        .iter()
        .map(|group| format!("{} folder:", group.trim_end().trim_end_matches("file:").trim_end()))
        .collect();
    Some(groups.join("; "))
}

/// 통합 검색의 파일명 단: 폴더 이름 일치를 앞에, 파일 이름 일치를 뒤에 둔다. `top == 0`은 전수 조회,
/// 아니면 합쳐서 `top`개까지다. `ext`는 파일에만 적용한다. `folders`가 false면(화면에서 종류를 고름) 파일만 묻는다.
pub fn fetch_names(
    pipe: &str,
    query: &str,
    dates: Option<(i64, i64)>,
    folder: Option<&str>,
    ext: Option<&str>,
    sort: &str,
    top: usize,
    folders: bool,
) -> Result<Vec<Row>> {
    fetch_names_with(pipe, query, dates, folder, ext, sort, top, folders, &|t: &str| t.to_owned())
}

/// SEARCHQ3: `fetch_names`에 질의 넓히기를 더한 것. 서비스에 보낼 글(사용자 질의를 이름 문법으로 바꾼 뒤)의 보통 낱말
/// 가운데 약어는 늘 `(약어|본딧말)`로 보내고(`synonyms`가 None이면 안 함), 결과가 `FEW_RESULTS`건 미만이고 한자·영문
/// 혼용 갈래가 있으면 갈래를 넣은 질의를 한 번 더 보내 **새로 나온 것만 뒤에** 붙인다. 옛 서비스가 `(a|b)`를 모르면
/// 원래 질의로 돌아간다. 약어·갈래가 없는 질의는 `fetch_names`와 같은 요청 하나다.
#[allow(clippy::too_many_arguments)]
pub fn fetch_names_expanded(
    pipe: &str,
    query: &str,
    dates: Option<(i64, i64)>,
    folder: Option<&str>,
    ext: Option<&str>,
    sort: &str,
    top: usize,
    folders: bool,
    synonyms: Option<&kfind_core::expand::Synonyms>,
) -> Result<Vec<Row>> {
    use kfind_core::expand::{FEW_RESULTS, append_new, names_plan, variant_expansions};
    let abbreviated = |t: &str| names_plan(t, synonyms, false).text;
    let mut rows = match fetch_names_with(pipe, query, dates, folder, ext, sort, top, folders, &abbreviated) {
        Err(e) if synonyms.is_some() && e == kfind_core::name_syntax::OUTDATED_SERVICE => {
            fetch_names_with(pipe, query, dates, folder, ext, sort, top, folders, &|t: &str| t.to_owned())?
        }
        r => r?,
    };
    if rows.len() < FEW_RESULTS && !variant_expansions(query).is_empty() {
        let widened = |t: &str| {
            let plan = names_plan(t, synonyms, true);
            plan.variant_text.unwrap_or(plan.text)
        };
        if let Ok(more) = fetch_names_with(pipe, query, dates, folder, ext, sort, top, folders, &widened) {
            append_new(&mut rows, more, |r| path_key(&r.path), top);
        }
    }
    Ok(rows)
}

#[allow(clippy::too_many_arguments)]
fn fetch_names_with(
    pipe: &str,
    query: &str,
    dates: Option<(i64, i64)>,
    folder: Option<&str>,
    ext: Option<&str>,
    sort: &str,
    top: usize,
    folders: bool,
    widen: &dyn Fn(&str) -> String,
) -> Result<Vec<Row>> {
    let ask = |text: &str| -> Result<Vec<Row>> {
        let text = widen(text);
        if top == 0 {
            Ok(super::pipe_names_snapshot(pipe, &text, sort, false)?.rows)
        } else {
            super::pipe_names_limit(pipe, &text, sort, top)
        }
    };
    // 폴더·파일 질의는 차례로 묻는다. 파이프 클라이언트는 '모든 인스턴스 사용 중'을 다시 시도하지 않아
    // 동시에 물으면 실패할 수 있다(UNIFIED3에서 확인).
    let mut dirs = Vec::new();
    if let Some(text) = folder_names_query(query, dates, folder).filter(|_| folders) {
        dirs = ask(&text)?;
        dirs.retain(|row| row.is_dir);
    }
    let (text, dates) = names_query(query, dates, folder, ext);
    let mut files = ask(&text)?;
    filter_name_dates(&mut dirs, dates);
    filter_name_dates(&mut files, dates);
    Ok(arrange_names(dirs, files, top))
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub answer: Answer,
    pub completed: ResultKind,
    pub final_part: bool,
    /// A failed source is completed too; later successes must not erase its error.
    pub errors: Vec<String>,
}

/// Windows lexical identity, independent of host OS; never opens the user's file.
pub fn path_key(path: &str) -> String {
    let mut p = path.replace('/', "\\").to_lowercase();
    if let Some(rest) = p.strip_prefix(r"\\?\unc\") {
        p = format!(r"\\{rest}");
    } else if let Some(rest) = p.strip_prefix(r"\\?\") {
        p = rest.to_owned();
    }
    let prefix = if p.starts_with(r"\\") {
        r"\\"
    } else if p.starts_with('\\') {
        r"\"
    } else {
        ""
    };
    let mut components = Vec::new();
    for part in p.split('\\').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".."
            && components
                .last()
                .is_some_and(|p: &&str| *p != ".." && !p.ends_with(':'))
        {
            components.pop();
        } else {
            components.push(part);
        }
    }
    format!("{prefix}{}", components.join("\\"))
}

/// MONGSPLIT5: 같은 문서가 아래 단에도 나오면 버리지 않고 근거를 이긴 줄에 합친다(단 표시 `이름·본문`, 그리고 이긴 줄에
/// 내용 근거가 없으면 그 문단·미리보기 문장). 파일명으로 찾은 문서도 본문에서 어디가 맞았는지 보인다. 근거 문단이 파일
/// 이름을 되풀이하는 문서 제목이면 `Backend::fill_snippets` 가 그 문서의 다음 일치 문단을 찾는다.
fn absorb(winner: &mut Row, other: &Row, kind: ResultKind) {
    if !winner.match_kinds.contains(&kind) {
        winner.match_kinds.push(kind);
    }
    if winner.para.is_none() && other.para.is_some() {
        winner.para = other.para;
        winner.snippet = other.snippet.clone();
        winner.preview = other.preview.clone();
        winner.snippet_tried = other.snippet_tried;
        if winner.group_matches.is_empty() {
            winner.group_matches = other.group_matches.clone();
        }
    }
}

/// Highest returned source wins even when that source's display quota is full.
/// Input order is irrelevant; rank within each source remains stable.
pub fn merge(batches: &[(ResultKind, Vec<Row>)], limit: usize) -> Vec<Row> {
    let mut aliases = HashMap::new();
    for (kind, _) in TIERS {
        for (_, batch) in batches.iter().filter(|(k, _)| *k == kind) {
            for row in batch.iter().take(MAX_SEARCH_RESULTS) {
                if row.doc_id != 0 && !row.path.is_empty() {
                    aliases
                        .entry(row.doc_id)
                        .or_insert_with(|| path_key(&row.path));
                }
            }
        }
    }
    // 문서 열쇠 → 이긴 줄의 (단, 자리). 단이 가득 차 버린 문서는 None.
    let mut seen: HashMap<String, Option<(usize, usize)>> = HashMap::new();
    // UNIFIED3: 전수 세션과 같은 규칙. 위계 단은 제목·항목 일치만, 페이지 빈칸은 단 순서로 채운다.
    let mut tiers: [Vec<Row>; 3] = Default::default();
    for (i, (kind, _)) in TIERS.into_iter().enumerate() {
        for (_, batch) in batches.iter().filter(|(k, _)| *k == kind) {
            for (ordinal, row) in batch.iter().take(MAX_SEARCH_RESULTS).enumerate() {
                if kind == ResultKind::Hierarchy && row.level >= BODY_LEVEL {
                    continue;
                }
                let key = if row.doc_id != 0 {
                    aliases
                        .get(&row.doc_id)
                        .cloned()
                        .unwrap_or_else(|| format!("id:{}", row.doc_id))
                } else if !row.path.is_empty() {
                    path_key(&row.path)
                } else {
                    format!("anonymous:{kind:?}:{ordinal}")
                };
                if let Some(at) = seen.get(&key) {
                    if let Some((t, pos)) = *at {
                        absorb(&mut tiers[t][pos], row, kind);
                    }
                    continue;
                }
                if tiers[i].len() >= OUTPUT_LIMIT {
                    seen.insert(key, None);
                    continue;
                }
                seen.insert(key, Some((i, tiers[i].len())));
                let mut row = row.clone();
                row.match_kinds = vec![kind];
                tiers[i].push(row);
            }
        }
    }
    let counts = quotas(tiers.each_ref().map(Vec::len), limit);
    let mut output = Vec::new();
    for (i, rows) in tiers.into_iter().enumerate() {
        for mut row in rows.into_iter().take(counts[i]) {
            row.rank = output.len();
            output.push(row);
        }
    }
    output
}

/// One worker request, three incremental snapshots. Sources are called only after
/// the preceding snapshot has been published. Cancellation never publishes stale work.
pub fn stream(
    limit: usize,
    cancel: &AtomicBool,
    mut fetch: impl FnMut(ResultKind, usize) -> Result<Answer>,
    mut publish: impl FnMut(Snapshot),
) -> Result<()> {
    let check = || {
        if cancel.load(Ordering::Relaxed) {
            Err("검색 취소".to_owned())
        } else {
            Ok(())
        }
    };
    let mut batches = Vec::with_capacity(3);
    let mut errors = Vec::new();
    let mut terms = Vec::new();
    let mut groups = Vec::new();
    let mut folder_counts = Vec::new();
    let mut autocompletes = Vec::new();
    for (kind, _) in TIERS {
        check()?;
        let result = fetch(kind, MAX_SEARCH_RESULTS);
        check()?;
        match result {
            Ok(mut answer) => {
                answer.rows.truncate(MAX_SEARCH_RESULTS);
                batches.push((kind, answer.rows));
                for term in answer.terms {
                    if !terms.contains(&term) {
                        terms.push(term);
                    }
                }
                if !answer.groups.is_empty() {
                    groups = answer
                        .groups
                        .into_iter()
                        .map(|g| g.trim().to_owned())
                        .collect();
                }
                if !answer.folder_counts.is_empty() {
                    folder_counts = answer.folder_counts;
                }
                if !answer.autocompletes.is_empty() {
                    autocompletes = answer.autocompletes;
                }
            }
            Err(error) => errors.push(format!("{}: {error}", label(kind))),
        }
        let answer = Answer {
            rows: merge(&batches, limit),
            terms: terms.clone(),
            groups: groups.clone(),
            folder_counts: folder_counts.clone(),
            autocompletes: autocompletes.clone(),
        };
        check()?;
        publish(Snapshot {
            answer,
            completed: kind,
            final_part: kind == ResultKind::Body,
            errors: errors.clone(),
        });
    }
    Ok(())
}

pub fn label(kind: ResultKind) -> &'static str {
    match kind {
        ResultKind::Names => "파일명",
        ResultKind::Hierarchy => "위계",
        ResultKind::Body => "본문",
    }
}

/// 전수 응답으로 확정한 세션. 기존 bounded merge/stream과 계약을 구분한다.
/// 생성 후 색인을 다시 읽지 않으므로 이어보기 도중 순서나 단이 바뀌지 않는다.
#[derive(Debug, Default)]
pub struct Session {
    tiers: [Vec<Row>; 3],
    pub terms: Vec<String>,
    pub groups: Vec<String>,
    pub folder_counts: Vec<(String, u32)>,
    pub autocompletes: Vec<String>,
    pub errors: Vec<String>,
    pub state: SessionState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionState {
    #[default]
    Ready,
    Incomplete,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor([usize; 3]);

#[derive(Debug)]
pub struct Page {
    pub answer: Answer,
    pub next: Option<Cursor>,
    pub totals: [usize; 3],
}

impl Session {
    /// 호출자는 후보가 잘리지 않은 완전한 원천 응답만 전달해야 한다.
    pub fn from_complete(batches: Vec<(ResultKind, Answer)>) -> Self {
        let mut aliases = HashMap::new();
        for (kind, _) in TIERS {
            for (_, answer) in batches.iter().filter(|(k, _)| *k == kind) {
                for row in &answer.rows {
                    if row.doc_id != 0 && !row.path.is_empty() {
                        aliases
                            .entry(row.doc_id)
                            .or_insert_with(|| path_key(&row.path));
                    }
                }
            }
        }
        let mut session = Self::default();
        let mut seen: HashMap<String, (usize, usize)> = HashMap::new();
        // 전수 Row는 복사하지 않고 승자만 세션으로 이동한다.
        let mut batches = batches;
        batches.sort_by_key(|(kind, _)| match kind {
            ResultKind::Names => 0,
            ResultKind::Hierarchy => 1,
            _ => 2,
        });
        for (kind, mut answer) in batches {
            let i = match kind {
                ResultKind::Names => 0,
                ResultKind::Hierarchy => 1,
                _ => 2,
            };
            for term in answer.terms {
                if !session.terms.contains(&term) {
                    session.terms.push(term);
                }
            }
            if !answer.groups.is_empty() {
                session.groups = answer.groups;
            }
            if !answer.folder_counts.is_empty() {
                session.folder_counts = answer.folder_counts;
            }
            if !answer.autocompletes.is_empty() {
                session.autocompletes = answer.autocompletes;
            }
            for (ordinal, mut row) in answer.rows.drain(..).enumerate() {
                let key = identity(&row, &aliases, kind, ordinal);
                if let Some(&(t, pos)) = seen.get(&key) {
                    absorb(&mut session.tiers[t][pos], &row, kind);
                    continue;
                }
                seen.insert(key, (i, session.tiers[i].len()));
                row.match_kinds = vec![kind];
                row.rank = session.tiers[i].len();
                session.tiers[i].push(row);
            }
        }
        session
    }

    pub fn totals(&self) -> [usize; 3] {
        self.tiers.each_ref().map(Vec::len)
    }

    /// 커서는 세션 내부 위치이며 다른 세션과 섞지 않는다. limit=0은 오류.
    pub fn page(&self, cursor: Cursor, limit: usize) -> Result<Page> {
        if limit == 0
            || cursor
                .0
                .iter()
                .zip(&self.tiers)
                .any(|(n, rows)| *n > rows.len())
        {
            return Err("잘못된 통합 검색 페이지 요청".into());
        }
        let mut next = cursor;
        let mut rows = Vec::new();
        let counts = quotas(std::array::from_fn(|i| self.tiers[i].len() - cursor.0[i]), limit);
        for (i, count) in counts.into_iter().enumerate() {
            rows.extend_from_slice(&self.tiers[i][cursor.0[i]..cursor.0[i] + count]);
            next.0[i] += count;
        }
        let has_more = next
            .0
            .iter()
            .zip(&self.tiers)
            .any(|(n, rows)| *n < rows.len());
        Ok(Page {
            answer: Answer {
                rows,
                terms: self.terms.clone(),
                groups: self.groups.clone(),
                folder_counts: self.folder_counts.clone(),
                autocompletes: self.autocompletes.clone(),
            },
            next: has_more.then_some(next),
            totals: self.totals(),
        })
    }
}

/// 첫 파일명은 20개만 요청해 먼저 발행한다. 이후 top=0은 명시적 전수 계약이다.
/// 상위 원천 실패 때 하위 단을 확정하지 않고 오류와 이미 검증된 단만 남긴다.
pub fn collect(
    limit: usize,
    cancel: &AtomicBool,
    fetch: impl FnMut(ResultKind, usize) -> Result<Answer>,
    publish: impl FnMut(Snapshot),
) -> Result<Session> {
    collect_with(limit, cancel, false, fetch, publish)
}

/// `keep_lower_without_names`: 앱 통합 보기(INTEG119)는 파일명 원천이 실패해도 위계·본문을 보인다.
/// 이때도 세션은 `Incomplete`이고 실패 사유가 `errors`에 남는다.
pub fn collect_with(
    limit: usize,
    cancel: &AtomicBool,
    keep_lower_without_names: bool,
    mut fetch: impl FnMut(ResultKind, usize) -> Result<Answer>,
    mut publish: impl FnMut(Snapshot),
) -> Result<Session> {
    let check = || {
        if cancel.load(Ordering::Relaxed) {
            Err("검색 취소".to_owned())
        } else {
            Ok(())
        }
    };
    check()?;
    let first = fetch(ResultKind::Names, limit.min(20).max(1));
    check()?;
    let mut provisional = None;
    if let Ok(first) = first {
        provisional = Some(first.clone());
        let session = Session::from_complete(vec![(ResultKind::Names, first)]);
        publish(Snapshot {
            answer: session.page(Cursor::default(), limit)?.answer,
            completed: ResultKind::Names,
            final_part: false,
            errors: Vec::new(),
        });
    }
    let mut batches = Vec::new();
    let mut errors = Vec::new();
    for (kind, _) in TIERS {
        check()?;
        let mut stop = false;
        match fetch(kind, 0) {
            Ok(mut answer) => {
                // 본문 색인의 위계·본문 질의는 같은 일치 집합을 순서만 달리 준다. 위계 단에는 제목·항목
                // 문장에서 일치한 문서만 두고, 일반 본문에서만 일치한 문서는 본문 단이 받는다.
                if kind == ResultKind::Hierarchy {
                    answer.rows.retain(|row| row.level < BODY_LEVEL);
                }
                batches.push((kind, answer))
            }
            Err(error) => {
                stop = !(keep_lower_without_names && kind == ResultKind::Names);
                if kind == ResultKind::Names {
                    if let Some(first) = provisional.take() {
                        batches.push((kind, first));
                    }
                }
                errors.push(format!("{} 전수 조회: {error}", label(kind)));
            }
        }
        check()?;
        // 파일명 첫 화면은 이미 발행했다. 다음 위계 스냅샷에 전수 이름을 반영해
        // 같은 첫 페이지를 한 번 더 그리는 비용을 피한다.
        if kind == ResultKind::Names && provisional.is_some() && errors.is_empty() {
            continue;
        }
        // 첫 화면만 복사한다. 전수 응답 복제는 하지 않는다.
        let mut answer = preview(&batches, limit);
        for (_, part) in &batches {
            for term in &part.terms {
                if !answer.terms.contains(term) {
                    answer.terms.push(term.clone());
                }
            }
            if !part.groups.is_empty() {
                answer.groups = part.groups.clone();
            }
            if !part.folder_counts.is_empty() {
                answer.folder_counts = part.folder_counts.clone();
            }
            if !part.autocompletes.is_empty() {
                answer.autocompletes = part.autocompletes.clone();
            }
        }
        publish(Snapshot {
            answer,
            completed: kind,
            final_part: kind == ResultKind::Body || stop,
            errors: errors.clone(),
        });
        if stop {
            break;
        }
    }
    check()?;
    let mut session = Session::from_complete(batches);
    if !errors.is_empty() {
        session.state = SessionState::Incomplete;
    }
    session.errors = errors;
    Ok(session)
}

/// 전역 중복 검사는 전수에 적용하되 발행하는 Row 복사는 첫 페이지로 제한한다.
fn preview(batches: &[(ResultKind, Answer)], limit: usize) -> Answer {
    let mut aliases = HashMap::new();
    for (kind, _) in TIERS {
        for (_, answer) in batches.iter().filter(|(k, _)| *k == kind) {
            for row in &answer.rows {
                if row.doc_id != 0 && !row.path.is_empty() {
                    aliases
                        .entry(row.doc_id)
                        .or_insert_with(|| path_key(&row.path));
                }
            }
        }
    }
    let mut seen = HashSet::new();
    let limit = limit.min(OUTPUT_LIMIT);
    // 단마다 페이지 상한까지만 복사해 두고, 페이지와 같은 몫으로 자른다.
    let mut tiers: [Vec<&Row>; 3] = Default::default();
    for (i, (kind, _)) in TIERS.into_iter().enumerate() {
        for (_, answer) in batches.iter().filter(|(k, _)| *k == kind) {
            for (ordinal, row) in answer.rows.iter().enumerate() {
                let key = identity(row, &aliases, kind, ordinal);
                if seen.insert(key) && tiers[i].len() < limit {
                    tiers[i].push(row);
                }
            }
        }
    }
    let counts = quotas(tiers.each_ref().map(Vec::len), limit);
    let mut rows = Vec::new();
    for (i, (kind, _)) in TIERS.into_iter().enumerate() {
        for (rank, row) in tiers[i].iter().take(counts[i]).enumerate() {
            let mut row = (*row).clone();
            row.match_kinds = vec![kind];
            row.rank = rank;
            rows.push(row);
        }
    }
    Answer {
        rows,
        ..Answer::default()
    }
}

fn identity(row: &Row, aliases: &HashMap<u64, String>, kind: ResultKind, ordinal: usize) -> String {
    if row.doc_id != 0 {
        aliases
            .get(&row.doc_id)
            .cloned()
            .unwrap_or_else(|| format!("id:{}", row.doc_id))
    } else if !row.path.is_empty() {
        path_key(&row.path)
    } else {
        format!("anonymous:{kind:?}:{ordinal}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str, id: u64) -> Row {
        Row {
            path: path.into(),
            doc_id: id,
            ..Row::default()
        }
    }

    #[test]
    fn identity_handles_windows_paths_id_aliases_and_anonymous_rows() {
        assert_eq!(
            path_key(r"\\?\C:\자료\.\임시\..\예산.hwp\"),
            path_key("c:/자료/예산.hwp")
        );
        assert_eq!(
            path_key(r"\\?\UNC\server\share\a.hwp"),
            path_key("//SERVER/share/a.hwp")
        );
        let rows = merge(
            &[
                (ResultKind::Body, vec![row("", 41), row("", 0), row("", 0)]),
                (ResultKind::Hierarchy, vec![row("c:/자료/예산.hwp", 41)]),
                (
                    ResultKind::Names,
                    vec![row(r"C:\자료\예산.hwp", 0), row(r"C:\다른폴더\예산.hwp", 0)],
                ),
            ],
            80,
        );
        assert_eq!(rows.len(), 4);
        // MONGSPLIT5: 같은 문서(경로·문서 ID 별칭)의 아래 단 근거는 이긴 줄에 합친다(사양 변경, 예전 [Names]).
        assert_eq!(rows[0].match_kinds, [ResultKind::Names, ResultKind::Hierarchy, ResultKind::Body]);
        assert_eq!(rows[1].match_kinds, [ResultKind::Names]);
    }

    /// MONGSPLIT5: 이긴 줄에 내용 근거가 없으면 아래 단의 문단을 가져온다(미리보기 문장용). 이미 있으면 그대로.
    #[test]
    fn duplicates_lend_their_paragraph_to_the_winner() {
        let with_para = |path: &str, id: u64, para: u32| Row { para: Some(para), ..row(path, id) };
        for rows in [
            merge(&[(ResultKind::Names, vec![row("/a", 0)]), (ResultKind::Hierarchy, vec![with_para("/a", 7, 3)]), (ResultKind::Body, vec![with_para("/a", 7, 9)])], 80),
            Session::from_complete(vec![
                (ResultKind::Body, Answer { rows: vec![with_para("/a", 7, 9)], ..Answer::default() }),
                (ResultKind::Names, Answer { rows: vec![row("/a", 0)], ..Answer::default() }),
                (ResultKind::Hierarchy, Answer { rows: vec![with_para("/a", 7, 3)], ..Answer::default() }),
            ])
            .page(Cursor::default(), 80)
            .unwrap()
            .answer
            .rows,
        ] {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].match_kinds, [ResultKind::Names, ResultKind::Hierarchy, ResultKind::Body]);
            assert_eq!(rows[0].para, Some(3), "가장 높은 아래 단의 문단");
        }
        let rows = merge(&[(ResultKind::Hierarchy, vec![with_para("/b", 8, 1)]), (ResultKind::Body, vec![with_para("/b", 8, 5)])], 80);
        assert_eq!((rows.len(), rows[0].para), (1, Some(1)), "이긴 줄의 문단은 그대로");
    }

    #[test]
    fn quotas_apply_after_dedup_and_hidden_higher_candidates_do_not_reappear() {
        let names = (1..=25).map(|id| row(&format!("/{id}"), id)).collect();
        let hierarchy = (1..=50).map(|id| row(&format!("/{id}"), id)).collect();
        let body = (1..=100).map(|id| row(&format!("/{id}"), id)).collect();
        let rows = merge(
            &[
                (ResultKind::Body, body),
                (ResultKind::Names, names),
                (ResultKind::Hierarchy, hierarchy),
            ],
            80,
        );
        assert_eq!(rows.len(), 80);
        assert_eq!(rows[20].doc_id, 26);
        assert_eq!(rows[40].doc_id, 51);
        assert_eq!(rows[79].doc_id, 90);
        // MONGSPLIT5: 아래 단에도 나온 문서는 그 단 표시를 합친다(사양 변경, 예전엔 모두 한 단).
        for r in &rows {
            let want: &[ResultKind] = match r.doc_id {
                1..=25 => &[ResultKind::Names, ResultKind::Hierarchy, ResultKind::Body],
                26..=50 => &[ResultKind::Hierarchy, ResultKind::Body],
                _ => &[ResultKind::Body],
            };
            assert_eq!(r.match_kinds, want, "{}", r.doc_id);
        }
    }

    #[test]
    fn stream_publishes_names_before_requesting_content_and_keeps_errors() {
        use std::cell::Cell;
        let published = Cell::new(0);
        let mut snapshots = Vec::new();
        stream(
            80,
            &AtomicBool::new(false),
            |kind, top| {
                assert_eq!(top, MAX_SEARCH_RESULTS);
                match kind {
                    ResultKind::Names => Ok(Answer {
                        rows: vec![row("/name", 0)],
                        ..Answer::default()
                    }),
                    ResultKind::Hierarchy => {
                        assert_eq!(published.get(), 1);
                        Err("offline".into())
                    }
                    ResultKind::Body => {
                        assert_eq!(published.get(), 2);
                        Ok(Answer::default())
                    }
                }
            },
            |s| {
                published.set(published.get() + 1);
                snapshots.push(s);
            },
        )
        .unwrap();
        assert_eq!(snapshots.len(), 3);
        assert!(!snapshots[0].final_part);
        assert!(snapshots[2].final_part);
        assert_eq!(snapshots[2].errors, ["위계: offline"]);
        assert_eq!(snapshots[2].answer.rows.len(), 1);
    }

    #[test]
    fn cancellation_before_fetch_after_fetch_and_between_parts_never_publishes() {
        let stopped = AtomicBool::new(true);
        assert!(
            stream(
                80,
                &stopped,
                |_, _| panic!("must not fetch"),
                |_| panic!("must not publish")
            )
            .is_err()
        );
        stopped.store(false, Ordering::Relaxed);
        assert!(
            stream(
                80,
                &stopped,
                |_, _| {
                    stopped.store(true, Ordering::Relaxed);
                    Ok(Answer::default())
                },
                |_| panic!("must not publish")
            )
            .is_err()
        );
        stopped.store(false, Ordering::Relaxed);
        let mut calls = 0;
        assert!(
            stream(
                80,
                &stopped,
                |_, _| {
                    calls += 1;
                    Ok(Answer::default())
                },
                |_| stopped.store(true, Ordering::Relaxed)
            )
            .is_err()
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn old_settings_stay_disabled_and_flag_roundtrips() {
        let mut settings: crate::settings::Settings = serde_json::from_str("{}").unwrap();
        assert!(!settings.unified_search);
        settings.unified_search = true;
        let decoded: crate::settings::Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(decoded.unified_search);
    }

    #[test]
    fn all_five_sorts_preserve_tiers_and_summary_uses_the_winning_reason() {
        let batches = TIERS.map(|(kind, _)| {
            (
                kind,
                vec![
                    Row {
                        name: "나".into(),
                        date: 2,
                        count: 4,
                        ..row(&format!("/{kind:?}/2"), 0)
                    },
                    Row {
                        name: "가".into(),
                        date: 1,
                        count: 8,
                        ..row(&format!("/{kind:?}/1"), 0)
                    },
                ],
            )
        });
        let original = merge(&batches, 80);
        for mode in [
            super::super::BodySort::Relevance,
            super::super::BodySort::Confidence,
            super::super::BodySort::Date,
            super::super::BodySort::Oldest,
            super::super::BodySort::Name,
        ] {
            let mut rows = original.clone();
            sort_within_tiers(&mut rows, mode);
            assert!(rows.windows(2).all(|w| tier(&w[0]) <= tier(&w[1])));
            if mode == super::super::BodySort::Name {
                assert_eq!(
                    rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
                    ["가", "나", "가", "나", "가", "나"]
                );
            }
            let groups = match_groups(&rows.iter().collect::<Vec<_>>());
            assert_eq!((groups.filename, groups.body), (2, 4));
        }
    }

    #[test]
    fn scope_dates_and_related_quoted_groups_do_not_turn_into_name_terms() {
        let (query, dates) = names_query(
            r#"2026; "공사 계약" -초안 ext:hwp;pdf after:2026-01-01 before:2026-12-31"#,
            None,
            Some(r"C:\합성 자료"),
            Some("txt"),
        );
        assert!(!query.contains("after:"));
        assert!(!query.contains("before:"));
        assert!(query.contains("ext:hwp,pdf,txt"));
        assert!(query.contains(r#"-"초안""#));
        assert_eq!(dates, Some((20260101, 20261231)));
        assert_eq!(kfind_core::split_semicolon_groups(&query).len(), 2);
        assert_eq!(query_terms("2026; 공사 계약"), ["2026", "계약", "공사"]);
        let scoped = scoped_query(
            "예산; 집행",
            Some((20260101, 20261231)),
            None,
            Some("pdf"),
            crate::tm_state::MatchMode::Exact,
        );
        assert!(scoped.contains("\"예산\""));
        assert_eq!(kfind_core::split_semicolon_groups(&scoped).len(), 2);
        let mut rows = vec![row("/unknown", 1)];
        filter_name_dates(&mut rows, dates);
        assert!(rows.is_empty());
    }

    #[test]
    fn folder_names_are_asked_separately_unless_a_file_type_is_chosen() {
        let text = folder_names_query("공사; 계약", None, None).unwrap();
        assert_eq!(kfind_core::split_semicolon_groups(&text).len(), 2);
        assert!(text.contains("folder:") && !text.contains("file:"), "{text}");
        assert!(folder_names_query("공사 ext:hwp;pdf", None, None).is_none());
        // 파일 질의는 전과 같이 파일만 받는다.
        assert!(names_query("공사", None, None, None).0.ends_with("file:"));
    }

    #[test]
    fn failed_sources_still_complete_and_a_total_limit_is_enforced() {
        let mut snapshots = Vec::new();
        stream(
            7,
            &AtomicBool::new(false),
            |_, _| Err("offline".into()),
            |s| snapshots.push(s),
        )
        .unwrap();
        assert_eq!(snapshots.len(), 3);
        assert!(snapshots[2].final_part);
        assert_eq!(snapshots[2].errors.len(), 3);
        assert!(snapshots[2].answer.rows.is_empty());
        let rows = (1..=1000).map(|id| row(&format!("/{id}"), id)).collect();
        assert_eq!(merge(&[(ResultKind::Body, rows)], 7).len(), 7);
    }
}
