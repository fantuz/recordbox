Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "WinVer.nsh"
!include "x64.nsh"
!include "WordFunc.nsh"

!define VERSION "@VERSION@"
; One fixed per-user folder: Start Menu and taskbar pins and Windows Firewall rules for
; recordbox.exe keep working across upgrades. The library and settings live separately,
; in %APPDATA%\Recordbox, and are never part of an installation.
!define ROOT "$LOCALAPPDATA\Programs\Recordbox"
!define REG "Software\Microsoft\Windows\CurrentVersion\Uninstall\Recordbox"
!define LINK "$SMPROGRAMS\Recordbox.lnk"

Name "Recordbox ${VERSION}"
OutFile "Recordbox-setup.exe"
InstallDir "${ROOT}"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Recordbox"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "Recordbox Windows x64 Setup"
VIAddVersionKey "FileVersion" "${VERSION}.0"
VIAddVersionKey "LegalCopyright" "Recordbox contributors"

; The registered earlier installation that Setup replaces (an upgrade or a repair), if any.
Var Previous
Var PreviousVersion

!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!macro CheckNoReparse path failure
  System::Call 'kernel32::GetFileAttributesW(w "${path}")i.r0'
  ${If} $0 != -1
    IntOp $0 $0 & 0x400
    IntCmp $0 0 +2
    Goto ${failure}
  ${EndIf}
!macroend

; Exit codes: 0 installed, 1 not installed (see the message), 3 a newer version is installed.
Function .onInit
  SetShellVarContext current
  ; Override /D: no caller-supplied install or uninstall destinations.
  StrCpy $INSTDIR "${ROOT}"
  ${IfNot} ${AtLeastWin10}
    Goto unsupported
  ${EndIf}
  ${IfNot} ${IsNativeAMD64}
    Goto unsupported
  ${EndIf}
  SetRegView 64
  !insertmacro CheckNoReparse "$LOCALAPPDATA\Programs" unsafe_install
  !insertmacro CheckNoReparse "${ROOT}" unsafe_install
  StrCpy $Previous ""
  ReadRegStr $PreviousVersion HKCU "${REG}" "DisplayVersion"
  ReadRegStr $0 HKCU "${REG}" "InstallLocation"
  StrCmp $0 "" unregistered
  ; Installer previews used a folder per version.
  StrCmp $0 "${ROOT}\$PreviousVersion" preview_installed
  StrCmp $0 "$INSTDIR" 0 unexpected_registration
  StrCmp $PreviousVersion "" unexpected_registration
  IfFileExists "$INSTDIR\Uninstall.exe" 0 unexpected_registration
  ; 0: the same version (repair), 1: a newer one is installed, 2: upgrade.
  ${VersionCompare} "$PreviousVersion" "${VERSION}" $1
  StrCmp $1 1 newer_installed
  StrCpy $Previous "$INSTDIR"
  Goto done
unregistered:
  ; Never replace a shortcut or a copy that this Setup did not register (a portable ZIP).
  IfFileExists "${LINK}" occupied
  IfFileExists "$INSTDIR\recordbox.exe" occupied
  Goto done
unsupported:
  MessageBox MB_ICONSTOP|MB_OK "This setup requires Windows 10 or later on an x64 PC." /SD IDOK
  Goto abort_install
unsafe_install:
  MessageBox MB_ICONSTOP|MB_OK "Setup will not install into a redirected program folder." /SD IDOK
  Goto abort_install
newer_installed:
  MessageBox MB_ICONSTOP|MB_OK "Recordbox $PreviousVersion is installed, which is newer than this Setup (${VERSION}). Setup will not replace it with an older version. To go back, uninstall Recordbox $PreviousVersion in Settings > Apps first; your library and settings are kept." /SD IDOK
  SetErrorLevel 3
  Abort
preview_installed:
  MessageBox MB_ICONSTOP|MB_OK "An installer preview of Recordbox $PreviousVersion is installed. Uninstall it in Settings > Apps, then run this Setup again. Your library and settings are kept." /SD IDOK
  Goto abort_install
unexpected_registration:
  MessageBox MB_ICONSTOP|MB_OK "Setup found an incomplete Recordbox registration. Uninstall Recordbox in Settings > Apps, then run this Setup again." /SD IDOK
  Goto abort_install
occupied:
  MessageBox MB_ICONSTOP|MB_OK "A Recordbox shortcut or folder exists that this Setup did not install. Remove or move it (for example a portable copy in $INSTDIR), then run Setup again." /SD IDOK
abort_install:
  SetErrorLevel 1
  Abort
done:
FunctionEnd

Section "Install"
  SetShellVarContext current
  SetRegView 64
  StrCmp $Previous "" install_files
  ; Upgrade or repair: the installed version's own uninstaller removes exactly the files it
  ; installed, including any this version no longer ships. Running it in place (_?=) makes
  ; Setup wait for it. It deletes recordbox.exe first, so a running Recordbox stops it before
  ; anything changes, and removes its registration only after every packaged file.
  DetailPrint "Removing Recordbox $PreviousVersion before installing ${VERSION}"
  ClearErrors
  ExecWait '"$Previous\Uninstall.exe" /S _?=$Previous' $0
  IfErrors upgrade_failed
  ReadRegStr $1 HKCU "${REG}" "InstallLocation"
  StrCmp $1 "" 0 upgrade_failed
  IfFileExists "$Previous\recordbox.exe" upgrade_failed
install_files:
  ClearErrors
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  IfErrors install_failed
  ; Register before copying, so an interrupted installation can be repaired by running this
  ; Setup again or removed in Settings > Apps.
  WriteRegStr HKCU "${REG}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${REG}" "DisplayName" "Recordbox"
  WriteRegStr HKCU "${REG}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${REG}" "DisplayIcon" "$INSTDIR\recordbox.exe"
  WriteRegStr HKCU "${REG}" "Publisher" "Recordbox contributors"
  WriteRegStr HKCU "${REG}" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegDWORD HKCU "${REG}" "NoModify" 1
  WriteRegDWORD HKCU "${REG}" "NoRepair" 1
  IfErrors install_failed
  ; Exactly the tested payload: replace any file of the same name.
  SetOverwrite on
@INSTALL_FILES@
  SetOutPath "$INSTDIR"
  CreateShortcut "${LINK}" "$INSTDIR\recordbox.exe"
  IfErrors install_failed
  Goto installed
upgrade_failed:
  MessageBox MB_ICONSTOP|MB_OK "Setup could not remove Recordbox $PreviousVersion. Close Recordbox and run Setup again. Your library and settings were not changed." /SD IDOK
  SetErrorLevel 1
  Abort
install_failed:
  MessageBox MB_ICONSTOP|MB_OK "Recordbox was not fully installed. Close the application and run this Setup again, or uninstall Recordbox in Settings > Apps." /SD IDOK
  SetErrorLevel 1
  Abort
installed:
SectionEnd

Function un.onInit
  SetShellVarContext current
  StrCmp $INSTDIR "${ROOT}" safe_path
  MessageBox MB_ICONSTOP|MB_OK "This uninstaller is not running from its expected Recordbox installation." /SD IDOK
  SetErrorLevel 1
  Abort
safe_path:
FunctionEnd

Section "Uninstall"
  SetShellVarContext current
  SetRegView 64
  !insertmacro CheckNoReparse "$LOCALAPPDATA\Programs" unsafe_install
  !insertmacro CheckNoReparse "$INSTDIR" unsafe_install
@UNINSTALL_GUARD@
  ClearErrors
@UNINSTALL_FILES@
  ; The registration/shortcut can outlive an interrupted setup, but must
  ; never be removed by an older or unrelated uninstaller.
  ReadRegStr $0 HKCU "${REG}" "InstallLocation"
  StrCmp $0 "$INSTDIR" owns_registration done_registration
owns_registration:
  ClearErrors
  Delete "${LINK}"
  IfErrors uninstall_failed
  DeleteRegValue HKCU "${REG}" "InstallLocation"
  DeleteRegValue HKCU "${REG}" "DisplayName"
  DeleteRegValue HKCU "${REG}" "DisplayVersion"
  DeleteRegValue HKCU "${REG}" "DisplayIcon"
  DeleteRegValue HKCU "${REG}" "Publisher"
  DeleteRegValue HKCU "${REG}" "UninstallString"
  DeleteRegValue HKCU "${REG}" "NoModify"
  DeleteRegValue HKCU "${REG}" "NoRepair"
  DeleteRegKey /ifempty HKCU "${REG}"
done_registration:
  ; Setup runs this uninstaller in place (_?=) to upgrade or repair, then replaces it.
  ; A running file cannot delete itself, so leave it and the folder to Setup.
  StrCmp $EXEDIR $INSTDIR uninstalled
  ClearErrors
  Delete "$INSTDIR\Uninstall.exe"
  IfErrors uninstall_failed
  SetOutPath "$LOCALAPPDATA"
  ; Non-recursive directory cleanup leaves any unrelated files untouched.
  RMDir "$INSTDIR"
  Goto uninstalled
unsafe_install:
  MessageBox MB_ICONSTOP|MB_OK "Uninstall stopped because an installed folder is redirected." /SD IDOK
  Goto abort_uninstall
uninstall_failed:
  MessageBox MB_ICONSTOP|MB_OK "Uninstall was not completed. Close Recordbox and retry." /SD IDOK
abort_uninstall:
  SetErrorLevel 1
  Abort
uninstalled:
SectionEnd
