# セッション全体の待機・進捗・表示位置の改善

対象は、AIに限らず、読み込み、保存、書き出し、録音、編集失敗、空プロジェクトからの開始操作。
UIの表示のみを変更し、CommandBus、権限、音声処理、保存schemaは変更していない。

## 改善した操作の流れ

1. **読み込み → キャンセル**: ファイル名・処理段階・件数・キャンセルを常設フッターへ移した。
   最初の進捗イベントまでは不定進捗を表示する。読み込みの開始と終了でタイムラインは動かさない。
   キャンセル要求の失敗も画面へ返す。読み込み中も再生操作を維持する。
2. **保存 → 完了**: 既存のSaved / Unsaved表示を、保存中の表示に切り替える。
   同時の保存要求は抑止する。完了・失敗のどちらでも待機状態を解除する。
3. **書き出し準備 → 進捗 → 結果**: 結果欄の高さと操作ボタンの幅を確保する。
   進捗未受信時は「準備中」と動きを表示し、イベント受信後だけ百分率を出す。
   エラーを100%完了として見せない。長い結果はスクロールで読める。
   起動失敗時もイベント購読を解除し、再試行へ戻る。
4. **録音・編集失敗**: 録音状態をフッターへ移し、録音ボタンに押下状態を付ける。
   操作反映中は常設領域に動きを表示する。エラー・再同期・復旧通知は、フッター上の独立した領域に表示し、編集内容の座標を変えない。通知は下部の内容に重なるため、長い通知は高さを制限してスクロール可能にする。既存のエラーを閉じる操作は維持する。
5. **AI相談 → 失敗 → 再試行 → 返答 → パネル移動**: 会話領域の高さを画面に合わせて確保する。待機とエラーは返答と同じ場所に配置する。返答が届いた後は待機表示を重ねない。
   返答は横幅いっぱいまで表示できるようにした。過去の返答を読んでいるスクロール位置は、パネルを往復しても保持する。末尾を読んでいる場合は、新しい返答に追従する。
6. **空のタイムライン → 開始操作**: 案内を、大きい内部グリッドではなく表示中のviewportに固定する。
   ミキサーが高い場合も、案内の内部でスクロールして全操作に到達できる。

## 機械判定による受け入れ

- `npm ci`: 成功。
- `npm run build`: 成功。既存のバンドルサイズと動的importの警告は残る。
- `npm test`: 31ファイル、210テスト成功。
- `npm run test:ui -- session-feedback.spec.ts partner-flow.spec.ts`: 5テスト成功。
  待機・結果・エラーの前後でboundingBoxが一致すること、読み込み中に再生可能な状態であること、キャンセル後の復帰、長文の保持、スクロール位置の復元、空画面の操作への到達を判定した。
  IPCフィクスチャで待機と失敗を決定的に発生させ、ChromiumのソフトウェアWebGLで実際のReact UIを確認した。
- `training_venv/bin/pip install -r training/requirements.txt`: 既存venvの依存充足を確認。
- `cargo fmt --all -- --check`: 成功。
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- `PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace`: 成功。

## 実バックエンドでの確認

設定とプロジェクトは `/tmp/float-ux-config`、`/tmp/float-ux.floatproj` に隔離した。

```sh
FLOAT_CONFIG_DIR=/tmp/float-ux-config ./target/debug/float-desktop \
  --headless --project /tmp/float-ux.floatproj --no-audio --automation-http-port 55319
./target/debug/floatctl --project /tmp/float-ux.floatproj import_media_new_track \
  '{"path":"/tmp/float-ux-tone.wav","start_sample":0,"job_id":"ux-validation"}'
./target/debug/floatctl --project /tmp/float-ux.floatproj state
./target/debug/float-audio-lab analyze --wav /tmp/float-ux-export.wav --kind full
```

入力は自作の440Hz・2秒・48kHz monoのWAV。リモートバックエンドに接続したReact画面をブラウザで操作し、保存とWAV書き出しを実行した。実際の進捗73%と完了表示を観測した。
バックエンドの状態は、1 track、revision 1、unsaved false。
出力は48kHz stereo、192000 frames（4秒、2秒のtailを含む）、peak 0.091552734、rms 0.0457668691、non_finite 0、discontinuities 0。

`floatui` は初回起動でセッションを確立できなかった。そのため、ブラウザ接続はViteを明示的に起動して代替した。
未検証の範囲: キャプチャによるRT出力、実機録音、実AI推論、ネイティブWKWebView。Actionsは未実行（GitHubへ未プッシュ）。全UXの網羅的な完了を示すものではない。

## ローカル画面証跡

以下は、ブラウザテスト（IPCフィクスチャ）の画面である。実推論・実機結果の証拠ではない。
生成物はGit管理対象外。

- `artifacts/ux-session/import-working.png`
- `artifacts/ux-session/export-ready.png`
- `artifacts/ux-session/export-working.png`
- `artifacts/ux-session/export-error.png`
- `artifacts/ux-session/empty-actions.png`
- `artifacts/ux-partner/reply.png`

UXを変更する場合は、情報を影響範囲に合う場所に一度だけ表示する。待機・成功・失敗・再試行・パネル往復を、同じ操作フローとして検証する。分からない進捗の数値は作らない。
