; MONGSPLIT4 설치 프로그램 초안(Inno Setup 6). 사용자 설치(관리자 권한 없음)만 다룬다.
; - 설치 위치: %LOCALAPPDATA%\Programs\MongdangSearch (사용자 프로그램 폴더). HKLM·서비스·방화벽은 건드리지 않는다.
; - 자동 실행: 설치 중 고르는 일(기본 꺼짐). 고르면 HKCU Run 값 MongdangSearch = "<설치 폴더>\mongdang.exe" --hidden
;   (앱의 설정 창이 쓰는 값과 같은 이름·꼴, ktm/src/install.rs). 제거하면 값도 지운다.
; - 제거: 실행 중인 앱을 먼저 끈다(mongdang.exe --quit). 사용자 데이터(%LOCALAPPDATA%\MongdangSearch: 색인·설정)는
;   제거할 때 물어보고 '예'일 때만 지운다(조용한 제거는 남김, /PURGE=1 이면 지움).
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

[UninstallDelete]
; 설치 폴더에 앱이 만든 것(기록 등)만. 사용자 데이터는 아래 [Code] 에서 물어본 뒤.
Type: filesandordirs; Name: "{app}\logs"
Type: dirifempty; Name: "{app}"

[Code]
function PurgeRequested(): Boolean;
begin
  Result := ExpandConstant('{param:PURGE|0}') = '1';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    Data := ExpandConstant('{localappdata}\{#DataDir}');
    if not DirExists(Data) then
      exit;
    if PurgeRequested() then
      DelTree(Data, True, True, True)
    else if not UninstallSilent() then
    begin
      if MsgBox('몽땅검색의 색인과 설정(' + Data + ')도 지울까요?' + #13#10 +
                '지우지 않으면 다시 설치할 때 그대로 씁니다.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(Data, True, True, True);
    end;
  end;
end;
