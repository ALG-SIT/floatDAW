# 0051: 編集言語拡充バッチ — Duplicate/マーカー/MIDI関数/クリップ属性

担当: Antigravity。**partial = failure。受け入れゲートは「新Command全種が undo/redo・persist・MCPスキーマ・UIまで貫通していること」であり、一部のCommandだけの実装は不合格。**

## 背景

zrythm / openDAW との比較調査で、Float DAW の Command 語彙に以下の穴があることが確認された。
Command は人間とAIの共通編集言語であり、この語彙の欠落は「AIがクオンタイズしてと言われても表現できない」
ことを意味する。中心命題(全操作が単一 Command 型を流れる)に直結する拡充である。

## 追加する Command(全て float-core::Command に第一級で追加)

### クリップ操作
1. `DuplicateClip { source_clip_id, new_clip_id, target_track_id, at }` — 新IDは呼び出し側供給(決定性)。
2. `SetClipMuted { clip_id, muted }` — エンジンのレンダーで実際に消音されること。
3. `SetClipColor { clip_id, color: Option<String> }` — UI表示属性。"#RRGGBB" 検証付き。

### マーカー(プロジェクトレベルの新エンティティ)
4. `AddMarker { marker_id, name, position }` / 5. `MoveMarker` / 6. `RenameMarker` / 7. `DeleteMarker`
   - Project モデルに markers を追加。position は TimeBase 対応(既存 ClipPlacement と同じ流儀)。
   - persist のプロジェクトスキーマ変更を伴う。既存プロジェクトの読み込み互換(markers 無し → 空)を必ず維持。

### MIDI 一括関数(zrythm midi_function 相当。全て決定的であること)
8. `QuantizeNotes { clip_id, note_ids, grid, strength }` — grid は既存の musical time 表現を使う。
9. `TransposeNotes { clip_id, note_ids, semitones }` — 音域クランプ(0-127)時の挙動を diff に正確に記録。
10. `HumanizeNotes { clip_id, note_ids, timing_range, velocity_range, seed: u64 }` — **seed 必須**。
    同一 seed → 同一結果。乱数は seed 由来のみ(暗黙の RNG 禁止)。undo 可能。
11. `LegatoNotes { clip_id, note_ids }` — 次ノート開始まで伸長。

### オーディオクリップ属性
12. `SetClipReversed { clip_id, reversed }` — 非破壊リバース再生。エンジン graph.rs のレンダーで実装。
    (ノーマライズは新Commandにしない: UI/AI側でピーク解析→ SetClipGain を組む。UIにボタンだけ追加。)

## 全層貫通の要件

- float-core: Command 追加、diff(DiffTarget/DiffOperation)、inverse(undo)、CommandBus 検証、
  PublishedCommandSchema 更新(MCPスキーマに反映されることをテストで固定)。
- float-engine: SetClipMuted / SetClipReversed / DuplicateClip の音声反映。
  RT 経路(ワーカープール有り含む)での反映をテストで保証(0050 の教訓)。
- float-persist: マーカー・クリップ新属性のシリアライズ。**旧スナップショット読込の後方互換テスト必須。**
- Tauri facade / commands.rs / ACL: 新Command が UI から流れること。ACL 漏れに注意(0042 の教訓)。
- UI (apps/desktop): types.ts 同期、Timeline のクリップ右クリック(duplicate/mute/color)、
  マーカーレーン表示+追加/移動/削除、PianoRoll に quantize/transpose/humanize/legato の操作、
  normalize ボタン(ピーク解析→SetClipGain)。
- MIDI関数はエンジン/コア側の純関数として実装し、UI はそれを呼ぶだけにする(AI経路と共有するため)。

## 受け入れ条件(ゲート)

- 12種の新Command 全てについて: apply → 期待状態 / undo → 完全復元 / redo 再適用 のテストがある。
- HumanizeNotes の決定性(同一seed同一結果)テストがある。
- SetClipMuted / SetClipReversed がオフライン+RT(ワーカープール有効)レンダーで音に反映されるテストがある。
- 旧形式プロジェクト(markers なし)が読み込めるテストがある。
- MCP公開スキーマに全新Commandが含まれることを検証するテストがある。
- UI から各操作が実行できる(コンポーネントテスト: mock invoke で送出コマンド検証)。

## 検証(全部実行し、結果をレポートに記載)

- `cargo build` / `cargo clippy -- -D warnings` / `cargo fmt --check` / `cargo test`
- `apps/desktop`: `npx tsc -b` / `npm run build` / `npx vitest run`

## レポート

`docs/reports/0051_command_vocabulary_expansion_report.md` に、実装差分の要約・設計判断
(特に diff/inverse の表現とマーカーのスキーマ)・検証結果・未解決事項を Claude が読める形でまとめること。
