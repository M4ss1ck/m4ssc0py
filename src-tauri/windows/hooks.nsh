; The Ctrl+V helper is this same program, so it must end before its file can be replaced.
; Versions without the helper don't know the argument, so ask only if it was turned on.
!macro NSIS_HOOK_PREINSTALL
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "m4ssc0py paste"
  ${If} $0 != ""
  ${AndIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
    nsExec::Exec '"$INSTDIR\${MAINBINARYNAME}.exe" --stop-paste-agent'
    Pop $0
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "m4ssc0py paste"
  ${If} $0 != ""
    Exec '"$INSTDIR\${MAINBINARYNAME}.exe" --paste-agent'
  ${EndIf}
!macroend

; Gives Ctrl+V back to Explorer. An update keeps the user's choice.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode = 1
    nsExec::Exec '"$INSTDIR\${MAINBINARYNAME}.exe" --stop-paste-agent'
  ${Else}
    nsExec::Exec '"$INSTDIR\${MAINBINARYNAME}.exe" --remove-integrations'
  ${EndIf}
  Pop $0
!macroend
