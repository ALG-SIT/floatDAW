# デスクトップ起動のデッドロック対策

## 変更したファイル

- `apps/desktop/src-tauri/src/lib.rs`
- `apps/desktop/src-tauri/src/commands.rs`
- `apps/desktop/src-tauri/tauri.conf.json`
- `apps/desktop/src/App.tsx`
- `apps/desktop/src-tauri/tests/startup_contract.rs`
- `docs/adr/0040-desktop-startup-off-main-thread.md`

## 変更前の呼び出し経路

```text
Tauri main thread
run()
  -> Builder::setup(|app|)
     -> select_project_dir(app.handle())
        -> --project path: return PathBuf without dialog
        -> interactive path: dialog.file().blocking_pick_folder()
     -> SessionGuard::acquire()
     -> propose_autosave_recovery()
        -> dialog.message(...).blocking_show()
        -> accepted: save autosave as current
     -> approve_load_plan()
        -> LoadBackup: dialog.message(...).blocking_show()
        -> EnterRecovery: dialog.message(...).blocking_show()
     -> open_project_service_from_plan()
     -> AudioHost::start()
     -> ResidentHttpServer::start()
     -> BridgeServer::start()
     -> app.manage(DesktopRuntime)
     -> spawn_autosave_timer()
     -> spawn_event_pump()
```

問題は、フォルダ選択ダイアログ、自動保存の復旧ダイアログ、読込計画のダイアログが、すべて Tauri の main スレッド上の `.setup()` 内で実行されうることだった。ダイアログの待機中は main スレッドがブロックされ、イベント処理が進まないため、アプリが応答しないように見えることがある。

## 変更後の呼び出し経路

```text
Tauri main thread
run()
  -> Builder::setup(|app|)
     -> clone AppHandle
     -> spawn std::thread "float-desktop-startup"
     -> return Ok(())
  -> Tauri event loop starts

Startup worker thread "float-desktop-startup"
initialize_desktop_runtime(app_handle)
  -> debug_assert current thread name == "float-desktop-startup"
  -> select_project_dir(&app)
     -> --project path: return PathBuf without dialog
     -> interactive path: dialog.file().blocking_pick_folder()
  -> SessionGuard::acquire()
  -> propose_autosave_recovery()
     -> dialog.message(...).blocking_show()
     -> Yes: save autosave as current
     -> No: return Err, close SessionGuard, app.exit(0)
  -> approve_load_plan()
     -> LoadBackup Yes: continue
     -> LoadBackup No: return Err, close SessionGuard, app.exit(0)
     -> EnterRecovery: show error, return Err, close SessionGuard, app.exit(0)
  -> open_project_service_from_plan()
  -> AudioHost::start()
  -> ResidentHttpServer::start()
  -> BridgeServer::start()
  -> app.manage(DesktopRuntime)
  -> spawn_autosave_timer()
  -> spawn_event_pump()
  -> get_webview_window("main").show()

Frontend mount
  -> invoke("wait_until_ready")
     -> loops until AppHandle::try_state::<DesktopRuntime>() succeeds, bounded at 30s
  -> refresh()
  -> refreshHttpGrants()
  -> listen("float://event")
  -> invoke("subscribe_events")
```

`commands.rs` には、コマンドハンドラのブロッキングダイアログ（`import_media`、`relink_missing_media`、破壊的操作の確認）が残っている。これらは起動の `.setup()` 経路の外にあるため、本対策の対象外である。

## 受け入れ条件の結果

| # | 条件 | 結果 |
|---|---|---|
| 1 | `.setup()` と同期的な起動経路が、`blocking_*` のダイアログを呼ばない | PASS。`.setup()` は `float-desktop-startup` を起動して返るだけになった。ソース契約テスト `setup_does_not_call_blocking_dialogs` が通過する。`lib.rs` には起動用のブロッキングダイアログが残るが、呼び出されるのは worker スレッド上の `initialize_desktop_runtime` からだけである |
| 2 | 起動処理が main スレッド以外で動く | PASS。`.setup()` は名前付きスレッド `float-desktop-startup` を起動する。`initialize_desktop_runtime` には、スレッド名を確かめる debug assert がある |
| 3 | runtime を管理した後にウィンドウを表示する | PASS。`tauri.conf.json` は `"visible": false`。`initialize_desktop_runtime` は `window.show()` より前に `app.manage(runtime)` を呼ぶ |
| 4 | 準備の完了後に、フロントエンドの初期 invoke が競合しない | PASS。`wait_until_ready` が、管理された runtime の状態を確かめる。`App.tsx` は、refresh、grants の更新、イベントの購読、`subscribe_events` の前にこれを待つ |
| 5 | キャンセルや拒否で正しく終了し、SessionGuard の状態が一貫する | PASS（コードの確認による）。フォルダ選択のキャンセルは、guard の取得前に終了する。自動保存の拒否、バックアップの拒否、復旧必須のエラーは起動のエラー経路を通る。guard を取得済みの場合は、`app.exit(0)` の前に明示的に `close()` する。GUI での確認: 未実施 |
| 6 | `--project` 指定時は、ダイアログを出さずに即座に開く | PASS（コードの確認による）。`select_project_dir` は、ダイアログを呼ぶ前に `--project` の次の引数を返す。起動処理として worker スレッドで呼ばれる。起動の手動確認: 未実施 |
| 7 | Rust の build、clippy、fmt が通る | PASS。下記のコマンド結果を参照 |
| 8 | desktop の npm test、tsc、build が通る | PASS。下記のコマンド結果を参照 |
| 9 | 可能な範囲で回帰テストを加える | PASS。`apps/desktop/src-tauri/tests/startup_contract.rs` を追加した。ネイティブのダイアログの動作は自動化していない。このテストはソース構造の回帰を防ぐだけである。macOS での手動確認が必要 |
| 10 | ADR-0040 を追加する | PASS。`docs/adr/0040-desktop-startup-off-main-thread.md` を追加した |

## 検証コマンドの結果

```text
cargo fmt --all --check
PASS, no output.
```

```text
cargo build -p float-desktop
PASS. Finished dev profile for float-desktop.
```

```text
cargo clippy --workspace --all-targets -- -D warnings
PASS. Finished dev profile with float-desktop and workspace targets checked.
```

```text
cargo test -p float-desktop --test startup_contract
PASS. 2 passed; 0 failed.
```

```text
cd apps/desktop && npm test
PASS. Test Files 2 passed; Tests 11 passed.
```

```text
cd apps/desktop && npx tsc -b
PASS, no output.
```

```text
cd apps/desktop && npm run build
PASS. tsc -b and vite build completed; 23 modules transformed.
```

検索による確認:

```text
rg -n "blocking_|\.setup\(|float-desktop-startup|wait_until_ready|visible" \
  apps/desktop/src-tauri/src apps/desktop/src-tauri/tauri.conf.json apps/desktop/src/App.tsx
```

`.setup()` は `lib.rs:122` にあり、`float-desktop-startup` を起動するだけである。`tauri.conf.json` には `visible: false` がある。`wait_until_ready` は native のコマンドとして定義され、`App.tsx` で待たれている。
残る `blocking_*` の検索結果は、worker スレッドから呼ばれる起動用のヘルパー関数と、既存のコマンドハンドラである。

## 未実施の確認

- 手動 GUI 確認：`--project` なしで起動し、フォルダ選択を操作・キャンセルでき、アプリが応答しなくならない（macOS のビーチボールが表示されない）ことを確かめる。
- 手動 GUI 確認: `--project <path>` で起動し、フォルダ選択を出さずにプロジェクトが開くことを確かめる。
- ネイティブのダイアログの動作そのものは自動化していない。追加した回帰テストは、ソース上の起動構造だけを対象にする。
