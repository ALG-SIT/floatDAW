# 制作監査の修正と検証 — 2026-09-07

対象: `2026-09-07_song-production-audit.md`、`2026-09-07_ui-composition-performance-audit.md`。
基準 commit: `6d5afb661114efb3bbe7f191a29c5a6069ee4a6a`。

## 修正内容

| 指摘 | 修正後の動作 |
| --- | --- |
| 選択クリップとDevice Chainの対象が不一致 | タイムラインの選択クリップの所有トラックを選択し、エフェクト挿入先を一致させる。複数選択では最後の選択クリップに従う。 |
| ループのドラッグ終端が離すタイミングに依存 | 開始位置をrefで保持し、pointer up自身の座標を既存の時間変換・スナップAPIへ渡して確定する。逆方向ドラッグとゼロ幅クリックもテスト。古いclosureに残るstateに依存しない。 |
| 未設定ループを有効にすると内部validationエラー | 無効なCommandを送らず、ルーラーをドラッグして範囲を設定する案内を表示する。 |
| passive wheel listenerエラー | cleanup付きの非passiveなnative listenerで既定動作を抑止する。 |
| 小画面でピアノロール下端がはみ出す | タイムラインと下部ドックのflex配分を修正し、タブの高さを含めてピアノロールを収める。音符領域は利用可能な高さに縮む。 |
| 「No warnings」が音声状態も正常に見せる | 「No media warnings」と音声イベント件数を分離。音声イベントの見出しを開くとXrunを含む保持履歴を読める。固定の「Audio ready」「Buffer stable」を廃止し、backendの状態を表示する。 |
| マーカー名がホバーでしか読めない | 名前を常時表示し、次のマーカー／表示端までの空間に応じて省略する。titleにも完全な名前を保持する。 |
| floatuiの二重引用符入りCSSが失敗 | click/type共通で`getByTestId`による文字列照合を先に行い、なければ元のCSS/Playwright selectorを使う。 |

付随する観測経路も修正: automation snapshotの`selection.selectedTrackId`と各トラックの`selected`はUIの実選択を返す。録音armとは独立。`notices`には最新backendの音声イベントも含める。

プロジェクト編集は既存CommandBus経由のまま。Rust、RT処理、schema、権限、依存パッケージの変更なし。
音声履歴はbackendが保持しているイベントであり、永続的な全セッション履歴や実機の無音切れ保証ではない。

## 自動回帰テスト

- `npm ci` 成功。
- `npm run build` 成功。既存の500 kB超chunkとdynamic/static import混在の警告は継続。
- `npm test` 成功: 31ファイル、210テスト。
- `npm run test:ui` 成功: 4テスト。既存の作成・Undo/Redoに加え、編集対象、1280×720レイアウト、未設定ループ案内、音声履歴、floatuiのCSS／test-id照合を確認。
- 新しいTimeline interactionテストを変更前のTimelineに適用すると5件中4件失敗、修正後は5件すべて成功。即時release／待機後releaseの一致、逆方向、ゼロ幅、マーカー文字列、wheelの既定動作抑止を確認。
- `training_venv/bin/pip install -r training/requirements.txt` 成功。
- `cargo fmt --all -- --check` 成功。
- `cargo clippy --workspace --all-targets -- -D warnings` 成功。
- `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace` 成功: 467 passed、7 ignored（実機等の条件付きテスト）。最初のsandbox内実行はテスト用HTTP bindがPermissionDeniedとなり、ローカル通信を許可して再実行した。
- `node --check`（floatui.mjs / floatui-target.mjs）、`git diff --check` 成功。

ブラウザfixtureはIPC境界の回帰テスト用。以下の実バックエンド照合とは区別する。新規のUI監査テストはSwiftShaderでWebGL2を有効化している。既存のproject-workflowテストにはWebGL2未初期化のconsole errorが出るが、テスト自体は成功した。

## 実バックエンド＋Chromium検証

元のGlassStepsプロジェクトを`artifacts/audit-fixes-20260907/Verification.floatproj`へコピーして検証。
既存releaseバックエンド、変更後のVite開発UI、48 kHz、NullBackend、Chromium＋ANGLE/SwiftShader、専用`FLOAT_CONFIG_DIR`。
元の制作プロジェクトは変更していない。

スクリプト: `artifacts/audit-fixes-20260907/verify.mjs`。バックエンド／Vite／ブラウザを起動し、実pointer入力と`floatctl query_state`を照合。プロジェクトのコピーを前提とする。

- Arpeggioトラック選択→Device Chain→Bassクリップクリック→Chorus追加。
  Arpeggioのeffectsは変更前と一致し、Bassだけ1件増加。追加をUIからUndo。
- 同じルーラー座標への20-stepドラッグを、即時releaseと120 ms待機で交互に6回。
  全6回でloop endとseek位置が **768,000 samples** に一致。報告書の待ちなし3/3失敗が解消。
- UIとbackendはともに **revision 246、2トラック**。
- 1280×720でピアノロール／CC・PBレーン下端 **686 px**、ステータスバー上端 **693 px**。はみ出しなし。
- 実ホイール操作を含む検証ページのconsole error／pageerrorは **0件**。
- 公式floatuiで`click 'button[aria-label="Round bass, Solo"]'`を2回実行してSoloを往復。
- Exportダイアログを開き、公式floatuiで`type 'input[placeholder="/path/to/output.wav"]' <検証用パス>`が成功。書き出しは実行していない。

記録: `artifacts/audit-fixes-20260907/verification.json`。
画像: `artifacts/audit-fixes-20260907/device-target.png`、`artifacts/audit-fixes-20260907/small-window.png`。
検証プロセスを終了し、検証用コピーの残留discoveryファイルを除去した。

今回はRT／DSP変更なしのUI修正であり、音声capture／float-audio-lab、release性能のbefore/after測定、実機オーディオ、ネイティブWKWebView E2Eは実行していない。
元報告のrAF遅延や単発Xrunの原因解消・性能向上は主張しない。GitHub Actionsは未pushのため未実行。
