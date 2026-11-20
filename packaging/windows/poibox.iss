#ifndef AppVersion
  #error Run uv run poibox-build installer to supply the version and shipping files.
#endif

[Setup]
AppId={{39B01420-9287-4B5D-BD83-53DB272373C7}
AppName=poibox
AppVersion={#AppVersion}
AppPublisher=HoppouDev
DefaultDirName={localappdata}\Programs\poibox
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupArchitecture=x64
MinVersion=10.0
WizardStyle=modern dark
DisableProgramGroupPage=yes
Uninstallable=yes
CreateUninstallRegKey=yes
UninstallDisplayName=poibox
UninstallDisplayIcon={app}\poibox.exe
; Inno calculates EstimatedSize from the installed files, including its uninstaller.
OutputDir={#OutputDir}
OutputBaseFilename=poibox-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
LZMANumBlockThreads=2
CloseApplications=yes
RestartApplications=no

[InstallDelete]
; Remove only owned runtime files when switching between GPU and CPU packages.
Type: files; Name: "{app}\onnxruntime*.dll"
Type: files; Name: "{app}\sherpa-onnx-*.dll"
Type: files; Name: "{app}\dxcompiler.dll"
Type: files; Name: "{app}\msvcp140*.dll"
Type: files; Name: "{app}\vcruntime140*.dll"
Type: files; Name: "{app}\concrt140.dll"
Type: files; Name: "{app}\vcamp140.dll"
Type: files; Name: "{app}\vccorlib140.dll"
Type: files; Name: "{app}\vcomp140.dll"
Type: files; Name: "{app}\WebGPU-*"

[Files]
Source: "{#PayloadDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{userprograms}\poibox"; Filename: "{app}\poibox.exe"; WorkingDir: "{app}"

[Run]
Filename: "{app}\poibox.exe"; Description: "Launch poibox"; Flags: nowait postinstall skipifsilent
