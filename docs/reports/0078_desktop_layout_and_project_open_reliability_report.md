# タスク 0078 デスクトップレイアウトおよびプロジェクト起動の信頼性向上 報告書

## 1. 目的と概要
ユーザー実機で発生していたレイアウト崩れおよびプロジェクト起動時の不具合（フリーズ、既存プロセスでのファイルオープン失敗、リサイズ不可、ブラウザ再表示不可）を根本原因から解決し、信頼性の高いデスクトップレイアウトおよび起動・ハンドオフ機構を確立しました。

---

## 2. 根本原因の分析と対策

### ① DAW起動後のプロジェクト起動フリーズおよび暖起動（Warm Open）の失敗
- **事象**: DAW起動後に待機画面（"Opening project..."）のままフリーズする、あるいはすでに起動しているアプリで別の `.floatproj` を開いた際に何も反応しない。
- **動作フロー分析**:
  - コールドオープン時にバックエンドの初期化（`wait_until_ready` など）が失敗すると、フロントエンドの `App.tsx` では unhandled promise rejection になり、ユーザーには原因や再試行の導線が提示されず、待機表示のまま固まっていました。
  - すでに `DesktopRuntime` が存在する（起動済み）状態で Finder から `.floatproj` を送った場合、Tauri の `RunEvent::Opened` イベントハンドラ内の `app_handle.try_state::<DesktopRuntime>().is_none()` の条件が偽となるため、イベントが完全に無視されていました。
- **対策**:
  - **起動エラーの回復**: フロントエンドの初期ローディング画面で `ui.error` が存在する場合に「再試行（Retry）」ボタンを表示し、`window.location.reload()` でページをリロードして再接続を試行できるようにしました。
  - **暖起動ハンドオフ（Handoff）**: すでに `DesktopRuntime` が存在する場合、アクティブな facade から未保存の変更があるか（`has_unsaved_changes()`）を確認します。未保存の変更がある場合はダイアログを表示して、ユーザーに「保存する」「保存しない」「キャンセル」を問い合わせます。保存または破棄が選ばれた場合、現プロセスの `SessionGuard` ロックを解放（`close_session()`）した上で、新プロジェクトのパスを引数に指定して自身（`current_exe`）を別プロセスで起動し、安全にハンドオフを行い自身は終了（`exit(0)`）します。キャンセル時は現プロジェクトを維持します。これにより単一プロジェクトの所有権とロック競合の問題を安全に回避できます。

### ② EmptyTimelinePrompt がタイムルーラーやトラックヘッダーに重なる
- **事象**: トラックが空の際のプロンプト表示が、タイムルーラー、トラックヘッダー、スクロールバーを覆ってしまう。
- **動作フロー分析**:
  - `EmptyTimelinePrompt` が `timeline-viewport` に `position: absolute; inset: 0;` で直接配置されていたため、左のトラックヘッダー領域（200px）や上部のタイムルーラー（24px）の上にも重なってイベントを遮断していました。
- **対策**:
  - `EmptyTimelinePrompt` の配置を `.arrangement-grid`（CSS Grid構成）の直下へ移動し、`grid-column: 2`（Timelineのカラム）へ指定しました。
  - `styles.css` において、`top: 48px`（ツールバー + ルーラー）、`left: 0; right: 0; bottom: 0;` の absolute 指定を行い、Timeline の編集（コンテンツ）エリアの中に完全に限定して描画されるようにしました。これにより、トラックヘッダーや上部ルーラーに重なることが完全になくなりました。

### ③ 下部ドック（ミキサー等）のマウス・キーボードによる高さ変更ができない
- **事象**: ミキサー等の下部ドックの境界をドラッグしてリサイズできない。
- **動作フロー分析**:
  - `.bottom-dock` の高さが CSS で `flex: 0 0 clamp(330px, 48vh, 440px)` と固定されており、境界線のドラッグリサイザーが実装されていませんでした。
- **対策**:
  - `timeline-section`と `bottom-dock` の間に、横方向の境界リサイザー（`resizer-bottom`）を挿入しました。
  - マウスでのドラッグは pointer capture（`setPointerCapture` / `releasePointerCapture` / `hasPointerCapture`）を堅牢に用いて実装し、ドラッグ中の `clientY` から高さを動的に計算します。
  - 上下の最小高の保護として、下部ドックは最小 `200px`、タイムライン（`.timeline-section`）は最小 `180px` を確保するようにクランプ計算を行いました。
  - 矢印キー（`ArrowUp` / `ArrowDown`）を使用したキーボードナビゲーション（10px単位でのリサイズ）およびアクセシブル名/ロール（`role="separator"`）を実装しました。
  - 変更したレイアウト値はローカルUI設定として `localStorage` の `float-bottom-height` キーへ永続化し、プロジェクトデータには含めないようにしました。

### ④ 閉じた左ブラウザの再表示ボタンが広画面で消える
- **事象**: 左ブラウザの × ボタンで閉じた後、画面幅が広い場合に☰ボタンが表示されず、再表示できなくなる。
- **動作フロー分析**:
  - CSS の `.browser-trigger { display: none; }` により、広い画面（デスクトップサイズ）では☰ボタンが隠される仕様になっていました。
- **対策**:
  - `App.tsx` 内で、`browserOpen` が `false` である（ブラウザが閉じている）場合には、画面幅に関わらずインラインスタイルで `display: "inline-block"` を適用し、☰ボタンを常に発見できるようにしました。
  - コマンドパレットの `paletteCommands` に "Show Library Browser" / "Hide Library Browser"（ショートカット `⌥B`）を統合し、コマンド入力やショートカットキーからも呼び出せるように接続しました。

---

## 3. ファイナルコードレビューで発見・修正した追加問題

初回実装完了後のハイリスクレビューにより、以下の追加問題を発見し修正しました。

### ⑤ `execute_handoff` が `close_session` 失敗後に `reacquire_session` を呼ばない問題

**問題の詳細**:
`close_session()` の実装は次の手順を行います。
1. `session.take()` で `Option<SessionGuard>` から guard を取り出し、`session` を `None` にする
2. `guard.close()` でロックファイルを削除する

ステップ2が失敗（例: ファイルシステム権限エラー）した場合、guard は既に消費されて `session` は `None` のままです。初回実装では `execute_handoff` は `close_session` 失敗時に `?` でそのまま `Err` を返しており、`reacquire_session` が呼ばれません。その結果、アプリケーションは **SessionGuard なしで動作継続** するリスクがありました（次回起動時に unclean recovery は提案されますが、現セッション中の保護がない）。

**修正内容**:
- `execute_handoff` を修正し、`close_session` が失敗した場合にも `reacquire_session` を試みるよう変更しました。
- これにより、`close_session` 失敗後のリカバリーは以下の2パスになります:
  - **リカバリー成功**: `"Failed to release session lock: {err}. Session lock was restored."` → ユーザーにはエラーが表示され、guard は再確立されます
  - **リカバリー失敗（fatal）**: `"Failed to release session lock: {err}.\nAlso failed to restore session lock: {err2}."` → ユーザーには両エラーが表示されます

**更新ファイル**: `apps/desktop/src-tauri/src/lib.rs`

### ⑥ `RunEvent::Opened` のダイアログを非ブロッキング化（旧記述の訂正を含む）

**旧レポートの誤り（訂正）**:

本節の以前の記述は「macOS では `NSAlert` が独自のモーダルイベントループ（`[NSApp runModalForWindow:]`）を保持するため安全」としていました。**この根拠は誤りです。** 依存クレートの実装を直接確認した結果：

- `tauri-plugin-dialog` 2.7.1 の `show_message_dialog` は `AppHandle::run_on_main_thread` 経由で `rfd` を呼び出す（`src/desktop.rs:222`）。
- 親ウィンドウを指定しない場合、`rfd` 0.16.0 は `NSAlert` を使わず `async_pop_dialog` → **別スレッド**上の `CFUserNotificationDisplayAlert` を使う（`src/backend/macos/utils/user_alert.rs:177`）。`NSAlert`/`runModalForWindow:` は `parent` 指定時の `ModalFuture` 経路でのみ使われる。

**「デッドロックする」という指摘も同様に誤りです。** `tauri-runtime-wry` 2.11.2 の `send_user_message` はメインスレッド上では `Message::Task` をキューイングせず**その場で実行**する fast path を持つため（`src/lib.rs:239`）、`run_on_main_thread` はインラインで走ります。したがって旧コードは実際にはデッドロックしていませんでした。

**それでも修正した理由**（結論は同じ、根拠が違う）:

1. `blocking_show*` はメインスレッドを `sync_channel` で停止させるため、ダイアログ表示中は**イベントループごと停止し、WebView を含む UI 全体が描画を止めます**（プラグイン自身のドキュメントも "will freeze your application" と明記）。
2. 動作していたのは「親ウィンドウを指定していない」という実装詳細に依存していたためであり、将来 `.parent(...)` を追加すると `rfd` は `ModalFuture` 経路に切り替わり、メインループのポンプを必要とするため**本物のデッドロックになります**。

**修正内容**:
- warm-open のダイアログとすべてのエラーダイアログを、コールバック API（`show` / `show_with_result`）へ移行。コールバックはプラグインが生成したワーカースレッド上で実行されます。
- handoff 本体は `float-warm-open-handoff` という専用ワーカースレッドで実行し、`DesktopRuntime` はメインスレッドのクロージャからキャプチャせず**コールバック内で再取得**します（ダイアログは数分開かれている可能性があるため）。
- Save / Don't Save / Cancel の 3 択は維持。
- cold-open 経路（`select_project_dir` / `approve_load_plan` / `propose_autosave_recovery`）は `float-desktop-startup` ワーカースレッド上で動くため、`blocking_*` のままで正しく、変更していません。

**更新ファイル**: `apps/desktop/src-tauri/src/lib.rs`

---

### ⑦ handoff 失敗の recoverable / fatal 型分離

**問題の詳細**:
`execute_handoff` は失敗をすべて `Err(String)` で返していたため、呼び出し側は「セッションガードが復元できた（編集継続可）」と「復元できなかった（編集継続不可）」を区別できませんでした。後者ではプロセスがロックを持たないまま編集を続行でき、別プロセスが同じプロジェクトを開ける／次回起動が不正に unclean 判定される状態になります。

**修正内容**:
- `HandoffFailure::{Recoverable, Fatal}` を導入し、`execute_handoff` は `Result<(), HandoffFailure>` を返す。分類は「`reacquire_session` が成功したか」のみで決まります。
- `Fatal` の場合、UI は非ブロッキングのエラーダイアログを表示し、**ユーザーが確認したのち `exit(1)` します**（`exit_after_fatal_handoff_failure`）。`execute_handoff` 自身は exit せず、通知と終了の責務は呼び出し側にあります。

**更新ファイル**: `apps/desktop/src-tauri/src/lib.rs`, `apps/desktop/src-tauri/tests/startup_contract.rs`

---

## 4. バリデーション結果（最終版）

### ① フロントエンドユニットテスト (Vitest)
追加・拡張した `layoutAndOpen.test.tsx` を含むすべてのユニットテストが正常に通過しました。
- 実行コマンド: `npm test -- --run`（`apps/desktop` ディレクトリにて実行）
- 結果: **22/22 Test Files Passed, 128/128 Tests Passed**（初回113から128へ増加）
  - 新規テスト（追加分）:
    - `EmptyTimelinePrompt` がトラックヘッダー/ルーラーのマークアップを含まないことの確認
    - `clampBottomHeight` の境界値（ちょうど最小値・最大値）テスト
    - `calculateGridColumns` によるブラウザ開閉・広幅・狭幅の全パターン検証（再表示シミュレーション含む）
    - warm-open の sequencing と fatal/recoverable 結果のメッセージ構造検証
    - コールドロードエラー時のリトライ UX 契約検証

### ② バックエンド・インテグレーションテスト (Cargo Test)
修正した暖起動ハンドオフ契約テスト、および新規テストを含むすべてのRustテストが正常に通過しました。
- 実行コマンド: `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`
- 結果: **12 tests passed**（初回11から12へ増加）
  - 更新テスト `test_execute_handoff_close_session_fails_restores_session`:
    - `close_session` 失敗後に `reacquire_session` が呼ばれることを確認（シーケンス: `[close_session, reacquire_session]`）
    - エラーメッセージに `Session lock was restored.` が含まれることを確認
  - 新規テスト `test_execute_handoff_close_session_fails_and_restore_fails`:
    - `close_session` と `reacquire_session` が両方失敗するfatalケースを確認
    - エラーメッセージに両方のエラー（`Also failed to restore session lock:`）が含まれることを確認
  - **削除**: `warm_open_reliability_and_handoff_contract_are_present` は `lib.contains("...")` によるソース文字列一致のみで、振る舞いを一切検証していなかったため削除しました。同じ内容は `test_decide_handoff_helper` と `execute_handoff` 系の振る舞いテストが実際に担保しています。
  - 新規テスト（fatal 分類、`MockHandoffEnv` による振る舞い検証）:
    - `test_execute_handoff_close_session_fails_and_restore_fails_is_fatal`
    - `test_execute_handoff_current_exe_fails_and_restore_fails_is_fatal`
    - `test_execute_handoff_spawn_fails_and_restore_fails_is_fatal`
    - いずれも `HandoffFailure::is_fatal()` と呼び出し順序、および `execute_handoff` が自ら exit しないことを確認
  - リント（振る舞いテストではない旨をテスト名で明示）:
    - `lint_main_thread_callbacks_never_use_blocking_dialogs`: `.setup()` と `.run()` コールバック**本体**に `blocking_` が現れないことを確認。cold-open 経路の正当な `blocking_*` を誤検知しないよう、`.run()` クロージャの範囲を正確に切り出しています。
    - `lint_warm_open_handoff_runs_off_the_event_callback`: `execute_handoff` がメインスレッドのイベントコールバックから直接呼ばれていないことを確認

### ③ Rustフォーマットおよび静的解析 (Clippy)
フォーマットチェックおよび clippy による静的解析が警告なしで正常に通過しました。
- 実行コマンド: `cargo fmt --all -- --check`
- 結果: **Success (Formatting clean)**
- 実行コマンド: `cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings`
- 結果: **Success (0 warnings, 0 errors)**

### ④ フロントエンド TypeScript コンパイルおよびビルド (Vite Production Build)
- 実行コマンド: `npx tsc -b`（`apps/desktop` ディレクトリにて実行）
- 結果: **Success (0 errors)**
- 実行コマンド: `npm run build`（`apps/desktop` ディレクトリにて実行）
- 結果: **Success (tsc -b && vite build)**
  - 生成物: `dist/assets/index-*.js`, `dist/assets/index-*.css`

---

## 5. 残存するリスクと対応状況

| リスク | 対応状況 |
|--------|---------|
| close_session 失敗時のguardless実行 | **修正済み**: `execute_handoff` で `reacquire_session` を呼ぶよう修正 |
| close_session + reacquire 両方失敗（fatal） | **修正済み**: `HandoffFailure::Fatal` として分類し、非ブロッキングのダイアログでユーザーへ通知したのち `exit(1)`。ガードを持たないまま編集を継続させない |
| RunEvent::Opened の blocking_show（メインスレッド） | **修正済み**: コールバック API（`show` / `show_with_result`）へ移行し、handoff は専用ワーカースレッドで実行。旧レポートの「NSAlert のモーダルループがあるので安全」という根拠は誤りであり、⑥ で訂正済み |
| 複数プロセスのロック競合 | **排除済み**: 旧プロセスは `spawn` 前に `close_session()` 完了を必須とし、失敗時は handoff を中止する |
