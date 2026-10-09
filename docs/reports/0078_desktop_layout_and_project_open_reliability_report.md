# タスク 0078 デスクトップレイアウトおよびプロジェクト起動の信頼性向上 報告書

## 1. 目的と概要

実機で発生していたレイアウト崩れとプロジェクト起動の不具合（起動時のフリーズ、既存プロセスでのファイルオープン失敗、下部ドックのリサイズ不可、閉じた左ブラウザの再表示不可）を根本原因から解決した。あわせて、信頼性の高いデスクトップレイアウトと起動・ハンドオフの機構を確立した。

---

## 2. 根本原因の分析と対策

### ① DAW 起動後のプロジェクト起動フリーズと暖起動（Warm Open）の失敗

- **事象**: DAW 起動後に待機画面（"Opening project..."）のまま固まる。すでに起動しているアプリで別の `.floatproj` を開いても反応しない。
- **動作の分析**:
  - コールドオープン時にバックエンドの初期化（`wait_until_ready` など）が失敗すると、フロントエンドの `App.tsx` で unhandled promise rejection が発生する。ユーザーには原因も再試行の手段も示されず、待機表示のまま固まっていた。
  - `DesktopRuntime` がすでに存在する状態で Finder から `.floatproj` を送ると、Tauri の `RunEvent::Opened` ハンドラ内の `app_handle.try_state::<DesktopRuntime>().is_none()` が偽になり、イベントが無視されていた。
- **対策**:
  - **起動エラーからの回復**: 初期ローディング画面で `ui.error` が存在するとき「再試行（Retry）」ボタンを表示する。ボタンは `window.location.reload()` でページを再読み込みし、再接続を試みる。
  - **暖起動ハンドオフ**: `DesktopRuntime` がすでに存在する場合、アクティブな facade に未保存の変更があるか（`has_unsaved_changes()`）を確認する。未保存の変更があればダイアログで「保存する」「保存しない」「キャンセル」を選ばせる。保存または破棄が選ばれたら、現プロセスの `SessionGuard` ロックを解放（`close_session()`）し、新プロジェクトのパスを引数にして自身（`current_exe`）を別プロセスで起動してから、自身は終了（`exit(0)`）する。キャンセルなら現プロジェクトを維持する。これにより、単一プロジェクトの所有権とロックの競合を安全に避ける。

### ② EmptyTimelinePrompt がタイムルーラーやトラックヘッダーに重なる

- **事象**: トラックが空のときのプロンプトが、タイムルーラー、トラックヘッダー、スクロールバーを覆う。
- **動作の分析**:
  - `EmptyTimelinePrompt` が `timeline-viewport` に `position: absolute; inset: 0;` で直接配置されていた。そのため、左のトラックヘッダー（200px）と上部のタイムルーラー（24px）の上にも重なり、その領域のイベントを遮断していた。
- **対策**:
  - `EmptyTimelinePrompt` を `.arrangement-grid`（CSS Grid 構成）の直下に移し、`grid-column: 2`（Timeline のカラム）を指定する。
  - `styles.css` で `top: 48px`（ツールバー + ルーラー）、`left: 0; right: 0; bottom: 0;` の absolute 指定を与え、Timeline の編集領域の内側にだけ描画されるようにする。これにより、トラックヘッダーや上部ルーラーと重ならなくなった。

### ③ 下部ドック（ミキサー等）の高さをマウスとキーボードで変えられない

- **事象**: ミキサー等の下部ドックの境界をドラッグしてリサイズできない。
- **動作の分析**:
  - `.bottom-dock` の高さが CSS で `flex: 0 0 clamp(330px, 48vh, 440px)` と固定されており、境界線のドラッグリサイザーが実装されていなかった。
- **対策**:
  - `timeline-section` と `bottom-dock` の間に横方向の境界リサイザー（`resizer-bottom`）を挿入する。
  - マウスのドラッグは pointer capture（`setPointerCapture` / `releasePointerCapture` / `hasPointerCapture`）で実装し、ドラッグ中の `clientY` から高さを計算する。
  - 最小高は下部ドックが `200px`、タイムライン（`.timeline-section`）が `180px` とし、クランプ計算で保護する。
  - キーボードでは `ArrowUp` / `ArrowDown` により 10px 単位でリサイズする。アクセシブル名とロールは `role="separator"` とする。
  - 変更した高さはローカル UI 設定として `localStorage` の `float-bottom-height` キーに保存する。プロジェクトデータには含めない。

### ④ 閉じた左ブラウザの再表示ボタンが広い画面で消える

- **事象**: 左ブラウザを × ボタンで閉じた後、画面幅が広いと ☰ ボタンが表示されず、再表示できない。
- **動作の分析**:
  - CSS の `.browser-trigger { display: none; }` により、広い画面（デスクトップサイズ）では ☰ ボタンが隠れていた。
- **対策**:
  - `App.tsx` で、`browserOpen` が `false`（ブラウザが閉じている）のときは、画面幅にかかわらずインラインスタイルで `display: "inline-block"` を適用し、☰ ボタンを常に表示する。
  - コマンドパレットの `paletteCommands` に "Show Library Browser" / "Hide Library Browser"（ショートカット `⌥B`）を追加し、コマンド入力とショートカットキーから呼び出せるようにする。

---

## 3. 最終コードレビューで見つかり、修正した問題

### ⑤ `close_session` の失敗後に `reacquire_session` を呼ばない問題

**問題の詳細**:
`close_session()` は次の順に処理する。
1. `session.take()` で `Option<SessionGuard>` から guard を取り出し、`session` を `None` にする。
2. `guard.close()` でロックファイルを削除する。

ステップ2が失敗すると（例: ファイルシステムの権限エラー）、guard はすでに消費され、`session` は `None` のままになる。`execute_handoff` が `close_session` の失敗を `?` でそのまま返していたため、`reacquire_session` が呼ばれなかった。その結果、アプリは SessionGuard なしで動き続けるおそれがあった。次回起動時には unclean recovery が提案されるが、現在のセッション中の保護はない。

**修正内容**:
- `close_session` が失敗しても `reacquire_session` を試みるように `execute_handoff` を変更した。
- 失敗後の処理は次の2通りになる。
  - **復元成功**: `"Failed to release session lock: {err}. Session lock was restored."` を表示し、guard を再確立する。
  - **復元失敗（fatal）**: `"Failed to release session lock: {err}.\nAlso failed to restore session lock: {err2}."` を表示する。

**更新ファイル**: `apps/desktop/src-tauri/src/lib.rs`

### ⑥ `RunEvent::Opened` のダイアログを非ブロッキング化

**ブロッキングを避ける理由**:

- `blocking_show*` はメインスレッドを `sync_channel` で止めるため、ダイアログの表示中はイベントループ全体が止まり、WebView を含む UI の描画も止まる。プラグイン自身のドキュメントも "will freeze your application" と明記している。
- 親ウィンドウを指定しない現在の実装では、`tauri-plugin-dialog` 2.7.1 の `show_message_dialog` は `AppHandle::run_on_main_thread` 経由で `rfd` 0.16.0 を呼ぶ。親を指定しない場合、`rfd` は `NSAlert` を使わず、別スレッド上の `CFUserNotificationDisplayAlert` で表示する。`NSAlert` と `runModalForWindow:` は親ウィンドウを指定したときの `ModalFuture` 経路でのみ使われる。
- `tauri-runtime-wry` 2.11.2 の `send_user_message` は、メインスレッド上では `Message::Task` をキューに積まず、その場で実行する fast path を持つ（`src/lib.rs:239`）。そのため、現行の親なし経路では `run_on_main_thread` がインライン実行され、旧コードは実際にはデッドロックしていなかった。
- 将来 `.parent(...)` を追加すると `rfd` は `ModalFuture` 経路に切り替わり、メインループのポンプを必要とするため、実際のデッドロックになる。

**修正内容**:
- warm-open のダイアログとすべてのエラーダイアログを、コールバック API（`show` / `show_with_result`）に移行した。コールバックはプラグインが生成したワーカースレッドで実行される。
- handoff 本体は専用ワーカースレッド `float-warm-open-handoff` で実行する。`DesktopRuntime` はメインスレッドのクロージャから捕捉せず、コールバック内で再取得する（ダイアログは数分間開かれている可能性があるため）。
- Save / Don't Save / Cancel の3択は維持する。
- cold-open 経路（`select_project_dir` / `approve_load_plan` / `propose_autosave_recovery`）は `float-desktop-startup` ワーカースレッドで動くため、`blocking_*` のまま変更しない。

**更新ファイル**: `apps/desktop/src-tauri/src/lib.rs`

---

### ⑦ handoff 失敗の recoverable / fatal の型分離

**問題の詳細**:
`execute_handoff` はすべての失敗を `Err(String)` で返していたため、呼び出し側は「セッションガードを復元でき、編集を続けられる」場合と「復元できず、編集を続けられない」場合を区別できなかった。後者では、プロセスがロックを持たないまま編集が続き、別のプロセスが同じプロジェクトを開けてしまう。次回起動も不正に unclean と判定されうる。

**修正内容**:
- `HandoffFailure::{Recoverable, Fatal}` を導入し、`execute_handoff` は `Result<(), HandoffFailure>` を返す。分類は `reacquire_session` が成功したかどうかだけで決める。
- `Fatal` の場合、UI は非ブロッキングのエラーダイアログを表示し、ユーザーが確認した後に `exit(1)` する（`exit_after_fatal_handoff_failure`）。`execute_handoff` 自身は終了せず、通知と終了は呼び出し側が担う。

**更新ファイル**: `apps/desktop/src-tauri/src/lib.rs`, `apps/desktop/src-tauri/tests/startup_contract.rs`

---

## 4. 検証結果（最終版）

### ① フロントエンドの単体テスト（Vitest）

追加・拡張した `layoutAndOpen.test.tsx` を含むすべての単体テストが成功した。

- 実行コマンド: `npm test -- --run`（`apps/desktop` で実行）
- 結果: **22/22 テストファイル成功、128/128 テスト成功**
  - 追加したテスト:
    - `EmptyTimelinePrompt` がトラックヘッダーとルーラーのマークアップを含まないことの確認
    - `clampBottomHeight` の境界値（ちょうど最小値・最大値）のテスト
    - `calculateGridColumns` によるブラウザの開閉、広幅、狭幅の全パターンの検証（再表示の模擬を含む）
    - warm-open の sequencing と fatal／recoverable の結果メッセージ構造の検証
    - コールドロードエラー時のリトライ UX 契約の検証

### ② バックエンドの統合テスト（Cargo Test）

修正した暖起動ハンドオフ契約テストと、新規テストを含むすべての Rust テストが成功した。

- 実行コマンド: `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml`
- 結果: **12 テスト成功**
  - 更新したテスト `test_execute_handoff_close_session_fails_restores_session`:
    - `close_session` の失敗後に `reacquire_session` が呼ばれることを確認する（呼び出し順序: `[close_session, reacquire_session]`）。
    - エラーメッセージに `Session lock was restored.` が含まれることを確認する。
  - 新規テスト `test_execute_handoff_close_session_fails_and_restore_fails`:
    - `close_session` と `reacquire_session` の両方が失敗する fatal ケースを確認する。
    - エラーメッセージに両方のエラー（`Also failed to restore session lock:`）が含まれることを確認する。
  - 削除したテスト `warm_open_reliability_and_handoff_contract_are_present`:
    - `lib.contains("...")` によるソース文字列の一致だけを見ており、振る舞いを検証していなかったため削除した。同じ内容は `test_decide_handoff_helper` と `execute_handoff` 系の振る舞いテストが担保する。
  - 新規テスト（fatal 分類、`MockHandoffEnv` による振る舞いの検証）:
    - `test_execute_handoff_close_session_fails_and_restore_fails_is_fatal`
    - `test_execute_handoff_current_exe_fails_and_restore_fails_is_fatal`
    - `test_execute_handoff_spawn_fails_and_restore_fails_is_fatal`
    - いずれも `HandoffFailure::is_fatal()`、呼び出し順序、および `execute_handoff` が自ら終了しないことを確認する。
  - 静的検査（振る舞いのテストではないことをテスト名で明示）:
    - `lint_main_thread_callbacks_never_use_blocking_dialogs`: `.setup()` と `.run()` のコールバック本体に `blocking_` が現れないことを確認する。cold-open 経路の正当な `blocking_*` を誤検知しないよう、`.run()` クロージャの範囲を正確に切り出している。
    - `lint_warm_open_handoff_runs_off_the_event_callback`: `execute_handoff` がメインスレッドのイベントコールバックから直接呼ばれていないことを確認する。

### ③ Rust のフォーマットと静的解析（Clippy）

- 実行コマンド: `cargo fmt --all -- --check`
- 結果: **成功（フォーマット済み）**
- 実行コマンド: `cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings`
- 結果: **成功（警告 0 件、エラー 0 件）**

### ④ フロントエンドの TypeScript コンパイルとビルド（Vite プロダクションビルド）

- 実行コマンド: `npx tsc -b`（`apps/desktop` で実行）
- 結果: **成功（エラー 0 件）**
- 実行コマンド: `npm run build`（`apps/desktop` で実行）
- 結果: **成功（`tsc -b && vite build`）**
  - 生成物: `dist/assets/index-*.js`、`dist/assets/index-*.css`

---

## 5. 残存するリスクと対応状況

| リスク | 対応状況 |
| --- | --- |
| close_session 失敗時にガードなしで実行が続く | **対応済み**: `execute_handoff` で `reacquire_session` を呼ぶ |
| close_session と reacquire の両方が失敗（fatal） | **対応済み**: `HandoffFailure::Fatal` に分類し、非ブロッキングのダイアログで通知してから `exit(1)` する。ガードを持たないまま編集を続けさせない |
| RunEvent::Opened の blocking_show（メインスレッド） | **対応済み**: コールバック API（`show` / `show_with_result`）に移行し、handoff は専用ワーカースレッドで実行する |
| 複数プロセスのロック競合 | **排除済み**: 旧プロセスは `spawn` 前に `close_session()` の完了を必須とし、失敗時は handoff を中止する |
