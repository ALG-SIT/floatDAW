# Float DAW Phase 6.5 計画 — 「編集語彙とUIの完成」バッチ (2026-07-14)

前提: [2026年7月14日のギャップ分析](float_daw_gap_analysis_2026_07.md)、[Phase 6バッチまとめ](../reports/0062_0066_phase6_batch_summary.md)

## 目的

Phase 6 で人間側の基本編集道具 (オートメーションUI・ピアノロール・サイクル再生・
多段ルーティング) が揃った。Phase 6.5 はその「質」を語彙レベルで完成させる。

核心: Phase 6 が残した語彙の欠落 — トラック gain/pan を指す AutomationTarget が
無い、カーブ形状がデータモデルに無い、MIDI に CC/ピッチベンドのイベント枠が無い —
を埋め、「人間とAIが同じ編集言語を共有する」理念に対する現時点の思想的矛盾を解消する。
併せて全DAW標準の編集/計測機能 (クロスフェード・拍子記号編集・GR/LUFSメーター・
D&Dインポート) を補う。

## Phase 6.5 で確認した現状（対象コミット: fbe2e93）

- `AutomationTarget` (project.rs:761) は `instance_id / stable_slot_id / plugin_id /
  param_id` のプラグインパラメータ専用。トラック gain/pan を指す表現が構造的に無い。
- `SetAutomationCurve` (command.rs:806) は `point_count: usize` のみの Phase 0
  プレースホルダ。`AutomationPoint` は `at / value` のみでカーブ形状の概念が無い。
- `MidiClipContent` (clip.rs) は `notes: Vec<Note>` のみ。CC/ピッチベンドのイベント枠が無い。
- `TimeSignature` (project.rs:262) はプロジェクト単一値。テンポは TempoMap 化済みだが
  拍子は map 化されておらず編集コマンドも無い。
- `ClipFades / Fade / SetFade` は実装済み。クロスフェードはこの基盤の上に構築できる。
- persist `SCHEMA_VERSION`、MCP `COMMAND_SCHEMA_VERSION=8` (0064 で v8)。
- UI: App.tsx 2607行 (肥大継続), Timeline.tsx 1274, PianoRoll.tsx 1083。

## バッチ構成

理念直結の語彙拡張2件を中心に据え、独立性の高い標準機能4件を並行で補う。

| タスク | 内容 | 種別 | 主レイヤー |
|---|---|---|---|
| 0067 | トラック gain/pan オートメーション + カーブ形状 | 語彙拡張 | core/engine/persist/schema/MCP |
| 0068 | MIDI CC / ピッチベンド編集 | 語彙拡張 | core/engine/synth/schema/MCP/UI |
| 0069 | クリップ重なり自動クロスフェード | 標準機能 | engine/core (Fade基盤上) |
| 0070 | 拍子記号の変更 (メーターマップ) | 標準機能 | core/engine/schema/UI |
| 0071 | GR / LUFS / トゥルーピーク + EQスペクトラム表示 | 計測 | engine/UI |
| 0072 | オーディオD&Dインポート + ブラウザ試聴 | ワークフロー | UI/tauri |

### Phase 7 以降へ明示的に見送り (理由)

- ループ録音・パンチイン/アウト・コンピング: 録音経路の再設計を伴う重量級。単独バッチ
  相当のため Phase 7 冒頭で独立実施。
- App.tsx 分割リファクタ: 0068/0071/0072 の UI 変更と競合するため、UI 変更が一段落する
  Phase 7 冒頭。
- グループ/VCA トラック・サイドチェイン・エディタレイアウト可変: Phase 7。
- AI 実モデル統合 (stem分離/audio-to-MIDI/CLAP embedding): 土台優先方針 (ギャップ分析§5)、Phase 8。

## 設計方針 (語彙拡張2件)

### 0067 の設計核心
- `AutomationTarget` をタグ付き enum 化し、既存の `Plugin { instance_id, stable_slot_id,
  plugin_id, param_id }` に加えて `TrackFader { track }` `TrackPan { track }` を追加。
  serde は既存互換のため既存構造を `Plugin` バリアントとして untagged/default 移行。
- `AutomationPoint` にカーブ形状を付与: `curve: CurveShape`（`Linear`(default) /
  `Hold`(step) / `Bezier { tension }`）。区間の補間はエンジンの `CompiledAutomation`
  評価器で実装。`SetAutomationCurve` の `point_count` プレースホルダを実カーブ設定へ置換。
- schema/MCP を bump。旧プロジェクト (curve 無し) は `Linear` 既定でロードできること。
- 詳細設計は `docs/design/0067_gain_pan_automation_curve.md`。

### 0068 の設計核心
- `MidiClipContent` に `events: Vec<MidiEvent>` を追加。`MidiEvent { at: BeatTick, kind }`、
  `kind = PitchBend { value_14bit } | ControlChange { controller, value } | ChannelPressure`。
- 新コマンド `AddMidiEvents / DeleteMidiEvents / MoveMidiEvents / SetMidiEventValue`
  (既存 Notes 系コマンドの命名・undo/diff/capability 規約に合わせる)。
- エンジン: 再生時に note と同一タイムラインで CC/ピッチベンドを合成/CLAP/VST3/AU へ配送
  (0064 のノートチェイス配送経路を再利用)。
- UI: PianoRoll.tsx 下部に CC/ピッチベンドのオートメーション風レーン (0062 の描画機構流用)。
- schema移行では、eventsを持たない旧データを空のイベント列として読み込む。

## フェーズ完了条件

- 0067〜0072の受け入れ条件をすべて満たし、各項目の独立検証に成功する。
- 語彙拡張2件が旧プロジェクトの後方互換ロードを保証。
- `docs/reports/0067_0071_phase6_5_batch_summary.md` を統合作成し、
  実機確認チェックリストを付す。
