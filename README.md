# 몽땅검색 (mongdang-search)

파일명·폴더명·본문·위계를 **한 번에, 실시간으로** 찾는 Windows 검색 앱입니다.
한/글 업무 문서(HWPX·HWP)를 많이 다루는 환경을 위해 만들었고, Rust 로만 동작합니다.

## 개발 원칙

모든 설계·구현 결정은 아래 다섯 원칙을 기준으로 합니다(순서는 우선순위).

1. **Rust 기반, 최고 속도 검색.** 첫 결과까지의 시간이 가장 중요한 지표입니다.
2. **최저 리소스.** 메모리·CPU·디스크·배터리를 가장 적게 씁니다. 쉴 때 CPU 는 0% 여야 합니다.
3. **Everything 보다 우수한 검색 앱.** 파일명 검색 속도는 Everything 수준 이상, 여기에 본문·위계·한국어 검색을 더합니다.
   측정 기준은 [docs/GOALS.md](docs/GOALS.md).
4. **파일명·폴더명·본문·위계 검색이 한 번에 실행되는 실시간 검색.** 한 입력으로 세 단(파일명·위계·본문)의 결과가
   함께 나오고, 파일을 저장하면 곧바로 반영됩니다.
5. **독립 실행.** 원본 앱(HWP_AutoDocFit, 파이썬·플러터) 없이 설치·실행됩니다. 원본 앱이 있으면 연동은 **선택**입니다.

## 기능

- 드라이브 전체 파일명·폴더명 색인(NTFS MFT·USN 변경 기록, 사용자 모드에서는 폴더 순회 + 감시)
- 본문 문장 색인(2·3글자 조각 사전 `fst` + 문장 비트맵 `roaring`, 메모리 매핑)과 위계(제목·장·절·항·□○-* 항목) 순위
- 한국어 질의: 초성(`ㅂㄱㅅ`), 조사 대체(`공영주차장을` → `공영주차장`), 약어(`행안부` ↔ `행정안전부`),
  한자·영문 혼용(`기본계획안` ↔ `기본계획案`, `제5차` ↔ `第5次`), 오타 제안(`공영줘차장` → `공영주차장`)
- 파일명 문법: 와일드카드(`*.hwp`), 또는(`(a|b)`), 제외(`-초안`), `ext:`, `size:`, `dm:`(고친 날짜), `path:`
- 단축키로 여는 검색 창(기본 `Ctrl+Alt+M`, 다른 앱이 쓰고 있으면 대안 단축키로 열고 알림), 트레이, 밝게·어둡게·고대비 테마,
  결과 CSV/TSV 내보내기
- 문서 본문·위계 추출의 Rust 독자 구현: HWPX·HWP 5.0·DOCX·XLSX·PPTX·PDF·TXT·MD·CSV·RTF·ODT·HTML·EPUB(악성 문서 방어: DTD·외부 개체 거절, 압축 폭탄·
  경로 탈출·OLE 사슬 순환·PDF 중첩 방어, 크기·시간 상한). HWP·PDF 는 메모리·시간을 묶은 자식 프로세스에서 읽어 해석기 결함이
  서비스를 멈추지 않음. 암호·배포용 HWP, 글자 없는(스캔) PDF 는 이유와 함께 건너뜀. 설계는 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md),
  위계 규칙은 [docs/HIERARCHY_RULES.md](docs/HIERARCHY_RULES.md)
- **실시간 본문 색인**: 색인 서비스가 등록 폴더를 감시하다가 저장 직후 그 파일만 다시 색인(합성 3만 문서에서 저장 → 검색
  약 0.4초). 임시 파일(`~$` 등) 무시, 잠긴 파일은 나중에 다시, OneDrive 온라인 전용 파일은 내려받지 않음, 시작 때는 바뀐 파일만,
  배터리 절약 모드에서 밀린 작업 멈춤, 쉴 때 CPU 0%. 못 읽은 문서는 쉬운 말 이유와 함께 상태에 남김
- 한 번의 검색으로 폴더명·파일명·위계·본문이 단 순서대로 나오고, 본문은 일치 문장과 위치(문단·쪽·시트 행·슬라이드·장)를 보임.
  같은 문서는 한 번만(가장 높은 단에, `이름·본문` 처럼 맞은 곳을 함께 표시하고 파일명으로 찾은 문서도 본문에서 맞은 문장을 보임)

## 저장소 구성

| 폴더 | 크레이트 | 역할 |
|---|---|---|
| `ktm/` | `ktm` | 앱(검색 창·트레이·단축키, 실행 파일 `mongdang.exe`) |
| `crates/kfind/` | `kfind` | 색인 서비스(Windows 서비스 또는 사용자 모드, 파이프 질의, 본문 일꾼, 실행 파일 `mongdang-index.exe`) |
| `kfind/core/` | `kfind-core` | 본문 문장 색인·질의 엔진, 한국어 질의 규칙 |
| `kfind/names/` | `kfind-names` | 파일명·폴더명 색인(MFT·USN·폴더 감시) |
| `kfind/doctext/` | `kfind-doctext` | 문서 본문·위계 추출(HWPX·HWP·DOCX·XLSX·PPTX·PDF·TXT·MD·CSV·RTF·ODT·HTML·EPUB, 안전한 zip·XML·OLE, 자식 프로세스 추출) |
| `bench/` | `mongdang-bench` | 측정 도구(`everything-compare`: 같은 합성 폴더로 Everything(합성 폴더만 색인하게 가둔 인스턴스)·몽땅검색 비교, 제품에 들어가지 않음) |
| `installer/` | — | 설치 프로그램 초안(Inno Setup 스크립트, 사용자 설치)과 검사 스크립트 |
| `ui_theme/` | `ui_theme` | 색 표·Windows 테마 감지 |
| `crates/ids/` | `mongdang-ids` | 독립 식별자(앱 이름·창 클래스·파이프·서비스·설정 폴더) |

독립 식별자(원본 앱과 겹치지 않음):

| 항목 | 값 |
|---|---|
| 앱 이름 | 몽땅검색 |
| 설정·자료 폴더 | `%LOCALAPPDATA%\MongdangSearch`, 서비스 색인은 `%ProgramData%\MongdangSearch` |
| 창 클래스 | `MongdangSearch.Window` |
| 색인 서비스 / 파이프 | `MongdangSearch.Index` / `\\.\pipe\MongdangSearch.Index` |
| 자동 실행 값 | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 의 `MongdangSearch` |
| 테마 방송 메시지 | `MongdangSearchThemeChanged` |
| 실행 파일 | `mongdang.exe`(앱), `mongdang-index.exe`(색인 서비스) — 원본 `ktm.exe`·`kfind.exe` 와 다름 |
| 기본 단축키 | `Ctrl+Alt+M`(원본 `Ctrl+Alt+Space` 와 다름) |

원본 앱 연동(선택): 명령줄 `--link-docfit` 또는 설정 파일 `"link_docfit": true`. 켜면 원본 앱이 만든 본문·위계 색인과
문단 표, 화면 테마를 **읽기만** 합니다. 자세한 내용은 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#원본-연동-모드).

## 빌드

Windows 10/11 x64, Rust 1.85 이상(에디션 2024).

```powershell
# 빌드 결과를 저장소 밖에 두려면(권장) CARGO_TARGET_DIR 을 정한다.
$env:CARGO_TARGET_DIR = "E:\cargo-target\mongdang-search"
cargo build --release            # mongdang.exe(앱), mongdang-index.exe(색인 서비스)
```

본문 색인 폴더 정하기: 앱 **설정 → 본문 색인** 탭(폴더 추가·빼기, 상태·건너뛴 문서와 이유, 일시정지, 배터리 절약 모드일 때
동작, 전체 다시 만들기). 파이프 명령으로도 된다: `content_roots`·`content_status`·`content_pause`·`content_battery`·
`content_rebuild`, 또는 사용자 모드 시작 인자 `mongdang-index.exe --user --content-root D:\업무`.

## 시험

```powershell
cargo test --workspace
```

시험은 실제 바탕 화면·문서·다운로드를 색인하지 않습니다. 합성 자료와 임시 폴더, 시험용 파이프만 씁니다.
격리를 확실히 하려면 다음처럼 실행합니다.

```powershell
$env:DOCFIT_FORBID_REAL_DATA = "1"   # 색인 서비스가 사용자 폴더를 스스로 훑지 않음
$env:USERPROFILE = "<빈 임시 폴더>"   # CARGO_HOME·RUSTUP_HOME 은 원래 값으로 따로 지정
Remove-Item Env:OneDrive, Env:OneDriveConsumer -ErrorAction SilentlyContinue
cargo test --workspace
```

시험이 설치·자동 실행 등록·실행 중인 앱이나 설치된 서비스를 조작하지 않습니다.

Everything 비교 도구의 안전 장치 시험(`bench/tests/everything_guard.rs`)은 실제 Everything 대신 가짜 엔진(`fake_everything`)을
씁니다. 설치 프로그램 초안 검사는 `python installer/check_installer.py --build-dir <release 폴더>`(Inno Setup 6 의 `ISCC` 필요,
컴파일만 하고 설치하지 않음)입니다. 통합 보기 품질 평가표는 `cargo test -p ktm --test unified_quality`(`UNIFIED_EVAL_PRINT=1` 이면
질의마다 결과 표를 찍음)입니다.

## 문서

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): 구조, 독립 식별자, 연동 모드, 본문·위계 색인의 Rust 독자 구현 설계와 단계 계획
- [docs/GOALS.md](docs/GOALS.md): Everything 보다 우수함의 측정 기준표와 현재 값
- [docs/MONGSPLIT1_RESULT_2026-12-04.md](docs/MONGSPLIT1_RESULT_2026-12-04.md): 독립 저장소 분리 1단계 결과
- [docs/MONGSPLIT2_RESULT_2026-12-05.md](docs/MONGSPLIT2_RESULT_2026-12-05.md): 2단계 결과(본문·위계 실시간 색인, 측정)
- [docs/MONGSPLIT3_RESULT_2026-12-05.md](docs/MONGSPLIT3_RESULT_2026-12-05.md): 3단계 결과(HWP·PDF, 자식 추출, 설정 화면, 메모리)
- [docs/MONGSPLIT4_RESULT_2026-12-05.md](docs/MONGSPLIT4_RESULT_2026-12-05.md): 4단계 결과(Everything 비교 안전 장치·측정, CSV, HWP 쪽, PDF 글꼴 너비, 설치 초안)
- [docs/MONGSPLIT5_RESULT_2026-12-05.md](docs/MONGSPLIT5_RESULT_2026-12-05.md): 5단계 결과(파일명 메모리·새 파일 첫 반영, 주제표 일지, RTF·ODT·HTML·EPUB, 통합 보기 평가표, NTFS 합성 시험, 설치 보강)
- [docs/INSTALLER_DESIGN.md](docs/INSTALLER_DESIGN.md): 설치 프로그램 설계(코드 서명·서비스 모드·업데이트)
- [docs/HIERARCHY_RULES.md](docs/HIERARCHY_RULES.md): 위계 규칙과 합성 사례표
- [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md): 외부 크레이트 라이선스

## 라이선스

[LICENSE](LICENSE) 를 보세요. 저장소 기본은 MIT 이지만, 검색 엔진 폴더 `kfind/`(하위 포함)와 `crates/kfind/` 는
PolyForm Strict 1.0.0 + 출처 표시 조건을 따릅니다(`kfind/LICENSE`). 앱 `ktm/` 에도 같은 PolyForm 본문(`ktm/LICENSE`)이
들어 있어 루트 예외 목록과 어긋납니다 — 저작권자의 정리가 필요합니다([docs/ARCHITECTURE.md §7](docs/ARCHITECTURE.md#7-라이선스-정리-필요)).
외부 크레이트는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
