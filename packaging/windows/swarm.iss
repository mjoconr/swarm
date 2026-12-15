; Unsigned Windows installer for Swarm.
; There is no Windows code-signing certificate. Do not add a SignTool.
; swarm.exe is linked statically (.cargo/config.toml); no DLLs are shipped.
; The Release workflow fails the build if that stops being true.

; MyAppVersion is the tag on a release build (iscc /DMyAppVersion=4.0.5).
; Otherwise it is the version in cli/Cargo.toml. It is the installer's
; own file version and the version in Add or Remove Programs.
#ifndef MyAppVersion
  #define MyAppVersion "4.0.0"
#endif

#ifndef SourceDir
  #define SourceDir "payload"
#endif

#ifndef RepoRoot
  #define RepoRoot "..\.."
#endif

#define MyAppName "Swarm"
#define MyAppExeName "swarm.exe"

[Setup]
AppId={{57401956-A8FA-467E-AAE5-E323101436B6}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppVersion}
VersionInfoProductVersion={#MyAppVersion}
AppPublisher={#MyAppName}
AppPublisherURL=https://github.com/mjoconr/swarm
AppSupportURL=https://github.com/mjoconr/swarm/issues
AppUpdatesURL=https://github.com/mjoconr/swarm/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
OutputDir={#RepoRoot}\dist
OutputBaseFilename=Swarm-x86_64-windows-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
; /CURRENTUSER installs under the user's own folder, so a later silent
; update does not ask for an administrator password.
PrivilegesRequiredOverridesAllowed=commandline
CloseApplications=yes
RestartApplications=no
MinVersion=10.0
; The wizard icon. The installed app and the uninstaller use the icon
; embedded in swarm.exe (cli/build.rs).
SetupIconFile={#RepoRoot}\assets\icon\windows\swarm.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
LicenseFile={#RepoRoot}\LICENCE

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "{#SourceDir}\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENCE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
