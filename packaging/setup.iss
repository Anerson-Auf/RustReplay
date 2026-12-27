#ifndef Version
  #error Version is required
#endif
#ifndef Binary
  #error Binary is required
#endif

[Setup]
AppId={{45659437-2913-4F22-8033-227A2D45EA8A}
AppName=Rust Replay
AppPublisher=Anerson-Auf
AppVersion={#Version}
VersionInfoVersion={#Version}.0
DefaultDirName={localappdata}\Programs\Rust Replay
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
WizardStyle=modern
Compression=zip/3
OutputDir=..\dist
OutputBaseFilename=RustReplay-{#Version}-windows-x64-setup
SetupIconFile=..\assets\replay.ico
UninstallDisplayIcon={app}\rust-replay.exe
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Binary}"; DestDir: "{app}"; DestName: "rust-replay.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Rust Replay"; Filename: "{app}\rust-replay.exe"
Name: "{autodesktop}\Rust Replay"; Filename: "{app}\rust-replay.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Rust Replay"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\rust-replay.exe"; Description: "{cm:LaunchProgram,Rust Replay}"; Flags: postinstall nowait skipifsilent
