# 0075 DAW UI 基本ワークフロー監査・実装報告

## 結論

制作開始を妨げていた主要な P0/P1 問題を修正した。新規プロジェクトから MIDI トラック追加 → 空 MIDI クリップ作成 → Piano Roll 表示までを実機で確認済み。音声 import は picker / browser preview / drag & drop を同じ UI 管理経路へ統一し、処理中のファイル名、件数、不定進捗を表示する。

## 修正した問題

- 空 MIDI clip を作る入口がなかった。
  - `create_midi_clip` facade command を追加した。MIDI track の検証、sample → BeatTick 変換、拍子 map に沿った 4 小節長の計算は Rust/Core 側で行う。
  - Timeline の MIDI lane 右クリックと、選択 MIDI track の明示 CTA から作成できる。
  - 作成後は clip を選択し、Piano Roll を開く。
  - command handler、明示 permission、production capability を一致させた。
- import 中の状態が見えなかった。
  - picker と D&D を path 単位の共通処理へ統合した。
  - ファイル名、`current / total`、indeterminate bar を `role=status` で表示する。
  - refresh が完了するまで表示を維持し、失敗時は対象ファイル名を含む dismissible error を残す。
  - D&D 中は audio lane または new audio track target を強調する。MIDI lane への audio drop は new audio track へ明示的に fallback する。
- 保存状態が常に「保存済み」だった。
  - facade が最後に明示保存した revision を保持し、`has_unsaved_changes` を返す。
  - 編集後は Unsaved、保存成功後は Saved に戻る。保存は revision を増やさないため、保存後だけ state を直接再取得する。
- 見せかけの操作を減らした。
  - command palette の Import / Add Audio / Add MIDI / Create MIDI Clip / Save / Partner を接続した。
  - browser 検索を track と recent path の絞り込みへ接続した。
  - 未実装 Plugins / Presets / Favorites は disabled とした。
  - topbar の Import / Save / Saved 状態を実際の標準ウィンドウ幅でも表示した。
  - 常時表示されていた開発用 `Project open decision` banner を除去した。
  - stale sync と追加 UI 文言を en / ja / ko / de へ追加した。

## 実機確認

- 0 track の新規 project で `+ MIDI Track` を選択。
- 追加 track が選択され、`+ MIDI Clip at Playhead` が現れることを確認。
- CTA から 4 小節の空 clip が sample 0 に作られ、Piano Roll と `0 notes` が表示されることを確認。
- track 追加後に `Unsaved`、Save 後に `Saved` へ戻ることを確認。
- standard 1280 × 800 window で browser search、Import、Save、保存状態が可視であることを確認。

## 検証

- `cargo fmt --all -- --check`: pass
- `cargo test -p float-desktop --tests`: pass
- `cargo clippy -p float-desktop --all-targets -- -D warnings`: pass
- `npm test -- --run`: 19 files / 94 tests pass
- `npm run build`: pass
- production-style macOS debug app bundle build: pass

## 継続ロードマップ

### P1 次フェーズ

- backend の byte/frame progress event を追加し、import の determinate progress と安全な cancel/cleanup を実装する。
- WAV 以外の一般的 audio format の対応範囲を製品として明示し、picker 表示と decoder 能力を一致させる。
- command palette の矢印移動、active item、focus trap を追加する。

### P2

- Piano keyboard の audition、recording input の即時 feedback、velocity/CC lane の説明を改善する。
- tempo/meter editor の prompt 依存をやめ、timeline 上の直接編集 UI にする。
- Timeline ruler、mixer knob/fader、automation point の keyboard 操作と ARIA を精査する。
- Plugins / Presets / Favorites browser を実データへ接続する。
- 0 track / no selection / missing media / backend unavailable の各 empty state を統一した action-oriented component にする。
