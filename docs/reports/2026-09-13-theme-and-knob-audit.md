# Song Map: テーマ適用漏れとツマミ操作の追加監査

2026-09-13。第3案 Song Map の実装に対する追加改善。前回の主画面中心の確認では設定や周辺画面の旧配色を取り切れていなかったため、対象を広げて再監査した。

## 症状・原因・変更

| 症状 | 原因 | 変更と確認 |
| --- | --- | --- |
| 設定、入力、メニュー、履歴などに暗色・シアンが残る | 古い固定色と主画面だけの上書きが混在 | 旧固定色を共有トークンに移行。設定3タブ、プロバイダー入力、書き出し、履歴、解析、Assist、ライブラリー、各メニューを描画確認 |
| スペクトラムだけ暗い | Canvas描画はCSS背景変更の対象外 | Canvasも共有トークンから背景・線・文字色を取得。背景画素とアクセシブル名を自動検証 |
| 横スライダーが場所を占め、パンが見えない | 狭いトラックヘッダー内での配置 | ゲインとパンを80px高の各行に収め、入力ルーティングとM/S/録音操作を維持 |
| パラメーター一覧が縦長 | 各パラメーターが横一列を消費 | エフェクト、シンセ9項目、クリップゲイン、音の調整4項目、メトロノーム、提案強度をツマミへ集約 |
| Undoしても表示が元に戻らない | 完了した調整ドラフトが確定値を覆い続ける | 完了・拒否後は該当フィールドのドラフトを解除。実バックエンドのUndoと拒否フィクスチャで確認 |
| シンセの下段・ミキサー名が切れる | ドック高さとflex縮小の競合 | タブ別に必要な高さを確保し、内部スクロールとラベルの縮小防止を追加 |
| ショートカット表示で編集画面が縮む | ダイアログが通常グリッド内に配置される | 共通オーバーレイへ移し、フォーカス移動・復帰・Escapeを実装。タイムライン寸法が変わらないことを検証 |
| エフェクト追加項目が他の領域の裏に入る | スクロール領域内で上向きに絶対配置 | 起点の直下で展開し、ドック内部でスクロール。既存のChorus追加テストで検出・修正 |

## 操作の契約

- 上下ドラッグ、Shiftで細かい調整、矢印・PageUp/Down・Home/End、数値クリックで直接入力。
- 1回のジェスチャー確定で1回のCommandBus履歴。Escape／pointer cancelは取り消し。ホイールでは値を変えない。
- ダブルクリックは既知の既定値へ戻す。メトロノームは実装の既定値1.0。一般エフェクトで既定値を持たない場合は読み込み時の値へ戻す。
- タイムライン移動の横スクロールと、複数チャンネルを比較するミキサーの縦フェーダーは維持。
- ピアノの黒鍵・白鍵とユーザー指定トラック色は意味を持つため保持。
- IPC、Command、schema、RTオーディオ、権限に変更なし。新しい依存なし。

## 検証の証拠

コンピュータユーズは使用していない。Playwrightで本物のReact UIを操作し、floatuiの実バックエンド接続と状態照合を利用。

- 実接続: `floatctl launch` 相当の `float-desktop --headless --project /tmp/float-song-map.floatproj --no-audio --automation-http-port 58323`、floatuiのUIサーバー58324。
- `node tmp/theme-controls-verify.mjs`: 6トラック、revision 28→34、保存済み、ブラウザエラー0。-6dB直接入力とUndo、ドラッグ中revision不変→リリース時1コミット、Escape取消、パン0.01とUndo、設定3タブ、760×740/reduced motionを確認。
- `node tmp/song-map-verify.mjs`: セクション移動、クリップ選択、Assist、ミュート/Undo、セクション追加/Undo、再生停止、保存、WAV書き出しを再確認。最終revision39、6トラック、エラー0。
- 回帰テストの有効性: ドラフト解除の修正だけを一時的に外すと、Undo後の期待値0に対して表示-6となり新テストが失敗。修正を復元して再検証。
- `npm ci`、`npm run build`、`npm test`（34ファイル・224件）。UIテストは全19件を実施。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`、Python training 5件。
- Rust初回はブラウザ等との並列実行時、既存のworker callback p99性能アサートが94.6msで失敗。コードや閾値を変更せずworkspace全体を再実行して成功。単発成功を性能改善の根拠にはしない。

スクリーンショットとJSONはローカルの `artifacts/theme-controls/`。`real-verification.json`、`real-desktop.png`、`real-settings-Audio.png`、`real-settings-General.png`、`real-settings-AI-Assistant.png`、`real-compact.png` は実接続。`synth.png`、`mixer.png`、`inspector.png`、`history.png`、`analysis.png`、`partner.png`、`library.png`、`shortcuts.png`、`commands.png`、`master-spectrum.png` は決定的フィクスチャ。

生成物と検証用一時スクリプトはコミットしない。ネイティブWKWebView、実機音声/MIDI、live AI、スクリーンリーダーの実機検証は今回の証拠に含めない。初回の大きな素材のピーク取得には待ちが残る。GitHub Actionsの状態はPR #11に別記し、ローカル成功と区別する。
