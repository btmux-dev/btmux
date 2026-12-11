; Puts the bundled oodi on the user's PATH: as bin\oodi.exe, a hard link,
; since the install directory also holds the app and its uninstaller.
; PowerShell gets paths through the environment, as they may contain quotes.

; Exits 1 if an oodi.exe of $env:OODI_DIR runs (by either name). Through
; WMI: the installer's 32-bit PowerShell can't read native processes' paths.
!define OODI_RUNNING_SCRIPT `\
  $$ErrorActionPreference = 'Stop'; \
  $$paths = @((Join-Path $$env:OODI_DIR 'oodi.exe'), (Join-Path $$env:OODI_DIR 'bin\oodi.exe')); \
  if (Get-CimInstance Win32_Process -Filter 'Name = ''oodi.exe''' | Where-Object { $$paths -contains $$_.ExecutablePath }) { exit 1 }`

; Appends $env:OODI_BIN_DIR to the user's PATH if $env:OODI_PATH_ADD is
; set and it isn't there (exiting 2 without its oodi.exe), else removes it.
; Keeps the value's type, unexpanded %VARIABLES%, and other entries as they
; are (.NET's Environment API would expand them).
!define OODI_PATH_SCRIPT `\
  $$ErrorActionPreference = 'Stop'; \
  $$d = $$env:OODI_BIN_DIR; \
  $$add = [bool]$$env:OODI_PATH_ADD; \
  if ($$add -and -not (Test-Path -LiteralPath (Join-Path $$d 'oodi.exe') -PathType Leaf)) { exit 2 }; \
  $$k = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment'); \
  $$raw = $$k.GetValue('Path', $$null, 'DoNotExpandEnvironmentNames'); \
  $$all = @(if ($$null -ne $$raw) { ([string]$$raw) -split ';' }); \
  $$rest = @($$all | Where-Object { $$_.TrimEnd('\') -ne $$d }); \
  $$has = $$rest.Count -lt $$all.Count; \
  if ($$add -eq $$has) { exit 0 }; \
  $$new = if ($$add) { (@(([string]$$raw).TrimEnd(';')) + $$d | Where-Object { $$_ }) -join ';' } else { $$rest -join ';' }; \
  $$kind = if ($$null -ne $$raw) { $$k.GetValueKind('Path') } else { 'ExpandString' }; \
  if ($$new) { $$k.SetValue('Path', $$new, $$kind) } else { $$k.DeleteValue('Path') }`

!macro OODI_POWERSHELL SCRIPT
  nsExec::ExecToLog `powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "${SCRIPT}"`
  Pop $0
!macroend

; Waits for running servers of this installation, which would keep their
; files, to stop: the app's checks only find the app itself.
!macro OODI_CHECK_RUNNING
  System::Call 'kernel32::SetEnvironmentVariable(t "OODI_DIR", t "$INSTDIR")'
  ${Do}
    !insertmacro OODI_POWERSHELL "${OODI_RUNNING_SCRIPT}"
    ${If} $0 != 1
      ${Break}
    ${EndIf}
    ${If} ${Cmd} `MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "oodi is running from $INSTDIR. Quit the oodi Desktop app, stop any oodi server it kept running or that you started with the oodi command, then choose Retry." /SD IDCANCEL IDCANCEL`
      Abort "oodi is running from $INSTDIR."
    ${EndIf}
  ${Loop}
!macroend

!macro OODI_SET_PATH ADD
  System::Call 'kernel32::SetEnvironmentVariable(t "OODI_BIN_DIR", t "$INSTDIR\bin")'
  System::Call 'kernel32::SetEnvironmentVariable(t "OODI_PATH_ADD", t "${ADD}")'
  !insertmacro OODI_POWERSHELL "${OODI_PATH_SCRIPT}"
  ; HWND_BROADCAST, WM_SETTINGCHANGE: new terminals see the change.
  SendMessage 0xFFFF 0x1A 0 "STR:Environment" /TIMEOUT=5000
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro OODI_CHECK_RUNNING
!macroend

!macro NSIS_HOOK_POSTINSTALL
  CreateDirectory "$INSTDIR\bin"
  Delete "$INSTDIR\bin\oodi.exe"
  System::Call 'kernel32::CreateHardLinkW(w "$INSTDIR\bin\oodi.exe", w "$INSTDIR\oodi.exe", p 0) i .r0'
  ${If} $0 = 0
    CopyFiles /SILENT "$INSTDIR\oodi.exe" "$INSTDIR\bin\oodi.exe"
  ${EndIf}
  !insertmacro OODI_SET_PATH 1
  ${If} $0 != 0
    DetailPrint "Could not add $INSTDIR\bin\oodi.exe to PATH ($0)."
    MessageBox MB_OK|MB_ICONEXCLAMATION "oodi Desktop is installed, but the oodi command couldn't be added to your PATH. Run $INSTDIR\oodi.exe directly, or reinstall." /SD IDOK
    SetErrorLevel 2
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro OODI_CHECK_RUNNING
!macroend

; After the uninstaller's checks, which can abort it.
!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$INSTDIR\bin\oodi.exe"
  RMDir "$INSTDIR\bin"
  RMDir "$INSTDIR"
  ; An update reinstalls it.
  ${If} $UpdateMode <> 1
    !insertmacro OODI_SET_PATH ""
    ${If} $0 != 0
      DetailPrint "Could not remove $INSTDIR\bin from PATH ($0)."
      MessageBox MB_OK|MB_ICONEXCLAMATION "Could not remove $INSTDIR\bin from your PATH. Remove it in Settings > System > About > Advanced system settings > Environment Variables." /SD IDOK
    ${EndIf}
  ${EndIf}
!macroend
