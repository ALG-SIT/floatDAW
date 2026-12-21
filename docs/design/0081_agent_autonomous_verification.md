# 0081 エージェント自律検証基盤（Headless / Automation RPC / UI観測 / 出力タップ）


## 目的

Float DAW のすべての機能を、人間の目・耳・手を介さずにコーディングエージェントが
「操作 → 観測 → 判定 → 修正」できるようにする。具体的には次の 3 要求を満たす。

1. UI を一切表示せず（起動時のプロジェクト選択ダイアログも含めて）、CLI だけで DAW 全機能を操作する。
2. UI ありの場合も、画面内容の取得・操作・問題発見を CLI から行う。
3. UI の有無にかかわらず、実際に出力される音を取得し数値で確認する。

## 設計時の実装と不足

| 既存資産 | 内容 | 不足 |
| --- | --- | --- |
| `float-audio-lab` | ヘッドレスで CommandBus/Service/RT を駆動し NullBackend 出力 WAV とレポートを出す | create/import/run のみ。全機能ではない |
| `float-daw --mcp-stdio` / Resident HTTP MCP | Tool API（overview, execute_commands, transport, analyze, preview 等） | export, recording, metering, settings, import 等 UI 専用機能がない。外部は `ProposeOnly` |
| `DesktopFacade` + `commands.rs` | Tauri IPC の約 60 コマンド＝全機能の正 | Tauri `State`/`AppHandle` 経由でしか呼べない |
| wdio E2E（`e2e` feature） | ネイティブ WKWebView を WebDriver で操作 | 起動が重く、スクリーンショットは可能だが構造化状態がない |
| Playwright（`playwright/`） | Chromium で React UI を動かすが IPC はモック | 実バックエンドに繋がっていない |

## 採用した設計

### 層 1: 非対話起動（`float-desktop`）

* `--project PATH` は従来通りダイアログを省略する。追加で `--non-interactive` を導入し、
  復旧提案（unclean shutdown）・バックアップ確認・回復不能エラーのダイアログを一切出さず、
  `--on-unclean {recover|discard}`（既定 `discard`）、`--on-backup {accept|abort}`（既定 `abort`）
  で決定する。`--non-interactive` で `--project` が無い場合は即エラー終了（exit 2）。
  環境変数 `FLOAT_NON_INTERACTIVE=1` は同義。
* `--headless` は Tauri を初期化せず、ウィンドウもメニューも作らない。`--non-interactive` を含意する。
  Engine Service、AudioHost（`--no-audio` で NullBackend）、Bridge、Resident HTTP MCP、
  Automation RPC を起動し、SIGINT/SIGTERM または RPC `shutdown` まで常駐する。

### 層 2: Automation RPC（ヘッドレス・GUI 共通）

* 実装場所: `apps/desktop/src-tauri/src/automation.rs`（feature `automation`。`e2e` は `automation` を含意）。
  release_purity テストで製品ビルドに含まれないことを検証する。ヘッドレスバイナリは常に有効。
* トランスポート: Unix ドメインソケット、改行区切り JSON。発見ファイル `<project>/.floatdaw/automation.json`
  （`{"socket_path","token","pid","http_url"}`、0600）。既存 `bridge.json` と同じ流儀。
* リクエスト `{"id":<any>,"token":"…","method":"<name>","params":{…}}`
  レスポンス `{"id":<any>,"result":…}` または `{"id":<any>,"error":{"message":"…"}}`。
  `{"method":"subscribe"}` を送った接続には以後 `{"event":"<name>","payload":…}` が push される
  （`float://event`, `float://import-progress`, `float://export-progress`）。
* メソッド名は Tauri コマンド名と同一（`apply_batch`, `query_state`, `transport_control` …）。
  params は Tauri と同じ snake_case キー（Tauri 側は camelCase 変換を受けるが RPC は snake_case 固定）。
  契約テスト `automation_contract.rs` が `base_invoke_handler` の全コマンド名を RPC ディスパッチが
  カバーすることを検証する（追加漏れを CI で検出）。
* Tauri 固有コマンドの扱い: `pick_audio_file` → error "unavailable in automation; pass a path"、
  `confirm_destructive` → params に `approve: bool` を取り、ダイアログを出さない。
  `wait_until_ready` → 即 Ok。`ui_health_enabled`/`frontend_log`/`report_ui_health` は GUI かつ `e2e` 時のみ。
* 追加メソッド（RPC のみ）: `ping`, `describe`（メソッド一覧と params スキーマ概要）, `shutdown`,
  `capture_start {path, sample_rate?}` / `capture_stop` → `OutputCaptureReport`, `capture_status`,
  `runtime_metrics`（xrun, callback timing, graph swaps）, `wait_revision {min_revision, timeout_ms}`,
  `wait_transport {playing: bool, timeout_ms}`。
* `export_audio` は既定でジョブ開始のみを応答する。`"wait": true`（任意）を付けた場合のみ、
  ジョブ開始前にイベント購読を始め、このジョブの終端 `float://export-progress`（`done`、`error`、`artifact`）
  まで応答を保留する。`timeout_ms`（任意、`wait` と共に指定）で待ち上限を設け、
  超過時はジョブを残したままエラーを返す。
* HTTP: 同一ディスパッチを `POST http://127.0.0.1:<port>/invoke/<method>`（body=params JSON、
  ヘッダ `Authorization: Bearer <token>`）と `GET /events`（SSE）でも提供する。これは層 3 の
  ブラウザ UI が `__TAURI_INTERNALS__` shim から呼ぶための経路。CORS は `http://127.0.0.1:*` のみ許可。
* 権限: RPC は信頼済み UI と同じ `ExecuteSafe` で Facade を呼ぶ（外部 MCP の `ProposeOnly` とは別物）。
  ソケットは 0600、トークン必須。ネットワーク露出はしない。

### 層 3: UI 観測・操作

* `apps/desktop/src/remoteBackend.ts`: `import.meta.env.VITE_FLOAT_REMOTE_BACKEND` が設定されている
  場合のみ `window.__TAURI_INTERNALS__` を HTTP/SSE 実装で差し替える（`invoke` → `/invoke/<cmd>`、
  `plugin:event|listen` → SSE 購読）。production ビルドでは定義されないため到達不能。
  camelCase → snake_case 変換は shim 側で行う（Tauri の挙動を再現）。
* `window.__FLOAT_AUTOMATION__`（`--mode test` または remote backend 時のみ）:
  `snapshot()` が UI の構造化状態を返す（表示中トラック・クリップ矩形・選択・トランスポート表示値・
  開いているパネル/ダイアログ・タイムライン viewport・直近エラー・console 捕捉）。
  `actions()` が data-testid 付きの操作可能要素一覧を返す。
* `scripts/floatui.mjs`（Playwright）: `launch|screenshot|snapshot|dom|click|type|press|eval|console|close`。
  Vite dev server と Chromium を起動し、実バックエンド（層 2 の HTTP）に接続する。
  スクリーンショットは WebGL キャンバスを含む。
* ネイティブ WKWebView 固有の確認（フォーカス・WebContent suspension・IPC 実体）は既存 wdio E2E を維持。

### 層 4: 出力音の検証

* `float-engine::capture`（実装済み）: `RtProcessor::process` の全終了経路で `OutputTapSink::push`
  を呼ぶ。無効時は relaxed atomic load 1 回、有効時は事前確保 rtrb リングへの bounded copy のみ。
  溢れは待たずに `dropped_samples` に計上。非 RT 側 `OutputTap::start_capture(path, sr)` が
  writer thread で 32bit float WAV を書き、`stop()` が `OutputCaptureReport`
  （frames, dropped, peak, rms, non_finite, max_adjacent_step, silent_frames）を返す。
  `EngineServiceThread::output_tap()` で取得。GUI の実デバイス再生でも同じ経路で「実際に出た音」を保存できる。
* `float-audio-lab analyze --wav A [--kind full|loudness|spectrum|diagnostics] [--report-json]` と
  `compare --wav A --reference B [--tolerance]`（max abs diff, RMS diff, SNR dB, 長さ差, first divergence）。
  `float_dsp::analyze_interleaved` を再利用し、Tool API の `analyze_audio` と同じ数値定義にする。

## 却下した案

* screencapture / WKWebView snapshot による GUI スクリーンショット: objc unsafe 境界の拡大と
  Screen Recording 権限が必要。ブラウザ（Playwright）で同じ React コードを実バックエンドに繋ぐ方が
  情報量（DOM/console/構造化状態）が多く、権限も不要。
* MCP Tool API を拡張して全機能を載せる: MCP は AI パートナー向け語彙（提案・ドラフト）であり、
  export/recording/settings のような UI 運用機能を載せると `ProposeOnly` 境界が曖昧になる。
  RPC は「UI と同じ立場」で Facade を呼ぶ別経路として分離する。
* BlackHole 等の仮想オーディオデバイス: 外部依存。タップの方がデバイス非依存で bit-exact。

## 受け入れ条件

1. `float-desktop --headless --project /tmp/x.floatproj --new-project --no-audio` がウィンドウを出さず起動し、
   `floatctl` から `query_state`, `apply_batch`(AddTrack), `create_midi_clip`, `transport_control`,
   `export_audio`, `save_project`, `capture_start/stop` が成功する。
2. `cargo test -p float-desktop` に RPC 契約テストが含まれ、Tauri コマンド追加時に RPC 未対応なら失敗する。
3. `--non-interactive` 指定時、どの分岐（unclean/backup/recovery）でもダイアログ API が呼ばれない（テストで確認）。
4. `npm run dev` + `VITE_FLOAT_REMOTE_BACKEND` で React UI が実バックエンドに接続し、`floatui snapshot` と
   `floatui screenshot` が取得できる。`floatui click add-audio-track` の後に `floatctl query_state` の track 数が増える。
5. `float-audio-lab analyze` が既存の `run --output-wav` の出力を解析でき、`compare` が同一ファイルで SNR=inf を返す。
6. release ビルドに automation ソケット・HTTP が含まれない（release_purity）。
7. AGENTS.md と `docs/ai/agent_verification_guide.md` にエージェント向け手順が書かれている。
