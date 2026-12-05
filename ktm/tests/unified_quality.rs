//! MONGSPLIT5: 통합 보기 품질 평가표. 합성 문서 44개(TXT·MD·HWPX·RTF·HTML·ODT·CSV, 폴더 9개)를 시험용 파이프의 색인
//! 서비스로 색인하고, 앱과 같은 길(`unified::collect_with` + `Backend::fill_snippets`)로 질의 30개를 찾아
//! 사용자 관점의 기대(단·순위·중복 없음·미리보기 문장)와 맞는지 본다. 실제 사용자 문서는 쓰지 않는다.
//!
//! 평가 규칙(질의마다):
//! 1. 기대 목록(`N:` 파일명·폴더명 단, `H:` 위계 단, `B:` 본문 단)이 결과 맨 앞에 그 순서로 나온다.
//! 2. 같은 문서(경로)가 두 번 나오지 않는다.
//! 3. 위계·본문 단의 미리보기 문장은 비어 있지 않고 질의 낱말(비교형) 하나 이상을 품는다.
//! 4. 결과에 나오면 안 되는 문서(`!이름`)가 없다.
//!
//! `UNIFIED_EVAL_PRINT=1` 이면 모든 질의의 결과를 표로 찍는다(평가표 갱신용).
#[path = "../../kfind/doctext/tests/common/mod.rs"]
#[allow(dead_code)]
mod common;

use ktm::backend::{Answer, Backend, Row, unified};
use ktm::tm_state::ResultKind;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant, SystemTime};

enum Kind {
    Txt,
    Md,
    Hwpx,
    Rtf,
    Html,
    Odt,
}

/// (상대 경로, 형식, 며칠 전에 고쳤나, 문단들). 공공기관 업무 문서를 흉내 낸 합성 글.
fn corpus() -> Vec<(&'static str, Kind, u64, Vec<&'static str>)> {
    use Kind::*;
    vec![
        ("주차과/공영주차장 확충 계획.hwpx", Hwpx, 3, vec!["공영주차장 확충 계획", "Ⅰ. 추진 배경", "□ 주차 수요 증가", "○ 원도심 주차 공간 부족으로 민원이 늘었다.", "Ⅱ. 추진 내용", "□ 공영주차장 33개소 확충", "- 2027년까지 단계적으로 조성한다.", "Ⅲ. 소요 예산", "○ 총 사업비 120억 원(국비 30%)"]),
        ("주차과/공영주차장 이용 실태 조사.txt", Txt, 20, vec!["공영주차장 이용 실태 조사 결과", "1. 조사 개요", "가. 조사 기간: 2026. 3. ~ 5.", "2. 조사 결과", "○ 평일 낮 이용률은 87%로 높았다.", "○ 야간 이용률은 35%에 그쳤다.", "3. 시사점", "- 야간 개방과 요금 감면을 검토한다."]),
        ("주차과/거주자 우선 주차 운영 지침.md", Md, 60, vec!["# 거주자 우선 주차 운영 지침", "## 1. 목적", "거주자 우선 주차구획의 배정과 관리 기준을 정한다.", "## 2. 배정 기준", "- 주차장 확보가 어려운 주택가 거주자를 우선한다.", "## 3. 요금", "월 요금은 3만 원으로 한다."]),
        ("주차과/주차 민원 처리 현황.html", Html, 5, vec!["주차 민원 처리 현황", "□ 2026년 상반기 주차 민원 1,240건", "○ 불법 주정차 단속 요청이 가장 많았다.", "○ 공영주차장 관련 민원은 210건이다.", "- 처리 기간은 평균 3.2일이다."]),
        ("주차과/회의록/주차장 확충 실무 회의 결과.txt", Txt, 10, vec!["주차장 확충 실무 회의 결과", "1. 회의 개요", "가. 일시: 2026. 10. 14.(화) 14:00", "2. 논의 결과", "○ 공영주차장 후보지 5곳을 현장 점검하기로 했다.", "○ 예산 확보 방안은 다음 회의에서 다시 논의한다."]),
        ("도로과/2026 도로 정비 계획.hwpx", Hwpx, 7, vec!["2026 도로 정비 계획", "Ⅰ. 추진 배경", "□ 노후 도로 증가", "○ 준공 20년이 지난 도로가 전체의 41%이다.", "Ⅱ. 세부 추진 계획", "□ 보도 정비", "- 보도블록 교체 12km", "□ 차도 재포장", "- 주요 간선도로 8km 재포장", "Ⅲ. 예산 집행 계획", "○ 상반기에 예산의 60%를 집행한다."]),
        ("도로과/보도블록 교체 공사 착수 보고.rtf", Rtf, 15, vec!["보도블록 교체 공사 착수 보고", "1. 공사 개요", "가. 공사 구간: 시청로 1.2km", "나. 공사 기간: 2026. 11. ~ 2027. 2.", "2. 주민 안내", "○ 공사 기간 중 보행 우회로를 운영한다."]),
        ("도로과/가로등 야간 조도 측정 결과.odt", Odt, 25, vec!["가로등 야간 조도 측정 결과", "1. 측정 개요", "○ 주요 보행로 30곳의 야간 조도를 측정했다.", "2. 측정 결과", "○ 기준 미달 구간이 7곳이었다.", "- 기준 미달 구간은 LED 가로등으로 교체한다."]),
        ("도로과/도로 점용 허가 업무 편람.txt", Txt, 200, vec!["도로 점용 허가 업무 편람", "제1장 총칙", "제1조(목적) 도로 점용 허가 업무의 처리 기준을 정한다.", "제2장 허가 절차", "1. 신청 접수", "2. 현장 확인", "3. 허가증 교부"]),
        ("하천과/하천 정비 사업 보고.hwpx", Hwpx, 12, vec!["하천 정비 사업 보고", "Ⅰ. 사업 개요", "□ 사업 기간: 2026 ~ 2028", "Ⅱ. 추진 현황", "□ 제방 보강 공사 착수", "○ 둑 높이를 1.5m 올린다.", "Ⅲ. 향후 계획", "○ 여름철 집중 호우 전에 공정의 70%를 마친다."]),
        ("하천과/하천 수질 측정 자료.txt", Txt, 40, vec!["하천 수질 측정 자료", "○ 생물화학적 산소 요구량은 2.1mg/L이다.", "○ 하천 정비 구간의 수질은 전년보다 나아졌다."]),
        ("하천과/집중 호우 대비 하천 점검 계획.html", Html, 30, vec!["집중 호우 대비 하천 점검 계획", "□ 점검 기간: 2026. 6. 1. ~ 6. 30.", "□ 점검 대상: 하천 제방 14곳, 배수문 22곳", "○ 하천 정비 공사 구간은 매주 점검한다."]),
        ("복지과/2026 청년 일자리 지원 사업 계획.hwpx", Hwpx, 4, vec!["2026 청년 일자리 지원 사업 계획", "Ⅰ. 추진 배경", "□ 청년 고용률 하락", "○ 지역 청년 고용률이 3년 연속 낮아졌다.", "Ⅱ. 추진 내용", "□ 청년 일자리 지원금 지급", "- 1인당 월 50만 원, 최대 6개월", "□ 청년 창업 공간 조성"]),
        ("복지과/경로당 냉난방비 지원 지침.md", Md, 90, vec!["# 경로당 냉난방비 지원 지침", "## 1. 지원 대상", "등록된 경로당 112곳을 지원한다.", "## 2. 지원 금액", "- 냉방비: 월 20만 원(6~9월)", "- 난방비: 월 40만 원(11~3월)"]),
        ("복지과/어린이집 안전 점검 결과.rtf", Rtf, 18, vec!["어린이집 안전 점검 결과", "1. 점검 개요", "○ 관내 어린이집 64곳을 점검했다.", "2. 점검 결과", "○ 소방 시설 미비 3곳에 시정을 요구했다.", "※ 재점검은 12월에 한다."]),
        ("복지과/복지 사각지대 발굴 회의 결과.odt", Odt, 8, vec!["복지 사각지대 발굴 회의 결과", "1. 회의 개요", "○ 일시: 2026. 11. 3.(월)", "2. 논의 결과", "○ 위기 가구 발굴을 위해 통장 협의회와 협력한다.", "○ 청년 1인 가구도 발굴 대상에 넣는다."]),
        ("복지과/청년 월세 지원 신청 안내.html", Html, 2, vec!["청년 월세 지원 신청 안내", "□ 지원 대상: 만 19~34세 무주택 청년", "□ 지원 내용: 월 20만 원, 최대 12개월", "○ 신청은 복지로 누리집에서 한다."]),
        ("문화관광과/2026 지역 축제 운영 결과.hwpx", Hwpx, 14, vec!["2026 지역 축제 운영 결과", "Ⅰ. 축제 개요", "□ 기간: 2026. 10. 3. ~ 10. 5.", "Ⅱ. 운영 결과", "○ 방문객은 12만 명으로 전년보다 20% 늘었다.", "○ 주차장 부족 민원이 많았다.", "Ⅲ. 개선 과제", "- 임시 주차장과 셔틀버스를 늘린다."]),
        ("문화관광과/관광 안내 표지판 정비 계획.txt", Txt, 45, vec!["관광 안내 표지판 정비 계획", "1. 추진 배경", "○ 낡은 관광 안내 표지판 48개를 정비한다.", "2. 추진 내용", "가. 다국어 표기 추가", "나. 야간 조명 설치"]),
        ("문화관광과/공공도서관 운영 현황.md", Md, 70, vec!["# 공공도서관 운영 현황", "## 1. 현황", "공공도서관 6곳, 작은도서관 21곳을 운영한다.", "## 2. 이용 실적", "- 연간 이용자 84만 명"]),
        ("문화관광과/축제 안전 관리 계획.rtf", Rtf, 35, vec!["축제 안전 관리 계획", "1. 안전 관리 체계", "가. 종합 상황실 운영", "나. 구역별 안전 요원 배치", "2. 비상 대응", "○ 인파 밀집 구역은 일방통행으로 운영한다."]),
        ("교통과/마을버스 노선 개편안.hwpx", Hwpx, 6, vec!["마을버스 노선 개편안", "Ⅰ. 개편 배경", "□ 신규 아파트 단지 입주", "Ⅱ. 개편 내용", "□ 3번 노선 연장(1.8km)", "□ 7번 노선 배차 간격 단축(15분 → 10분)", "Ⅲ. 시행 일정", "○ 2027년 1월 시행"]),
        ("교통과/교통안전 시설 개선 사업 보고.txt", Txt, 22, vec!["교통안전 시설 개선 사업 보고", "1. 사업 개요", "○ 어린이 보호구역 15곳에 과속 방지턱을 설치했다.", "2. 사업 효과", "○ 보호구역 내 사고가 40% 줄었다."]),
        ("교통과/교통 혼잡 구간 조사.html", Html, 50, vec!["교통 혼잡 구간 조사", "□ 출퇴근 시간 혼잡 구간 9곳", "○ 시청로 교차로가 가장 혼잡했다.", "○ 공영주차장 진입 차량이 혼잡의 원인 중 하나이다."]),
        ("교통과/자전거도로 정비 계획.odt", Odt, 28, vec!["자전거도로 정비 계획", "1. 추진 배경", "○ 자전거 이용자가 늘었다.", "2. 추진 내용", "가. 단절 구간 연결 4.2km", "나. 노면 표시 정비"]),
        ("기획예산과/2027 예산 편성 지침.hwpx", Hwpx, 9, vec!["2027 예산 편성 지침", "Ⅰ. 편성 방향", "□ 재정 건전성 유지", "○ 경상 경비는 전년 수준으로 동결한다.", "Ⅱ. 부서별 유의 사항", "□ 신규 사업은 타당성 검토를 거친다.", "- 예산 집행률이 낮은 사업은 감액한다."]),
        ("기획예산과/상반기 예산 집행 실적.txt", Txt, 16, vec!["상반기 예산 집행 실적", "1. 총괄", "○ 상반기 예산 집행률은 58.3%이다.", "2. 부서별 실적", "○ 도로과 집행률이 71%로 가장 높았다.", "○ 문화관광과 집행률은 39%이다."]),
        ("기획예산과/주민참여예산 제안 사업.md", Md, 33, vec!["# 주민참여예산 제안 사업", "## 1. 제안 현황", "주민 제안 사업 86건이 접수되었다.", "## 2. 선정 결과", "- 공영주차장 야간 개방 등 24건 선정"]),
        ("기획예산과/재정 공시 자료.html", Html, 120, vec!["재정 공시 자료", "□ 재정 자립도 28.4%", "□ 통합 재정 수지 흑자", "○ 지방채 잔액은 줄었다."]),
        ("총무과/2026 하반기 인사 발령.txt", Txt, 11, vec!["2026 하반기 인사 발령", "○ 발령 일자: 2026. 7. 1.", "○ 승진 32명, 전보 118명"]),
        ("총무과/청사 에너지 절약 추진 계획.rtf", Rtf, 26, vec!["청사 에너지 절약 추진 계획", "1. 추진 배경", "○ 공공기관 에너지 사용량 감축 목표를 달성해야 한다.", "2. 추진 내용", "가. 실내 온도 기준 준수", "나. 점심시간 일괄 소등"]),
        ("총무과/회의록/간부 회의 결과.odt", Odt, 1, vec!["간부 회의 결과", "1. 일시: 2026. 12. 1.(월) 09:00", "2. 주요 논의", "○ 겨울철 제설 대책을 점검했다.", "○ 공영주차장 확충 계획을 보고받았다.", "○ 청년 일자리 사업의 내년 예산을 늘린다."]),
        ("총무과/회의록/정책 토론회 결과.txt", Txt, 19, vec!["정책 토론회 결과", "○ 주제: 원도심 활성화", "○ 주차 공간 부족과 빈 점포 문제가 제기되었다."]),
        ("총무과/민원 응대 매뉴얼.md", Md, 150, vec!["# 민원 응대 매뉴얼", "## 1. 전화 응대", "- 세 번 울리기 전에 받는다.", "## 2. 방문 응대", "- 민원 내용을 끝까지 듣는다."]),
        ("안전총괄과/겨울철 제설 대책.hwpx", Hwpx, 13, vec!["겨울철 제설 대책", "Ⅰ. 추진 배경", "□ 대설 대비 사전 준비", "Ⅱ. 세부 대책", "□ 제설 자재 확보", "○ 염화칼슘 1,200톤을 비축한다.", "□ 취약 구간 관리", "○ 경사로 38곳에 제설함을 둔다."]),
        ("안전총괄과/재난 안전 대책 본부 운영 지침.txt", Txt, 80, vec!["재난 안전 대책 본부 운영 지침", "제1장 총칙", "제2장 구성 및 운영", "1. 본부장은 시장이 맡는다.", "2. 비상 근무는 3단계로 나눈다."]),
        ("안전총괄과/지진 대피 훈련 결과.html", Html, 17, vec!["지진 대피 훈련 결과", "□ 훈련 일시: 2026. 9. 12.", "□ 참여 인원: 1,820명", "○ 대피 완료 시간은 평균 6분이었다."]),
        ("안전총괄과/폭염 대비 무더위 쉼터 운영.odt", Odt, 100, vec!["폭염 대비 무더위 쉼터 운영", "1. 운영 개요", "○ 경로당 등 무더위 쉼터 140곳을 운영한다.", "2. 운영 시간", "○ 평일 09:00 ~ 18:00"]),
        ("주차과/참고/주차장 설치 기준 해설.txt", Txt, 300, vec!["주차장 설치 기준 해설", "1. 부설 주차장 설치 기준", "○ 시설면적 150㎡당 1대를 설치한다.", "2. 공영주차장 설치 기준", "○ 도시계획시설로 결정한 뒤 설치한다."]),
        ("주차과/참고/스마트 주차 안내 시스템 도입 검토.md", Md, 55, vec!["# 스마트 주차 안내 시스템 도입 검토", "## 1. 검토 배경", "공영주차장 빈자리 정보를 실시간으로 안내한다.", "## 2. 기대 효과", "- 주차장을 찾는 시간이 줄어든다."]),
        ("복지과/청년 정책 협의체 회의 결과.txt", Txt, 21, vec!["청년 정책 협의체 회의 결과", "○ 청년 일자리 지원 사업 확대를 건의했다.", "○ 청년 월세 지원 홍보를 강화한다."]),
        ("도로과/도로 정비 예산 집행 현황.txt", Txt, 4, vec!["도로 정비 예산 집행 현황", "○ 도로 정비 예산 85억 원 중 61억 원을 집행했다.", "○ 집행률은 71.8%이다."]),
        ("하천과/참고/하천 관리 업무 매뉴얼.md", Md, 400, vec!["# 하천 관리 업무 매뉴얼", "## 1. 하천 점용 허가", "- 하천 점용 허가는 관리청이 한다.", "## 2. 하천 정비", "- 하천 정비 기본 계획에 따른다."]),
        ("문화관광과/관광객 만족도 조사 결과.csv", Txt, 24, vec!["항목,만족도", "숙박,72", "음식,81", "주차장,58"]),
    ]
}

fn bytes_of(kind: &Kind, paras: &[&str]) -> Vec<u8> {
    match kind {
        Kind::Txt | Kind::Md => paras.join("\n").into_bytes(),
        Kind::Hwpx => common::hwpx(&[common::section(&paras.iter().map(|t| common::p(t)).collect::<String>())]),
        Kind::Rtf => common::rtf_paras(paras),
        Kind::Html => common::html_paras(paras),
        Kind::Odt => common::odt(&paras.iter().map(|t| common::odt_p(t)).collect::<String>(), ""),
    }
}

/// 질의, 기대 결과(앞에서부터 이 순서), 나오면 안 되는 이름. 기대 항목 `단:이름~글` 은 그 줄의 미리보기 문장이 `글` 을
/// 품어야 한다(파일명 단 줄도 문서 안에서 맞은 문장을 보여야 함, MONGSPLIT5).
///
/// 순위의 기대(사용자 관점): 폴더·파일 이름에 맞으면 맨 앞(이름 단 안에서는 낱말 첫머리 일치 → 이름 순), 그다음 제목·
/// 항목(□○-*)에 맞은 문서(위계가 높은 것 → 최근 고친 것), 그다음 일반 본문 문장. 같은 문서는 한 번만, 가장 높은 단에.
const EVAL: &[(&str, &[&str], &[&str])] = &[
    // 이름 + 내용: 이름 단의 줄이 문서 안 일치 문장(제목이 아닌 것)을 미리보기로 보인다.
    ("공영주차장 확충", &["N:공영주차장 확충 계획.hwpx~33개소", "H:간부 회의 결과.odt~공영주차장 확충"], &[]),
    ("회의록", &["N:회의록", "N:회의록"], &[]),
    // 같은 수준 제목은 최근 고친 문서부터, 장(1) 다음 절(2).
    ("추진 배경", &["H:공영주차장 확충 계획.hwpx", "H:2026 청년 일자리 지원 사업 계획.hwpx", "H:2026 도로 정비 계획.hwpx", "H:겨울철 제설 대책.hwpx", "H:청사 에너지 절약 추진 계획.rtf"], &[]),
    // `야간 조명`(표지판 계획)은 `야간 조도` 가 아니다.
    ("야간 조도", &["N:가로등 야간 조도 측정 결과.odt~야간 조도"], &["관광 안내 표지판 정비 계획.txt"]),
    ("예산 집행", &["N:도로 정비 예산 집행 현황.txt", "N:상반기 예산 집행 실적.txt", "H:2026 도로 정비 계획.hwpx~예산 집행 계획", "H:2027 예산 편성 지침.hwpx~예산 집행률"], &[]),
    ("하천 정비", &["N:하천 정비 사업 보고.hwpx", "H:하천 관리 업무 매뉴얼.md"], &[]),
    ("청년 일자리", &["N:2026 청년 일자리 지원 사업 계획.hwpx~청년 일자리 지원금", "H:간부 회의 결과.odt"], &[]),
    ("보도블록", &["N:보도블록 교체 공사 착수 보고.rtf", "H:2026 도로 정비 계획.hwpx~보도블록 교체 12km"], &[]),
    ("마을버스", &["N:마을버스 노선 개편안.hwpx"], &[]),
    ("제설", &["N:겨울철 제설 대책.hwpx~제설 자재", "H:간부 회의 결과.odt~제설 대책"], &[]),
    // 조사가 붙은 질의: 낱말 첫머리 일치(주차장…) 이름이 낱말 안 일치(공영주차장…)보다 앞, 같으면 이름 순.
    ("주차장을", &["N:주차장 설치 기준 해설.txt", "N:주차장 확충 실무 회의 결과.txt", "N:공영주차장 이용 실태 조사.txt", "N:공영주차장 확충 계획.hwpx"], &[]),
    ("33개소", &["H:공영주차장 확충 계획.hwpx~33개소"], &[]),
    ("어린이집 안전 점검", &["N:어린이집 안전 점검 결과.rtf"], &[]),
    ("경로당", &["N:경로당 냉난방비 지원 지침.md~경로당 112곳", "H:폭염 대비 무더위 쉼터 운영.odt~경로당 등"], &[]),
    ("무더위 쉼터", &["N:폭염 대비 무더위 쉼터 운영.odt"], &[]),
    ("지진 대피", &["N:지진 대피 훈련 결과.html"], &[]),
    ("재정 자립도", &["H:재정 공시 자료.html~재정 자립도"], &[]),
    ("노선 개편", &["N:마을버스 노선 개편안.hwpx"], &[]),
    ("빈 점포", &["H:정책 토론회 결과.txt~빈 점포"], &[]),
    ("염화칼슘", &["H:겨울철 제설 대책.hwpx~염화칼슘"], &[]),
    ("과속 방지턱", &["H:교통안전 시설 개선 사업 보고.txt~과속 방지턱"], &[]),
    ("타당성 검토", &["H:2027 예산 편성 지침.hwpx~타당성 검토"], &[]),
    ("주민참여예산", &["N:주민참여예산 제안 사업.md"], &[]),
    ("셔틀버스", &["H:2026 지역 축제 운영 결과.hwpx~셔틀버스"], &[]),
    // 일반 본문 문장(위계 8)만 맞는 질의.
    ("주차구획", &["B:거주자 우선 주차 운영 지침.md~주차구획의 배정"], &[]),
    ("작은도서관", &["B:공공도서관 운영 현황.md~작은도서관 21곳"], &[]),
    ("빈자리 정보", &["B:스마트 주차 안내 시스템 도입 검토.md~빈자리 정보"], &[]),
    // 낱말 일부만 품은 제목(`3. 요금`)보다 낱말을 모두 품은 문장을 미리보기로(문서 순위·단은 그대로 위계 단).
    ("월 요금", &["H:거주자 우선 주차 운영 지침.md~월 요금은 3만 원"], &[]),
    ("만족도", &["N:관광객 만족도 조사 결과.csv"], &[]),
    ("없는낱말조합", &[], &[]),
];

fn tag(r: &Row) -> String {
    let k = match r.match_kinds.first() {
        Some(ResultKind::Names) => "N",
        Some(ResultKind::Hierarchy) => "H",
        _ => "B",
    };
    format!("{k}:{}", r.name)
}

#[test]
fn unified_view_quality_table() {
    let index = tempfile::tempdir().unwrap();
    let docs = tempfile::tempdir().unwrap();
    let d = docs.path();
    let corpus = corpus();
    assert!(corpus.len() >= 40);
    assert!(EVAL.len() >= 30);
    let now = SystemTime::now();
    for (rel, kind, days, paras) in &corpus {
        let p = d.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes_of(kind, paras)).unwrap();
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(now - Duration::from_secs(days * 86_400)).unwrap();
    }
    let sid = kfind::pipe::current_sid().unwrap();
    let pipe = format!(r"\\.\pipe\mongsplit5-quality-{}", std::process::id());
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let service = {
        let (pipe, root, docs) = (pipe.clone(), index.path().to_path_buf(), d.to_string_lossy().into_owned());
        std::thread::spawn(move || {
            tokio::runtime::Runtime::new().unwrap().block_on(kfind::pipe::run_user_with_content(&pipe, root, stopped, vec![docs.clone()], Some(vec![docs])))
        })
    };
    let dir = index.path().join(&sid);
    let t = Instant::now();
    let mut backend = loop {
        assert!(t.elapsed() < Duration::from_secs(120), "service did not index the synthetic folder");
        std::thread::sleep(Duration::from_millis(100));
        let Ok(mut b) = Backend::open_readonly(&dir) else { continue };
        // 마지막 문서까지 본문 색인에 들어왔는가.
        // 일꾼은 최근 고친 문서부터 읽으므로 가장 오래된 두 문서의 본문을 본다.
        let body = b.search("관리청이", false).map(|r| r.len()).unwrap_or(0) + b.search("시설면적", false).map(|r| r.len()).unwrap_or(0);
        let names = unified::fetch_names(&pipe, "회의록", None, None, None, "relevance", 20, true).map(|r| r.len()).unwrap_or(0);
        if body >= 2 && names >= 2 {
            break b;
        }
    };
    // 일꾼이 남은 문서를 마치도록 잠깐 더 기다린다(검색마다 읽는 쪽이 새 세대를 다시 연다).
    std::thread::sleep(Duration::from_secs(3));
    let print = std::env::var_os("UNIFIED_EVAL_PRINT").is_some();
    let mut failures = Vec::new();
    let mut passed = 0;
    for (query, want, banned) in EVAL {
        let names = |top: usize| unified::fetch_names(&pipe, query, None, None, None, "relevance", top, true);
        let fetch = |kind: ResultKind, top: usize, backend: &mut Backend| -> Result<Answer, String> {
            if kind == ResultKind::Names {
                Ok(Answer { rows: names(top)?, terms: unified::query_terms(query), groups: kfind_core::split_semicolon_groups(query), ..Answer::default() })
            } else {
                let mode = ktm::tm_state::MatchMode::AllTerms;
                let hierarchy = kind == ResultKind::Hierarchy;
                if top == 0 {
                    backend.search_snapshot(query, hierarchy, None, None, None, mode, None, false)
                } else {
                    backend.search_with_scope_ext_limit(query, hierarchy, None, None, None, mode, top, None)
                }
            }
        };
        let session = {
            let b = &mut backend;
            unified::collect_with(80, &AtomicBool::new(false), true, |kind, top| fetch(kind, top, b), |_| {}).unwrap()
        };
        let page = session.page(unified::Cursor::default(), 80).unwrap();
        let mut rows = page.answer.rows;
        backend.fill_snippets(&mut rows, &page.answer.terms);
        let got: Vec<String> = rows.iter().map(tag).collect();
        if print {
            println!("\n## {query}");
            for r in &rows {
                println!("  {} | lv {} | {} | {}", tag(r), r.level, r.location, r.snippet.replace('\n', " "));
            }
        }
        let mut why = Vec::new();
        let want_tags: Vec<&str> = want.iter().map(|w| w.split('~').next().unwrap()).collect();
        if got.len() < want.len() || got[..want.len()] != want_tags[..] {
            why.push(format!("앞 결과 {:?}, 기대 {:?}", &got[..got.len().min(want.len() + 2)], want_tags));
        } else {
            for (w, r) in want.iter().zip(&rows) {
                if let Some((_, text)) = w.split_once('~') {
                    if !r.snippet.contains(text) {
                        why.push(format!("{} 미리보기에 {text:?} 없음: {:?}", tag(r), r.snippet));
                    }
                }
            }
        }
        if want.is_empty() && !rows.is_empty() {
            why.push(format!("결과가 없어야 함: {got:?}"));
        }
        let mut paths: Vec<String> = rows.iter().map(|r| unified::path_key(&r.path)).collect();
        paths.sort();
        let before = paths.len();
        paths.dedup();
        if paths.len() != before {
            why.push("같은 문서가 두 번 나옴".into());
        }
        let terms: Vec<String> = unified::query_terms(query).iter().map(|t| kfind_core::fold(t)).collect();
        // 파일명 단 줄도 미리보기가 있으면(내용 근거를 합친 줄) 같은 규칙.
        for r in rows.iter().filter(|r| r.match_kinds.first() != Some(&ResultKind::Names) || !r.snippet.is_empty()) {
            let s = kfind_core::fold(&r.snippet);
            if r.snippet.trim().is_empty() || !terms.iter().any(|t| s.contains(t.as_str()) || t.chars().count() >= 3 && s.contains(&t.chars().take(t.chars().count() - 1).collect::<String>())) {
                why.push(format!("미리보기 문장이 질의 낱말을 품지 않음: {} {:?}", tag(r), r.snippet));
            }
        }
        for b in *banned {
            if rows.iter().any(|r| r.name == *b) {
                why.push(format!("나오면 안 되는 {b}"));
            }
        }
        if why.is_empty() {
            passed += 1;
        } else {
            failures.push(format!("{query}: {}", why.join("; ")));
        }
    }
    println!("통합 보기 평가: 질의 {}개 중 {passed}개 통과, 문서 {}개", EVAL.len(), corpus.len());
    drop(backend);
    stop.send(true).unwrap();
    service.join().unwrap().unwrap();
    assert!(failures.is_empty(), "평가 실패 {}개:\n{}", failures.len(), failures.join("\n"));
}
