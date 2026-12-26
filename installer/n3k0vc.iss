; Inno Setup script for N3K0 Voice Changer (Windows x64).
; Build from repo root with:
;   ISCC.exe /DAppVersion=5.1.0 installer\n3k0vc.iss

#ifndef AppVersion
  #define AppVersion "5.1.0"
#endif

#define AppName "N3K0 Voice Changer"
#define AppExeName "N3K0VoiceChanger.exe"
#define AppPublisher "N3K0CH1"
#define AppURL "https://github.com/N3K0CH1/n3k0-voice-changer"

[Setup]
AppId={{B8C2E6A4-5F31-4C9B-A8D7-2E4A19F0C31D}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
#if (AppVersion != "dev") && (Pos("-", AppVersion) == 0)
VersionInfoVersion={#AppVersion}.0
#endif
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}/issues
AppUpdatesURL={#AppURL}/releases
AppComments=Built-in 1-click Setup Wizard helps configure VB-Cable (vb-cable.com) or Virtual-Audio-Driver for the virtual microphone.
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
OutputDir=..\dist\installer
OutputBaseFilename=n3k0-voice-changer-{#AppVersion}-windows-x64-setup
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[InstallDelete]
Type: filesandordirs; Name: "{app}\_internal"
Type: filesandordirs; Name: "{app}\assets\models"
Type: filesandordirs; Name: "{app}\assets\fonts"
Type: filesandordirs; Name: "{app}\assets\icons"
Type: filesandordirs; Name: "{app}\licenses"
Type: files; Name: "{app}\voicechanger_engine.exe"
Type: files; Name: "{app}\*.dll"

[Files]
Source: "..\dist\N3K0VoiceChanger\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\{#AppExeName}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}} (includes 1-click Virtual Mic Setup Wizard)"; Flags: nowait postinstall runasoriginaluser skipifsilent
Filename: "https://vb-cable.com/"; Description: "Visit vb-cable.com (VB-Cable donationware by VB-Audio Software)"; Flags: shellexec postinstall runasoriginaluser unchecked skipifsilent
