; ブラゲランチャー（browser-game-launcher）のインストーラー（配布パターン B：公開版は -setup.exe だけを配る）
;
; 作り方（tools\release.ps1 と .github\workflows\release.yml が呼ぶ。手で作るときの例）：
;   ISCC.exe /DAppVersion=0.5.3 /DSourceExe=..\target\release\browser-game-launcher.exe installer\browser-game-launcher.iss
;
; - 管理者の権限は使わない（%LOCALAPPDATA%\Programs\BrowserGameLauncher に入れる）
; - アンインストールのとき、設定・ログイン情報などのデータ（%LOCALAPPDATA%\BrowserGameLauncher）を消すかを聞く。既定は「消さない」
; - GameDeck・aigis-player と共有しているログイン Cookie（%LOCALAPPDATA%\DmmSharedAuth）は消さない
; - ポータブル運用（exe の横の portable.flag と data フォルダ）はインストーラーを使わずに exe を置く使い方なので、ここでは作らない

#ifndef AppVersion
  #error AppVersion を /DAppVersion=x.y.z で渡してください
#endif
#ifndef SourceExe
  #define SourceExe "..\target\release\browser-game-launcher.exe"
#endif

#define AppName "ブラゲランチャー"
#define AppExe "browser-game-launcher.exe"
#define AppRepo "https://github.com/hhurt21/dmm-browse-game"

[Setup]
; AppId は一度決めたら変えない（変えると上書きの更新ではなく別のアプリとして入る）
AppId={{8F3A9C2E-4D7B-4E1A-9B6F-2C5D8E1A7F04}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=hhurt21
AppPublisherURL={#AppRepo}
AppSupportURL={#AppRepo}/issues
AppUpdatesURL={#AppRepo}/releases
VersionInfoVersion={#AppVersion}
VersionInfoProductName=BrowserGame Launcher for DMM
VersionInfoDescription={#AppName} セットアップ
DefaultDirName={localappdata}\Programs\BrowserGameLauncher
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir=..\target\release
OutputBaseFilename=browser-game-launcher-v{#AppVersion}-setup
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; 動いているブラゲランチャーを閉じてから上書きする（Windows の再起動マネージャー）
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
japanese.DeleteDataPrompt=設定・ゲームの一覧・ログ・スクリーンショットなどのデータ%n%n%1%n%nも消しますか？%n%n「いいえ」を選ぶと残ります（もう一度入れたときにそのまま使えます）。GameDeck・aigis-player と共有しているログイン情報は消しません。
english.DeleteDataPrompt=Also delete your settings, game list, logs and screenshots in%n%n%1%n%n?%n%nChoose "No" to keep them for a later reinstall. The sign-in data shared with GameDeck and aigis-player is never deleted.
japanese.LaunchApp=ブラゲランチャーを起動する
english.LaunchApp=Launch BrowserGame Launcher

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "{#AppExe}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD_PARTY_LICENSES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall skipifsilent

[Code]
const
  DataDirName = 'BrowserGameLauncher';

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  if CurUninstallStep <> usPostUninstall then
    Exit;
  { 黙ってアンインストールするとき（/SILENT・/VERYSILENT）はデータを残す }
  if UninstallSilent then
    Exit;
  DataDir := ExpandConstant('{localappdata}\' + DataDirName);
  if not DirExists(DataDir) then
    Exit;
  if MsgBox(FmtMessage(CustomMessage('DeleteDataPrompt'), [DataDir]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
    DelTree(DataDir, True, True, True);
end;
