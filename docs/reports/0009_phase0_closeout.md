# 0009 Phase 0 クローズアウト

日付: 2026-06-11
範囲: Phase 0 の残項目のクローズアウト（機能の追加はしない）

## 1. SplitClip の UI の方式と動作確認

### 選定

採用する方式: **a. 選択したクリップと S キーで、再生ヘッドの位置で分割する**

選定理由:

- 既存の UI がすでに `playheadSample` を常に保持している。そのため、追加の座標変換やコンテキストメニューの導線が要らない。
- WebGL の canvas 上のマウス位置に依存する方式（b 案）は、ポインタ座標の分解能の差があり、自動テストの難易度も高い。
- c 案は新しい UI の面（メニュー）が必要になる。Phase 0 クローズアウトの、差分を最小にする方針に反する。

### 実装の要点

- 実装ファイル:
  - `apps/desktop/src/Timeline.tsx`
  - `apps/desktop/src/App.tsx`
- 仕様:
  - 選択したクリップがあり、`S` を押したときの分割位置がクリップの内部（`0 < at < clip_len`）にあるときだけ `split_clip` を発行する。
  - クリップの外では、UI 側で無効にする（コマンドを発行しない）。
  - `right_clip` の UUID は UI で生成する。
  - スナップが ON のときは拍で量子化し、OFF のときは生のサンプルを使う。
    - Phase 0 ではテンポの編集を公開していないため、定数 120 BPM を基準に拍で量子化する。
- キー入力のガード:
  - `input`、`textarea`、contentEditable の中での `S` の入力は無視する。

### 検証

- 追加したテスト: `apps/desktop/src-tauri/tests/facade_flow.rs`
  - `split_clip_round_trips_through_undo_and_redo`
  - 検証内容: 分割 -> undo（1つのクリップに戻る） -> redo（2つのクリップに再分割される）。

## 2. ピークのキャッシュの無効化の修正

### 問題

`Timeline` の `peaksRef` と `pendingPeaksRef` は、リビジョンが変わったとき（undo、redo、取り込み）に維持されていた。そのため、表示が古いまま残る場合があった。

### 修正

- 実装ファイル:
  - `apps/desktop/src/Timeline.tsx`
  - `apps/desktop/src/renderer.ts`
  - `apps/desktop/src/WebGL2Renderer.ts`
- 変更内容:
  - `Timeline` に `revision` のプロパティを追加する。
  - リビジョンが変わったときに、次を行う。
    - `peaksRef.clear()`
    - `pendingPeaksRef.clear()`
    - `renderer.clearPeaks()`
  - `TimelineRenderer` に `clearPeaks()` を追加する。

### 再現と確認の手順（修正前後の比較）

1. 取り込んで、波形を表示する。
2. undo と redo で、リビジョンを変える。
3. 修正前: 古い波形が残る場合がある。
4. 修正後: キャッシュをすべてクリアした後、可視のクリップを取得し直し、表示が追従する。

## 3. ブリッジの不安定さの原因の切り分けと修正

### 切り分け

0008 で推定した「同じ pid での Unix ソケットの競合」を、再検証した。

観測:

- ソケットのパス自体は、起動ごとに UUID で一意になっている。
- 失敗の主な原因は、listener の accept ループの一時的なエラーと、割り込み時の脆弱性である。加えて、発見用の tmp ファイル名が固定されていたことで、競合する余地があった。

### 修正

- 実装ファイル: `crates/float-tools/src/bridge.rs`
- 変更内容:
  - 発見用の tmp ファイルを、固定名 `bridge.json.tmp` から `bridge-<uuid>.tmp` に変更する。
  - accept ループで、次のエラーは回復可能として扱う。
    - `Interrupted`
    - `ConnectionAborted`
    - `ConnectionReset`
    - `BrokenPipe`
  - 回復不能なエラーでも、すぐに break せず、短く sleep して処理を続ける。

### 検証

- コマンド（既定のスレッド数、指定なし）:
  - `for i in 1..10; cargo test -p float-desktop --test facade_flow bridge_proposal_ui_adoption_and_mcp_history_share_one_command_bus`
- 結果: **10回連続で成功**

## 4. E2E の依存関係の決定と実行ログ

### 決定

方式: **WDIO 系を `apps/desktop/package.json` の devDependencies に固定する**

追加して固定したもの:

- `@wdio/cli`
- `@wdio/local-runner`
- `@wdio/mocha-framework`
- `@wdio/spec-reporter`
- `@wdio/tauri-service`
- `@wdio/types`
- `webdriverio`

付随する修正:

- `apps/desktop/vitest.config.ts` を追加し、`npm test` が `node_modules` 内のテストを拾わないように制限する。
- `apps/desktop/e2e/wdio.config.ts` の spec のパスと capability のパスを修正する。

### 実行結果

- `npm run e2e` の実行ログ上、最終的な失敗の原因は次のとおり。
  - `Embedded WebDriver server did not become ready ...`
  - `tauri_plugin_wdio_webdriver::init()` が登録されていない。

判断:

- 依存関係の固定は完了している。
- ただし、現在のアプリには、WDIO の埋め込みドライバのプラグインが導入されていない。そのため、**「tauri-driver を cargo install しただけで、1つのシナリオが通る」という要件は未達**である。
- 今回の作業の制約（新機能と新しい Tauri コマンドの追加の禁止）を優先し、プラグインの導入は行わなかった。

## 5. 受け入れマトリクスの要約

詳細: `docs/reports/phase0_acceptance_matrix.md`

- 達成: 19
- 部分達成: 2
- 未達成: 1

未達成の一覧:

- `V32-T6` SetClipTimebase の往復不変
  - 理由: v3.3 で `quantize_error_samples` の仕様に置き換えた。
  - 扱い: Phase 1 では、旧条件を再び達成するのではなく、v3.3 の条件を正として運用する。

部分達成の一覧:

- `V3-1` UI の操作 = Command の実機での最終確認を待っている。
- `V3-7` UI の採用と却下の導線の実機での最終確認を待っている。

## 6. 実行したコマンドと出力の要約

### ビルドとテスト

- `cd apps/desktop && npm run build`
  - 成功
- `cd apps/desktop && npm test`
  - 初回: WDIO の依存関係を追加した後、`node_modules` のテストが混入して失敗した。
  - `vitest.config.ts` を追加した後: 成功
- `cargo test -p float-desktop --test facade_flow split_clip_round_trips_through_undo_and_redo`
  - 成功
- `for i in 1..10 ... bridge_proposal_ui_adoption...`
  - 10回連続で成功

### E2E

- `cd apps/desktop && FLOAT_PROJECT=/tmp/float-e2e.floatproj npm run e2e`
  - 最終的に失敗: 埋め込みの WebDriver プラグインが未登録
  - ログ上のエラー:
    - `Embedded WebDriver server did not become ready on port 4445`
    - `ensure it is registered ... tauri_plugin_wdio_webdriver::init()`

## 7. 作業成果物

- `docs/reports/phase0_acceptance_matrix.md`
- `docs/reports/phase0_manual_verification.md`
- `docs/reports/0009_phase0_closeout.md`

## 8. 変更したファイルの一覧（実装）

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
