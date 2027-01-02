; LanZone Windows 安装器脚本（Inno Setup 6）
; 构建：iscc /DAppVersion=0.6.1 packaging\lanzone.iss
; 前置：scripts/package-installer.sh 已把产物暂存到 packaging\stage\

#define MyAppName "LanZone"
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{7C1E4B62-9A2D-4E48-B65F-LANZONE000001}
AppName={#MyAppName}
AppVersion={#AppVersion}
AppPublisher=LanZone
AppPublisherURL=https://github.com/SuperclusterLaniakea/lanzone
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\dist
OutputBaseFilename=lanzone-setup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\lanzone-desktop.exe
; 数据目录不可写时程序自动回退 LOCALAPPDATA，无需管理员权限写数据

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; \
    GroupDescription: "附加任务："; Flags: checkedonce

[Files]
Source: "stage\lanzone-desktop.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "stage\lanzone-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "stage\README.txt"; DestDir: "{app}"; Flags: isreadme ignoreversion
Source: "stage\icons\*"; DestDir: "{app}\icons"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\lanzone-desktop.exe"
Name: "{group}\LanZone CLI"; Filename: "{app}\lanzone-cli.exe"; Parameters: "serve --help"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\lanzone-desktop.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\lanzone-desktop.exe"; Description: "立即启动 {#MyAppName}"; \
    Flags: nowait postinstall skipifsilent

[UninstallDelete]
; 清理程序目录内的运行残留（用户数据优先保留）
Type: files; Name: "{app}\lanzone-update.bat"
