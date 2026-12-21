; Hard Pause installer hooks (Tauri NSIS, per-machine).
;
; - First install: the app enrolls the user and installs the service (setup screen).
; - Update: the service runs this installer silently as SYSTEM. The service is stopped
;   before files are replaced, then registered again with the new programs.
; - Uninstall: refused while any block or browser protection is not inactive.

!define HP_SERVICE "$INSTDIR\hard-pause-service.exe"
!define HP_CLI "$INSTDIR\hard-pause.exe"
!define HP_APP "$INSTDIR\HardPause.exe"

; Each hook saves $0 and $1 and restores them on every exit, so the Tauri installer
; keeps its own values.

; Sets $0 to 0 if the HardPause service exists.
!macro HP_SERVICE_EXISTS
  nsExec::ExecToStack '"$SYSDIR\sc.exe" query HardPause'
  Pop $0
  Pop $1
!macroend

!macro NSIS_HOOK_PREINSTALL
  Push $0
  Push $1
  !insertmacro HP_SERVICE_EXISTS
  ${If} $0 == 0
    nsExec::ExecToStack '"${HP_SERVICE}" stop-for-update'
    Pop $0
    Pop $1
    ${If} $0 != 0
      MessageBox MB_ICONSTOP|MB_OK "Hard Pause is already installed. Update it from the Hard Pause app.$\r$\n$\r$\n$1" /SD IDOK
      Pop $1
      Pop $0
      Abort
    ${EndIf}
  ${EndIf}
  Pop $1
  Pop $0
!macroend

!macro NSIS_HOOK_POSTINSTALL
  Push $0
  Push $1
  !insertmacro HP_SERVICE_EXISTS
  ${If} $0 == 0
    nsExec::ExecToStack '"${HP_SERVICE}" install --client "${HP_APP}" --client "${HP_CLI}"'
    Pop $0
    Pop $1
    ${If} $0 != 0
      MessageBox MB_ICONEXCLAMATION|MB_OK "Hard Pause protection could not restart. Open Hard Pause to finish setup.$\r$\n$\r$\n$1" /SD IDOK
    ${EndIf}
  ${EndIf}
  Pop $1
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Push $0
  Push $1
  nsExec::ExecToStack '"${HP_CLI}" can-uninstall'
  Pop $0
  Pop $1
  ${If} $0 == 3
    MessageBox MB_ICONSTOP|MB_OK "Hard Pause protection is still active. End your plans and browser protection in Hard Pause, wait for the full unlock, then uninstall." /SD IDOK
    Pop $1
    Pop $0
    Abort
  ${EndIf}
  nsExec::ExecToStack '"${HP_SERVICE}" uninstall'
  Pop $0
  Pop $1
  ${If} $0 != 0
    MessageBox MB_ICONSTOP|MB_OK "Hard Pause protection could not be removed. Nothing was uninstalled.$\r$\n$\r$\n$1" /SD IDOK
    Pop $1
    Pop $0
    Abort
  ${EndIf}
  Pop $1
  Pop $0
!macroend
