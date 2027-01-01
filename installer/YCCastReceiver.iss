; PC、工控机、服务器端投屏工具-rust编写 安装脚本（Inno Setup 6/7）
#define MyAppName "PC、工控机、服务器端投屏工具-rust编写"
#define MyAppVersion "1.3.1"
#define MyAppPublisher "PC Cast Tool"
#define MyAppExeName "YCCastReceiver.exe"

[Setup]
AppId={{7C1D5B0E-3E0B-4C4E-9E57-2C9C6B6F0A11}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={commonpf64}\YCCastReceiver
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
; 注意：不要启用 ArchitecturesInstallIn64BitMode。
; 实测在本机 Windows 10 1607 (build 14393) 上，Inno Setup 7.1.1 启用 64 位安装模式后
; 会切换到 Setup.e64 运行，随后所有 [Run]/[Code] 的 CreateProcess 均以错误 87（参数错误）失败
; （日志：RedirectionGuard status ... SetProcessMitigationPolicy failed with error code 87）。
; 保持 32 位安装模式（{sys} 指向 SysWOW64）时 [Run] 正常；因此安装目录显式用 {commonpf64} 仍落到 C:\Program Files。
OutputDir=..\dist
OutputBaseFilename=PCCastTool-Rust-Setup-{#MyAppVersion}
VersionInfoVersion={#MyAppVersion}
VersionInfoProductName={#MyAppName}
VersionInfoDescription={#MyAppName} 安装程序
VersionInfoCompany={#MyAppPublisher}
SetupIconFile=..\assets\app.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
RestartApplications=no
SetupLogging=yes
; 安装器会写 HKCU\...\Run（当前用户自启）；本机为单用户管理员直装，且程序每次启动都会按当前用户重新同步该值。
UsedUserAreasWarning=no

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务："; Flags: unchecked
Name: "firewall"; Description: "添加 Windows 防火墙放行规则（推荐，私有/域网络）"; GroupDescription: "附加任务："

[Files]
Source: "..\target\release\YCCastReceiver.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\app.ico"; DestDir: "{app}\assets"; Flags: ignoreversion
Source: "..\vendor\vlc\*"; DestDir: "{app}\vlc"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\docs\README.md"; DestDir: "{app}\docs"; Flags: ignoreversion isreadme
Source: "..\docs\CONFIG.md"; DestDir: "{app}\docs"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Parameters: "--show"; Comment: "打开应用主界面"
Name: "{autoprograms}\{#MyAppName}\使用说明"; Filename: "{app}\docs\README.md"
Name: "{autoprograms}\{#MyAppName}\卸载 {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Parameters: "--show"; Tasks: desktopicon

[InstallDelete]
; 覆盖升级时清理旧版开始菜单分组。
Type: filesandordirs; Name: "{autoprograms}\YC投屏接收端"

[Run]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""YC投屏接收端"""; Flags: runhidden
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""{#MyAppName}"""; Flags: runhidden; Tasks: firewall
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""{#MyAppName}"" dir=in action=allow program=""{app}\{#MyAppExeName}"" enable=yes profile=private,domain"; Flags: runhidden; Tasks: firewall
; 启动应用：本机 Win10 1607 上 Inno 7.1.1 直接 CreateProcess 64 位 EXE 会失败（错误 87，
; 仅 64 位目标触发，32 位程序正常），故经 32 位 cmd.exe 的 start 间接启动（{sys} 指向 SysWOW64）。
Filename: "{sys}\cmd.exe"; Parameters: "/c start """" ""{app}\{#MyAppExeName}"" --first-run"; Description: "立即启动 {#MyAppName}（后台驻留托盘）"; Flags: nowait runhidden postinstall skipifsilent
; 静默安装（/VERYSILENT）时上面的交互项会被跳过，这里补一条：安装完成后同样以后台方式启动，
; 以便立即写入开机自启项并出现在托盘（不弹主界面）。
Filename: "{sys}\cmd.exe"; Parameters: "/c start """" ""{app}\{#MyAppExeName}"" --first-run"; Flags: nowait runhidden; Check: IsSilentMode

[Registry]
; 当前用户开机自启项：安装即写入（与程序启动时写入的值一致），卸载时由卸载器自动删除，
; 不依赖外部 reg.exe（部分安全策略会拦截卸载器调用 reg.exe）。
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "YCCastReceiver"; ValueData: """{app}\{#MyAppExeName}"" --autostart"; Flags: uninsdeletevalue

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM {#MyAppExeName} /F"; Flags: runhidden; RunOnceId: "StopApp"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""{#MyAppName}"""; Flags: runhidden; RunOnceId: "RemoveFirewall"

[UninstallDelete]
; 卸载器会删掉自己创建的快捷方式，但默认不删除空的程序组文件夹，这里补一条。
Type: dirifempty; Name: "{autoprograms}\{#MyAppName}"

[Code]
function IsSilentMode: Boolean;
begin
  Result := WizardSilent;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  // 升级/覆盖安装前先结束正在运行的托盘进程，避免文件占用。
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM {#MyAppExeName} /F', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;
