# 몽땅검색 구조와 본문·위계 색인 설계

작성: MONGSPLIT1(2026-12-04), 갱신: MONGSPLIT2(2026-12-05, 본문 일꾼·실시간·독립 이름), MONGSPLIT3(2026-12-05, HWP·PDF·자식 추출·설정 화면·메모리). 원칙(README 첫 부분)을 모든 결정의 기준으로 삼는다:
① Rust·최고 속도 ② 최저 리소스 ③ Everything 보다 우수 ④ 파일명·폴더명·본문·위계를 한 번에 실시간 ⑤ 독립 실행(원본 연동은 선택).

## 1. 프로세스와 크레이트

```
 mongdang.exe (앱, 사용자 세션)                 mongdang-index.exe (색인 서비스: Windows 서비스 또는 --user)
 ┌──────────────────────────────┐  파이프      ┌──────────────────────────────────────────────────┐
 │ 검색 창·트레이·단축키         │ ───────────▶ │ names_query / query / ingest / content_roots·status │
 │ 통합 검색(파일명·위계·본문)   │  \\.\pipe\   │ kfind-names: MFT·USN·폴더 감시 → names.seg         │
 │ 본문 색인 직접 읽기(mmap) ◀───┼── 색인 폴더 ─┤ 본문 일꾼: 등록 폴더 감시 → kfind-doctext → 색인   │
 │ 원문 발췌: 보이는 문서만 다시 │ MongdangSearch│ kfind-core : 문장 색인 쓰기·합치기                 │
 │ 뽑음(kfind-doctext, 독립 모드)│    .Index     └──────────────────────────────────────────────────┘
 └──────────────────────────────┘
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
| 실행 파일(MONGSPLIT2) | `mongdang.exe`(앱), `mongdang-index.exe`(색인 서비스) | `ktm.exe`, `kfind.exe` |
| 기본 전역 단축키(MONGSPLIT2) | `Ctrl+Alt+M`, 실패하면 `Ctrl+Alt+Shift+M` → `Ctrl+Alt+Space` → `Ctrl+Alt+Shift+F12` | `Ctrl+Alt+Space` |

같은 PC 에 원본 앱이 떠 있을 때 예전 이름이면 생기던 간섭(시험으로 확인): `ktm --status` 가 원본 창을 자기 창으로
읽고(그래서 `--quit`·설치가 원본 창을 끄려 함), 원본의 자동 실행 값을 자기 것으로 읽었다. 지금은 둘 다 없다.

단축키(MONGSPLIT2): 기본값이 원본과 다르다. 고른 단축키를 다른 앱(원본 포함)이 이미 쥐고 있으면 대안을 차례로 등록하고
빈 검색 창 상태 줄에 "`Ctrl+Alt+M` 은(는) 다른 앱(원본 퀵몽땅검색 등)이 쓰고 있어 `Ctrl+Alt+Shift+M` 로 엽니다. 설정에서
바꿀 수 있습니다."처럼 알린다(설정 값은 바꾸지 않는다). 모두 실패하면 트레이로 여는 방법과 설정 안내를 보이고 창을 띄운다
(`ktm::tray::choose_hotkey`, 시험 `taken_hotkey_falls_back_with_plain_notice`). 단축키 형식은 `Ctrl`·`Alt`·`Shift`·`Win`
하나 이상 + `A`~`Z`·`0`~`9`·`F1`~`F24`·`Space`.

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
| 1 | HWPX | zip + OWPML XML(`Contents/section*.xml` 의 `hp:p`/`hp:t`, 표 `hp:tbl`), 위계는 `header.xml` 개요 수준 | `zip`(MIT), `quick-xml`(MIT) | **2단계 완료** |
| 2 | DOCX | zip + `word/document.xml` 의 `w:p`/`w:t`, 위계는 `w:pStyle`(Title·제목 N·`styles.xml` 개요 수준)·`w:outlineLvl` | 같음 | **2단계 완료** |
| 3 | HWP 5.0 | OLE 복합 문서 → `BodyText/Section{N}` 스트림(raw deflate) → 레코드(`HWPTAG_PARA_TEXT`, UTF-16LE·제어 문자) | 자체 OLE 읽기(`cfb.rs`) + `flate2` + 자체 레코드 해석 | **3단계 완료**(§4.7) |
| 4 | PDF | 쪽별 글 추출(ToUnicode CMap), 위계는 글자 크기 순위 | 자체 해석기(`pdf.rs`) + `flate2`·`memchr` | **3단계 완료**(§4.7) |
| 5 | TXT·MD·CSV(4단계) | 인코딩 판정(UTF-8·UTF-16 BOM·CP949), MD 는 `#` 제목 → 위계 | 표준 라이브러리 + CP949 는 Windows `MultiByteToWideChar(949)`(`windows-sys` MIT/Apache-2.0, `encoding_rs` 를 쓰지 않음) | **2단계 완료** |
| 6 | XLSX·PPTX | zip + `sharedStrings`·시트(행마다 문단, 위치 `시트 N행`) / `ppt/slides/slide*.xml` 의 `a:t`(제목 자리 → 위계 0·1, 위치 `슬라이드 N`) | `zip`, `quick-xml` | **2단계 완료**(앞당김) |
| 7 | RTF·ODT·HTML·EPUB | 제어어 흘려 읽기 / `content.xml` / 너그러운 토큰 읽기 / container → OPF spine → 장 XHTML | 자체 + `zip`, `quick-xml`, `memchr` | **5단계 완료** |

제외: 배포용(암호화) HWP, 암호 걸린 문서, 이미지 속 글(OCR). 못 읽은 문서는 파일명 색인에만 남고, 이유를 상태에 적는다
(`content_status.skipped[].reason`: "암호가 걸린 문서라 본문을 읽지 않았습니다", "문서 파일이 깨져 있어 읽지 못했습니다",
"문서가 너무 커서 본문을 색인하지 않았습니다(…)", "읽는 데 너무 오래 걸려 건너뛰었습니다", "확장자와 내용이 맞지 않는 문서입니다",
"안전하지 않은 구조의 문서라 읽지 않았습니다". 잠김은 건너뜀이 아니라 다시 시도, 온라인 전용은 개수만 `cloud_only`).

**안전한 읽기(Python `defusedxml` 에 해당, `kfind/doctext/src/xml.rs`·`zipdoc.rs`)**: DTD 가 있으면 거절(외부 개체·개체 폭탄이
들어올 길이 없음), 정의 안 된 개체는 풀지 않고 버림, 요소 중첩 512 상한. zip 은 중앙 디렉터리를 읽기 전에 끝 레코드(zip64 포함)로
항목 수(2만) 확인, 항목마다 머리의 크기와 실제 풀린 양(64MB) 모두 자르고 문서 합(일꾼 128MB) 상한, `..`·절대 경로·드라이브
이름 항목이 있으면 거절(디스크에 풀지 않음). 문서마다 시간 상한 30초, 문단 100만. 암호 OOXML(OLE `D0 CF 11 E0`)·암호 HWPX
(매니페스트 `encryption-data`)는 '암호'. 시험: `kfind/doctext/tests/malicious.rs`(깨진·잘린 zip, 65MB 압축 폭탄, 항목 수 폭탄,
거대 XML 글, 깊은 중첩, XXE·개체 폭탄, 경로 탈출 5종, 암호 문서, 시간 상한).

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

### 4.3 색인 형식·증분 갱신·즉시 반영·메모리 예산(설계, 2단계에서 구현 — 실제 구현은 §4.4)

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

### 4.4 2단계 구현: 색인 서비스 본문 일꾼(MONGSPLIT2, `crates/kfind/src/content.rs`)

- **등록 폴더**: 파이프 `content_roots {roots}`(요청한 사용자 색인으로, 사용자 모드는 서비스를 띄운 사용자만, 서비스 모드는
  그 사용자 프로필 안 폴더만), 시작 인자 `--content-root DIR`(여러 번), 사용자 색인 폴더의 `content_roots.json` 에 저장.
  사용자 모드 첫 시작에 저장된 폴더가 없으면 파일명 색인과 같은 기본 폴더(바탕 화면·문서·다운로드). `DOCFIT_FORBID_REAL_DATA=1`·
  `--index-root`·`--pipe-name`·`--no-auto-names` 이면 기본 폴더를 쓰지 않는다. 상태는 `content_status`.
- **감시**: 파일명 색인과 같은 `kfind_names::watch::Watcher`(`ReadDirectoryChangesW` + 완료 포트)를 등록 폴더에 건다.
  알림 → 경로마다 마지막 알림 + 250ms 뒤 한 번(연속 저장은 하나로, 시험 `scan_then_live_save_modify_rename_delete` 에서 5번
  저장 → 1번 읽기). 이름 바꾸기·폴더 이름 바꾸기·지우기는 그 경로와 아래 문서를 빼고 새 경로를 훑는다. 알림 넘침은 그 뿌리를
  다시 훑기. 감시 불가 뿌리는 30초마다 다시 건다.
- **무시**: `~`·`.` 로 시작하는 이름(`~$` 포함), `.tmp`·`.temp`·`~` 로 끝나는 이름, 점 폴더·`$RECYCLE.BIN`·`node_modules`·
  `AppData` 등, 연결 지점(junction·심볼릭 링크) 폴더(클라우드 자리 표시 폴더는 들어감).
- **잠김**: 공유 위반(32·33) → 0.5·1·2·4·8초 간격으로 다시(30초 넘으면 '건너뜀'). 다음 알림이 오면 다시 읽는다.
- **온라인 전용**: 속성 `OFFLINE`·`RECALL_ON_OPEN`·`RECALL_ON_DATA_ACCESS` 이면 열지 않는다(개수만). 열 때도
  `FILE_FLAG_OPEN_NO_RECALL`.
- **증분 시작**: 시작·등록 때 폴더를 훑어 문서 표의 (크기, 수정 시각)과 다르거나 없는 문서만 최근 것부터 읽고, 사라진 문서는
  뺀다. 같은 크기·시각으로 '건너뜀' 기록이 있는 문서는 다시 읽지 않는다(`content_skipped.json`).
- **우선순위·배터리**: 일꾼 스레드는 보통보다 낮게(`THREAD_PRIORITY_BELOW_NORMAL`), 밀린 작업(훑기·묶음 읽기) 동안만
  `THREAD_MODE_BACKGROUND_BEGIN`(배경 모드는 입출력이 많으면 몇 초씩 밀려 즉시 반영에 쓰지 않는다). 배터리 절약 모드
  (`SYSTEM_POWER_STATUS.SystemStatusFlag`)이면 밀린 작업을 멈춘다(상태 `paused`, 30초마다 다시 확인). 저장한 파일 하나의
  즉시 반영은 계속한다. 즉시 반영 알림이 오면 밀린 작업 묶음(최대 400문서·2초)을 끊는다.
- **커밋**: 묶음마다 한 번. 즉시 반영(16문서 이하)은 합치기를 미루고, 주제표(`topics.bin`) 저장도 미룬다(kfind-core
  `Writer::set_defer_topics`). 마지막 쓰기 5초 뒤 한 번: 합치기, 주제표 저장, 쓰기 쪽·열어 둔 읽기 쪽 닫기, 힙 정리
  (`HeapCompact`)·작업 집합 줄이기. 그 뒤에는 감시 대기뿐이라 CPU 0%.
- **깨진 색인**: 시작·등록·쓰기 실패 때 목록(`MANIFEST.kfm`)·조각·문서 표가 깨졌으면(`Corrupt`, 조각 없음) 문서 표를 지우고
  `Writer::create` 로 빈 색인을 만든 뒤 등록 폴더를 다시 훑어 채운다(시험: 목록 파일 한 바이트를 망가뜨림 → 19문서 다시 채움).
- **문서 열쇠**: `fs:` + 소문자 경로(앱 `ingest` 문서와 섞이지 않음). 위계 출처 `rs`, 범위 `tm`, 순위 날짜 = 수정 시각.
- **읽는 쪽 reload**: 주제표 파일이 그대로면 다시 읽지 않는다(kfind-core `Index::reload`, 3만 문서에서 약 600ms → 수 ms).
- **화면**: 독립 모드는 원본 문단 표가 없으므로 결과 중 **보이는 문서만** 원본 파일에서 다시 뽑아(`ktm::backend::LocalDocs`,
  최근 8문서 기억, 온라인 전용은 열지 않음) 일치 문장 발췌와 위치(`문단 N · 위계 L`, XLSX `시트 N행`, PPTX `슬라이드 N`)를
  보인다. 색인에 원문을 따로 저장하지 않아 디스크·상주 메모리가 늘지 않는다. 시험 `ktm/tests/independent_unified.rs`
  (시험용 파이프의 색인 서비스 + 통합 보기: 폴더 → 파일명 → 위계 → 본문, 본문 문장·`예산 2행`).
- **측정**(합성 HWPX, `docs/GOALS.md`): 3만 문서 처음 색인 37.6초, 저장 → 검색 p50 0.40초, 본문 질의 서비스 안 2ms 이하,
  쉴 때 CPU 0%·작업 집합 1MB.

### 4.4.1 1단계 최소 구현(MONGSPLIT1)

- `kfind/doctext`: `extract_hwpx(_path)` → `Vec<Para{p, lv, t}>`, `level_of`, `sentences`(색인 서비스 `ingest` 와 같은
  `kfind_core::index_sentences` 나누기), `add_to_index`(kfind-core `Writer` 에 문서 하나).
- 시험(합성 HWPX 2개, 실제 사용자 문서 없음):
  - `kfind/doctext/tests/hwpx.rs`: 제목·장·절·항·□○-* ·본문·표 칸·두 번째 섹션·XML 특수 문자, 문단 번호, 깨진 입력.
  - `ktm/tests/doctext_hwpx.rs`: 뽑은 문단을 kfind-core 색인과 `doctable.jsonl` 로 쓰고, 몽땅검색 화면이 쓰는
    `ktm::backend::Backend` 로 찾아 문서 이름과 위계(1·0·8·4·8)를 확인.
- (2단계에서 서비스에 연결했다: §4.4.)

### 4.5 단계별 계획

| 단계 | 내용 | 완료 기준 |
|---|---|---|
| 1(완료) | 독립 빌드·식별자·연동 분리, HWPX 최소 추출, 설계 | 이 문서, 시험 통과 |
| 2(완료, MONGSPLIT2) | 서비스 안 본문 일꾼(감시·증분·즉시 반영·잠김·온라인 전용), HWPX 개요 위계, DOCX, TXT·MD, XLSX·PPTX(위치 포함), 안전한 zip·XML | 저장 → 검색 0.40초(3만), 유휴 CPU 0% — **달성**. 원본 규칙 대조 시험은 남음 |
| 3(완료, MONGSPLIT3) | HWP 5.0(OLE), PDF, 자식 추출, 설정 화면, 메모리, 위계 사례표 | 합성 HWP·PDF 시험, 쉴 때 전용 11MB·쉰 뒤 첫 저장 0.4초 — **달성**. 원본 규칙 대조·CSV 는 남음 |
| 4(완료, MONGSPLIT4) | CSV, HWP 쪽 위치, Everything 실측 비교(폴더 색인 방식) | MONGSPLIT4 결과 |
| 5(완료, MONGSPLIT5) | 파일명 메모리(경로 표)·새 파일 첫 반영, 주제표 일지, RTF·ODT·HTML·EPUB, 통합 보기 평가표, NTFS 합성 시험, 설치 보강 | MONGSPLIT5 결과 §6 |

### 4.6 3단계 설계 갱신: HWP 5.0·PDF(MONGSPLIT2 에서 설계만)

공통: 2단계와 같은 `Limits`(크기·시간·문단 수)와 쉬운 이유 글, 같은 `Para{p, lv, t, loc}` 꼴. 복잡한 이진 형식이라 해석기
결함이 서비스 전체를 멈추지 않도록, **추출을 자식 프로세스로 분리**하는 것을 함께 넣는다: `mongdang-index.exe --extract`
(표준 입력으로 경로, 표준 출력으로 문단 JSON, 작업 개체 Job Object 로 메모리 256MB·CPU 시간 30초 제한, 낮은 무결성 수준).
HWPX·OOXML 도 같은 경로를 쓸 수 있게 하되, 첫 단계는 HWP·PDF 만.

- **HWP 5.0**(한컴 공개 '한글 문서 파일 형식 5.0' 기준): `cfb`(MIT)로 OLE 복합 문서를 연다(디렉터리 항목 수·스트림 크기 상한).
  `FileHeader` 의 속성 비트: 암호(비트 1) → '암호', 배포용(비트 2, 본문이 `ViewText` 에 암호화) → '암호', 압축(비트 0) →
  `BodyText/Section{N}` 을 `flate2` raw inflate(실제 풀린 양 64MB 상한). 레코드(태그 10비트·수준 10비트·크기 12비트, 확장 크기)를
  흘려 읽어 `HWPTAG_PARA_HEADER`(문단 모양 ID) → `HWPTAG_PARA_TEXT`(UTF-16LE, 제어 문자: 1~31 중 확장 제어는 8 WCHAR 건너뜀,
  탭·줄바꿈은 빈칸)로 문단을 만든다. 표(`tbl ` 컨트롤) 안 문단은 8. 위계는 `DocInfo` 의 `HWPTAG_PARA_SHAPE` 머리 종류(개요)와
  수준을 글 첫머리 규칙보다 앞세운다(HWPX 와 같은 규칙). 레코드 수·중첩·크기가 맞지 않으면 '깨짐'.
- **PDF**: `lopdf`(MIT)로 연다. 상한: 개체 수 20만, 스트림 하나 풀린 양 64MB(Flate 폭탄), 쪽 2만, 참조 따라가기 깊이 64(순환 끊기).
  `/Encrypt` 가 있으면 '암호'. 쪽마다 내용 스트림의 `Tj`·`TJ`·`'`·`"` 를 `ToUnicode` CMap 으로 글자로 바꾸고, 같은 줄(기준선 y)끼리
  묶어 문단을 만든다. 위계는 그 문서 안 글자 크기 순위(가장 큰 크기 → 1, 다음 → 2, 본문 크기 → 8)와 굵게(글꼴 이름 `Bold`)로
  추정하고, 글 첫머리 규칙이 있으면 그것을 따른다. 위치 `N쪽`(화면 배지는 `compute_location_badge` 가 이미 읽는다).
  글이 없는 쪽(스캔 이미지)은 '이미지 문서(글 없음)'로 건너뛴다(OCR 은 하지 않음).
- **라이선스**: `cfb`(MIT), `lopdf`(MIT), 그 의존성(`nom`·`encoding_rs` 등)을 허용 목록과 대조해야 한다. `encoding_rs`
  (Apache-2.0 OR MIT 이나 데이터 일부 BSD-3-Clause)가 들어오면 판단 필요 → `lopdf` 기능을 줄이거나 직접 CMap 해석.
- **시험**: 합성 HWP(레코드를 직접 써서 만든 최소 문서)·합성 PDF(손으로 쓴 최소 PDF 바이트)로 문단·위계·위치, 그리고 악성
  입력(레코드 크기 거짓말, 순환 참조, Flate 폭탄, 개체 수 폭탄)을 2단계와 같은 꼴로 시험한다.

### 4.7 3단계 구현(MONGSPLIT3)

- **외부 크레이트를 더하지 않았다.** 설계 후보 `cfb`·`lopdf`·`pdf-extract` 대신 OLE·PDF 해석기를 직접 두었다: `lopdf` 는
  `encoding_rs`(데이터 일부 BSD-3-Clause)·`nom` 등을 끌어오고, 직접 읽으면 모든 길이·사슬·깊이를 우리 상한으로 자를 수
  있다. 새 의존성은 이미 작업공간에 있던 `memchr`(Unlicense/MIT) 하나(`kfind-doctext` 에 추가).
- **HWP 5.0**(`kfind/doctext/src/cfb.rs`·`hwp.rs`): OLE 머리·DIFAT·FAT·미니 FAT·디렉터리 트리(순환·깊이·섹터 번호 검사),
  `FileHeader` 속성(압축·암호 → `encrypted`·배포용 → `distribution`), 판 5 가 아니면 `unsupported`, `DocInfo` 문단 모양 개요
  수준, 구역 레코드(크기 거짓말 → `broken`), 풀린 양 상한. 수준 1 이상 문단(표·컨트롤 안)은 8.
- **PDF**(`pdf.rs`): §4.6 그대로(개체 훑기·ObjStm·쪽 트리·ToUnicode·UCS2·CP949·Tj/TJ·양식 XObject·인라인 그림 건너뛰기),
  글자 없는 PDF 는 `image_only`, `/Encrypt` 는 `encrypted`. 위계 규칙은 `docs/HIERARCHY_RULES.md` §4.
- **자식 프로세스 추출**(`kfind/doctext/src/child.rs`): 색인 서비스는 HWP·PDF 를 `mongdang-index.exe --extract` 자식에서
  읽는다. 자식은 스스로 무결성 수준을 낮음으로 내리고, 부모는 작업 개체(프로세스 메모리 256MB, 프로세스 1개,
  `KILL_ON_JOB_CLOSE`, 처리 안 된 예외 즉시 끝냄)에 넣는다. 응답은 문서 시간 상한 + 3초 기다리고 넘으면 끝낸다(`timeout`).
  패닉은 자식 안에서 잡아 `crashed`, 자식이 죽으면 표준 오류의 메모리 할당 실패 알림·작업 개체 최고 사용량으로
  `too_large`(메모리) 또는 `crashed` 로 그 문서만 건너뛰고 다음 문서에서 새 자식을 띄운다. 쉴 때(마지막 쓰기 5초 뒤) 자식을
  끝낸다. CPU 시간 상한은 작업 개체 대신 문서별 시간 상한으로 둔다(자식을 여러 문서에 다시 쓰므로 누적 CPU 상한이 맞지 않음).
  앱의 원문 발췌도 HWP·PDF 는 같은 폴더의 `mongdang-index.exe` 를 자식으로 띄워 읽는다(없으면 발췌 없음).
- **본문 색인 설정**(`crates/kfind/src/content.rs`·`pipe.rs`, 파이프): `content_pause {paused}`(일시정지: 즉시 반영·밀린 작업
  모두 멈추고 알림은 모아 둠), `content_battery {mode}`(`live_only` 기본 = 저장한 파일 하나의 즉시 반영은 계속·밀린 작업만
  멈춤, `pause_all`, `ignore`), `content_rebuild {}`(색인을 비우고 다시 훑기). `content_status` 에 `root_info`(폴더별 문서 수·
  건너뜀 수·마지막 갱신)·`pause_reason`·추출 자식 통계. 설정은 사용자 색인 폴더의 `content_settings.json`.
- **설정 화면**(`ktm/src/content_ui.rs`, 설정 창 5번째 탭 '본문 색인'): 상태(누르면 새로 고침)·일시정지·배터리 모드·폴더
  추가(폴더 고르기)·전체 다시 만들기(확인 창), 등록 폴더마다 문서 수·건너뜀·마지막 갱신과 [빼기], 건너뛴 문서와 쉬운 이유.
  탭을 열 때와 누른 뒤에만 파이프로 상태를 받는다(쉴 때 CPU 0%). 캡처 장면 `30_content_index`(96·144dpi·고대비).
- **메모리**: 쓰기 쪽 `Writer::open_deferred`(주제표를 저장할 때까지 읽지 않고 바뀜을 모아 적용), 읽는 쪽 주제표는 주제
  기능을 처음 쓸 때 읽음, 문서 표의 문장 위치를 곁 파일 `docspans.<세대>.bin` 으로(§ `doctable.rs`), 쉴 때 문서 표도 놓음.
  주제표 자체를 메모리 매핑 형식으로 바꾸지는 않았다(늦게 읽기로 목표를 넘어 4단계로 미룸).

### 4.8 4단계(MONGSPLIT4)

- **CSV·TSV**(`kfind/doctext/src/csv.rs`): 글 파일과 같은 인코딩 판정, 구분자는 첫 줄(따옴표 밖)에서 가장 많은 `,`·탭·`;`,
  따옴표 칸(`""`·칸 안 줄바꿈), 한 행 = 한 문단(일반 본문 8), 위치 `N행`. 칸 수 상한 16,384, 파일 크기·문단 수 상한은 글 파일과 같음.
- **HWP 쪽 위치**(`hwp.rs`): 본문 문단의 `PARA_LINE_SEG`(한/글이 저장한 줄 배치) 태그 비트 0('쪽의 첫 줄')로 쪽을 센다.
  줄 배치가 없으면 문단 머리의 쪽·구역 나누기(0x04·0x01)로. 표 칸은 그 표가 있는 쪽. 둘 다 없으면 위치를 붙이지 않는다.
- **PDF 낱말 간격**(`pdf.rs`): 글꼴 너비 표(단순 글꼴 `/Widths`, Type0 Identity 자손의 `/W`·`/DW`)와 `Tc`·`Tw`·`Tz` 로 글
  끝 위치를 재고, 너비 표가 있으면 `TJ` 조각을 실제 위치에 놓는다. 표가 없으면 예전 어림(넓은 글자 1em, 나머지 0.5em).
- **자식 격리 확인**(`child.rs` `Extractor::sandbox`): 부모가 자식 토큰의 무결성 수준과 작업 개체 상한을 직접 읽는다.
  시험(`crates/kfind/tests/child_sandbox.rs`)은 낮은 무결성·작업 개체 상한 값과 함께, 자식이 보통 수준 폴더에 쓰지 못하고
  프로세스를 띄우지 못함을 기능으로 확인한다(디버그 빌드 결함 흉내 `write`·`spawn`).
- **쉴 때 메모리**(`content.rs`): 쉴 때 일꾼의 대기열·표(`backlog`·`pending`·`scans` 등)의 빈 자리를 돌려주고(3만 문서 처음
  색인 뒤 비어도 큰 용량을 쥐고 있었다), 힙에 `HeapOptimizeResources` 를 요청해 빈 페이지 커밋을 푼다.
- **주제표 메모리 매핑 형식 검토**: `kfind/core/examples/topic_probe.rs` 로 읽기·저장 비용을 쟀다(결과 문서 §4-4: 3만 문서
  35.6MB, 읽기 1.3 ~ 1.9초·전용 +189MB, 저장 0.5 ~ 0.8초). 문서를 고친 뒤 쉴 때 한 번 드는 배경 비용이고 쉴 때 상주 메모리·
  쉰 뒤 첫 저장 목표는 이미 만족하므로 이번에는 형식을 바꾸지 않았다. 바뀜 일지(덧붙임 기록) 또는 매핑 형식은 5단계 후보.
- **Everything 비교 도구 안전 장치**(`bench/src/ev.rs`): 결과 문서 §1-1. 가짜 엔진 `fake_everything` 으로 시험한다.
- **설치 프로그램 초안**(`installer/mongdang.iss`, Inno Setup 6): 사용자 설치(`PrivilegesRequired=lowest`,
  `%LOCALAPPDATA%\Programs\MongdangSearch`), 자동 실행 선택(HKCU Run, 기본 꺼짐, 제거 때 지움), 제거 전 앱 끄기(`--quit`),
  사용자 데이터(`%LOCALAPPDATA%\MongdangSearch`)는 물어본 뒤 지움(조용한 제거는 남김, `/PURGE=1` 이면 지움). 서비스 모드
  (관리자) 설치는 다루지 않는다. Inno Setup 을 고른 까닭: 설치 프로그램 배포에 조건이 거의 없는 자체 무료 라이선스이고
  (WiX 는 MS-RL), 스크립트 하나로 사용자 설치·작업 선택·제거 질문을 짧게 쓸 수 있다. 검사는 `installer/check_installer.py`
  (ISCC 컴파일만, 정적 규칙, 가짜 설치 폴더 흉내 — 실제 설치는 하지 않음).

### 4.9 5단계(MONGSPLIT5)

- **파일명 색인 메모리(사용자 모드)**: 경로 표 `kfind_names::LiveTree` 가 폴더마다 이름 사본(소문자 `Box<str>`)을 든 해시 표였다
  (합성 10만 항목에서 전용 +9.8MB, 330만에서 +296MB). 지금은 레코드 번호로 바로 찾는 칸 배열(부모·이름 해시 30비트·첫 자식·
  형제 앞뒤, 20바이트)과 (부모, 이름 해시) → 레코드 번호 열린 주소 표(선형 탐사, 뒤로 당겨 지우기)만 둔다. 해시가 맞은 후보는
  색인의 이름(`NameSource`, 서비스는 `RwLock<Option<Names>>` 를 확인 한 번 동안만 읽기 잠금)과 이번 묶음에 새로 붙인 이름
  (`pending`)으로 확인하므로 해시 충돌에도 정확하다(모든 해시를 같게 만든 시험). 앞 묶음의 `Op` 를 색인에 반영한 뒤 다음
  묶음을 부른다는 계약(예전부터 번호 다시 쓰기에 필요했던 것)을 문서로 적었다.
- **쉴 때 힙 돌려주기**(`crates/kfind/src/memtrim.rs`): 파일명 질의·변경 반영이 `touch` 하고, 2초 조용하면 한 번
  `HeapCompact` + `HeapOptimizeResources`. 만들기·기본판 다시 만들기 뒤에도 곧바로. 쉴 때 CPU 0%(조건 변수 대기).
- **새 파일 첫 반영**(`watch.rs` `wait_lead`): 앞 묶음 뒤 1초 넘게 조용하다가 온 첫 알림은 10ms 조용하면(늦어도 50ms) 바로
  반영하고, 그 뒤 1초 안에 이어 오는 알림은 예전 창(300ms·1초)으로 묶는다.
- **주제표 바뀜 일지**(`kfind-core` `topic.rs` `topics.log`): 늦게 읽기 쓰기 쪽의 `save_topics` 는 바닥 파일이 4MB 이상이면
  바뀐 문서(`TopicChange`)만 덧붙인다(머리 = 바닥 해시, 기록마다 길이·FNV). 읽기는 바닥 + 일지. 일지가 바닥의 1/4 을 넘으면 한
  번 합친다. 옛 바닥의 일지·깨진 끝은 버린다. 읽는 쪽 `reload` 표지에 일지 크기를 더했다.
- **형식**: RTF(`rtf.rs`)·ODT(`odt.rs`)·HTML(`html.rs`)·EPUB(`epub.rs`). 외부 크레이트를 더하지 않았다. HTML·EPUB 장은 XML
  해석기 대신 너그러운 토큰 읽기(DOCTYPE·개체 확장 없음), ODT·EPUB 꾸러미는 기존 안전한 zip·XML. 위계·위치 규칙은
  `docs/HIERARCHY_RULES.md` §2·§4-2.
- **통합 보기**: 같은 문서가 아래 단에도 나오면 이긴 줄에 단 표시와 근거 문단을 합친다. 미리보기는 질의 낱말을 모두 품은
  문단을 고르고(근거가 파일 이름을 되풀이하는 제목이거나 낱말 일부만 품을 때), 순위·단은 바꾸지 않는다. 평가표
  `ktm/tests/unified_quality.rs`(합성 문서 44개·질의 30개).
- **NTFS 경로 시험**: `ntfs.rs` 의 열거 되풀이(`enum_loop`)·USN 출력 풀기(`decode_usn_output`)·항목 넣기(`push_enum_record`)를
  장치 없이 나눠 합성 바이트로 시험한다. 다음 시작 번호가 앞으로 가지 않는 열거는 멈춘다.
- **설치 프로그램**: 단축키 충돌 안내·색인만/모두/남기기·이 사용자의 사용자 모드 색인 끄기. 서명·서비스 모드는
  `docs/INSTALLER_DESIGN.md`.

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
