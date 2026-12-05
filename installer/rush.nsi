; NSIS installer for Rush IDE.
;
; Build (after scripts/package.ps1 has produced dist/rush-ide-<version>/):
;   makensis /DAPPVERSION=0.1.0 installer\rush.nsi
;
; Installs per-user under %LOCALAPPDATA%\Programs\Rush IDE, so no admin rights
; are needed. Produces dist/rush-ide-<version>-setup.exe.

Unicode true
!include "MUI2.nsh"

!ifndef APPVERSION
  !define APPVERSION "0.1.0"
!endif

!define APPNAME "Rush IDE"
!define PUBLISHER "Rush"
!define EXEDIR "..\dist\rush-ide-${APPVERSION}"

Name "${APPNAME}"
OutFile "..\dist\rush-ide-${APPVERSION}-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Rush IDE"
InstallDirRegKey HKCU "Software\RushIDE" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Rush IDE" SecMain
  SetOutPath "$INSTDIR"
  File "${EXEDIR}\rush.exe"
  File "${EXEDIR}\rushd.exe"
  File "${EXEDIR}\README.md"
  File "${EXEDIR}\LICENSE"
  File "${EXEDIR}\SHA256SUMS.txt"
  File /nonfatal "${EXEDIR}\config.example.json"

  WriteRegStr HKCU "Software\RushIDE" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RushIDE" "DisplayName" "${APPNAME}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RushIDE" "DisplayVersion" "${APPVERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RushIDE" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RushIDE" "DisplayIcon" "$INSTDIR\rush.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RushIDE" "UninstallString" "$INSTDIR\uninstall.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\${APPNAME}"
  CreateShortcut "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk" "$INSTDIR\rush.exe"
  CreateShortcut "$SMPROGRAMS\${APPNAME}\Uninstall.lnk" "$INSTDIR\uninstall.exe"
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\rush.exe"
  Delete "$INSTDIR\rushd.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\SHA256SUMS.txt"
  Delete "$INSTDIR\config.example.json"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\${APPNAME}\${APPNAME}.lnk"
  Delete "$SMPROGRAMS\${APPNAME}\Uninstall.lnk"
  RMDir "$SMPROGRAMS\${APPNAME}"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\RushIDE"
  DeleteRegKey HKCU "Software\RushIDE"
SectionEnd