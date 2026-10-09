# 制作監査の修正と検証 — 2026-09-07

対象: `2026-09-07_song-production-audit.md`、`2026-09-07_ui-composition-performance-audit.md`。
基準 commit: `6d5afb661114efb3bbe7f191a29c5a6069ee4a6a`。

## 修正内容

| 指摘 | 修正後の動作 |
| --- | --- |
| 選択クリップとDevice Chainの対象が不一致 | タイムラインで選択したクリップの所有トラックを選択し、エフェクトの挿入先を一致させる。複数選択では最後に選択したクリップに従う。 |
| ループのドラッグ終端が、ポインタを離すタイミングに依存 | 開始位置をref（参照）で保持し、pointer up（ポインタを離した時点）の座標を既存の時間変換・スナップAPIへ渡して確定する。逆方向ドラッグとゼロ幅クリックもテストする。古いクロージャに残る状態に依存しない。 |
| 未設定のループを有効にすると内部validationエラーが出る | 無効なCommandを送らず、ルーラーをドラッグして範囲を設定するよう案内を表示する。 |
| passive wheelリスナーでエラーが出る | cleanup付きの非passiveなネイティブリスナーで既定動作を抑止する。 |
| 小画面でピアノロールの下端がはみ出す | タイムラインと下部ドックのflex配分を修正し、タブの高さを含めてピアノロールを収める。音符領域は利用可能な高さに縮む。 |
| 「No warnings」が音声の状態も正常に見せる | 「No media warnings」と音声イベント件数を分けて表示する。音声イベントの見出しを開くと、Xrunを含む保持履歴を読める。固定の「Audio ready」「Buffer stable」を廃止し、backendの状態を表示する。 |
| マーカー名がホバーでしか読めない | 名前を常時表示し、次のマーカーまたは表示端までの空間に応じて省略する。titleには完全な名前を保持する。 |
| floatuiで二重引用符を含むCSSが失敗する | click/type共通で、まず`getByTestId`による文字列照合を行い、該当がなければ元のCSS／Playwright selectorを使う。 |

併せて、観測経路も修正した。automation snapshotの`selection.selectedTrackId`と各トラックの`selected`は、UIの実際の選択を返す。録音armとは独立している。`notices`には、最新backendの音声イベントも含める。

プロジェクト編集は既存のCommandBus経由のまま。Rust、RT処理、schema、権限、依存パッケージは変更していない。
音声履歴はbackendが保持するイベントであり、永続的な全セッション履歴ではない。実機での無音切れを保証するものでもない。

## 自動回帰テスト

- `npm ci` 成功。
- `npm run build` 成功。既存の500 kB超chunkとdynamic/static importの混在による警告は残る。
- `npm test` 成功: 31ファイル、210テスト。
- `npm run test:ui` 成功: 4テスト。既存の作成・Undo/Redoに加え、編集対象、1280×720レイアウト、未設定ループの案内、音声履歴、floatuiのCSS／test-id照合を確認した。
- 新しいTimeline interactionテストを修正前のTimelineに適用すると、5件中4件が失敗した。修正後は5件すべて成功した。即時releaseと待機後releaseの一致、逆方向、ゼロ幅、マーカー文字列、wheelの既定動作抑止を確認した。
- `training_venv/bin/pip install -r training/requirements.txt` 成功。
- `cargo fmt --all -- --check` 成功。
- `cargo clippy --workspace --all-targets -- -D warnings` 成功。
- `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace` 成功: 467 passed、7 ignored（実機等の条件付きテスト）。
  サンドボックス内の初回実行では、テスト用HTTP bindがPermissionDeniedで失敗した。ローカル通信を許可して再実行し、成功した。
- `node --check`（floatui.mjs / floatui-target.mjs）、`git diff --check` 成功。

ブラウザのfixtureはIPC境界の回帰テスト用であり、下記の実バックエンド照合とは区別する。新規のUI監査テストはSwiftShaderでWebGL2を有効化している。既存のproject-workflowテストでは、WebGL2未初期化のconsole errorが出るが、テスト自体は成功している。

## 実バックエンド＋Chromium検証

元のGlassStepsプロジェクトを`artifacts/audit-fixes-20260907/Verification.floatproj`へコピーして検証した。
条件: 既存のreleaseバックエンド、変更後のVite開発UI、48 kHz、NullBackend、Chromium＋ANGLE/SwiftShader、専用の`FLOAT_CONFIG_DIR`。
元の制作プロジェクトは変更していない。

スクリプト: `artifacts/audit-fixes-20260907/verify.mjs`。バックエンド、Vite、ブラウザを起動し、実際のpointer入力と`floatctl query_state`の結果を照合する。プロジェクトのコピーを前提とする。

- Arpeggioトラックを選択 → Device Chain → Bassクリップをクリック → Chorusを追加。
  Arpeggioのeffectsは変更前と一致し、Bassだけが1件増えた。追加した効果はUIからUndoした。
- 同じルーラー座標への20-stepドラッグを、即時releaseと120 ms待機で交互に6回行った。
  全6回で、loop endとseek位置が **768,000 samples** に一致した。待ちなしの場合に3/3で失敗していた元報告の不具合は解消した。
- UIとbackendは、ともに **revision 246、2トラック**。
- 1280×720で、ピアノロールとCC・PBレーンの下端は **686 px**、ステータスバーの上端は **693 px**。はみ出しはない。
- 実際のホイール操作を含む検証ページで、console error／pageerrorは **0件**。
- 公式floatuiで`click 'button[aria-label="Round bass, Solo"]'`を2回実行し、Soloの往復を確認した。
- Exportダイアログを開き、公式floatuiで`type 'input[placeholder="/path/to/output.wav"]' <検証用パス>`が成功した。書き出しは実行していない。

記録: `artifacts/audit-fixes-20260907/verification.json`。
画像: `artifacts/audit-fixes-20260907/device-target.png`、`artifacts/audit-fixes-20260907/small-window.png`。

## 対象外

- RT／DSP変更はないUI修正であるため、音声capture、float-audio-lab、release性能の修正前後の測定、実機オーディオ、ネイティブWKWebView E2Eは実行していない。
- 元報告のrAF遅延や単発Xrunの原因解消、性能向上は主張しない。
- GitHub Actionsでは未実行（未プッシュ）。
