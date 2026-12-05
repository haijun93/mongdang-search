; MONGSPLIT4 설치 프로그램 초안(Inno Setup 6). 사용자 설치(관리자 권한 없음)만 다룬다.
; - 설치 위치: %LOCALAPPDATA%\Programs\MongdangSearch (사용자 프로그램 폴더). HKLM·서비스·방화벽은 건드리지 않는다.
; - 자동 실행: 설치 중 고르는 일(기본 꺼짐). 고르면 HKCU Run 값 MongdangSearch = "<설치 폴더>\mongdang.exe" --hidden
;   (앱의 설정 창이 쓰는 값과 같은 이름·꼴, ktm/src/install.rs). 제거하면 값도 지운다.
; - 제거: 실행 중인 앱을 먼저 끈다(mongdang.exe --quit). MONGSPLIT5: 이 사용자가 띄운 사용자 모드 색인
;   (mongdang-index.exe --user)도 끈다(파일이 잠겨 설치 폴더가 남지 않게, 다른 사용자·서비스 프로세스는 건드리지 않음).
; - 사용자 데이터(%LOCALAPPDATA%\MongdangSearch: index\ 색인 + 설정)는 제거할 때 고른다: 색인만 지우기 / 색인과 설정 모두
;   지우기 / 남기기(기본). 조용한 제거는 남김, /PURGE=1 이면 모두, /PURGE=index 이면 색인만 지운다.
; - MONGSPLIT5 단축키 안내: 설치 중 기본 단축키(Ctrl+Alt+M)를 잠깐 등록해 보고 곧바로 푼다. 다른 앱이 쓰고 있으면
;   앱이 쓰는 대안 순서(mongdang-ids HOTKEY_FALLBACKS)와 설정에서 바꾸는 방법을 안내한다(설정 값은 바꾸지 않음).
; - 빌드: iscc /DBuildDir=<release 폴더> /DAppVersion=<판> installer\mongdang.iss  (판 번호는 이 파일에 고정하지 않는다)
; 검사: installer/check_installer.py (문법 = ISCC 컴파일, 정적 규칙, 가짜 설치 폴더 흉내). 실제 설치는 하지 않는다.

#ifndef BuildDir
  #define BuildDir "..\target\release"
#endif
#ifndef AppVersion
  #define AppVersion "dev"
#endif
#define AppName "몽땅검색"
#define AppId "MongdangSearch"
#define AppExe "mongdang.exe"
#define IndexExe "mongdang-index.exe"
#define DataDir "MongdangSearch"
#define RunName "MongdangSearch"
#define WindowClass "MongdangSearch.Window"
#define Hotkey "Ctrl+Alt+M"
#define HotkeyFallbacks "Ctrl+Alt+Shift+M → Ctrl+Alt+Space → Ctrl+Alt+Shift+F12"

[Setup]
AppId={#AppId}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
DefaultDirName={localappdata}\Programs\{#AppId}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
OutputBaseFilename=mongdang-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
SetupLogging=yes
LicenseFile=..\LICENSE

[Languages]
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"

[Tasks]
Name: "autostart"; Description: "Windows 를 시작할 때 몽땅검색 실행(트레이에서 대기)"; GroupDescription: "자동 실행:"; Flags: unchecked
Name: "desktopicon"; Description: "바탕 화면에 바로 가기 만들기"; GroupDescription: "바로 가기:"; Flags: unchecked

[Files]
Source: "{#BuildDir}\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\{#IndexExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{userdesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#RunName}"; ValueData: """{app}\{#AppExe}"" --hidden"; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#AppExe}"; Description: "지금 몽땅검색 실행"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#AppExe}"; Parameters: "--quit"; RunOnceId: "QuitApp"; Flags: runhidden waituntilterminated skipifdoesntexist
Filename: "{sys}\taskkill.exe"; Parameters: "/F /FI ""IMAGENAME eq {#IndexExe}"" /FI ""USERNAME eq {username}"""; RunOnceId: "StopUserIndex"; Flags: runhidden waituntilterminated

[UninstallDelete]
; 설치 폴더에 앱이 만든 것(기록 등)만. 사용자 데이터는 아래 [Code] 에서 고른 뒤.
Type: filesandordirs; Name: "{app}\logs"
Type: dirifempty; Name: "{app}"

[Code]
const
  MOD_ALT = 1;
  MOD_CONTROL = 2;
  MOD_NOREPEAT = $4000;
  HOTKEY_PROBE_ID = $4D53;

var
  HotkeyPage: TOutputMsgWizardPage;

function RegisterHotKey(hWnd: HWND; id: Integer; fsModifiers, vk: Cardinal): BOOL;
  external 'RegisterHotKey@user32.dll stdcall';
function UnregisterHotKey(hWnd: HWND; id: Integer): BOOL;
  external 'UnregisterHotKey@user32.dll stdcall';

{ 기본 단축키(Ctrl+Alt+M)를 이 스레드에 잠깐 등록해 보고 곧바로 푼다. 등록되면 비어 있다. }
function DefaultHotkeyFree(): Boolean;
begin
  Result := RegisterHotKey(0, HOTKEY_PROBE_ID, MOD_CONTROL or MOD_ALT or MOD_NOREPEAT, Ord('M'));
  if Result then
    UnregisterHotKey(0, HOTKEY_PROBE_ID);
end;

function HotkeyMessage(): String;
begin
  if FindWindowByClassName('{#WindowClass}') <> 0 then
    Result := '이미 실행 중인 몽땅검색이 {#Hotkey} 를 쓰고 있습니다. 설치를 마치면 새 판이 같은 단축키로 검색 창을 엽니다.'
  else if DefaultHotkeyFree() then
    Result := '검색 창은 {#Hotkey} 로 엽니다. 설정 창에서 다른 단축키로 바꿀 수 있습니다.'
  else
    Result := '{#Hotkey} 는 다른 앱이 이미 쓰고 있습니다. 몽땅검색은 비어 있는 단축키를 이 순서로 골라 쓰고(' +
              '{#HotkeyFallbacks}), 처음 열 때 어느 단축키인지 알려 줍니다.' + #13#10 +
              '트레이 아이콘으로도 열 수 있고, 설정 창에서 단축키를 바꿀 수 있습니다. 다른 앱의 설정은 바꾸지 않습니다.';
end;

procedure InitializeWizard();
begin
  HotkeyPage := CreateOutputMsgPage(wpSelectTasks, '단축키 안내', '검색 창을 여는 단축키', HotkeyMessage());
end;

{ /PURGE=1 → 'all', /PURGE=index → 'index', 그 밖(기본) → ''. }
function PurgeRequest(): String;
var
  P: String;
begin
  P := Lowercase(ExpandConstant('{param:PURGE|0}'));
  if (P = '1') or (P = 'all') then
    Result := 'all'
  else if P = 'index' then
    Result := 'index'
  else
    Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data, Index, What: String;
  Answer: Integer;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    Data := ExpandConstant('{localappdata}\{#DataDir}');
    Index := Data + '\index';
    if not DirExists(Data) then
      exit;
    What := PurgeRequest();
    if (What = '') and not UninstallSilent() then
    begin
      Answer := TaskDialogMsgBox('몽땅검색 사용자 데이터',
        '색인(' + Index + ')과 설정(' + Data + ')을 어떻게 할까요?' + #13#10 +
        '남기면 다시 설치할 때 그대로 씁니다. 색인만 지우면 다음 실행 때 다시 만듭니다.',
        mbConfirmation, MB_YESNOCANCEL, ['색인만 지우기', '색인과 설정 모두 지우기', '남기기'], 0);
      if Answer = IDYES then
        What := 'index'
      else if Answer = IDNO then
        What := 'all';
    end;
    if What = 'all' then
      DelTree(Data, True, True, True)
    else if (What = 'index') and DirExists(Index) then
      DelTree(Index, True, True, True);
  end;
end;
