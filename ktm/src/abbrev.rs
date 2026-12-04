//! SEARCHQ3: 약어 사전(내장 + 사용자 파일)과 결과 위 안내 문구.
//!
//! 사용자 목록은 설정 파일 옆 `abbreviations.tsv`(한 줄에 `약어<TAB>본딧말`). 파일을 읽지 못하거나 잘못된 줄이 있으면
//! 내장 목록(과 읽은 맞는 줄)만 쓰고, 설정 화면에서 더하기·빼기를 거절해 **파일을 덮어쓰지 않는다**.
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use kfind_core::expand::{
    Abbreviation, Synonyms, abbreviation_expansions, expansion_note, parse_abbreviation_entry, parse_abbreviations,
    variant_expansions,
};
use kfind_core::fold;

pub const FILE_NAME: &str = "abbreviations.tsv";

const HEADER: &str = "# 퀵몽땅검색 사용자 약어. 한 줄에 \"약어<TAB>본딧말\". 내장 약어(docs/search_abbreviations.tsv)에 더해 쓴다.\n";

/// 설정 파일과 같은 폴더의 사용자 약어 파일.
pub fn user_path(settings_path: &Path) -> PathBuf {
    settings_path.with_file_name(FILE_NAME)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserList {
    pub entries: Vec<Abbreviation>,
    /// 설정 화면에서 더하기·빼기로 파일을 다시 써도 되는가.
    pub writable: bool,
    /// 읽기 문제(화면 안내용).
    pub problem: Option<String>,
}

pub fn load(path: &Path) -> UserList {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return UserList { entries: Vec::new(), writable: true, problem: None };
        }
        Err(e) => {
            return UserList {
                entries: Vec::new(),
                writable: false,
                problem: Some(format!("사용자 약어 파일을 읽지 못해 내장 약어만 씁니다({e}).")),
            };
        }
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return UserList {
            entries: Vec::new(),
            writable: false,
            problem: Some("사용자 약어 파일이 UTF-8 글이 아니라 내장 약어만 씁니다. 파일은 그대로 둡니다.".into()),
        };
    };
    let (entries, bad) = parse_abbreviations(&text);
    let problem = (!bad.is_empty()).then(|| {
        let lines: Vec<String> = bad.iter().map(|n| n.to_string()).collect();
        format!("사용자 약어 파일의 {}번째 줄을 읽지 못했습니다. 파일을 고치기 전까지 화면에서 바꾸지 않습니다.", lines.join(", "))
    });
    UserList { entries, writable: bad.is_empty(), problem }
}

fn save(path: &Path, entries: &[Abbreviation]) -> Result<(), String> {
    let mut text = String::from(HEADER);
    for e in entries {
        text.push_str(&format!("{}\t{}\n", e.short, e.long));
    }
    let tmp = path.with_extension("tsv.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn refuse(list: &UserList) -> Result<(), String> {
    if list.writable {
        Ok(())
    } else {
        Err(list.problem.clone().unwrap_or_else(|| "사용자 약어 파일을 바꿀 수 없습니다.".into()))
    }
}

/// `기재부=기획재정부` 꼴 한 줄을 더한다. 성공하면 안내 문구.
pub fn add(path: &Path, list: &mut UserList, text: &str) -> Result<String, String> {
    refuse(list)?;
    let Some(entry) = parse_abbreviation_entry(text) else {
        return Err("'약어=본딧말'처럼 적어 주세요(예: 기재부=기획재정부).".into());
    };
    if list.entries.iter().any(|e| fold(&e.short) == fold(&entry.short) && fold(&e.long) == fold(&entry.long)) {
        return Err(format!("'{}'는 이미 있어요.", entry.short));
    }
    let mut next = list.entries.clone();
    next.push(entry.clone());
    save(path, &next)?;
    list.entries = next;
    Ok(format!("약어를 더했어요: {} → {}", entry.short, entry.long))
}

pub fn remove(path: &Path, list: &mut UserList, index: usize) -> Result<String, String> {
    refuse(list)?;
    if index >= list.entries.len() {
        return Err("지울 약어가 없습니다.".into());
    }
    let mut next = list.entries.clone();
    let gone = next.remove(index);
    save(path, &next)?;
    list.entries = next;
    Ok(format!("약어를 지웠어요: {} → {}", gone.short, gone.long))
}

/// 설정이 켜져 있으면 내장 + 사용자 약어 찾기표.
pub fn synonyms(enabled: bool, list: &UserList) -> Option<Arc<Synonyms>> {
    enabled.then(|| {
        if list.entries.is_empty() {
            Arc::new(Synonyms::builtin().clone())
        } else {
            Arc::new(Synonyms::with_user(&list.entries))
        }
    })
}

/// 검색 일꾼 스레드가 읽는 지금 약어 찾기표(설정 화면이 바꾼다). None이면 약어를 넓히지 않는다.
static ACTIVE: RwLock<Option<Arc<Synonyms>>> = RwLock::new(None);

pub fn set_active(s: Option<Arc<Synonyms>>) {
    if let Ok(mut g) = ACTIVE.write() {
        *g = s;
    }
}

pub fn active() -> Option<Arc<Synonyms>> {
    ACTIVE.read().ok().and_then(|g| g.clone())
}

/// 결과 위 한 줄 안내. 약어는 넓혀 찾았고 결과가 있으면, 한자·영문 갈래는 그 꼴이 결과(이름·발췌)에 실제로
/// 들어 있을 때만 알린다.
pub fn note(query: &str, syn: Option<&Synonyms>, rows: &[&str]) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let mut exps = syn.map(|s| abbreviation_expansions(query, s)).unwrap_or_default();
    let folded: Vec<String> = rows.iter().map(|r| fold(r)).collect();
    for mut e in variant_expansions(query) {
        e.alts.retain(|a| {
            let f = fold(a);
            folded.iter().any(|r| r.contains(&f))
        });
        if !e.alts.is_empty() && !exps.iter().any(|x| fold(&x.word) == fold(&e.word)) {
            exps.push(e);
        }
    }
    expansion_note(&exps)
}
