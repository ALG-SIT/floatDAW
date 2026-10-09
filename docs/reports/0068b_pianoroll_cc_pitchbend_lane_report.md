# 0068b ピアノロール CC/ピッチベンド レーン（UI）実装レポート

## 1. 概要

0068a の core のコマンド（`AddMidiEvents`、`DeleteMidiEvents`、`MoveMidiEvents`、`SetMidiEventValue`）を受けて、ピアノロール下部に、MIDI の CC、PitchBend、ChannelPressure をマウスで編集できるレーン（CC/PB レーン）を加えた。

---

## 2. 実装内容

### 2.1. 型定義の追加（`apps/desktop/src/types.ts`）

- `MidiEventKind`（PitchBend、ControlChange、ChannelPressure）と、`MidiEvent` のインターフェースを追加した。
- `MidiClipContent` に `events` のプロパティを加えた。
- `Command` の共用体に、`add_midi_events`、`delete_midi_events`、`move_midi_events`、`set_midi_event_value` のコマンドと、そのペイロードを加えた。

### 2.2. レーンの UI と編集ロジック（`apps/desktop/src/PianoRoll.tsx`）

- ベロシティレーンの直下に、CC/PB レーンを加えた。
- 左のサイドバーに、レーンの種別のセレクタ（ピッチベンド、コントロールチェンジ、チャンネルプレッシャー）を置いた。CC を選んだときは、CC 番号の入力欄が現れる。
- タイムラインの水平スクロールは、ノートのグリッドとベロシティレーンに同期する。
- 縦軸の値の対応は、`midiValueToY` と `yToMidiValue` で行う。PitchBend は 0..=16383 を中央の 8192 を基準に対応させる。それ以外は 0..=127 を対応させる。
- SVG のオーバーレイで、階段状（Staircase / Hold）の折れ線を描く。
- マウス操作：
  - **ダブルクリック**：空いている領域でイベントを追加する。既存のノードの上でダブルクリックすると、イベントを削除する。
  - **ドラッグ移動**：イベントの時間（スナップに対応）と値（縦軸のドラッグ）を同時に編集する。
  - **キーボードの削除**：ノードを選んだ状態で `Delete` / `Backspace` を押すと削除する。

### 2.3. 国際化（i18n）の文言の追加

- `en.ts`、`ja.ts`、`ko.ts`、`de.ts` のすべてに、CC/PB レーンの文言（レーンの種別、ピッチベンド、コントロールチェンジ、チャンネルプレッシャー、CC 番号）を加えた。

---

## 3. ビルドとテストの結果

ビルドとテストは、フロントエンドのディレクトリ `apps/desktop` で実行する。リポジトリのルートには `package.json` と `tsconfig.json` がないため、ルートで直接実行するとエラーになる。

### 3.1. `npx tsc -b`

```bash
$ npx tsc -b
# （エラー出力なし。正常終了）
```

### 3.2. `npm run build`

```bash
$ npm run build

> float-daw-desktop@0.1.0 build
> tsc -b && vite build

vite v8.0.16 building client environment for production...
transforming...✓ 41 modules transformed.
rendering chunks...
computing gzip size...
dist/index.html                   0.44 kB │ gzip:   0.28 kB
dist/assets/index-D1qFGe7c.css   36.37 kB │ gzip:   8.92 kB
dist/assets/index-BHSKvw2Z.js   387.90 kB │ gzip: 115.93 kB

[INEFFECTIVE_DYNAMIC_IMPORT] node_modules/@tauri-apps/api/core.js is dynamically imported by src/App.tsx but also statically imported by node_modules/@tauri-apps/api/event.js, src/App.tsx, src/Timeline.tsx, dynamic import will not move module into another chunk.

✓ built in 129ms
```

### 3.3. `npx vitest run`

座標の変換と値のマッピングの計算の新しいテストを含め、すべてのテストが通った。

```bash
$ npx vitest run
 RUN  v4.1.8 apps/desktop

 ✓ src/shortcuts.test.tsx (3 tests) 2ms
 ✓ src/peakCache.test.ts (3 tests) 2ms
 ✓ src/components/dbMapping.test.ts (3 tests) 2ms
 ✓ src/renderer.test.ts (2 tests) 2ms
 ✓ src/state.test.ts (2 tests) 2ms
 ✓ src/quadPacking.test.ts (2 tests) 4ms
 ✓ src/arrangementEditing.test.ts (8 tests) 4ms
 ✓ src/realtimeParamPreview.test.ts (3 tests) 4ms
 ✓ src/waveform.test.ts (4 tests) 7ms
 ✓ src/PianoRoll.test.tsx (9 tests) 4ms
 ✓ src/components/SettingsModal.test.tsx (5 tests) 9ms
 ✓ src/components/TrackHeader.test.tsx (1 test) 7ms
 ✓ src/Timeline.test.tsx (3 tests) 8ms
 ✓ src/i18n.test.ts (5 tests) 12ms
 ✓ src/App.test.tsx (15 tests) 8ms

 Test Files  15 passed (15)
      Tests  68 passed (68)
   Start at  15:51:15
   Duration  260ms (transform 1.13s, setup 0ms, import 1.46s, tests 76ms, environment 1ms)
```

---

## 4. 未実装の項目

なし。対応範囲は次のとおり。

- 点の追加、ドラッグによる移動、削除。
- undo / redo との連動。
- PitchBend、任意の CC、ChannelPressure の切り替えによる表示。
- 全ロケールへの対応。
- ビルドとテストの完了。
