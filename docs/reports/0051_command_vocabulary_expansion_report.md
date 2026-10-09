# コマンド語彙の拡張（0051_command_vocabulary_expansion）報告

## 1. 概要

DAW のプロジェクトモデルを拡張し、12種類の新しいコマンドを追加した。音声エンジン（float-engine）でリアルタイムに反映し、Tauri のファサードとフロントエンドの UI（Timeline / PianoRoll）に機能を統合した。旧いファイルは後方互換性を保って読み込める。

---

## 2. 実装内容

### 2.1 Project モデルの拡張

- **`float-core`**
  - `crates/float-core/src/project.rs` に `Marker` 構造体と `MarkerId` を定義し、`Project` に `markers: Arc<Vec<Marker>>` を加えた。マーカー ID の重複を検証する。
  - `crates/float-core/src/clip.rs` の `Clip` 構造体に `muted: bool`、`color: Option<String>`、`reversed: bool` を加えた。デシリアライズの後方互換性を保つため、既定値を設定した。
  - `crates/float-core/src/command.rs` に、12種類の新しいコマンドの payload 構造体を定義した。対象は次のとおり。`DuplicateClip`、`SetClipMuted`、`SetClipColor`、`AddMarker`、`MoveMarker`、`RenameMarker`、`DeleteMarker`、`QuantizeNotes`、`TransposeNotes`、`HumanizeNotes`、`LegatoNotes`、`SetClipReversed`。構造と論理の整合性を検証し、`apply_command` で純粋なモデルへ適用する。
  - `HumanizeNotes` の決定性を保つため、`command.rs` に線形合同法の乱数生成器 `SimpleRng` を定義した。指定された seed に応じて一様な乱数を生成する。
  - `DiffTarget` と `DiffValue` に `Marker` を加えた。`describe_command` で、構造化された diff（`DiffChange`）を生成する。

### 2.2 シリアライズと互換性

- **`float-persist`**
  - `crates/float-persist/src/schema.rs` の `ProjectEnvelope` に `markers` のフィールドを加えた。`markers` のないファイルは、デシリアライズ時に空の配列を割り当てる。

### 2.3 音声と MIDI のレンダリング

- **`float-engine`**
  - `crates/float-engine/src/graph.rs` で、`CompiledClip` に `muted` と `reversed` のアトミックなフラグを加えた。`CompiledMidiNote` には `clip_id` と `muted` のアトミックなフラグを加えた。`render_sample` の実行時に、ミュートとリバース再生を反映する。
  - `update_parameters` を更新した。ミュートとリバースの状態の変更は、アトミックな値を介して音声スレッドへリアルタイムに同期される。

### 2.4 Tauri のファサードと UI

- **型定義の同期**
  - `apps/desktop/src/types.ts` で、`MarkerDetail` と `Command` の共用体型を拡張した。新しい12種のコマンドとマーカーの構造体を同期させた。
  - `DesktopStateView` のファサードに `markers` のフィールドを加え、フロントエンドへ同期する。
- **`Timeline.tsx` の UI とコンテキストメニュー**
  - クリップの右クリックメニューに、Cut / Copy / Paste / Duplicate / Delete に加えて `Mute/Unmute`、`Set Color`、`Reverse` を置いた。いずれも新しいコマンドを通して実行する。
  - ルーラーの部分に、HTML / CSS の絶対配置を使ったマーカーのレーン（`timeline-marker-lane`）を実装した。
    - マーカーのレーンをダブルクリックすると、マーカーを追加する（`AddMarker`）。
    - マーカーをドラッグ＆ドロップすると、位置を変える（`MoveMarker`）。
    - マーカーの右クリックメニューで、名前を変更する（`RenameMarker`）か、削除する（`DeleteMarker`）。
- **`PianoRoll`（MIDI の編集）**
  - ノートを選んでいるとき（選択がないときは全ノートが対象）に、`Quantize`、`Transpose +1 / -1`、`Humanize`、`Legato` の操作を一括で実行するボタンを置いた。
- **`ClipInspector`（オーディオ）**
  - オーディオのクリップを選んだとき、`Normalize` ボタンを表示する。Tauri の `query_peaks_with_coverage` を呼び、クリップ全体のピークの絶対値から、0 dBFS に一致する `gain` を逆算する。その値を使い、`set_clip_gain` の一括コマンドを送る。

---

## 3. 検証の結果

- **Rust の単体テストと統合テスト（`cargo test`）**
  - `float-core` のバリデーションとシリアライズのテスト、および各モジュールのテストが成功した。
  - `float-engine` のレンダリングと graph のコンパイルのテストも、すべて成功した。
- **フロントエンドの UI テスト（`npx vitest run`）**
  - `src/App.test.tsx` に、新しい MIDI 操作の一括コマンド（`makeQuantizeNotesCommand` など）の送信構造を検証するテストを加えた。成功した。
  - `src/Timeline.test.tsx` のモックのプロパティの互換性を修正し、すべてのテストが成功した。
- **Tauri のアプリのビルド（`npm run build`）**
  - TypeScript のコンパイル（`tsc -b`）と Vite のビルド（`vite build`）が成功した。型エラーやコンパイルエラーはない。

上記の検証コマンド（`cargo test`、`npm run build`、`npx vitest run`）は、いずれも正常に終了した。
