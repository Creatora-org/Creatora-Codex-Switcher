Unicode True
!include "MUI2.nsh"
!ifndef VERSION
!error "Pass /DVERSION=<release version> from the Git tag."
!endif
Name "Creatora Codex Switch"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\Creatora Codex Switch"
InstallDirRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\CreatoraCodexSwitch" "InstallLocation"
RequestExecutionLevel user
!define MUI_ICON "${__FILEDIR__}\icons\app.ico"
!define MUI_UNICON "${__FILEDIR__}\icons\app.ico"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
Section
  SetOutPath "$INSTDIR"
  File /oname=creatora-codex-switch.exe "${INPUT}"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateDirectory "$SMPROGRAMS\Creatora"
  CreateShortcut "$SMPROGRAMS\Creatora\Codex Switch.lnk" "$INSTDIR\creatora-codex-switch.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\CreatoraCodexSwitch" "DisplayName" "Creatora Codex Switch"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\CreatoraCodexSwitch" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\CreatoraCodexSwitch" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\CreatoraCodexSwitch" "DisplayIcon" "$INSTDIR\creatora-codex-switch.exe,0"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\CreatoraCodexSwitch" "Publisher" "Creatora"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\CreatoraCodexSwitch" "InstallLocation" "$INSTDIR"
SectionEnd
Section "Uninstall"
  Delete "$INSTDIR\creatora-codex-switch.exe"
  Delete "$INSTDIR\Uninstall.exe"
  Delete "$SMPROGRAMS\Creatora\Codex Switch.lnk"
  RMDir "$SMPROGRAMS\Creatora"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\CreatoraCodexSwitch"
SectionEnd
