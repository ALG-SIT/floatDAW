# Float DAW Phase 6.5 計画 — 「編集語彙とUIの完成」バッチ (2026-07-14)

> Historical baseline (`fbe2e93`). Current implementation and remaining gates are tracked in
> `docs/current_implementation_status.md`; this plan is not a current missing-feature list.

作成: Claude (主任開発者)。前提: `docs/float_daw_gap_analysis_2026_07.md`, `docs/reports/0062_0066_phase6_batch_summary.md`

## 目的

Phase 6 で人間側の基本編集道具 (オートメーションUI・ピアノロール・サイクル再生・
多段ルーティング) が揃った。Phase 6.5 はその「質」を語彙レベルで完成させる。

核心: Phase 6 が残した**語彙の欠落** — トラック gain/pan を指す AutomationTarget が
無い、カーブ形状がデータモデルに無い、MIDI に CC/ピッチベンドのイベント枠が無い —
を埋め、「人間とAIが同じ編集言語を共有する」理念に対する現時点の思想的矛盾を解消する。
併せて全DAW標準の編集/計測機能 (クロスフェード・拍子記号編集・GR/LUFSメーター・
D&Dインポート) を補う。

## Phase 6.5 で確認した現状 (Fable によるコード確認, HEAD=fbe2e93)

- `AutomationTarget` (project.rs:761) は `instance_id / stable_slot_id / plugin_id /
  param_id` の**プラグインパラメータ専用**。トラック gain/pan を指す表現が構造的に無い。
- `SetAutomationCurve` (command.rs:806) は `point_count: usize` のみの Phase 0
  プレースホルダ。`AutomationPoint` は `at / value` のみでカーブ形状の概念が無い。
- `MidiClipContent` (clip.rs) は `notes: Vec<Note>` のみ。CC/ピッチベンドのイベント枠が無い。
- `TimeSignature` (project.rs:262) はプロジェクト単一値。テンポは TempoMap 化済みだが
  拍子は map 化されておらず編集コマンドも無い。
- `ClipFades / Fade / SetFade` は実装済み。クロスフェードはこの基盤の上に構築できる。
- persist `SCHEMA_VERSION`、MCP `COMMAND_SCHEMA_VERSION=8` (0064 で v8)。
- UI: App.tsx 2607行 (肥大継続), Timeline.tsx 1274, PianoRoll.tsx 1083。

## バッチ構成 (Fable の scope 判断)

理念直結の**語彙拡張2件**を中心に据え、独立性の高い標準機能4件を並行で補う。

| タスク | 内容 | 種別 | 担当 | 主レイヤー |
|---|---|---|---|---|
| 0067 | トラック gain/pan オートメーション + カーブ形状 | 語彙拡張 | Fable設計 / Codex Sol | core/engine/persist/schema/MCP |
| 0068 | MIDI CC / ピッチベンド編集 | 語彙拡張 | Fable設計 / Codex(core) + Antigravity(UI) | core/engine/synth/schema/MCP/UI |
| 0069 | クリップ重なり自動クロスフェード | 標準機能 | Codex | engine/core (Fade基盤上) |
| 0070 | 拍子記号の変更 (メーターマップ) | 標準機能 | Codex(core) + UI | core/engine/schema/UI |
| 0071 | GR / LUFS / トゥルーピーク + EQスペクトラム表示 | 計測 | Antigravity(UI) + engineタップ | engine/UI |
| 0072 | オーディオD&Dインポート + ブラウザ試聴 | ワークフロー | Antigravity | UI/tauri |

### Phase 7 以降へ明示的に見送り (理由)

- **ループ録音・パンチイン/アウト・コンピング**: 録音経路の再設計を伴う重量級。単独バッチ
  相当のため Phase 7 冒頭で独立実施。
- **App.tsx 分割リファクタ**: 0068/0071/0072 の UI 変更と競合するため、UI 変更が一段落する
  Phase 7 冒頭。
- **グループ/VCA トラック・サイドチェイン・エディタレイアウト可変**: Phase 7。
- **AI 実モデル統合 (stem分離/audio-to-MIDI/CLAP embedding)**: 土台優先方針 (ギャップ分析§5)、Phase 8。

## 設計方針 (語彙拡張2件)

### 0067 の設計核心
- `AutomationTarget` を**タグ付き enum 化**し、既存の `Plugin { instance_id, stable_slot_id,
  plugin_id, param_id }` に加えて `TrackFader { track }` `TrackPan { track }` を追加。
  serde は既存互換のため既存構造を `Plugin` バリアントとして untagged/default 移行。
- `AutomationPoint` に**カーブ形状**を付与: `curve: CurveShape`（`Linear`(default) /
  `Hold`(step) / `Bezier { tension }`）。区間の補間はエンジンの `CompiledAutomation`
  評価器で実装。`SetAutomationCurve` の `point_count` プレースホルダを実カーブ設定へ置換。
- schema/MCP を bump。旧プロジェクト (curve 無し) は `Linear` 既定でロードできること。
- 詳細設計は `docs/design/0067_gain_pan_automation_curve.md` に Fable が記述 (別ファイル)。

### 0068 の設計核心
- `MidiClipContent` に `events: Vec<MidiEvent>` を追加。`MidiEvent { at: BeatTick, kind }`、
  `kind = PitchBend { value_14bit } | ControlChange { controller, value } | ChannelPressure`。
- 新コマンド `AddMidiEvents / DeleteMidiEvents / MoveMidiEvents / SetMidiEventValue`
  (既存 Notes 系コマンドの命名・undo/diff/capability 規約に合わせる)。
- エンジン: 再生時に note と同一タイムラインで CC/ピッチベンドを合成/CLAP/VST3/AU へ配送
  (0064 のノートチェイス配送経路を再利用)。
- UI: PianoRoll.tsx 下部に CC/ピッチベンドのオートメーション風レーン (0062 の描画機構流用)。
- core/schema/MCP は Codex、UI は Antigravity。schema 移行 (events 無し→空)。

## 実行順序と並行方式

- **Wave 1 (並行)**: 0067 [Codex Sol] ∥ 0072 [Antigravity] — レイヤー/枠が独立。
- **Wave 2 (並行)**: 0069 [Codex] ∥ 0071 [Antigravity]。
- **Wave 3**: 0068 core [Codex] → 0068 UI [Antigravity] → 0070 core [Codex] → 0070 UI。
- 各タスク完了時に Fable が `cargo build / clippy -D warnings / fmt --check / test` +
  `tsc -b / npm run build / vitest` を独立再検証してからコミット。
- 報告書 `docs/reports/006N_*.md`、指示書 `docs/tasks/006N_*.md` (従来規約)。

## フェーズ完了条件

- 0067–0072 の全 acceptance が閉じ、Fable による独立再検証が全緑。
- 語彙拡張2件が旧プロジェクトの後方互換ロードを保証。
- Fable が `docs/reports/0067_0072_phase6_5_batch_summary.md` を統合作成し、
  maluyuu 実機確認チェックリストを付す。

## 実行メモ (2026-07-14, Fable 追記)

### 進捗
- **0067 完了・コミット `06e9916`**: gain/pan automation + curve。fmt/clippy -D warnings/
  全 cargo test 独立再検証で緑。persist schema 4→5、MCP 8→9。
- **0069 完了・コミット `a0ec071`**: 等パワー auto-crossfade (SetCrossfade)。独立再検証緑。
  MCP 9→10。
- 残: 0068 (MIDI CC/PB)・0070 (拍子)・0071 (メーター)・0072 (D&D import)。

### 重要: Antigravity (`agy --print`) が本タスクで機能せず
- 0072 を `agy --print` (および `--add-dir <repo>` 付き) で2回投入したが、いずれも
  リポジトリ/タスクファイルを読まず「何をしますか?」と探索だけで停止し**無成果**。
  既定ワークスペースが `~/.gemini/antigravity-cli/scratch` になり、指示書を read で
  開いて実装する多段自律を完遂しなかった (memory の不安定性評価と一致、今回は完全無成果)。
- **方針変更**: UI/量産タスク (0071 UI, 0072) も当面 **Codex に委任**するか **Fable が
  直接実装**する。Antigravity 前提のバッチ配分は保留。Codex 枠の消費が増える点に留意。
- 再挑戦する場合は agy の正しい起動法 (project 指定/対話継続) の確立が先。今回は
  進捗優先で Codex/Fable に寄せる。

### 次アクション (0067/0069 マージ後の状態で有効)
1. 0068 core+engine (Codex, MidiClipContent に events 追加, 新コマンド群, schema/MCP)。
   → 続けて 0068 UI (PianoRoll の CC/PB レーン)。
2. 0070 拍子マップ (Codex core + UI)。
3. 0071 メーター (engine tap + UI)。
4. 0072 D&D import (Codex または Fable、agy 不可のため)。
各完了時に Fable が fmt/clippy/test + tsc/vitest を独立再検証しコミット。

## Antigravity (`agy`) 復旧手順 (2026-07-14, Fable 確立)

前記の agy 無成果は **起動方法の誤り**が原因と判明し、復旧した。動く起動法:

```sh
cd /Volumes/FastSSD02/dev/floatAIDAW
agy --mode=accept-edits --prompt="<日本語タスク本文>" < /dev/null > tmp/agy_XXXX.log 2>&1
# 長時間タスクは --print-timeout=30m0s を付与
```

**要点 (3つ揃わないと scratch に落ちて無成果になる):**
1. **リポジトリをプロジェクト登録**: `~/.gemini/antigravity-cli/cache/projects.json` に
   `"/Volumes/FastSSD02/dev/floatAIDAW": "<uuid>"` を追加済み。未登録だと既定
   `default-cli-project` (scratch) で起動しリポジトリを見ない。
2. **フラグは `=` 形式**。特にプロンプトは**位置引数にしない**。位置引数で渡すと
   agy は直前フラグ (`--dangerously-skip-permissions` 等) の解説を始めタスクを実行しない。
   `--prompt="..."` の値として渡すこと。
3. **リポジトリ直下で実行**。`--dangerously-skip-permissions` は不要 (権限は既に allowed)。
   実装タスクは `--mode=accept-edits` で確認スキップ。

検証: `--prompt=` 形式で App.tsx を read させ、実ファイルの import 20 行を正しく返した。
→ UI/量産タスクを Antigravity へ戻せる。Codex 枠温存の元方針を回復。
