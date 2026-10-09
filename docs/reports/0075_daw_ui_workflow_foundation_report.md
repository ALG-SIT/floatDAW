# 0075 DAW UI 基本ワークフロー監査・実装報告

## 結論

制作の開始を妨げていた主要な P0 / P1 の問題を修正した。新規プロジェクトから MIDI トラック追加 → 空の MIDI クリップ作成 → ピアノロール表示までを実機で確認した。音声の import は、picker / ブラウザのプレビュー / ドラッグ＆ドロップを同じ UI 管理の経路へ統一し、処理中のファイル名、件数、不定の進捗を表示する。

## 修正した問題

- 空の MIDI クリップを作る入口がなかった。
  - `create_midi_clip` の facade コマンドを追加した。MIDI トラックの検証、サンプルから BeatTick への変換、拍子マップに沿った 4 小節の長さの計算は、Rust / Core 側で行う。
  - タイムラインの MIDI レーンの右クリックと、選択中の MIDI トラックの明示的な CTA から作成できる。
  - 作成後はクリップを選択し、ピアノロールを開く。
  - コマンドのハンドラ、明示的な permission、production の capability を一致させた。
- import 中の状態が見えなかった。
  - picker と D&D を、パス単位の共通処理へ統合した。
  - ファイル名、`current / total`、不定の進捗バーを `role=status` で表示する。
  - refresh が完了するまで表示を維持する。失敗時は、対象のファイル名を含む、閉じられるエラー表示を残す。
  - D&D 中は audio レーンまたは新規 audio トラックの候補を強調する。MIDI レーンへの audio のドロップは、新規 audio トラックへ明示的にフォールバックする。
- 保存状態が常に「保存済み」だった。
  - facade が最後に明示的に保存した revision を保持し、`has_unsaved_changes` を返す。
  - 編集後は Unsaved、保存成功後は Saved に戻る。保存は revision を増やさないため、保存後だけ state を直接再取得する。
- 見た目だけで動かない操作を減らした。
  - コマンドパレットの Import / Add Audio / Add MIDI / Create MIDI Clip / Save / Partner を接続した。
  - ブラウザの検索を、トラックと最近のパスの絞り込みへ接続した。
  - 未実装の Plugins / Presets / Favorites は disabled にした。
  - トップバーの Import / Save / Saved の状態を、標準のウィンドウ幅でも表示した。
  - 常時表示されていた開発用の `Project open decision` バナーを除去した。
  - 古い同期状態（stale）の表示文言と、追加の UI 文言を en / ja / ko / de へ追加した。

## 実機確認

- トラック 0 件の新規プロジェクトで `+ MIDI Track` を選択した。
- 追加したトラックが選択され、`+ MIDI Clip at Playhead` が現れることを確認した。
- CTA から、4 小節の空のクリップがサンプル 0 に作られ、ピアノロールと `0 notes` が表示されることを確認した。
- トラック追加後に `Unsaved`、Save 後に `Saved` へ戻ることを確認した。
- 標準の 1280 × 800 のウィンドウで、ブラウザの検索、Import、Save、保存状態が見えることを確認した。

## 検証

- `cargo fmt --all -- --check`：合格
- `cargo test -p float-desktop --tests`：合格
- `cargo clippy -p float-desktop --all-targets -- -D warnings`：合格
- `npm test -- --run`：19 files / 94 tests 合格
- `npm run build`：合格
- 本番に近い構成の macOS debug アプリのバンドルのビルド：合格

## 継続ロードマップ

### P1 次フェーズ

- backend の byte / frame の進捗イベントを追加し、import の確定的な進捗と、安全な取り消しとクリーンアップを実装する。
- WAV 以外の一般的な音声フォーマットの対応範囲を製品として明示し、picker の表示と decoder の能力を一致させる。
- コマンドパレットの矢印移動、アクティブ項目、フォーカストラップを追加する。

### P2

- ピアノキーボードの試聴、録音入力の即時のフィードバック、velocity / CC レーンの説明を改善する。
- テンポ / 拍子のエディタの prompt 依存をやめ、タイムライン上の直接編集 UI にする。
- タイムラインのルーラー、ミキサーのノブ / フェーダー、オートメーションポイントのキーボード操作と ARIA を精査する。
- Plugins / Presets / Favorites のブラウザを実データへ接続する。
- トラック 0 件 / 選択なし / メディアの欠落 / バックエンド利用不可の各空の状態を、操作を促す共通コンポーネントに統一する。
