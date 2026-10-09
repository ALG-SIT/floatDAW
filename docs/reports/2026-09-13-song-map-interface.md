# Song Mapインターフェースの実装と検証

## 結果

3つ目のデザイン方向であるSong Mapが、本番のReact/WebGLインターフェースを動かすようになった。編集は実際の曲と選択から始まる。画面には、クリップ範囲とマーカー範囲の概要、セクションナビゲーター、アレンジメント、選択中クリップのエディターがある。Library、Assist、Inspectorは一時的なパネルとして開く。既定の画面では、常設のAI意図ストリップと、大きな技術的プロジェクトパスを取り除いた。

明るいパール系の配色、抑えたトラック色、控えめな境界線、前面に出る一時パネルで、Floatの名前を表現する。ただし編集面は半透明にしない。実際のタイムラインレンダラー、音声ピーク、MIDIノート、デバイスチェーン、プロジェクトのコマンドの流れは、従来どおり機能する。

## 振る舞いと境界

- セクションを選ぶと、その時間範囲にフォーカスする。全曲を選ぶと、アレンジメント全体が表示される。ナビゲーションは表示の状態であり、履歴には残らない。
- セクションは既存のマーカーから導出する。セクションは、次の「厳密に後ろにある」マーカー、またはプロジェクトの内容の末尾で終わる。同じ位置にあるマーカーも、それぞれ独立して移動できる。概要表示では、それらが共有する区間を使う。最初のマーカーより前の時間は、実際の空白として残す。空のプロジェクトには、架空のセクションを作らない。
- セクションを追加すると、現在の再生ヘッドの位置で、既存の`add_marker`コマンドを`applyBatch`／CommandBus経由で発行する。送信中の再送は防止する。拒否された場合は名前を保持し、プロジェクトは変更しない。Undoは既存の履歴を通して動く。
- Assistを開いて閉じても、タイムラインの幾何と選択は変わらない。Escapeまたは閉じる操作で、キーボードのフォーカスを戻す。選択中のエディターはクリップの同一性に従う。デバイスチェーンの選択は、別のトラックへ移っても保持される。
- トラックのゲインは、ラベル付きのネイティブのスライダー（range input）である。Panと詳細なデバイスコントロールは、ミキサーとインスペクターに残す。録音オプションと高度なクリップ処理は、開閉できる折りたたみ（disclosure）にする。
- 選択したクリップの下に、実際のソースのピークとMIDIノートを表示する。読み込み中と失敗時のメッセージは、場所を確保したまま表示する。このプレビューは、適用済みのフェード、DSP、最終的に書き出された波形を表さない。
- テンポとメーターの変更は、既存の共有レンダラーの時間変換で扱う。schema、Rustのコマンド、権限、RT音声、外部プロバイダーの動作は変更していない。

## ローカルで完了した検証

| 確認 | 結果 |
| --- | --- |
| `apps/desktop` で `npm ci` | 成功。依存関係とlockfileは変更なし |
| `npm run build` | 成功。既存のバンドルサイズと動的importの警告は残る |
| `npm test` | 33ファイル／220テスト成功 |
| `npm run test:ui` | Chromiumの14テスト成功 |
| `training_venv/bin/python -m pytest training` | 5件成功 |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace` | 成功（exit 0。ハードウェアや実環境の無視されたテストは無視されたまま） |
| `git diff --check` | 成功 |

新規テストは、次を対象とする。マーカーが空の場合と同じ位置にある場合、テンポとメーターの変更、セクション移動が変更を伴わないこと（非破壊）、コンパクト表示と動きを減らした設定でのレイアウト、ドロワーのフォーカスと寸法、繰り返し送信時のコマンド拒否。
既存のUIリグレッションテストは、新しく表示された入口を使うように更新した。待機、再試行、選択対象、録音、読み込み、保存・書き出しの失敗に関する検証内容は維持した。

## 実バックエンドの手順と証跡

別のプロジェクト `/tmp/float-song-map.floatproj` と設定ディレクトリを使った。ユーザーの楽曲プロジェクトは編集していない。決定的な48 kHz・100秒のテスト信号を6本取り込み、マーカーを4つ、テンポを96に設定した。これは実際のメディア処理であり、実マイク入力や音楽的な試聴評価ではない。

1. `FLOAT_CONFIG_DIR=/tmp/float-song-map-config` を指定して `float-desktop --headless --project /tmp/float-song-map.floatproj --no-audio --automation-http-port 58323` を実行する。
2. 信号ごとに `floatctl --project /tmp/float-song-map.floatproj import_media_new_track '{"path":"<test WAV>","start_sample":0,"job_id":"song-map-<track>"}'` を実行する。`apply_batch` でテンポ、名前、`add_marker` コマンドを設定する。`floatctl ... state` が6トラックを報告するまで待つ。
3. `apps/desktop` で `npm run floatui -- --project /tmp/float-song-map.floatproj --port 58324 open` を実行し、実際のUIをそのバックエンドに接続する。`snapshot`、`screenshot`、DOMの確認は、同じプロジェクトを使う。
4. 1488×1058、density 1のヘッドレスPlaywrightブラウザでこのサーバーに接続し、セクション移動、Vocalの選択、Assistの開閉、Vocalのミュートと Undo、セクションの作成と Undo、再生・停止、保存、書き出しを操作する。各変更の後、UIの状態を `floatctl ... state` と照合する。760×740、動きを減らした設定でも繰り返す。ローカルでの再実行は `node tmp/song-map-verify.mjs`（隔離された、シード済みのセッションが必要）。
5. `float-audio-lab analyze --wav artifacts/song-map/song-map-export.wav --kind full` で書き出したファイルを検証する。

最終的な実セッション：**6トラック、revision 26、未保存の変更なし、ブラウザのエラー0件**。revisionには、初期設定とスモークテストのUndo往復が含まれる。セクション移動自体はrevisionを変えない。
書き出し：48 kHz stereo、4,896,000 frames（102秒。書き出しのtailを含む）、peak 0.79592896、RMS 0.1395637753、非有限値サンプル0、クリッピング区間0、検出された不連続0。`--no-audio` で実行したため、ハードウェアのxrunとdropped samplesは測定していない。

ローカルの証跡（生成物。意図的にコミットしていない）:

- `artifacts/song-map/real-desktop.png`、`real-assist.png`、`real-export.png`、`real-compact.png`
- `artifacts/song-map/real-verification.json`、`song-map-export.wav`
- `artifacts/song-map/comparison.png`、`comparison-toolbar.png`、`comparison-detail.png`
- 比較の全体と反復の履歴: [デザイン品質確認](2026-09-13-song-map-visual-qa.md)

## 境界とCI

未検証の範囲: ネイティブWKWebView、実機の音声・MIDIデバイス、実際のAIサービス、スクリーンリーダー、OSの文字サイズ変更。
記録されたブラウザの失敗は決定的なフィクスチャを使った。成功のフローは実バックエンドを使った。生成物（画像、音声、ローカル状態）はコミットに含めない。

リモートCIの結果はプルリクエストのチェックに記録している。ここに記した結果は、GitHub Actionsの成功を示すものではない。

## 追加監査

設定などのテーマ適用漏れとツマミ操作の改善は、
[2026-09-13-theme-and-knob-audit.md](2026-09-13-theme-and-knob-audit.md) に記録している。
本報告の検証値と追加監査の結果は、別の時点の値として読む。
