; ============================================================================
; rustmgr Windows Installer (NSIS 3 / MUI2, 64-bit)
; ============================================================================
; Builds a 64-bit Windows installer for rustmgr and the optional rustmgr-svc
; helper service. Supports interactive GUI and silent (/S) install/uninstall
; required by WinGet.
;
; Usage (from repo root or packaging\nsis):
;   makensis /DVERSION=1.0.0 /DBIN_DIR=..\..\target\release packaging\nsis\rustmgr.nsi
;
; Optional defines:
;   /DVERSION=X.Y.Z           Display / package version (default: 1.0.0)
;   /DFILE_VERSION=X.Y.Z.W    4-part numeric version for PE VersionInfo (default: ${VERSION}.0)
;   /DBIN_DIR=<path>          Directory containing rustmgr.exe and rustmgr-svc.exe
;                             (default: ..\..\target\release, relative to this .nsi file)
;   /DLICENSE_FILE=<path>     Path to LICENSE-MIT (default: ..\..\LICENSE-MIT)
;   /DOUT_FILE=<path>         Output installer exe path
;                             (default: rustmgr-v${VERSION}-windows-x64-setup.exe)
; ============================================================================

Unicode True
ManifestDPIAware true
SetCompressor /SOLID lzma

!ifndef VERSION
  !define VERSION "1.0.0"
!endif

!ifndef FILE_VERSION
  !define FILE_VERSION "${VERSION}.0"
!endif

!ifndef BIN_DIR
  !define BIN_DIR "..\..\target\release"
!endif

!ifndef LICENSE_FILE
  !define LICENSE_FILE "..\..\LICENSE-MIT"
!endif

!ifndef OUT_FILE
  !define OUT_FILE "rustmgr-v${VERSION}-windows-x64-setup.exe"
!endif

!define APP_NAME "rustmgr"
!define APP_PUBLISHER "Angina830"
!define APP_URL "https://github.com/Angina830/rustmgr"
!define APP_RELEASES_URL "https://github.com/Angina830/rustmgr/releases"
!define APP_ISSUES_URL "https://github.com/Angina830/rustmgr/issues"
!define APP_EXE "rustmgr.exe"
!define SVC_EXE "rustmgr-svc.exe"
!define SVC_NAME "rustmgr-svc"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_NAME}"
!define IFEO_KEY "SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe"
!define SM_FOLDER "$SMPROGRAMS\${APP_NAME}"

; ----------------------------------------------------------------------------
; Includes
; ----------------------------------------------------------------------------
!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

; ----------------------------------------------------------------------------
; General Installer Configuration
; ----------------------------------------------------------------------------
Name "${APP_NAME} ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$PROGRAMFILES64\${APP_NAME}"
InstallDirRegKey HKLM "${UNINST_KEY}" "InstallLocation"
RequestExecutionLevel admin
ShowInstDetails show
ShowUninstDetails show
BrandingText "${APP_NAME} ${VERSION} (${APP_PUBLISHER})"

; ----------------------------------------------------------------------------
; MUI2 Interface Settings
; ----------------------------------------------------------------------------
!define MUI_ICON "..\..\crates\app\assets\icons\rustmgr.ico"
!define MUI_UNICON "..\..\crates\app\assets\icons\rustmgr.ico"
!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_SMALLDESC

; Finish page (automatically skipped during silent /S installs)
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME}"
!define MUI_FINISHPAGE_LINK "Visit ${APP_NAME} on GitHub"
!define MUI_FINISHPAGE_LINK_LOCATION "${APP_URL}"

; ----------------------------------------------------------------------------
; Installer Pages
; ----------------------------------------------------------------------------
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${LICENSE_FILE}"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

; ----------------------------------------------------------------------------
; Uninstaller Pages
; ----------------------------------------------------------------------------
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

; ----------------------------------------------------------------------------
; Language (MUST follow all MUI_PAGE_* / MUI_UNPAGE_* declarations)
; ----------------------------------------------------------------------------
!insertmacro MUI_LANGUAGE "English"

; ----------------------------------------------------------------------------
; PE Version Information (MUST follow MUI_LANGUAGE for ${LANG_ENGLISH})
; ----------------------------------------------------------------------------
VIProductVersion "${FILE_VERSION}"
VIFileVersion "${FILE_VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "${APP_NAME}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "LegalCopyright" "Copyright (c) 2026 rustmgr contributors (MIT License)"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "${APP_NAME} Windows Installer (x64)"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${VERSION}"

; ----------------------------------------------------------------------------
; Component Descriptions
; ----------------------------------------------------------------------------
LangString DESC_SecCore ${LANG_ENGLISH} "Install rustmgr.exe, rustmgr-svc.exe, license, Start Menu shortcuts, and uninstaller (required)."
LangString DESC_SecDesktop ${LANG_ENGLISH} "Create a Desktop shortcut for rustmgr."
LangString DESC_SecService ${LANG_ENGLISH} "Install and start the optional hardened rustmgr-svc Windows Helper Service for UAC-free elevated process actions, IFEO toggling, and deep inspection."

; Track whether rustmgr-svc was already running prior to an in-place upgrade
Var ServiceWasRunning

; ----------------------------------------------------------------------------
; Installer Callbacks
; ----------------------------------------------------------------------------
Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "${APP_NAME} requires 64-bit Windows (x64)." /SD IDOK
    Abort
  ${EndIf}

  SetRegView 64
  SetShellVarContext all
  StrCpy $ServiceWasRunning "0"
FunctionEnd

; ----------------------------------------------------------------------------
; Installer Sections
; ----------------------------------------------------------------------------
Section "!rustmgr Core" SecCore
  SectionIn RO

  SetRegView 64
  SetShellVarContext all
  SetOutPath "$INSTDIR"

  ; Handle in-place upgrades cleanly: stop running service & app before replacing binaries
  ${If} ${FileExists} "$INSTDIR\${APP_EXE}"
    DetailPrint "Checking for existing ${SVC_NAME} service before upgrade..."
    nsExec::ExecToStack 'sc.exe query "${SVC_NAME}"'
    Pop $0
    Pop $1
    ${If} $0 == 0
      StrCpy $ServiceWasRunning "1"
      DetailPrint "Stopping existing ${SVC_NAME} helper service..."
      nsExec::ExecToLog '"$INSTDIR\${APP_EXE}" --stop-service'
      Pop $0
      Sleep 500
    ${EndIf}

    DetailPrint "Closing running ${APP_EXE} instances (if any)..."
    nsExec::ExecToLog 'taskkill /IM "${APP_EXE}"'
    Pop $0
    ${If} $0 == 0
      Sleep 1000
    ${EndIf}
    nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'
    Pop $0
  ${EndIf}

  ; Install core binaries and license
  File "${BIN_DIR}\${APP_EXE}"
  File "${BIN_DIR}\${SVC_EXE}"
  File /oname=LICENSE-MIT "${LICENSE_FILE}"

  ; Write uninstaller
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Start Menu shortcuts
  CreateDirectory "${SM_FOLDER}"
  CreateShortcut "${SM_FOLDER}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortcut "${SM_FOLDER}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\uninstall.exe"

  ; Compute installed size (in KB) for Windows Apps & Features
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0

  ; Register in Windows Apps & Features (64-bit HKLM Uninstall registry)
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKLM "${UNINST_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKLM "${UNINST_KEY}" "URLUpdateInfo" "${APP_RELEASES_URL}"
  WriteRegStr HKLM "${UNINST_KEY}" "HelpLink" "${APP_ISSUES_URL}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKLM "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoRepair" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "EstimatedSize" "$0"

  ; Restart helper service automatically if it was already installed prior to upgrade
  ${If} $ServiceWasRunning == "1"
    DetailPrint "Restarting ${SVC_NAME} helper service after upgrade..."
    nsExec::ExecToLog '"$INSTDIR\${APP_EXE}" --start-service'
    Pop $0
  ${EndIf}
SectionEnd

Section "Desktop Shortcut" SecDesktop
  SetShellVarContext all
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

Section /o "Install Helper Service (rustmgr-svc)" SecService
  DetailPrint "Installing and starting optional ${SVC_NAME} helper service..."
  nsExec::ExecToLog '"$INSTDIR\${APP_EXE}" --install-service'
  Pop $0
  ${If} $0 != 0
    DetailPrint "Note: ${SVC_NAME} installation returned exit code $0 (can also be managed later in Settings -> System)."
  ${EndIf}
SectionEnd

; Attach MUI2 component descriptions
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} $(DESC_SecCore)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} $(DESC_SecDesktop)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecService} $(DESC_SecService)
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ----------------------------------------------------------------------------
; Uninstaller Callbacks
; ----------------------------------------------------------------------------
Function un.onInit
  SetRegView 64
  SetShellVarContext all
FunctionEnd

; ----------------------------------------------------------------------------
; Uninstaller Section
; ----------------------------------------------------------------------------
; CRITICAL SAFETY: Always unhook IFEO taskmgr.exe replacement and uninstall the
; helper service BEFORE removing binaries so the user is NEVER stranded without
; Windows Task Manager.
; ----------------------------------------------------------------------------
Section "Uninstall"
  SetRegView 64
  SetShellVarContext all

  ; 1. Best-effort IFEO unhook via rustmgr.exe (only removes IFEO if pointing to this install)
  ${If} ${FileExists} "$INSTDIR\${APP_EXE}"
    DetailPrint "Safely restoring native Windows Task Manager (IFEO unhook)..."
    nsExec::ExecToLog '"$INSTDIR\${APP_EXE}" --disable-ifeo'
    Pop $0

    ; 2. Best-effort helper service stop & uninstall
    DetailPrint "Stopping and removing ${SVC_NAME} helper service (if installed)..."
    nsExec::ExecToLog '"$INSTDIR\${APP_EXE}" --uninstall-service'
    Pop $0
  ${Else}
    ; Fallback safety if rustmgr.exe was already deleted externally:
    ; only delete Debugger if it explicitly references our install path.
    ReadRegStr $R0 HKLM "${IFEO_KEY}" "Debugger"
    ${If} $R0 == '"$INSTDIR\${APP_EXE}" --ifeo-launched'
      DetailPrint "Cleaning up stale IFEO Debugger entry for $INSTDIR\${APP_EXE}..."
      DeleteRegValue HKLM "${IFEO_KEY}" "Debugger"
    ${EndIf}
    nsExec::ExecToLog 'sc.exe stop "${SVC_NAME}"'
    Pop $0
    nsExec::ExecToLog 'sc.exe delete "${SVC_NAME}"'
    Pop $0
  ${EndIf}

  ; 3. Gracefully stop any running rustmgr.exe so binaries are not locked
  DetailPrint "Stopping running ${APP_EXE} instances (if any)..."
  nsExec::ExecToLog 'taskkill /IM "${APP_EXE}"'
  Pop $0
  ${If} $0 == 0
    Sleep 1000
  ${EndIf}
  nsExec::ExecToLog 'taskkill /F /IM "${APP_EXE}"'
  Pop $0
  Sleep 500

  ; 4. Remove installed binaries and files
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\${SVC_EXE}"
  Delete "$INSTDIR\LICENSE-MIT"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  ; 5. Remove Start Menu and Desktop shortcuts
  Delete "${SM_FOLDER}\${APP_NAME}.lnk"
  Delete "${SM_FOLDER}\Uninstall ${APP_NAME}.lnk"
  RMDir "${SM_FOLDER}"
  Delete "$DESKTOP\${APP_NAME}.lnk"

  ; 6. Remove Windows Apps & Features registry entry
  DeleteRegKey HKLM "${UNINST_KEY}"
SectionEnd
