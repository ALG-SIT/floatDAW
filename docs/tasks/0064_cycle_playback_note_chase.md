# 0064 サイクル再生 (ループ範囲) + ノートチェイス

## 目的
全DAW標準のサイクル再生 (ルーラー上のループ範囲での反復再生) と、途中再生開始時に
鳴っているべきMIDIノートを発音するノートチェイスを実装する。

## 背景 (Claude調査済みの現状)
- ループ範囲・サイクル再生は未実装 (0057 の SetClipLoop はクリップ単位ループで別物)。
- 0058 の float.synth は「途中再生開始時はノートを発音しない」仕様のまま
  (docs/reports/0058_builtin_instrument_report.md 参照)。
- トランスポートは `crates/float-engine/src/backend.rs` / `apps/desktop/src-tauri/src/`
  の facade/commands 経由。UI は本タスクでは変更しない (後続でClaudeが配線)。

## 実装対象
1. **ループ範囲のプロジェクト保存**: loop_start / loop_end / loop_enabled。
   プロジェクトスキーマ更新+旧プロジェクト読み込みマイグレーション+回帰テスト。
   設定用の新規 Command が必要 (SetLoopRegion 等) — Command 追加時は既存の
   command.rs の規約 (undo/redo, diff, capability, MCP schema) を完全に踏襲すること。
2. **エンジンのサンプル精度ループ折返し**: loop_end 到達時に loop_start へ折返す。
   折返し時のクリックノイズ防止 (既存のデクリックランプ機構を再利用)。
   折返しをまたぐMIDIノート・オーディオクリップの正しい継続。
3. **ノートチェイス**: 再生開始時 (シーク直後・ループ折返し直後を含む) に、開始位置で
   既に始まっているノートを note-on として発音する。float.synth と外部プラグイン
   (CLAP/VST3/AU) の双方の経路で発火 (プラグイン側は通常の note-on イベント送出)。
   チェイスの on/off はエンジン設定フラグとして持つ (デフォルト on)。
4. facade スナップショット/トランスポートビューに loop 状態を露出 (UI変更なし)。

## 変更可能範囲
- `crates/` 全域、`apps/desktop/src-tauri/src/`
- **変更禁止**: `apps/desktop/src/` 全域 (並行エージェントが編集中の可能性、および
  UI配線は後続タスクでClaudeが実施)

## 受け入れ条件 (全て必須)
1. ループ折返しのサンプル精度テスト (折返し位置の誤差 0 サンプル)
2. 折返し時に処理系がアロケーションしないこと (RT alloc 0 維持)
3. ノートチェイス: ノート途中から再生開始した場合に発音されるテスト
   (float.synth のボイス状態 or イベント発火の検証)
4. ループ折返しをまたぐノートの note-off / 再発音が正しいテスト
5. 旧プロジェクト読み込み回帰テスト
6. `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check &&
   cargo test` 全緑

## 禁止事項
- 勝手な commit / push / reset / clean
- `apps/desktop/src/` への変更
- 既存の未コミット変更の破壊、無関係な変更

## 終了時
`docs/reports/0064_cycle_playback_note_chase_report.md` に、使用モデル、実装内容、
設計判断 (Command設計、折返しとPDC/レイテンシの相互作用の扱い)、変更ファイル一覧、
テスト結果、残課題、`git status --short` と `git diff --stat` の要約を記載すること。
