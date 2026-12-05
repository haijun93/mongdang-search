# 설치 프로그램 설계 — 코드 서명·서비스 모드·업데이트 (MONGSPLIT5, 설계만)

지금 구현(`installer/mongdang.iss`, Inno Setup 6)은 **사용자 설치만** 다룬다. 이 문서는 아직 구현하지 않은 부분의 설계다.
실제 설치·서명·서비스 등록은 하지 않았다. 검사는 `installer/check_installer.py`(ISCC 컴파일, 정적 규칙, 가짜 설치 폴더 흉내).

## 1. 지금 사용자 설치가 하는 일(MONGSPLIT4·5)

| 항목 | 동작 |
|---|---|
| 위치 | `%LOCALAPPDATA%\Programs\MongdangSearch`, 관리자 권한 없음(`PrivilegesRequired=lowest`, 바꿀 수 없음) |
| 파일 | `mongdang.exe`, `mongdang-index.exe`, `LICENSE.txt`, `THIRD_PARTY_NOTICES.md` |
| 자동 실행 | 고르는 일(기본 꺼짐). HKCU Run `MongdangSearch` = `"<설치 폴더>\mongdang.exe" --hidden`(앱 설정 창과 같은 값), 제거 때 지움 |
| 단축키 안내(5단계) | 설치 중 기본 단축키 `Ctrl+Alt+M` 을 잠깐 등록했다 곧바로 풀어 비어 있는지 본다. 이미 몽땅검색이 떠 있으면 그 앱이 쓰는 것으로 안내. 다른 앱이 쓰고 있으면 앱의 대안 순서(`Ctrl+Alt+Shift+M` → `Ctrl+Alt+Space` → `Ctrl+Alt+Shift+F12`, `crates/ids` `HOTKEY_FALLBACKS`)와 트레이·설정으로 바꾸는 방법을 안내. 설정 값·다른 앱은 바꾸지 않는다 |
| 제거 전 | `mongdang.exe --quit`, 그리고(5단계) **이 사용자**의 `mongdang-index.exe`(사용자 모드 색인)만 끈다(`taskkill /FI "IMAGENAME eq …" /FI "USERNAME eq {username}"` — 다른 사용자·SYSTEM 서비스는 대상이 아님) |
| 사용자 데이터(5단계) | 제거할 때 고른다: **색인만 지우기**(`%LOCALAPPDATA%\MongdangSearch\index`, 다음 실행 때 다시 만듦) / **색인과 설정 모두 지우기** / **남기기**(기본). 조용한 제거는 남김. `/PURGE=1`(또는 `all`)은 모두, `/PURGE=index` 는 색인만 |

## 2. 코드 서명

- **무엇을**: `mongdang.exe`, `mongdang-index.exe`(추출 자식도 같은 파일), 설치 프로그램 `mongdang-setup.exe`, 제거 프로그램
  (`unins000.exe`, Inno 의 `SignTool`·`SignedUninstaller=yes` 로 설치 프로그램 만들 때 서명).
- **어떻게**: `signtool sign /fd sha256 /tr <RFC 3161 시각 서버> /td sha256 /f <인증서> 파일`. Inno 에는
  `[Setup] SignTool=mongdang $f` 와 `iscc /Smongdang="signtool sign … $f"` 로 넘긴다(인증서 경로·암호는 스크립트·저장소에 두지 않고
  빌드 환경 변수·하드웨어 토큰으로만).
- **인증서**: SmartScreen 평판은 EV 인증서가 빠르다. 개인·소규모는 OV 인증서 또는 Azure Trusted Signing 을 검토한다.
- **순서**: cargo release 빌드 → 두 exe 서명 → ISCC(설치·제거 프로그램 서명) → 서명 확인(`signtool verify /pa /all`) →
  `check_installer.py` 정적 규칙에 "서명 단계가 있으면 `SignedUninstaller=yes`" 를 더한다.
- **판 번호 주입**: 스크립트에 고정하지 않는다(지금도 `/DAppVersion=`). 빌드 스크립트가 `Cargo.toml` 의 판을 읽어 넘긴다.

## 3. 서비스 모드(관리자) 설치 — 선택 설치로 따로

색인 서비스는 이미 `mongdang-index.exe --install/--start/--stop/--uninstall`(Windows 서비스 `MongdangSearch.Index`, SYSTEM,
`%ProgramData%\MongdangSearch\index\<SID>`, NTFS MFT·USN 으로 드라이브 전체 파일명)을 갖고 있다. 설치 프로그램은 다음처럼 나눈다.

| | 사용자 설치(지금) | 서비스 설치(설계) |
|---|---|---|
| 권한 | 없음 | 관리자(UAC 한 번). `PrivilegesRequired=admin` 인 **별도 설치 프로그램**(`mongdang-setup-service.exe`) 또는 `PrivilegesRequiredOverridesAllowed=dialog` 로 고르게 하되 기본은 사용자 설치 |
| 위치 | `%LOCALAPPDATA%\Programs\MongdangSearch` | `%ProgramFiles%\MongdangSearch`(서비스 실행 파일은 사용자가 쓸 수 없는 폴더에 있어야 한다 — 권한 상승 경로 차단) |
| 색인 | 등록 폴더 순회 + 감시 | 드라이브 전체(MFT·USN) + 사용자별 본문 색인 |
| 등록 | 없음 | `[Run] mongdang-index.exe --install` → `--start`. 실패(정책 차단 5·1314·1260)면 이미 있는 대체 방식(예약 작업/사용자 모드) 질문 |
| 제거 | 파일·Run 값 | `[UninstallRun] mongdang-index.exe --stop` → `--uninstall` 뒤 파일 지우기. `%ProgramData%\MongdangSearch` 는 물어본 뒤 |

주의:
- 서비스 실행 파일 폴더·`%ProgramData%\MongdangSearch` 의 ACL 은 관리자·SYSTEM 만 쓰기(사용자 쓰기 권한이 있으면 다른 사용자의
  색인을 읽거나 서비스로 코드를 실행할 수 있다). 사용자별 색인 폴더는 그 SID 만 읽기.
- 사용자 설치와 서비스 설치가 함께 있으면 앱은 서비스 파이프(`\\.\pipe\MongdangSearch.Index`)를 먼저 쓴다(이미 그렇다).
  사용자 모드 색인과 서비스가 같은 파이프 이름을 다투지 않도록 서비스 설치는 사용자 모드 자동 시작(예약 작업)을 지운다.
- 예약 작업 대체 방식(`mongdang-index.exe --install` 이 정책 차단 때 고르는 `Task`)은 지금 사용자 설치의 제거가 지우지 않는다.
  서비스 설치 프로그램과 함께 `schtasks /Delete /TN <작업 이름> /F`(이 사용자 작업만)를 제거 단계에 넣는다 — 남은 문제.

## 4. 업데이트(덮어 설치)

- 같은 `AppId` 로 덮어 설치한다. 파일 교체 전에 `CloseApplications=yes`(Restart Manager)가 앱을 닫는다. 사용자 모드 색인은
  `[Code] PrepareToInstall` 에서 제거와 같은 방식(이 사용자 `mongdang-index.exe` 끄기)으로 끄고, 설치 뒤 앱이 다시 띄운다.
- 서비스 설치는 `--stop` → 파일 교체 → `--start`. 색인 형식이 바뀐 판은 서비스가 시작 때 `Error::FormatVersion` 으로 새로 만든다
  (이미 있음). 사용자 데이터는 건드리지 않는다.
- 낮은 판으로 덮어 설치는 막지 않되(색인은 형식 판이 다르면 새로 만든다) 안내 문구를 둔다.

## 5. 시험 계획

- 지금: `check_installer.py`(컴파일만, 정적 규칙: 사용자 범위·Run 값 하나·기본 꺼짐·제거 때 지움·앱 끄기·이 사용자의 색인만
  끄기·데이터 고르기·단축키 기본값/대안 순서/창 클래스가 `crates/ids` 와 같음·등록해 본 단축키를 곧바로 풂, 가짜 설치 폴더 흉내:
  설치 → 제거(남김) → 색인만 → 모두).
- 다음: 버리는 가상 머신(스냅샷)에서 실제 설치·업데이트·제거, 서명 확인, 서비스 설치의 ACL 확인(`icacls`), 다른 사용자 계정에서
  서비스 파이프로 남의 색인을 읽지 못함 확인.
