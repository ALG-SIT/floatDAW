; An in-app update starts this installer just before the app exits. Wait for the app to
; finish its normal shutdown: Tauri's own check would kill it after no delay at all, and
; would also kill other Float DAW windows with unsaved work.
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
    ${If} $R9 = 0
      MessageBox MB_OK|MB_ICONEXCLAMATION "Float DAW is still running, so it was not updated. Close every Float DAW window and update again.$\r$\n$\r$\nFloat DAW が起動中のため、更新を中止しました。すべての Float DAW を閉じてから、もう一度更新してください。" /SD IDOK
      Quit
    ${EndIf}
    ; Plugin hosts end with the app. Give the system a moment to release their files.
    Sleep 500
  ${EndIf}
!macroend
