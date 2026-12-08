Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "WinVer.nsh"
!include "x64.nsh"

!define VERSION "@VERSION@"
!define ROOT "$LOCALAPPDATA\Programs\Recordbox"
!define REG "Software\Microsoft\Windows\CurrentVersion\Uninstall\Recordbox"
!define LINK "$SMPROGRAMS\Recordbox.lnk"

Name "Recordbox ${VERSION}"
OutFile "Recordbox-setup.exe"
InstallDir "${ROOT}\${VERSION}"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Recordbox"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "Recordbox Windows x64 Setup"
VIAddVersionKey "FileVersion" "${VERSION}.0"
VIAddVersionKey "LegalCopyright" "Recordbox contributors"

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

Function .onInit
  SetShellVarContext current
  ; Override /D: no caller-supplied install or uninstall destinations.
  StrCpy $INSTDIR "${ROOT}\${VERSION}"
  ${IfNot} ${AtLeastWin10}
    Goto unsupported
  ${EndIf}
  ${IfNot} ${IsNativeAMD64}
    Goto unsupported
  ${EndIf}
  SetRegView 64
  !insertmacro CheckNoReparse "$LOCALAPPDATA\Programs" unsafe_install
  !insertmacro CheckNoReparse "${ROOT}" unsafe_install
  ReadRegStr $0 HKCU "${REG}" "InstallLocation"
  StrCmp $0 "" 0 occupied
  IfFileExists "${LINK}" occupied 0
  System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR")i.r0'
  StrCmp $0 -1 done occupied
unsupported:
  MessageBox MB_ICONSTOP|MB_OK "This setup requires Windows 10 or later on an x64 PC." /SD IDOK
  Goto abort_install
unsafe_install:
  MessageBox MB_ICONSTOP|MB_OK "Setup will not install into a redirected program folder." /SD IDOK
  Goto abort_install
occupied:
  MessageBox MB_ICONSTOP|MB_OK "A Recordbox installation, shortcut or destination already exists. Close Recordbox and uninstall the previous version before continuing." /SD IDOK
abort_install:
  SetErrorLevel 1
  Abort
done:
FunctionEnd

Section "Install"
  ClearErrors
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  IfErrors install_failed
  SetOverwrite off
@INSTALL_FILES@
  SetOutPath "$INSTDIR"
  WriteRegStr HKCU "${REG}" "InstallLocation" "$INSTDIR"
  IfErrors install_failed
  CreateShortcut "${LINK}" "$INSTDIR\recordbox.exe"
  IfErrors install_failed
  WriteRegStr HKCU "${REG}" "DisplayName" "Recordbox"
  WriteRegStr HKCU "${REG}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${REG}" "DisplayIcon" "$INSTDIR\recordbox.exe"
  WriteRegStr HKCU "${REG}" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegDWORD HKCU "${REG}" "NoModify" 1
  WriteRegDWORD HKCU "${REG}" "NoRepair" 1
  IfErrors install_failed
  Goto installed
install_failed:
  MessageBox MB_ICONSTOP|MB_OK "Recordbox was not fully installed. Close the application and run Uninstall.exe from the installation folder before retrying." /SD IDOK
  SetErrorLevel 1
  Abort
installed:
SectionEnd

Function un.onInit
  SetShellVarContext current
  StrCmp $INSTDIR "${ROOT}\${VERSION}" safe_path
  MessageBox MB_ICONSTOP|MB_OK "This uninstaller is not running from its expected Recordbox installation." /SD IDOK
  SetErrorLevel 1
  Abort
safe_path:
FunctionEnd

Section "Uninstall"
  SetShellVarContext current
  SetRegView 64
  !insertmacro CheckNoReparse "$LOCALAPPDATA\Programs" unsafe_install
  !insertmacro CheckNoReparse "${ROOT}" unsafe_install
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
  DeleteRegValue HKCU "${REG}" "UninstallString"
  DeleteRegValue HKCU "${REG}" "NoModify"
  DeleteRegValue HKCU "${REG}" "NoRepair"
  DeleteRegKey /ifempty HKCU "${REG}"
done_registration:
  ClearErrors
  Delete "$INSTDIR\Uninstall.exe"
  IfErrors uninstall_failed
  SetOutPath "$LOCALAPPDATA"
  ; Non-recursive directory cleanup leaves any unrelated files untouched.
  RMDir "$INSTDIR"
  RMDir "${ROOT}"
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
