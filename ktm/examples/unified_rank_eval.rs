//! UNIFIED3: 통합 검색 세 단(파일명·위계·본문)의 순위 점검. 업무 문서 형태의 합성 말뭉치만 쓴다.
//! unified_rank_eval NEW_DIR [OUTPUT_JSON]
//!
//! 파일명 단은 실제 `unified::fetch_names`가 시험 전용 파이프로 합성 파일명 색인에 묻고, 위계·본문 단은 같은
//! 문서로 만든 kfind 색인을 `Backend::search_snapshot`으로 읽는다. 사용자 문서·설치 서비스를 쓰지 않는다.
#![allow(dead_code)]
use kfind_core::{Sentence, Writer, WriterOptions};
use kfind_names::{Builder, Names, Options, Searcher};
use ktm::backend::{Answer, Backend, unified};
use ktm::tm_state::{MatchMode, ResultKind};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub const ROOT: &str = r"Z:\업무";
const DIRECTORY: u32 = 0x10;

/// 위계 수준: 0 문서 제목 … 7 *, 8 일반 본문(docfit_core `LEVEL_ORDER`).
pub struct Doc {
    pub folder: &'static str,
    pub name: &'static str,
    pub paras: &'static [(u8, &'static str)],
}

/// 손으로 쓴 업무 문서. 파일명·제목(위계)·본문에 어떤 낱말이 있는지 질의 기대값과 함께 정했다.
pub const DOCS: &[Doc] = &[
    Doc { folder: "예산", name: "2026년 예산 집행 계획.hwp", paras: &[(0, "2026년 예산 집행 계획"), (4, "□ 추진 배경"), (8, "부서별 집행률을 점검한다.")] },
    Doc { folder: "예산", name: "예산집행 현황(3월).xlsx", paras: &[(8, "3월 예산집행 현황 표")] },
    Doc { folder: "예산", name: "추경 편성 검토.hwp", paras: &[(0, "제1회 추가경정예산 편성 검토"), (4, "□ 예산 집행 실적"), (8, "세출 예산 집행 잔액을 재배정한다.")] },
    Doc { folder: "예산", name: "세입 전망 보고.hwp", paras: &[(0, "2026년 세입 전망"), (8, "지방세 수입은 전년 대비 증가가 예상된다."), (8, "예산 집행 여건도 함께 살핀다.")] },
    Doc { folder: "예산", name: "성과지표 관리 계획.hwpx", paras: &[(0, "성과지표 관리 계획"), (5, "○ 예산 집행 실적을 지표에 반영"), (8, "분기마다 점검한다.")] },
    Doc { folder: "계약", name: "공사 계약서_최종.hwp", paras: &[(0, "공사 도급 계약서"), (8, "계약 금액과 기간을 정한다.")] },
    Doc { folder: "계약", name: "용역 계약 검토 보고.hwpx", paras: &[(0, "청사 시설 관리 용역 계약 검토"), (4, "□ 검토 의견"), (8, "수의계약 사유를 확인하였다.")] },
    Doc { folder: "계약", name: "물품 구매 요청.hwp", paras: &[(0, "사무용 물품 구매 요청"), (8, "공사 계약과 별도로 물품을 구매한다.")] },
    Doc { folder: "계약", name: "계약 심의위원회 회의록.hwp", paras: &[(0, "계약심의위원회 회의록"), (4, "□ 안건: 도로 보수 공사 계약 방법"), (8, "제한경쟁 입찰로 의결하였다.")] },
    Doc { folder: "계약", name: "하자보수 이행 점검.hwp", paras: &[(0, "하자보수 이행 점검 결과"), (8, "준공된 공사의 하자를 점검하였다.")] },
    Doc { folder: "민원", name: "민원 처리 결과 보고.hwp", paras: &[(0, "3월 민원 처리 결과"), (8, "처리 기한을 넘긴 민원은 없다.")] },
    Doc { folder: "민원", name: "고충민원 답변서.hwp", paras: &[(0, "고충민원 답변"), (8, "불법 주정차 단속에 대한 의견을 회신한다.")] },
    Doc { folder: "민원", name: "주정차 단속 개선 계획.hwpx", paras: &[(0, "불법 주정차 단속 개선 계획"), (4, "□ 민원 현황"), (8, "단속 요청 민원이 늘었다.")] },
    Doc { folder: "민원", name: "소음 피해 조사.hwp", paras: &[(0, "공사장 소음 피해 조사"), (8, "야간 공사 소음 민원을 조사하였다.")] },
    Doc { folder: "인사", name: "인사발령 명단.xlsx", paras: &[(8, "2026년 상반기 정기 인사발령 명단")] },
    Doc { folder: "인사", name: "교육훈련 계획.hwp", paras: &[(0, "2026년 직원 교육훈련 계획"), (4, "□ 청렴 교육"), (8, "전 직원 청렴 교육을 실시한다.")] },
    Doc { folder: "인사", name: "근무성적 평정 기준.hwp", paras: &[(0, "근무성적 평정 기준"), (8, "인사발령과 승진 심사에 반영한다.")] },
    Doc { folder: "인사", name: "유연근무 운영 지침.hwpx", paras: &[(0, "유연근무 운영 지침"), (5, "○ 시차출퇴근제 운영"), (8, "복무 관리 기준을 따른다.")] },
    Doc { folder: "회의", name: "회의록_2026-03-12.hwp", paras: &[(0, "주간 업무 회의"), (8, "예산 집행 실적과 민원 처리 현황을 보고하였다.")] },
    Doc { folder: "회의", name: "간부회의 자료.hwp", paras: &[(0, "간부회의 자료"), (4, "□ 주요 현안"), (5, "○ 청사 이전 추진 상황"), (8, "용역 계약 체결을 준비 중이다.")] },
    Doc { folder: "회의", name: "업무보고 회의록.hwp", paras: &[(0, "구정 업무보고 회의록"), (8, "청렴 교육 실적을 점검하였다.")] },
    Doc { folder: "보고", name: "청사 이전 추진 보고.hwp", paras: &[(0, "청사 이전 추진 보고"), (4, "□ 추진 경과"), (8, "설계 용역을 발주하였다.")] },
    Doc { folder: "보고", name: "주민참여예산 운영 결과.hwp", paras: &[(0, "주민참여예산 운영 결과"), (8, "주민 제안 사업의 예산 집행을 마쳤다.")] },
    Doc { folder: "보고", name: "재난안전 대책 보고.hwp", paras: &[(0, "여름철 재난안전 대책"), (4, "□ 침수 취약지역 점검"), (8, "배수 펌프장 가동 상태를 확인한다.")] },
    Doc { folder: "보고", name: "정보보안 점검 결과.hwpx", paras: &[(0, "정보보안 점검 결과"), (8, "개인정보 보호 조치를 확인하였다.")] },
    Doc { folder: "보고", name: "개인정보 보호 계획.hwp", paras: &[(0, "개인정보 보호 계획"), (8, "정보보안 교육을 병행한다.")] },
    Doc { folder: "보고", name: "주간업무 보고(3월 2주).hwp", paras: &[(0, "주간업무 보고"), (5, "○ 하자보수 점검"), (8, "청사 이전 설계를 검토하였다.")] },
    Doc { folder: "공문", name: "협조 요청 공문.hwp", paras: &[(0, "자료 제출 협조 요청"), (8, "정보공개 청구 자료를 제출하여 주시기 바랍니다.")] },
    Doc { folder: "공문", name: "정보공개 청구 회신.hwp", paras: &[(0, "정보공개 청구에 대한 회신"), (8, "공사 계약 서류 사본을 공개합니다.")] },
    Doc { folder: "공문", name: "행사 개최 알림.hwp", paras: &[(0, "구민의 날 행사 개최 알림"), (8, "행사장 안전 관리 계획을 붙임으로 보냅니다.")] },
    Doc { folder: "공문", name: "붙임 서식.hwp", paras: &[(8, "[붙임 1] 신청서 서식")] },
    Doc { folder: "2026 예산", name: "부서 요구 총괄.xlsx", paras: &[(8, "부서별 예산 요구액 총괄")] },
    Doc { folder: "2026 예산", name: "예산 설명 자료.hwp", paras: &[(0, "예산안 설명 자료"), (8, "예산 집행 효율화 방안을 담았다.")] },
    Doc { folder: "예산 집행", name: "1분기 집행 실적.xlsx", paras: &[(8, "1분기 집행 실적 합계")] },
    Doc { folder: "예산 집행", name: "집행 잔액 정리.hwp", paras: &[(0, "집행 잔액 정리"), (8, "불용액을 반납한다.")] },
];

/// 폴더 이름도 파일명 단의 결과가 될 수 있다. 질의마다 일치하는 폴더가 여러 개인 경우를 만든다.
pub const EXTRA_FOLDERS: &[&str] = &[
    "예산 자료", "예산 참고", "예산 서식", "예산 회의", "예산 업무", "예산 통계", "예산 협의", "예산 교육",
    "예산 지침", "예산 보고", "예산 질의", "예산 사례", "예산 백업", "예산 기타", "예산 정리", "예산 참고자료",
    "예산 검토", "예산 2025", "예산 2024", "예산 2023", "예산 2022", "예산 예비", "계약 서식", "계약 참고",
    "민원 서식",
];

/// 순위 점검에 쓰는 질의와 사용자의 기대(30개 이상).
/// `top`: 첫 화면 맨 위(폴더 제외)에 있어야 할 문서. `tiers`: 문서별로 기대하는 단과 그 이유.
pub struct Case {
    pub query: &'static str,
    pub top: Option<&'static str>,
    pub tiers: &'static [(&'static str, ResultKind)],
}

use ResultKind::{Body as B, Hierarchy as H, Names as N};

pub const CASES: &[Case] = &[
    Case { query: "예산 집행", top: Some("2026년 예산 집행 계획.hwp"), tiers: &[("2026년 예산 집행 계획.hwp", N), ("추경 편성 검토.hwp", H), ("성과지표 관리 계획.hwpx", H), ("세입 전망 보고.hwp", B), ("회의록_2026-03-12.hwp", B), ("주민참여예산 운영 결과.hwp", B), ("예산 설명 자료.hwp", B)] },
    Case { query: "예산집행", top: Some("예산집행 현황(3월).xlsx"), tiers: &[("예산집행 현황(3월).xlsx", N)] },
    Case { query: "공사 계약", top: Some("공사 계약서_최종.hwp"), tiers: &[("공사 계약서_최종.hwp", N), ("계약 심의위원회 회의록.hwp", H), ("물품 구매 요청.hwp", B), ("정보공개 청구 회신.hwp", B)] },
    Case { query: "용역 계약", top: Some("용역 계약 검토 보고.hwpx"), tiers: &[("용역 계약 검토 보고.hwpx", N), ("간부회의 자료.hwp", B)] },
    Case { query: "계약", top: None, tiers: &[("공사 계약서_최종.hwp", N), ("용역 계약 검토 보고.hwpx", N), ("계약 심의위원회 회의록.hwp", N), ("정보공개 청구 회신.hwp", B)] },
    Case { query: "민원 처리", top: Some("민원 처리 결과 보고.hwp"), tiers: &[("민원 처리 결과 보고.hwp", N), ("회의록_2026-03-12.hwp", B)] },
    Case { query: "민원", top: None, tiers: &[("민원 처리 결과 보고.hwp", N), ("주정차 단속 개선 계획.hwpx", H), ("소음 피해 조사.hwp", B)] },
    Case { query: "주정차 단속", top: Some("주정차 단속 개선 계획.hwpx"), tiers: &[("주정차 단속 개선 계획.hwpx", N), ("고충민원 답변서.hwp", B)] },
    Case { query: "인사발령", top: Some("인사발령 명단.xlsx"), tiers: &[("인사발령 명단.xlsx", N), ("근무성적 평정 기준.hwp", B)] },
    Case { query: "청렴 교육", top: None, tiers: &[("교육훈련 계획.hwp", H), ("업무보고 회의록.hwp", B)] },
    Case { query: "교육훈련", top: Some("교육훈련 계획.hwp"), tiers: &[("교육훈련 계획.hwp", N)] },
    Case { query: "회의록", top: None, tiers: &[("회의록_2026-03-12.hwp", N), ("계약 심의위원회 회의록.hwp", N), ("업무보고 회의록.hwp", N)] },
    Case { query: "청사 이전", top: Some("청사 이전 추진 보고.hwp"), tiers: &[("청사 이전 추진 보고.hwp", N), ("간부회의 자료.hwp", H), ("주간업무 보고(3월 2주).hwp", B)] },
    Case { query: "재난안전", top: Some("재난안전 대책 보고.hwp"), tiers: &[("재난안전 대책 보고.hwp", N)] },
    Case { query: "침수 취약지역", top: None, tiers: &[("재난안전 대책 보고.hwp", H)] },
    Case { query: "정보보안", top: Some("정보보안 점검 결과.hwpx"), tiers: &[("정보보안 점검 결과.hwpx", N), ("개인정보 보호 계획.hwp", B)] },
    Case { query: "개인정보 보호", top: Some("개인정보 보호 계획.hwp"), tiers: &[("개인정보 보호 계획.hwp", N), ("정보보안 점검 결과.hwpx", B)] },
    Case { query: "정보공개 청구", top: Some("정보공개 청구 회신.hwp"), tiers: &[("정보공개 청구 회신.hwp", N), ("협조 요청 공문.hwp", B)] },
    Case { query: "하자보수", top: Some("하자보수 이행 점검.hwp"), tiers: &[("하자보수 이행 점검.hwp", N), ("주간업무 보고(3월 2주).hwp", H)] },
    Case { query: "추가경정예산", top: None, tiers: &[("추경 편성 검토.hwp", H)] },
    Case { query: "세입 전망", top: Some("세입 전망 보고.hwp"), tiers: &[("세입 전망 보고.hwp", N)] },
    Case { query: "지방세", top: None, tiers: &[("세입 전망 보고.hwp", B)] },
    Case { query: "시차출퇴근제", top: None, tiers: &[("유연근무 운영 지침.hwpx", H)] },
    Case { query: "복무 관리", top: None, tiers: &[("유연근무 운영 지침.hwpx", B)] },
    Case { query: "행사 개최", top: Some("행사 개최 알림.hwp"), tiers: &[("행사 개최 알림.hwp", N)] },
    Case { query: "안전 관리", top: None, tiers: &[("행사 개최 알림.hwp", B)] },
    Case { query: "붙임 서식", top: Some("붙임 서식.hwp"), tiers: &[("붙임 서식.hwp", N)] },
    Case { query: "집행 잔액", top: Some("집행 잔액 정리.hwp"), tiers: &[("집행 잔액 정리.hwp", N), ("추경 편성 검토.hwp", B)] },
    Case { query: "주민참여예산", top: Some("주민참여예산 운영 결과.hwp"), tiers: &[("주민참여예산 운영 결과.hwp", N)] },
    Case { query: "성과지표", top: Some("성과지표 관리 계획.hwpx"), tiers: &[("성과지표 관리 계획.hwpx", N)] },
    Case { query: "물품 구매", top: Some("물품 구매 요청.hwp"), tiers: &[("물품 구매 요청.hwp", N)] },
    Case { query: "수의계약", top: None, tiers: &[("용역 계약 검토 보고.hwpx", B)] },
    Case { query: "예산", top: None, tiers: &[("2026년 예산 집행 계획.hwp", N), ("추경 편성 검토.hwp", H), ("세입 전망 보고.hwp", B)] },
    Case { query: "2026 예산", top: None, tiers: &[("2026년 예산 집행 계획.hwp", N)] },
    // 새 파일명 문법(QSYNTAX1): 문법 항목은 파일명 단에만 적용된다.
    Case { query: "예산* size:>100", top: None, tiers: &[("예산집행 현황(3월).xlsx", N)] },
    Case { query: "(공사|용역) 계약", top: None, tiers: &[("공사 계약서_최종.hwp", N), ("용역 계약 검토 보고.hwpx", N), ("계약 심의위원회 회의록.hwp", H)] },
    Case { query: "*.hwpx", top: None, tiers: &[("용역 계약 검토 보고.hwpx", N)] },
    Case { query: "민원 dm:2026", top: None, tiers: &[("민원 처리 결과 보고.hwp", N), ("주정차 단속 개선 계획.hwpx", H), ("소음 피해 조사.hwp", B)] },
];

/// 기대와 다르지만 바꾸지 않은 첫 줄(질의, 이유). 파일명 단 안의 순서는 이름 색인의 관련도를 따른다.
pub const KNOWN_TOP_DIFFERENCES: &[(&str, &str)] = &[(
    "예산 집행",
    "이름 색인 관련도는 낱말이 이름 맨 앞에서 시작하는 '예산집행 현황(3월).xlsx'를 앞에 둔다(파일명 탭과 같은 순서). 이름 색인 순위는 바꾸지 않았다.",
)];

pub fn path_of(folder: &str, name: &str) -> String {
    format!(r"{ROOT}\{folder}\{name}")
}

/// 새 폴더에 합성 본문 색인을 만들고 파일명 색인을 돌려준다(파일 자체는 만들지 않는다).
pub fn build(root: &Path) -> Result<Names, String> {
    if root.exists() {
        return Err("합성 색인 경로가 이미 있습니다".into());
    }
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let mut writer = Writer::open(root, WriterOptions::default()).map_err(|e| e.to_string())?;
    let mut builder = Builder::new();
    let vol = builder.add_volume(ROOT, 5);
    let mut folders: Vec<&str> = DOCS.iter().map(|d| d.folder).collect();
    folders.extend(EXTRA_FOLDERS);
    folders.sort();
    folders.dedup();
    // 2026-03-01T00:00:00Z FILETIME(합성 값).
    let mtime = 134_167_968_000_000_000i64;
    let mut rec = 100u64;
    let mut folder_rec = std::collections::HashMap::new();
    for folder in &folders {
        rec += 1;
        builder.push_meta(vol, rec, 5, folder, DIRECTORY, u64::MAX, mtime);
        folder_rec.insert(*folder, rec);
    }
    let mut table = String::new();
    for (i, doc) in DOCS.iter().enumerate() {
        let id = i as u64 + 1;
        rec += 1;
        builder.push_meta(vol, rec, folder_rec[doc.folder], doc.name, 0, 20_000 + id * 1000, mtime);
        let sentences: Vec<Sentence> = doc
            .paras
            .iter()
            .enumerate()
            .map(|(p, (level, text))| Sentence { para: p as u32, level: *level, text })
            .collect();
        writer.add_document(id, 20260301 + id as i64, &sentences).map_err(|e| e.to_string())?;
        table.push_str(&format!(
            "{}\n",
            json!({"op":"put","key":format!("rank:{id}"),"id":id,"meta":{"path":path_of(doc.folder, doc.name)}})
        ));
    }
    // 낱말이 겹치지 않는 채움 문서: 색인 규모를 업무 폴더처럼 만든다.
    for n in 0..300u64 {
        let id = DOCS.len() as u64 + 1 + n;
        let name = format!("업무자료-{n:03}.hwp");
        rec += 1;
        builder.push_meta(vol, rec, folder_rec["보고"], &name, 0, 10_000, mtime);
        let text = format!("일반 기록 {n}");
        writer
            .add_document(id, 20250101, &[Sentence { para: 0, level: 8, text: &text }])
            .map_err(|e| e.to_string())?;
        table.push_str(&format!(
            "{}\n",
            json!({"op":"put","key":format!("rank:{id}"),"id":id,"meta":{"path":path_of("보고", &name)}})
        ));
    }
    writer.commit().map_err(|e| e.to_string())?;
    drop(writer);
    std::fs::write(root.join("doctable.jsonl"), table).map_err(|e| e.to_string())?;
    Ok(builder.finish())
}

/// 시험 전용 이름의 파이프로 `names_query`·`names_snapshot`·`names_status`에 답한다(서비스와 같은 해석).
#[cfg(windows)]
pub fn serve(names: Names, pipe: String) {
    use std::io::{Read, Write};
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE},
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::Pipes::{ConnectNamedPipe, CreateNamedPipeW},
    };
    let wide: Vec<u16> = pipe.encode_utf16().chain(Some(0)).collect();
    // 손잡이는 스레드로 넘기려고 정수로 쥔다.
    let create = move || unsafe {
        CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_DUPLEX, 0, 4, 65536, 65536, 0, std::ptr::null()) as usize
    };
    let mut next = create();
    std::thread::spawn(move || loop {
        let handle = next as windows_sys::Win32::Foundation::HANDLE;
        if handle == INVALID_HANDLE_VALUE {
            return;
        }
        if unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) } == 0
            && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED
        {
            unsafe { CloseHandle(handle) };
            return;
        }
        next = create();
        let mut file = unsafe { std::fs::File::from_raw_handle(handle) };
        let mut len = [0u8; 4];
        if file.read_exact(&mut len).is_err() {
            continue;
        }
        let mut bytes = vec![0; u32::from_le_bytes(len) as usize];
        if file.read_exact(&mut bytes).is_err() {
            continue;
        }
        let request: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let response = if request["command"] == "names_status" {
            json!({"ok":true,"result":{"state":"ready","mode":"service","entries":1,"volumes":[]}})
        } else {
            let snapshot = request["command"] == "names_snapshot";
            let limit = if snapshot { usize::MAX } else { request["limit"].as_u64().unwrap_or(200) as usize };
            let text = request["text"].as_str().unwrap_or("");
            let view = names.view();
            let groups = kfind_names::query::parse_groups_at(text, (2026, 12, 3));
            match Searcher::new().search_groups(&view, names.generation(), &groups, &Options { limit, ..Options::default() }) {
                Ok(found) => {
                    let items: Vec<Value> = kfind_names::query::hits(&view, &found.top)
                        .into_iter()
                        .map(|h| json!({"name":h.name,"dir":h.dir,"is_dir":h.is_dir,"size":h.size,"mtime":h.mtime}))
                        .collect();
                    json!({"ok":true,"result":{"total":if snapshot { items.len() } else { found.total },
                        "complete":snapshot,"items":items,"syntax":kfind_core::name_syntax::SYNTAX_VERSION}})
                }
                Err(e) => json!({"ok":false,"error":e.to_string()}),
            }
        };
        let response = serde_json::to_vec(&response).unwrap();
        let _ = file.write_all(&(response.len() as u32).to_le_bytes());
        let _ = file.write_all(&response);
    });
}

pub struct Outcome {
    pub query: &'static str,
    pub totals: [usize; 3],
    pub first_page: Vec<(String, bool, ResultKind)>,
    pub errors: Vec<String>,
}

/// 앱·퀵몽땅검색과 같은 경로로 한 질의를 모으고 첫 페이지를 낸다.
pub fn run(backend: &mut Backend, pipe: &str, query: &'static str) -> Result<Outcome, String> {
    let content = unified::content_query(query);
    let session = unified::collect(80, &AtomicBool::new(false), |kind, top| {
        if kind == ResultKind::Names {
            let rows = unified::fetch_names(pipe, query, None, None, None, "relevance", top, true)?;
            return Ok(Answer { rows, terms: unified::query_terms(query), ..Answer::default() });
        }
        let Some(text) = content.text.as_deref() else { return Ok(Answer::default()) };
        backend.search_snapshot(text, kind == ResultKind::Hierarchy, None, None, None, MatchMode::AllTerms, None, true)
    }, |_| {})?;
    let page = session.page(unified::Cursor::default(), 80)?;
    Ok(Outcome {
        query,
        totals: page.totals,
        first_page: page.answer.rows.iter().map(|r| (r.name.clone(), r.is_dir, r.match_kinds[0])).collect(),
        errors: session.errors.clone(),
    })
}

pub fn tier_name(kind: ResultKind) -> &'static str {
    unified::label(kind)
}

/// 질의별 점검 결과와 합계.
pub fn evaluate(root: &Path, pipe: &str) -> Result<Value, String> {
    let names = build(root)?;
    #[cfg(windows)]
    serve(names, pipe.to_owned());
    let mut backend = Backend::open(root)?;
    let mut rows = Vec::new();
    let (mut tier_ok, mut tier_all, mut top_ok, mut top_all, mut visible, mut empty_body) = (0, 0, 0, 0, 0, 0);
    let (mut folder_lead, mut first_rows) = (0, 0);
    let mut top_missed = Vec::new();
    for case in CASES {
        let outcome = run(&mut backend, pipe, case.query)?;
        let mut mismatches = Vec::new();
        for (doc, want) in case.tiers {
            tier_all += 1;
            let got = outcome.first_page.iter().find(|r| !r.1 && r.0 == *doc).map(|r| r.2);
            if got.is_some() {
                visible += 1;
            }
            if got == Some(*want) {
                tier_ok += 1;
            } else {
                mismatches.push(json!({"doc":doc,"want":tier_name(*want),"got":got.map(tier_name)}));
            }
        }
        let first_file = outcome.first_page.iter().find(|r| !r.1).map(|r| r.0.clone());
        if let Some(top) = case.top {
            top_all += 1;
            if first_file.as_deref() == Some(top) {
                top_ok += 1;
            } else {
                top_missed.push(case.query);
            }
        }
        let leading_folders = outcome.first_page.iter().take_while(|r| r.1).count();
        folder_lead += leading_folders;
        first_rows += outcome.first_page.len();
        if outcome.totals[2] == 0 {
            empty_body += 1;
        }
        rows.push(json!({"query":case.query,"totals":outcome.totals,"first_page_rows":outcome.first_page.len(),
            "leading_folders":leading_folders,"first_file":first_file,"expected_top":case.top,
            "tier_mismatches":mismatches,"errors":outcome.errors,
            "first_page":outcome.first_page.iter().take(12).map(|r| format!("{}{} [{}]", r.0, if r.1 {"/"} else {""}, tier_name(r.2))).collect::<Vec<_>>()}));
    }
    Ok(json!({"queries":CASES.len(),"documents":DOCS.len() + 300,"folders":EXTRA_FOLDERS.len(),
        "tier_expectation_met":[tier_ok, tier_all],"expected_top_met":[top_ok, top_all],"expected_top_missed":top_missed,
        "known_top_differences":KNOWN_TOP_DIFFERENCES.iter().map(|(q, why)| json!({"query":q,"why":why})).collect::<Vec<_>>(),
        "labeled_docs_on_first_page":[visible, tier_all],"queries_with_empty_body_tier":empty_body,
        "leading_folder_rows_total":folder_lead,"first_page_rows_total":first_rows,"cases":rows}))
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let root = PathBuf::from(args.get(1).ok_or("NEW_DIR [OUTPUT_JSON]")?);
    let pipe = format!(r"\\.\pipe\unified3-rank-{}", std::process::id());
    let report = evaluate(&root, &pipe)?;
    let text = serde_json::to_string_pretty(&report).unwrap();
    match args.get(2) {
        Some(out) => std::fs::write(out, &text).map_err(|e| e.to_string())?,
        None => println!("{text}"),
    }
    Ok(())
}
