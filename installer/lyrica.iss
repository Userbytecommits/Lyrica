; Lyrica installer (Inno Setup 6). Build: ISCC /DAppVersion=1.8.0 installer\lyrica.iss
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6F1C3B2E-8A4D-4C55-9B7E-2D1A9E5F7C31}
AppName=Lyrica
AppVersion={#AppVersion}
AppVerName=Lyrica {#AppVersion}
AppPublisher=Lyrica
AppPublisherURL=https://github.com/Userbytecommits/Lyrica
AppUpdatesURL=https://github.com/Userbytecommits/Lyrica/releases
; Per-user install: no admin rights needed, the updater can replace it silently.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\Lyrica
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir=..\dist
OutputBaseFilename=Lyrica-Setup-{#AppVersion}
SetupIconFile=..\assets\lyrica.ico
UninstallDisplayIcon={app}\lyrica.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Close a running Lyrica before replacing it, start it again afterwards.
CloseApplications=force
RestartApplications=no

[Languages]
Name: "german"; MessagesFile: "compiler:Languages\German.isl"

[Tasks]
Name: "autostart"; Description: "Mit Windows starten"; GroupDescription: "Weitere Optionen:"
Name: "desktopicon"; Description: "Verknüpfung auf dem Desktop"; GroupDescription: "Weitere Optionen:"; Flags: unchecked

[Files]
Source: "..\target\release\lyrica.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Lyrica"; Filename: "{app}\lyrica.exe"
Name: "{autodesktop}\Lyrica"; Filename: "{app}\lyrica.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Lyrica"; ValueData: """{app}\lyrica.exe"""; Tasks: autostart; Flags: uninsdeletevalue

[Run]
Filename: "{app}\lyrica.exe"; Description: "Lyrica jetzt starten"; Flags: nowait postinstall skipifsilent
; After a silent update, start the new version again.
Filename: "{app}\lyrica.exe"; Flags: nowait; Check: WizardSilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM lyrica.exe /F"; Flags: runhidden; RunOnceId: "StopLyrica"

[UninstallDelete]
; Settings in %APPDATA%\Lyrica stay unless removed by hand.
