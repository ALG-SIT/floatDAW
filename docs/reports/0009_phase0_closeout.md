# 0009 Phase 0 Closeout

Date: 2026-06-11
Scope: Phase 0残項目クローズアウト(機能追加なし)

## 1. SplitClip UI方式の選定理由と動作確認

### 選定
採用方式: **a. 選択clip + Sキー -> 再生ヘッド位置で分割**

選定理由:
- 既存UIが既に`playheadSample`を常時保持しており、追加の座標変換やコンテキストメニュー導線が不要
- WebGLキャンバス上のマウス位置依存(b案)はpointer座標の解像度差・自動テスト難易度が高い
- c案は新しいUI surface(メニュー)が必要になり、Phase 0 closeoutの最小差分方針に反する

### 実装要点
- 実装ファイル:
  - `apps/desktop/src/Timeline.tsx`
  - `apps/desktop/src/App.tsx`
- 仕様:
  - 選択clipがあり、`S`押下時の分割位置がclip内部(`0 < at < clip_len`)のときのみ`split_clip`を発行
  - clip外は**UI側で無効化**(コマンド未発行)
  - `right_clip`はUIでUUID生成
  - Snap ON時は拍量子化、OFF時は生sample
    - Phase 0ではtempo編集未公開のため定数120 BPM基準で拍量子化
- キー入力ガード:
  - `input`/`textarea`/contentEditable内の`S`入力は無視

### 検証
- 追加テスト: `apps/desktop/src-tauri/tests/facade_flow.rs`
  - `split_clip_round_trips_through_undo_and_redo`
  - 検証内容: split -> undo(1clipへ復帰) -> redo(2clipへ再分割)

## 2. peak cache無効化修正

### 問題
`Timeline`の`peaksRef`/`pendingPeaksRef`がrevision変化時(undo/redo/import)に維持され、表示がstale化するケースがあった。

### 修正
- 実装ファイル:
  - `apps/desktop/src/Timeline.tsx`
  - `apps/desktop/src/renderer.ts`
  - `apps/desktop/src/WebGL2Renderer.ts`
- 変更内容:
  - `Timeline`に`revision`をprop追加
  - revision変更時に
    - `peaksRef.clear()`
    - `pendingPeaksRef.clear()`
    - `renderer.clearPeaks()`
  - `TimelineRenderer`へ`clearPeaks()`追加

### 再現/確認手順(修正前後比較)
1. importして波形表示
2. undo/redoでrevisionを変化
3. 修正前: stale波形が残留し得る
4. 修正後: cache全クリア後に可視clip再取得され、表示が追従

## 3. bridge flakinessの原因切り分けと修正

### 切り分け
0008で推定された「同一pidでのUnix socket競合」を再検証。

観測:
- socket path自体は起動ごとUUIDで一意化済み
- 失敗はlistener accept loopの一過性エラー/割り込み時の脆弱性と、discovery tmpファイル名固定による競合余地が主因

### 修正
- 実装ファイル: `crates/float-tools/src/bridge.rs`
- 変更内容:
  - discovery tmpを固定名`bridge.json.tmp`から`bridge-<uuid>.tmp`へ変更
  - accept loopで以下を回復可能扱い:
    - `Interrupted`
    - `ConnectionAborted`
    - `ConnectionReset`
    - `BrokenPipe`
  - 非recoverableでも即breakせず短sleepして継続

### 検証
- コマンド(既定thread数・無指定):
  - `for i in 1..10; cargo test -p float-desktop --test facade_flow bridge_proposal_ui_adoption_and_mcp_history_share_one_command_bus`
- 結果: **10/10連続PASS**

## 4. E2E依存の決定と実行ログ

### 決定
方式: **WDIO系を`apps/desktop/package.json`のdevDependenciesにlock**

追加(固定):
- `@wdio/cli`
- `@wdio/local-runner`
- `@wdio/mocha-framework`
- `@wdio/spec-reporter`
- `@wdio/tauri-service`
- `@wdio/types`
- `webdriverio`

付随修正:
- `apps/desktop/vitest.config.ts`を追加し、`npm test`が`node_modules`テストを拾わないように制限
- `apps/desktop/e2e/wdio.config.ts`のspec path/capability pathを修正

### 実行結果
- `npm run e2e` 実行ログ上、最終的な失敗原因は以下:
  - `Embedded WebDriver server did not become ready ...`
  - `tauri_plugin_wdio_webdriver::init()` 未登録

判断:
- 依存ロック自体は完了
- ただし現行appにはWDIO埋め込みdriver plugin未導入のため、
  **「tauri-driverのcargo installのみで1シナリオ通過」要件は未達**
- 本タスク制約(新機能/新Tauri command追加禁止)を優先し、plugin導入は行わなかった

## 5. 受け入れマトリクス要約

詳細: `docs/reports/phase0_acceptance_matrix.md`

- 達成: 19
- 部分達成: 2
- 未達成: 1

未達成一覧:
- `V32-T6` SetClipTimebase往復不変
  - 理由: v3.3で`quantize_error_samples`仕様へ置換
  - 扱い: Phase 1では旧条件の再達成ではなく、v3.3条件を正として運用

部分達成一覧:
- `V3-1` UI操作=Commandの実機最終確認待ち
- `V3-7` UI採用/却下導線の実機最終確認待ち

## 6. 実行コマンドと出力要約

### Build/Test
- `cd apps/desktop && npm run build`
  - PASS
- `cd apps/desktop && npm test`
  - 初回: WDIO依存追加後にnode_modulesテスト混入でFAIL
  - `vitest.config.ts`追加後: PASS
- `cargo test -p float-desktop --test facade_flow split_clip_round_trips_through_undo_and_redo`
  - PASS
- `for i in 1..10 ... bridge_proposal_ui_adoption...`
  - 10連続PASS

### E2E
- `cd apps/desktop && FLOAT_PROJECT=/tmp/float-e2e.floatproj npm run e2e`
  - FAIL (最終): embedded WebDriver plugin未登録
  - ログ上のエラー:
    - `Embedded WebDriver server did not become ready on port 4445`
    - `ensure it is registered ... tauri_plugin_wdio_webdriver::init()`

## 7. 作業成果物

- `docs/reports/phase0_acceptance_matrix.md`
- `docs/reports/phase0_manual_verification.md`
- `docs/reports/0009_phase0_closeout.md`

## 8. 変更ファイル一覧(実装)

- `apps/desktop/src/Timeline.tsx`
- `apps/desktop/src/App.tsx`
- `apps/desktop/src/renderer.ts`
- `apps/desktop/src/WebGL2Renderer.ts`
- `apps/desktop/src-tauri/tests/facade_flow.rs`
- `crates/float-tools/src/bridge.rs`
- `apps/desktop/e2e/wdio.config.ts`
- `apps/desktop/package.json`
- `apps/desktop/package-lock.json`
- `apps/desktop/vitest.config.ts`
