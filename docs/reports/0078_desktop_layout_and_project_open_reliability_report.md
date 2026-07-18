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

### ⑥ `RunEvent::Opened` での `blocking_show` のメインスレッド使用に関する文書化

**問題の詳細**:
`tauri-plugin-dialog` の `blocking_show`/`blocking_show_with_result` はドキュメントで「メインスレッドから使うべきでない」と明記されています。`RunEvent::Opened` はTauriのメインスレッドで処理されます。

**調査結果**:
`blocking_fn!` マクロの実装は `sync_channel` + `rx.recv()` によるブロックです。macOS では `NSAlert` が独自のモーダルイベントループ（`[NSApp runModalForWindow:]`）を保持するため、メインスレッドがブロックされていても動作します。したがってデッドロックは発生せず、`#[cfg(target_os = "macos")]` ガードもあるため他プラットフォームへの影響はありません。

**対処**: コードに詳細な安全性コメントを追加し、macOS固有の理由と他プラットフォームへの対応方針を文書化しました。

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
  - 拡張テスト `warm_open_reliability_and_handoff_contract_are_present`:
    - `execute_handoff` が `close_session` 失敗時に `reacquire_session` を呼ぶパターンの確認
    - warm-open が `execute_handoff` にライフサイクル全体を委譲していることの確認
  - 拡張テスト `setup_does_not_call_blocking_dialogs`:
    - warm-open の `blocking_show` が `.run()` コールバック内・`#[cfg(target_os = "macos")]` ガード下にのみ存在することを確認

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
| close_session + reacquire 両方失敗（fatal） | **軽減済み**: 両エラーを含む詳細なメッセージをユーザーへ表示。次回起動時に unclean recovery が提案される（lockファイルが残るため） |
| RunEvent::Opened の blocking_show（メインスレッド） | **文書化済み**: macOS のNSAlertは独自のモーダルループを持つため動作する。`#[cfg(target_os = "macos")]` で他プラットフォームから隔離済み |
| 複数プロセスのロック競合 | **排除済み**: 旧プロセスは `spawn` 前に `close_session()` 完了を必須とし、失敗時は handoff を中止する |
