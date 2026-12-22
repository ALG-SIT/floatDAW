; An in-app update starts this installer just before the app exits. Wait for the app to
; finish its normal shutdown: Tauri's own check would kill it after no delay at all.
!macro NSIS_HOOK_PREINSTALL
  ${If} $UpdateMode = 1
    StrCpy $R8 0
    ${Do}
      nsis_tauri_utils::FindProcess "${MAINBINARYNAME}.exe"
      Pop $R9
      ${If} $R9 <> 0
        ${ExitDo}
      ${EndIf}
      Sleep 250
      IntOp $R8 $R8 + 1
    ${LoopUntil} $R8 >= 120
    ; Plugin hosts end with the app. Give the system a moment to release their files.
    Sleep 500
  ${EndIf}
!macroend
