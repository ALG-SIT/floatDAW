# 0068b ピアノロール CC/ピッチベンド レーン (UI)

担当: Antigravity (agy, Gemini) / 設計責任: Fable
前提: 0068a マージ済 (HEAD)。設計: docs/design/0068_midi_cc_pitchbend.md §7。

## 目的
0068a で追加した MIDI CC / PitchBend / ChannelPressure を、ピアノロールから
マウスで編集できるレーンを追加する。人間側の道具を 0068a の語彙に追いつかせる。

## 背景 (Fable 確認済み)
- 0068a で core コマンドが追加済み: `AddMidiEvents / DeleteMidiEvents / MoveMidiEvents /
  SetMidiEventValue`、`MidiEventKind`(PitchBend{value:u16 0..=16383}/ControlChange{controller,value 0..=127}/
  ChannelPressure{value}). MidiClipContent.events に格納。
- ピアノロールは apps/desktop/src/PianoRoll.tsx (0063 で刷新)。オートメーションレーンの
  描画機構は 0062 で導入済 (SVGオーバーレイ)。types.ts に型がある。

## 実装対象
1. PianoRoll.tsx 下部に **CC/PB レーン**を追加。レーン種別セレクタ (PitchBend / CC番号指定 /
   ChannelPressure)。選択に応じ MidiClipContent.events の該当種別を表示。
2. 点の**追加/ドラッグ移動/削除**を、既存 command batch (invoke) 経由で
   Add/Move/Delete/SetMidiEventValue を発行して行う。スナップは既存 tempo-map snap を流用。
3. PitchBend は中央 8192 を基準線に、値域 0..=16383 を縦軸へマップ。CC/pressure は 0..=127。
4. i18n: 追加文言を en/ja/ko/de 全ロケールへ追加。
5. undo/redo が既存の履歴機構で機能すること。

## 対象外 / 変更禁止
- crates/ (core/engine) の変更禁止 (0068a で完了済、UIから既存コマンドを呼ぶだけ)。
- 0070/0071 の領域。Timeline.tsx の大改修や App.tsx 大規模分割はしない。

## 受け入れ条件
1. ピアノロールで PitchBend と 任意CC の点をマウスで追加・移動・削除でき、再生に反映される
   (0068a のコマンド経由)。
2. undo/redo が機能する。
3. `npx tsc -b && npm run build && npx vitest run` 全緑。追加ロジックに最小テスト。

## 運用ルール (重要)
- すべて絶対パスで扱う。プロジェクトルート /Volumes/FastSSD02/dev/floatAIDAW。
- tsc -b / npm run build / vitest run を実際に実行し結果(PASS/FAIL)をレポートに貼る
  (自己申告のみ不可)。未実装は正直に記載。
- 既存の未コミット変更を壊さない。crates/ を触らない。無関係変更なし。
  git commit/push/reset/clean はするな。
- 終了時 docs/reports/0068b_pianoroll_cc_pitchbend_lane_report.md を作成。
