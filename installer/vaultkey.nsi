; Vaultkey per-user Windows installer (NSIS 3.x, Modern UI 2).
; Built by scripts/package.ps1, which supplies ROOT, SOURCE_EXE, OUTPUT_EXE and APP_VERSION.
; A silent install can override the directory with: Setup.exe /S /D=D:\path\Vaultkey

Unicode true
ManifestDPIAware true
SetCompressor /SOLID lzma
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\Vaultkey"
InstallDirRegKey HKCU "Software\Vaultkey" "InstallDir"

Name "Vaultkey"
Caption "Vaultkey ${APP_VERSION} Setup"
BrandingText "Vaultkey ${APP_VERSION}"
OutFile "${OUTPUT_EXE}"

!include "MUI2.nsh"

!define MUI_ABORTWARNING
!define MUI_ICON "${ROOT}\assets\vaultkey.ico"
!define MUI_UNICON "${ROOT}\assets\vaultkey.ico"
!define MUI_LANGDLL_REGISTRY_ROOT "HKCU"
!define MUI_LANGDLL_REGISTRY_KEY "Software\Vaultkey"
!define MUI_LANGDLL_REGISTRY_VALUENAME "InstallerLanguage"
!define MUI_FINISHPAGE_RUN "$INSTDIR\vaultkey.exe"
!define MUI_FINISHPAGE_RUN_TEXT "$(RunVaultkey)"

VIProductVersion "${APP_VERSION}.0"
VIAddVersionKey /LANG=1033 "ProductName" "Vaultkey"
VIAddVersionKey /LANG=1033 "ProductVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=1033 "FileVersion" "${APP_VERSION}.0"
VIAddVersionKey /LANG=1033 "FileDescription" "Vaultkey Setup"
VIAddVersionKey /LANG=1033 "CompanyName" "Vaultkey"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

LangString SecMain ${LANG_SIMPCHINESE} "Vaultkey 主程序（必需）"
LangString SecMain ${LANG_ENGLISH} "Vaultkey application (required)"
LangString SecDesktop ${LANG_SIMPCHINESE} "创建桌面快捷方式"
LangString SecDesktop ${LANG_ENGLISH} "Create a desktop shortcut"
LangString RunVaultkey ${LANG_SIMPCHINESE} "运行 Vaultkey"
LangString RunVaultkey ${LANG_ENGLISH} "Run Vaultkey"
LangString AppRunning ${LANG_SIMPCHINESE} "Vaultkey 正在运行，无法删除安装文件。请先关闭 Vaultkey 窗口并停止后台代理，然后重新运行卸载程序。"
LangString AppRunning ${LANG_ENGLISH} "Vaultkey is still running, so its files cannot be removed. Close the Vaultkey window and stop the background proxy, then run the uninstaller again."

Function .onInit
  SetShellVarContext current
  IfSilent silent_init
  !insertmacro MUI_LANGDLL_DISPLAY
  Goto init_done
silent_init:
  StrCpy $LANGUAGE 2052
init_done:
  WriteRegStr HKCU "Software\Vaultkey" "InstallerLanguage" "$LANGUAGE"
FunctionEnd

Function un.onInit
  SetShellVarContext current
  !insertmacro MUI_UNGETLANGUAGE
FunctionEnd

Section "$(SecMain)" SecMain
  SectionIn RO
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  SetOverwrite on
  File "${SOURCE_EXE}"
  File "${ROOT}\README.md"
  SetOutPath "$INSTDIR\docs"
  File "${ROOT}\docs\guide.md"
  File "${ROOT}\docs\security.md"
  File "${ROOT}\docs\api.md"
  File "${ROOT}\docs\development.md"
  SetOutPath "$INSTDIR\docs\screenshots"
  File "${ROOT}\docs\screenshots\*.*"
  SetOutPath "$INSTDIR"

  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateDirectory "$SMPROGRAMS\Vaultkey"
  CreateShortcut "$SMPROGRAMS\Vaultkey\Vaultkey.lnk" "$INSTDIR\vaultkey.exe"
  CreateShortcut "$SMPROGRAMS\Vaultkey\Uninstall Vaultkey.lnk" "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "Software\Vaultkey" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "DisplayName" "Vaultkey"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "Publisher" "Vaultkey"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "DisplayIcon" "$INSTDIR\vaultkey.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey" "NoRepair" 1
SectionEnd

Section /o "$(SecDesktop)" SecDesktop
  SetShellVarContext current
  CreateShortcut "$DESKTOP\Vaultkey.lnk" "$INSTDIR\vaultkey.exe"
  WriteRegDWORD HKCU "Software\Vaultkey" "DesktopShortcut" 1
SectionEnd

Section "Uninstall"
  ; Remove the executable first: if it is still running, keep shortcuts and the
  ; Apps & Features entry so the user can retry after closing Vaultkey.
  Delete "$INSTDIR\vaultkey.exe"
  IfErrors app_running

  ReadRegDWORD $0 HKCU "Software\Vaultkey" "DesktopShortcut"
  StrCmp $0 "1" 0 +2
    Delete "$DESKTOP\Vaultkey.lnk"

  Delete "$SMPROGRAMS\Vaultkey\Vaultkey.lnk"
  Delete "$SMPROGRAMS\Vaultkey\Uninstall Vaultkey.lnk"
  RMDir "$SMPROGRAMS\Vaultkey"

  Delete "$INSTDIR\README.md"
  RMDir /r "$INSTDIR\docs"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Vaultkey"
  DeleteRegKey HKCU "Software\Vaultkey"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Goto uninstall_done

app_running:
  IfSilent uninstall_done
  MessageBox MB_ICONEXCLAMATION|MB_OK "$(AppRunning)"

uninstall_done:
SectionEnd
