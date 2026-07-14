# タスク0072 オーディオ D&D インポート + ブラウザ試聴 実装報告

## 1. 実装概要
- **タイムラインへのドラッグ&ドロップ取り込み**:
  - `Timeline.tsx` において HTML5 の `dragover` / `drop` イベントハンドラを利用して、ドロップ位置（x座標、y座標）からターゲットトラックおよびドロップ位置（サンプル数）を特定。
  - Tauri の `tauri://drag-drop` リスナーを通じて OS ファイルパスを取得し、親の `handleDroppedFiles` に連携。
  - バックエンド側に新設した Tauri コマンド `import_media_to_track` / `import_media_new_track` を介して、指定のトラック（または新規トラック）の指定サンプル位置に WAV ファイルをインポート・配置するよう実装。
- **ブラウザ/試聴パネル**:
  - `App.tsx` のサイドバーブラウザ（`browser-pane`）に「試聴再生」セクションを追加。
  - ローカルファイルをリストに追加するための Tauri コマンド `pick_audio_file` を新設し、Tauri のダイアログ経由でファイルを選択して試聴リストに登録できるように実装。
  - 登録されたファイルは、Tauri v2 の `convertFileSrc` （`asset:` プロトコル）を使用してブラウザの標準的な `<audio>` 音声再生経路で再生（試聴）可能。
- **i18n の追加**:
  - 試聴再生に関連する UI 文言を `en/ja/ko/de` ロケールに追加。

## 2. 実行結果

### `cargo check` (バックエンド)
```bash
    Checking float-core v0.1.0 (/Volumes/FastSSD02/dev/floatAIDAW/crates/float-core)
    Checking float-clap-host-adapter v0.1.0 (/Volumes/FastSSD02/dev/floatAIDAW/crates/float-clap-host-adapter)
   Compiling float-desktop v0.1.0 (/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri)
    Checking float-media v0.1.0 (/Volumes/FastSSD02/dev/floatAIDAW/crates/float-media)
    Checking float-persist v0.1.0 (/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist)
    Checking float-engine v0.1.0 (/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine)
    Checking float-tools v0.1.0 (/Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 34.90s
```

### `cargo test` (バックエンド)
```bash
   Compiling float-desktop v0.1.0 (/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 6.66s
     Running unittests src/lib.rs (target/debug/deps/float_desktop-8b840878e8b68acd)

running 3 tests
test settings::tests::missing_file_falls_back_to_defaults ... ok
test settings::tests::corrupt_file_returns_error ... ok
test settings::tests::save_and_load_roundtrip ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running unittests src/main.rs (target/debug/deps/float_desktop-65660723d337ae5e)

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests/capability_lint.rs (target/debug/deps/capability_lint-6c1e22d1aac0ee0c)

running 1 test
test registered_commands_permissions_and_main_capability_match ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

     Running tests/facade_flow.rs (target/debug/deps/facade_flow-77fa461015971b75)

running 8 tests
test frontend_split_clip_json_deserializes_at_the_tauri_core_boundary ... ok
test destructive_batch_requires_internal_confirmation_and_rejection_is_unchanged ... ok
test facade_apply_batch_revalidates_untrusted_webview_commands ... ok
test resident_http_server_revalidates_grants_on_every_request ... ok
test split_clip_round_trips_through_undo_and_redo ... ok
test phase_zero_import_mix_transport_undo_and_save_flow ... ok
test consolidate_bakes_clip_state_and_undo_restores_original_waveform ... ok
test bridge_proposal_ui_adoption_and_mcp_history_share_one_command_bus ... ok

test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.19s

     Running tests/startup_contract.rs (target/debug/deps/startup_contract-398eea41bfc6a832)

running 3 tests
test setup_does_not_call_blocking_dialogs ... ok
test tauri_commands_never_block_the_main_thread ... ok
test startup_visibility_and_frontend_readiness_contract_are_present ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

   Doc-tests float_desktop

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
```

### `npx tsc -b` (フロントエンドタイプチェック)
```bash
(コンパイルエラーなしで正常終了)
```

### `npm run build` (フロントエンドビルド)
```bash
vite v8.0.16 building client environment for production...
transforming...✓ 41 modules transformed.
rendering chunks...
computing gzip size...
dist/index.html                   0.44 kB │ gzip:   0.28 kB
dist/assets/index-D1qFGe7c.css   36.37 kB │ gzip:   8.92 kB
dist/assets/index-4MxEz7k9.js   380.90 kB │ gzip: 114.06 kB

[INEFFECTIVE_DYNAMIC_IMPORT] node_modules/@tauri-apps/api/core.js is dynamically imported by src/App.tsx but also statically imported by node_modules/@tauri-apps/api/event.js, src/App.tsx, src/Timeline.tsx, dynamic import will not move module into another chunk.

✓ built in 163ms
```

### `npx vitest run` (フロントエンドユニットテスト)
```bash
 RUN  v4.1.8 /Volumes/FastSSD02/dev/floatAIDAW/apps/desktop

 ✓ src/shortcuts.test.tsx (3 tests) 2ms
 ✓ src/renderer.test.ts (2 tests) 3ms
 ✓ src/components/dbMapping.test.ts (3 tests) 3ms
 ✓ src/arrangementEditing.test.ts (8 tests) 4ms
 ✓ src/realtimeParamPreview.test.ts (3 tests) 4ms
 ✓ src/waveform.test.ts (4 tests) 7ms
 ✓ src/peakCache.test.ts (3 tests) 2ms
 ✓ src/state.test.ts (2 tests) 2ms
 ✓ src/quadPacking.test.ts (2 tests) 3ms
 ✓ src/PianoRoll.test.tsx (7 tests) 3ms
 ✓ src/components/SettingsModal.test.tsx (5 tests) 10ms
 ✓ src/Timeline.test.tsx (3 tests) 7ms
 ✓ src/components/TrackHeader.test.tsx (1 test) 6ms
 ✓ src/i18n.test.ts (5 tests) 10ms
 ✓ src/App.test.tsx (15 tests) 7ms

 Test Files  15 passed (15)
      Tests  66 passed (66)
   Start at  15:05:23
   Duration  269ms (transform 1.23s, setup 0ms, import 1.59s, tests 74ms, environment 1ms)
```

---
**未実装項目: なし**
