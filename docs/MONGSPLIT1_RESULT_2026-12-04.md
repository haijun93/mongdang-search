# MONGSPLIT1 결과 — 퀵몽땅검색을 독립 앱 '몽땅검색'으로 분리 1단계

날짜: 2026-12-04 ~ 12-05. 범위: 이 저장소(mongdang-search)만 편집. 원본 저장소는 읽거나 고치지 않았다.
푸시·태그·버전 변경·설치·자동 실행 등록 없음. 시험은 합성 자료·임시 폴더·시험용 파이프만 썼다.

## 1. 한 일

### A. 독립 빌드
- 루트 `Cargo.toml` 작업공간(멤버 7개: `ktm`, `ui_theme`, `kfind/core`, `kfind/names`, `kfind/doctext`, `crates/kfind`,
  `crates/ids`), `Cargo.lock` 하나. 크레이트마다 있던 `[workspace]`·`[profile]`·`Cargo.lock` 을 없앴다.
  잠금 판은 가져온 잠금 파일들과 **같은 판**(새로 더한 크레이트만 추가)임을 비교로 확인.
- 프로필은 뿌리로 모음: release `opt-level=3, lto, codegen-units=1, panic=unwind, strip`, test `opt-level=2`.
- 빠져 있던 외부 경로 참조 3개(`docs/search_abbreviations.tsv` — 라이브러리가 `include_str!`, `tests/fixtures/query_expand_cases.json`,
  `tests/fixtures/name_query_cases.json`)를 이 저장소에서 **새로 만들었다**(원본 파일은 읽지 않음, §3).
- 범위 밖이고 원본 스크립트에 기대던 `kfind/annual`(업무 연보: HWPX·XLSX 보고서 생성, Python 검증기 호출)과
  `kfind/engine-bench`(원본 `benchmark_is1.py`·`docfit_core` 를 부르는 비교 시제품)를 뺐다.
- `.gitignore`, `.gitattributes`(글 파일 LF 고정: 저장소 안 내용은 원래 모두 LF 였다), `THIRD_PARTY_NOTICES.md`(루트 LICENSE 가
  가리키던 파일, 외부 크레이트 69개 목록).

### B. 독립 식별자
`crates/ids`(`mongdang-ids`) 한 곳에 모으고 앱·서비스·테마 부품이 모두 이것을 쓴다.

| 항목 | 예전(원본과 같음) | 지금 |
|---|---|---|
| 앱 이름(창 제목·트레이·알림·`--status`) | 퀵몽땅검색 | 몽땅검색 |
| 창 클래스 | `HwpAutoDocFit.MongttangSearch` | `MongdangSearch.Window` |
| 자동 실행 값(HKCU Run) | `HwpAutoDocFit.MongttangSearch` | `MongdangSearch` |
| 설정 폴더 | `%LOCALAPPDATA%\HwpAutoDocFit\ktm` | `%LOCALAPPDATA%\MongdangSearch\ktm` |
| 색인 폴더 | `…\HwpAutoDocFit\index\<SID>` | `…\MongdangSearch\index\<SID>` |
| 서비스 이름·표시 이름 | `HwpAutoDocFit.Index`, `HwpAutoDocFit 색인 서비스` | `MongdangSearch.Index`, `몽땅검색 색인 서비스` |
| 파이프 | `\\.\pipe\HwpAutoDocFit.Index` | `\\.\pipe\MongdangSearch.Index` |
| 테마 방송 메시지 | `DocFitThemeChanged` | `MongdangSearchThemeChanged` |
| 로그 폴더 | `…\HwpAutoDocFit\logs` | `…\MongdangSearch\logs` |
| 내보내기 파일 | `퀵몽땅검색_결과_…` | `몽땅검색_결과_…` |

간섭 시험(수정 전 실패 확인):
- `ktm/tests/independent_identity.rs::original_window_is_not_mistaken_for_ours`: 시험 프로세스 안에 원본 창 클래스 이름의
  가짜 창을 만들고 `ktm --status`(읽기 전용, 임시 자료 폴더)를 실행. **수정 전**: 이 PC 에서 실제로 떠 있던 원본 퀵몽땅검색
  창을 자기 창으로 읽어 `running:true` 와 원본의 pid 를 냈고, 원본의 자동 실행 값을 자기 것으로 읽었다(실패).
  **수정 뒤**: 원본 창·자동 실행 값을 읽지 않음(통과). 예전 이름이면 `--quit`·설치가 원본 창을 끄려 했을 것이다.
- `kfind` `identity_tests::service_identity_is_independent`: 수정 전 실패, 뒤 통과.
- `mongdang-ids` 단위 시험: 모든 자기 이름이 원본 이름과 같거나 원본 이름을 품지 않음.

### C. 원본 연동은 선택
`ktm/src/link.rs`: 독립 모드(기본) / 연동 모드(`--link-docfit` 또는 설정 `"link_docfit": true`).
연동일 때만 원본 파이프·원본 색인 폴더·원본 문단 표(`timeline-content.sqlite`, 미리보기 원문)·원본 앱 테마를 **읽는다**.
`--search-host`(원본 앱이 자기 화면에 띄우는 JSONL 호스트)는 원본 앱만 부르므로 늘 연동. 옛 형식 색인 다시 만들기 요청도
모드의 파이프로 보낸다(`Backend::open_with_pipe`).

### D. 본문·위계 색인 Rust 독자 구현
- 설계: `docs/ARCHITECTURE.md` §4(형식 우선순위·크레이트 후보와 라이선스, 위계 규칙, 색인 형식·증분·즉시 반영·메모리 예산,
  단계 계획).
- 최소 구현 `kfind/doctext`(`kfind-doctext`): HWPX(zip + OWPML XML 흘려 읽기) → 문단 `{p, lv, t}`(색인 서비스 `ingest` 와 같은 꼴),
  위계 규칙 `level_of`(0 제목 ~ 7 `*`, 8 본문·표 칸), 자원 상한(섹션 64MB·합 256MB·문단 100만, 실제 풀린 양도 자름),
  `add_to_index`(kfind-core `Writer`).
- 증명 시험(합성 HWPX 2개): `kfind/doctext/tests/hwpx.rs`(문단·위계 14줄 전부, 두 섹션, XML 특수 문자, 깨진 입력, kfind-core 색인에서
  위계 1·0·8 로 찾음), `ktm/tests/doctext_hwpx.rs`(앱의 `ktm::backend::Backend` 로 문서 이름과 위계 1·0·8·4·8 확인).
- 압축 풀기는 flate2 `rust_backend`(miniz_oxide)로 정했다. zip 기본 `deflate` 기능이 끌어오는 `zlib-rs` 는 Zlib 단독
  라이선스라 허용 목록(MIT·Apache-2.0·Unicode-3.0) 밖이다.

### E. 측정 기준표
`docs/GOALS.md`. 주요 현재 값(합성 자료, release):

| 지표 | 값 |
|---|---|
| 파일명 첫 결과(3,343,334개) | p50 12.2 ~ 58.7ms(보통 낱말 8종), `보고*` 106.1ms, 초성 172 ~ 201ms |
| 본문 첫 결과(30,000문서·240,000문장) | p50 0.03 ~ 5.74ms |
| 파일명 색인 메모리 | 작업 집합 271MB(힙 항목당 83.0바이트), 첫 변경 적용 148.7ms |
| 본문 갱신(문서 1개 넣기+커밋) | 163 ~ 188ms, 배경 합치기 2.3 ~ 3.1s |
| 색인 서비스 유휴(빈 색인, 60초) | CPU 0.0ms(0%), 작업 집합 7.9MB, 전용 1.3MB |
| 새 파일 반영(사용자 모드 감시) | 314 ~ 331ms(만들기 3회), 크기·이름·지우기 310 ~ 342ms |
| 실행 파일 | ktm.exe 2.67MB, kfind.exe 2.59MB |
| Everything 비교·결과 일치도·한국어 적중률·앱 창 유휴 | 못 잼(빈칸) |

### F. 저장소 기본 문서
`README.md`(원칙 다섯 가지를 맨 앞에, 기능·구성·빌드·시험), `docs/ARCHITECTURE.md`, `docs/GOALS.md`, 이 문서, `LICENSE` 확인(§5).

## 2. 시험 숫자

격리 환경: `DOCFIT_FORBID_REAL_DATA=1`, 가짜 `USERPROFILE`·`HOME`·`LOCALAPPDATA`·`APPDATA`(임시 폴더), `OneDrive`·`OneDriveConsumer`
변수 제거, `CARGO_HOME`·`RUSTUP_HOME` 은 원래 값, `CARGO_TARGET_DIR=E:/cargo-target/MONGSPLIT1`.

- `cargo build --release --workspace`: 성공(7분 56초), 측정 예제 3개 추가 빌드 3분 5초.
- `cargo test --workspace`(마지막 전체 실행): **시험 대상 73개, 통과 677, 실패 0, 무시 4**(무시는 원래부터 `#[ignore]` 측정용),
  12분 35초.
  - 그 전 전체 실행(doctext 제외)에서 실패 1건: 새 `mongdang-ids` 시험이 폴더 이름과 Run 값 이름이 같은 것까지 막아서
    고침(서로 다른 이름 공간이라 같아도 됨, 같은 이름 공간 이름끼리만 검사).
- 새 시험: `mongdang-ids` 2, `ktm` `link` 단위 1, `ktm/tests/independent_identity.rs` 3, `kfind` `identity_tests` 1,
  `kfind-doctext` 단위 1 + 통합 3, `ktm/tests/doctext_hwpx.rs` 1. 기존 시험은 이름 바꾸기에 맞춘 기대 글(퀵몽땅검색 → 몽땅검색,
  시험용 경로 문자열)만 바꿨고 약화하지 않았다. 버전 번호를 시험에 고정하지 않았다.

## 3. 원본과 갈라진 점

1. 식별자 전부(§1 B 표). 원본 앱과 같은 PC 에서 서로를 보지 않는다.
2. 기본은 독립 모드: 원본 문단 표·원본 앱 테마·원본 파이프를 쓰지 않는다(연동 모드에서만). `--search-host` 기본값은 연동.
3. 테마 방송 이름이 달라 원본 앱의 다른 도구(테마 변경 방송)와 더 이상 함께 바뀌지 않는다.
4. 설정 파일에 `link_docfit`(기본 false) 추가.
5. `ktm::paths::index_under`·`default_index` 가 모드를 받는다. `Backend::open_with_pipe` 추가.
6. 내장 약어 사전 `docs/search_abbreviations.tsv` 를 새로 썼다(공개된 부처·기관·위원회·법령 약칭 112개).
   **원본 사전과 내용이 다르다** → 약어 넓히기 결과가 원본 앱과 다를 수 있다.
7. 공용 사례표 2개(`tests/fixtures/*.json`)를 같은 형식으로 새로 만들었다(합성 이름, 기대값은 현재 Rust 엔진 결과를 검토해
   고정). 원본 앱(Python '이름 찾기')과의 공용 대조 역할은 이 저장소에서 사라졌다.
8. `kfind/annual`, `kfind/engine-bench` 제거.
9. 새 크레이트 `kfind-doctext`(Rust 본문·위계 추출), `mongdang-ids`.
10. 작업공간·단일 잠금 파일·뿌리 프로필. 줄 끝 LF 고정.

## 4. 남은 문제

1. **라이선스**: 루트 `LICENSE` 는 앱(`ktm/`)을 MIT 로 두지만 `ktm/LICENSE`·`ktm/Cargo.toml` 은 PolyForm Strict 를 가리킨다.
   PolyForm Strict 는 다른 사람의 수정·재배포를 막으므로 공개 저장소의 뜻(소스 공개형)과 맞는지 저작권자 결정이 필요하다.
   `LICENSE`·`kfind/LICENSE`·일부 소스 머리에 저작권자 실명·소속이 원본 형식 그대로 있다(지시대로 유지, 공개 전 확인 권장).
   새 `kfind/doctext` 는 `kfind/` 폴더 규칙에 맞춰 PolyForm(`../LICENSE`), `crates/ids` 는 MIT 로 두었다.
2. 전역 단축키 기본값 `Ctrl+Alt+Space` 가 원본과 같다. 둘 다 켜면 나중 쪽이 단축키 등록 실패를 알린다.
3. 실행 파일 이름이 원본과 같다(`ktm.exe`, `kfind.exe`). 기능 충돌은 없지만 작업 관리자에서 헷갈린다. 이 PC 에는 원본
   `kfind.exe` 서비스(세션 0)가 돌고 있었고 측정 중 건드리지 않았다.
4. 위계 규칙이 원본(Python)과 같은지 검증하지 못했다(원본 규칙 코드가 이 저장소에 없음). 연동 모드 대조 시험이 필요하다.
5. `kfind-doctext` 는 아직 색인 서비스에 연결하지 않았다(폴더 감시 → 추출 → 색인은 2단계). 독립 모드에서는 지금 본문·위계
   색인을 채우는 경로가 없다(파일명 검색은 독립으로 된다).
6. 측정 빈칸: Everything 비교·결과 일치도(실제 드라이브 필요), 한국어 적중률(원본의 합성 말뭉치 생성기 없음), 앱 창 유휴 CPU.
   초성 질의 172 ~ 201ms 는 개선 대상.
7. 가져온 소스의 주석 몇 곳에 원본 앱 모듈 이름(`docfit_core` 등)이 남아 있다(동작 무관).
8. 시험 격리 환경 변수 이름은 원본과 같은 `DOCFIT_FORBID_REAL_DATA` 를 유지했다(공용 시험 도구 호환).

## 5. 2단계 카드 제안

- **MONGSPLIT2-CONTENT**: 색인 서비스 안 본문 일꾼(변경 알림 → 대기열 → `kfind-doctext` → kfind-core, 500ms 묶음, 잠금 파일
  재시도, 낮은 우선순위), HWPX 개요 수준(`header.xml` 문단 모양) 위계, DOCX·TXT·MD. 완료 기준: 합성 문서 저장 → 1초 안 본문
  검색, 유휴 CPU 0%, 메모리 예산 측정.
- **MONGSPLIT2-PARITY**: 연동 모드로 같은 합성 문서를 원본 앱과 몽땅검색이 각각 색인해 `(p, lv)`·검색 결과 대조(원본 규칙과
  차이 목록), 원본 약어 사전과의 차이 결정.
- **MONGSPLIT2-IDENTITY**: 실행 파일 이름(`mongdang.exe`·`mongdang-index.exe` 등)과 기본 단축키 결정, 라이선스 정리(§4-1).
- **MONGSPLIT2-BENCH**: Everything 비교(동의한 측정 PC 또는 합성 볼륨 VHD), 초성 질의 최적화, 앱 창 유휴 CPU 측정.
- **MONGSPLIT3**: HWP 5.0(OLE)·PDF 추출.
