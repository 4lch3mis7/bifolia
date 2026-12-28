#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

[Setup]
AppId={{8F5E3B6A-9D4C-4B8F-9A41-B1F01A000001}
AppName=Bifolia
AppVersion={#AppVersion}
AppPublisher=Bifolia Contributors
AppPublisherURL=https://github.com/4lch3mis7/bifolia
AppSupportURL=https://github.com/4lch3mis7/bifolia/issues
DefaultDirName={autopf}\Bifolia
DefaultGroupName=Bifolia
AllowNoIcons=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=bifolia-v{#AppVersion}-x86_64-setup
SetupIconFile=..\..\assets\bifolia.ico
UninstallDisplayIcon={app}\bifolia.exe
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "pdfassoc"; Description: "Register Bifolia in ""Open with"" for PDF files (.pdf)"; GroupDescription: "File Associations:"

[Files]
Source: "..\..\target\release\bifolia.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\target\pdfium-win\bin\pdfium.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD_PARTY_LICENSES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Bifolia"; Filename: "{app}\bifolia.exe"
Name: "{group}\Uninstall Bifolia"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Bifolia"; Filename: "{app}\bifolia.exe"; Tasks: desktopicon

[Registry]
; Register Bifolia as a PDF "Open with" handler without clobbering the user's current default reader.
Root: HKA; Subkey: "Software\Classes\.pdf\OpenWithProgids"; ValueType: string; ValueName: "Bifolia.PDF"; ValueData: ""; Flags: uninsdeletevalue; Tasks: pdfassoc
Root: HKA; Subkey: "Software\Classes\Bifolia.PDF"; ValueType: string; ValueName: ""; ValueData: "PDF Document"; Flags: uninsdeletekey; Tasks: pdfassoc
Root: HKA; Subkey: "Software\Classes\Bifolia.PDF\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\bifolia.exe,0"; Tasks: pdfassoc
Root: HKA; Subkey: "Software\Classes\Bifolia.PDF\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bifolia.exe"" ""%1"""; Tasks: pdfassoc

[Run]
Filename: "{app}\bifolia.exe"; Description: "{cm:LaunchProgram,Bifolia}"; Flags: nowait postinstall skipifsilent
