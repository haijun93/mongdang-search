# 몽땅검색 구조와 본문·위계 색인 설계

작성: MONGSPLIT1(2026-12-04). 원칙(README 첫 부분)을 모든 결정의 기준으로 삼는다:
① Rust·최고 속도 ② 최저 리소스 ③ Everything 보다 우수 ④ 파일명·폴더명·본문·위계를 한 번에 실시간 ⑤ 독립 실행(원본 연동은 선택).

## 1. 프로세스와 크레이트

```
 ktm.exe (앱, 사용자 세션)                      kfind.exe (색인 서비스: Windows 서비스 또는 --user)
 ┌──────────────────────────────┐  파이프      ┌────────────────────────────────────────────┐
 │ 검색 창·트레이·단축키         │ ───────────▶ │ names_query / names_suggest / query / ingest │
 │ 통합 검색(파일명·위계·본문)   │  \\.\pipe\   │ kfind-names: MFT·USN·폴더 감시 → names.seg   │
 │ 본문 색인 직접 읽기(mmap) ◀───┼── 색인 폴더 ─┤ kfind-core : 문장 색인 쓰기·합치기           │
 └──────────────────────────────┘ MongdangSearch└────────────────────────────────────────────┘
        ▲ kfind-core(읽기)                .Index         ▲ (2단계) kfind-doctext: 문서 → 문단·위계
```

- 파일명·폴더명: 색인 서비스가 들고 있고, 앱은 파이프로 묻는다(`names_query`).
- 본문·위계: 색인 서비스가 `%ProgramData%\MongdangSearch\index\<SID>`(서비스) 또는
  `%LOCALAPPDATA%\MongdangSearch\index\<SID>`(사용자 모드)에 kfind-core 색인을 쓰고, 앱은 같은 폴더를 메모리 매핑으로
  직접 읽는다(파이프 왕복 없음 → 첫 결과가 빠르다).
- 파이프 규약: 길이(u32 little endian) + UTF-8 JSON. 접속한 프로세스 토큰의 SID 로만 사용자 색인을 고른다.

| 크레이트 | 라이선스 | 비고 |
|---|---|---|
| `ktm` | 정리 필요(§7) | 앱 |
| `kfind`(crates/kfind) | PolyForm Strict 1.0.0 + 출처 표시 | 색인 서비스 |
| `kfind-core`, `kfind-names`, `kfind-doctext` | PolyForm Strict 1.0.0 + 출처 표시(`kfind/` 폴더 규칙) | 엔진 |
| `ui_theme`, `mongdang-ids` | MIT | 공용 부품 |

## 2. 독립 식별자

모든 이름은 `crates/ids`(`mongdang-ids`) 한 곳에 있고, 원본 앱 이름과 겹치거나 품지 않는지 시험한다
(`mongdang-ids` 단위 시험, `ktm/tests/independent_identity.rs`, `kfind` 의 `identity_tests`).

| 항목 | 몽땅검색 | 원본(연동 모드에서만 읽음) |
|---|---|---|
| 앱 이름 | 몽땅검색 | 퀵몽땅검색 |
| 자료 폴더 | `MongdangSearch` | `HwpAutoDocFit` |
| 창 클래스 | `MongdangSearch.Window` | `HwpAutoDocFit.MongttangSearch` |
| 자동 실행 값(HKCU Run) | `MongdangSearch` | `HwpAutoDocFit.MongttangSearch` |
| 서비스 이름 | `MongdangSearch.Index` | `HwpAutoDocFit.Index` |
| 파이프 | `\\.\pipe\MongdangSearch.Index` | `\\.\pipe\HwpAutoDocFit.Index` |
| 테마 방송 메시지 | `MongdangSearchThemeChanged` | `DocFitThemeChanged` |
| 내보내기 파일 | `몽땅검색_결과_날짜시각.csv` | `퀵몽땅검색_결과_…` |

같은 PC 에 원본 앱이 떠 있을 때 예전 이름이면 생기던 간섭(시험으로 확인): `ktm --status` 가 원본 창을 자기 창으로
읽고(그래서 `--quit`·설치가 원본 창을 끄려 함), 원본의 자동 실행 값을 자기 것으로 읽었다. 지금은 둘 다 없다.

남은 공유 자원: 전역 단축키 기본값 `Ctrl+Alt+Space` 가 원본과 같다. 둘 다 켜면 나중에 뜬 쪽이 단축키 등록 실패를
알린다(동작은 계속). 기본값 변경은 2단계에서 정한다.

## 3. 원본 연동 모드

| | 독립 모드(기본) | 연동 모드(`--link-docfit` 또는 설정 `link_docfit: true`) |
|---|---|---|
| 색인 서비스 파이프 | 몽땅검색 | 원본 |
| 본문·위계 색인 폴더 | `…\MongdangSearch\index\<SID>` | `…\HwpAutoDocFit\index\<SID>` |
| 미리보기 원문(문단 표) | 없음(색인 문장으로 발췌) | 원본 `kagent\timeline-content.sqlite` 읽기 전용 |
| 화면 테마 | 자기 설정 → Windows | 자기 설정 → 원본 앱 `theme_mode` → Windows |
| `--search-host`(원본 앱 화면용 JSONL 호스트) | — | 늘 연동(원본 앱만 부른다) |

연동은 **읽기만** 한다: 원본 폴더·서비스를 만들거나 지우거나 고치지 않는다. 코드는 `ktm/src/link.rs`.

## 4. 본문·위계 색인의 Rust 독자 구현

지금(원본과 같은 구조)은 본문·위계 색인을 원본 앱(Python)이 문서에서 뽑아 색인 서비스에 `ingest`(문단 `[{p, lv, t}]`)로
보낸다. 독립 앱은 같은 꼴의 문단을 색인 서비스 안에서 Rust 로 만든다(`kfind-doctext`). 색인 쓰기·질의(kfind-core)와
화면은 바꾸지 않는다.

### 4.1 지원 형식 우선순위와 크레이트 후보

허용 라이선스는 기존과 같다: MIT·Apache-2.0·Unicode-3.0(그 밖은 따로 검토).

| 순위 | 형식 | 방법 | 크레이트 후보(라이선스) | 단계 |
|---|---|---|---|---|
| 1 | HWPX | zip + OWPML XML(`Contents/section*.xml` 의 `hp:p`/`hp:t`, 표 `hp:tbl`) | `zip`(MIT), `quick-xml`(MIT) | **1단계 최소 구현 완료** |
| 2 | DOCX | zip + `word/document.xml` 의 `w:p`/`w:t`, 위계는 `w:pStyle`(제목 1~)·`w:outlineLvl` | 같음 | 2단계 |
| 3 | HWP 5.0 | OLE 복합 문서 → `BodyText/Section{N}` 스트림(raw deflate) → 레코드(`HWPTAG_PARA_TEXT`, UTF-16LE·제어 문자) | `cfb`(MIT), `flate2`(MIT/Apache-2.0) + 자체 레코드 해석(한컴 공개 '한글 문서 파일 형식 5.0' 문서 기준) | 3단계 |
| 4 | PDF | 쪽별 글 추출(ToUnicode CMap), 위계는 글자 크기·굵기로 추정 | `lopdf`(MIT), `pdf-extract`(MIT) | 3단계 |
| 5 | TXT·MD·CSV | 인코딩 판정(UTF-8·UTF-16 BOM·CP949), MD 는 `#` 제목 → 위계 | 표준 라이브러리 + CP949 표(`encoding_rs` 는 BSD-3-Clause 가 섞여 검토 필요) | 2단계 |
| 6 | XLSX·PPTX | zip + `sharedStrings`·시트 / `ppt/slides/slide*.xml` 의 `a:t`(제목 자리 → 위계 0·1) | `zip`, `quick-xml`(또는 `calamine` MIT) | 3단계 이후 |

제외: 배포용(암호화) HWP, 암호 걸린 문서, 이미지 속 글(OCR). 못 읽은 문서는 파일명 색인에만 남고, 이유를 상태에 적는다.

### 4.2 위계 규칙

위계 수준 값은 색인 서비스·화면과 같다(0 문서 제목 … 7 `*`, 8 일반 본문, `ktm::backend::unified::BODY_LEVEL`).
kfind 의 위계 코드는 이 값을 **쓰기만** 한다(`Order::Hierarchy`: 위계 오름차순 안정 정렬, `kfind/core/tests/hierarchy_order.rs`).
값을 매기는 원본 규칙은 원본 앱(Python)에 있어 이 저장소에 없으므로, 같은 뜻(0~8)을 지키는 규칙을 새로 정했다
(`kfind_doctext::level_of`, 단위 시험 `level_rules`):

| 값 | 뜻 | 문단 첫머리 |
|---|---|---|
| 0 | 문서 제목 | 표 밖 첫 문단이 아래 어느 것도 아니고 100자 이하 |
| 1 | 장 | `제N장`, `Ⅰ.`~`Ⅻ`, `I.`~`XVIII.`(I·V·X 4자 이하) |
| 2 | 절 | `제N절`, `1.`~`99.`(뒤가 숫자면 아님: `1.5배`) |
| 3 | 항 | `가.`~`하.`, `가)`, `1)`, `(1)` |
| 4 | □ | `□`, `■` |
| 5 | ○ | `○`, `◦`, `●`, `◯`, `ㅇ `(뒤에 공백) |
| 6 | - | `-`, `–`, `―`, `‐`, `−` 뒤에 공백(`-5%` 는 본문) |
| 7 | * | `*`, `※` |
| 8 | 일반 본문 | 나머지, **표 칸은 늘 8** |

2단계에서 더할 것: HWPX `Contents/header.xml` 의 문단 모양 개요 수준(`hh:heading type="OUTLINE" level`)·스타일 이름(제목·개요 N)을
글 첫머리 규칙보다 앞세운다(DOCX 는 `w:outlineLvl`·제목 스타일). 원본 앱과 규칙이 같은지는 연동 모드로 같은 합성 문서를
두 방식으로 색인해 `(p, lv)` 를 비교하는 대조 시험으로 맞춘다(2단계 카드).

### 4.3 색인 형식·증분 갱신·즉시 반영·메모리 예산

- **색인 형식**: 바꾸지 않는다. kfind-core 조각(fst 조각 사전 + roaring 문장 비트맵, `MANIFEST.kfm`, 메모리 매핑)과
  `doctable.jsonl`(문서 ID ↔ 경로·크기·고친 시각). 앱은 지금처럼 같은 폴더를 직접 읽는다.
- **문서 단위 증분**: 문서 열쇠 = 볼륨 + 파일 ID(이름 바꾸기에도 같은 문서). 크기·고친 시각이 바뀐 문서만 다시 뽑아
  `delete_document` + `add_document`. 지운 문서는 `delete_document`(묘비) 뒤 배경 합치기(`MergePolicy`)로 정리.
- **저장 시점 즉시 반영**: 파일명 색인이 이미 받는 변경 알림(서비스: USN 변경 기록, 사용자 모드: `ReadDirectoryChangesW`,
  `kfind/names/src/watch.rs`·`live.rs`)을 본문 대기열에도 넣는다. 확장자로 거르고, 같은 파일의 알림은 500ms 묶음
  (편집기가 임시 파일 → 이름 바꾸기로 저장하므로). 한/글이 잠근 파일은 물러섰다가 다시(최대 30초).
  `~$`·`.tmp`·점 폴더·제외 폴더는 건너뛴다. 커밋은 "대기열이 빔" 또는 2초마다 한 번(작은 조각) → 앱은 `MANIFEST.kfm`
  세대가 바뀌면 다시 연다. 목표: 저장 후 1초 안에 본문 검색에 나옴(측정은 2단계).
- **처음 색인(밀린 작업)**: 일꾼 스레드 1개, `THREAD_MODE_BACKGROUND_BEGIN`(낮은 CPU·입출력 우선순위), 배터리 사용 중이거나
  사용자가 바쁠 때(전경 앱 CPU 높음)는 잠시 멈춤. 최근 고친 문서부터.
- **메모리 예산**(원칙 2): 추출은 섹션 하나씩 흘려 읽고 문단 글만 남긴다(전체 XML·DOM 을 만들지 않음). 문서 하나의
  상한: 압축 안 한 XML 섹션 64MB, 합 256MB, 문단 100만 개(넘으면 거절, 압축 폭탄 방지). 색인에 넣는 글은 `ingest` 와 같은
  64MB 상한. 대기열은 경로만 들고(문서 내용 없음) 상한 10만 건, 넘치면 다음 전체 훑기로 미룬다. 쉴 때는 대기열 기다림
  (이벤트)만 있어 CPU 0%.

### 4.4 1단계 최소 구현(이번 카드)

- `kfind/doctext`: `extract_hwpx(_path)` → `Vec<Para{p, lv, t}>`, `level_of`, `sentences`(색인 서비스 `ingest` 와 같은
  `kfind_core::index_sentences` 나누기), `add_to_index`(kfind-core `Writer` 에 문서 하나).
- 시험(합성 HWPX 2개, 실제 사용자 문서 없음):
  - `kfind/doctext/tests/hwpx.rs`: 제목·장·절·항·□○-* ·본문·표 칸·두 번째 섹션·XML 특수 문자, 문단 번호, 깨진 입력.
  - `ktm/tests/doctext_hwpx.rs`: 뽑은 문단을 kfind-core 색인과 `doctable.jsonl` 로 쓰고, 몽땅검색 화면이 쓰는
    `ktm::backend::Backend` 로 찾아 문서 이름과 위계(1·0·8·4·8)를 확인.
- 아직 서비스에 연결하지 않았다(폴더 감시 → 추출 → 색인은 2단계).

### 4.5 단계별 계획

| 단계 | 내용 | 완료 기준 |
|---|---|---|
| 1(이번) | 독립 빌드·식별자·연동 분리, HWPX 최소 추출, 설계 | 이 문서, 시험 통과 |
| 2 | 서비스 안 본문 일꾼(대기열·증분·즉시 반영), HWPX 스타일 위계, DOCX, TXT·MD, 원본 규칙 대조 시험 | 합성 문서 저장 → 1초 안 검색, 유휴 CPU 0% |
| 3 | HWP 5.0(OLE), PDF | 합성 HWP·PDF 대조 표 |
| 4 | XLSX·PPTX, 위치 정보(쪽·시트·행) | 위치 배지 |

## 5. 시험 격리

시험은 실제 바탕 화면·문서·다운로드를 색인하지 않는다: `DOCFIT_FORBID_REAL_DATA=1`(색인 서비스가 사용자 폴더를 스스로
훑지 않음, 이름은 원본과 공용 규약), 가짜 `USERPROFILE`, OneDrive 변수 제거, 시험용 파이프 이름과 임시 색인 폴더.
설치된 서비스·자동 실행·실행 중인 앱은 건드리지 않는다(독립 식별자 시험도 원본 창은 시험 프로세스 안의 가짜 창으로
흉내 내고 `--status` 만 읽는다).

## 6. 빌드 구성

루트 `Cargo.toml` 작업공간 하나, `Cargo.lock` 하나(가져온 크레이트별 잠금 파일과 같은 판을 그대로 썼다).
release 프로필: `opt-level=3`, `lto`, `codegen-units=1`, `panic="unwind"`(kfind-core 패닉 격리에 필요), `strip`.
test 프로필 `opt-level=2`(큰 사례표 시험 시간).

## 7. 라이선스 정리 필요

- 루트 `LICENSE` 는 "MIT, 단 `kfind/`·`crates/kfind/` 는 PolyForm Strict" 인데 `ktm/LICENSE` 도 PolyForm Strict 본문이다
  (`ktm/Cargo.toml` 의 `license-file`). 앱 크레이트가 어느 쪽인지 저작권자가 정해야 한다.
- 루트 `LICENSE` 가 말하는 `THIRD_PARTY_NOTICES.md` 를 이 저장소에서 새로 만들었다(외부 크레이트 목록).
- PolyForm Strict 는 라이선스 받은 사람의 배포·수정을 막는다. 공개 저장소로 두는 것은 저작권자 본인이므로 가능하지만,
  다른 사람은 포크·수정·재배포를 할 수 없다(소스 공개형). 공개 전에 의도와 맞는지 확인이 필요하다.
