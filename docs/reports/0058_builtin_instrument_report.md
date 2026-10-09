# 0058 内蔵インストゥルメント実装レポート

## 実装の概要

- BuiltIn `float.synth` を追加した。16ボイスのポリフォニックな減算シンセとして実装した。
- MIDIトラックのコンパイル済みノートを、ノートオン/オフのイベントとして、各サンプルの処理器（processor）の処理の直前に `float.synth` へ渡す経路を加えた。
- `float.synth` がない既存のMIDIトラックは、従来の固定ARのサイン波レンダラをそのまま使う。
- デスクトップで新規のMIDIトラックを作るとき、`AddTrack + InsertEffect(builtin:float.synth)` を1つのバッチにまとめた。
- Device Chain に、専用のシンセUIと、5種のファクトリープリセットを加えた。

## 設計判断

### ボイスの管理

- ボイス数は固定で16とする。RT処理中にコンテナの確保や拡張は行わない。
- 各ノートオンは、空いているボイスを先頭から取る。空きがなければ、単調増加する age が最小のボイス、つまり最も古いノートをスチールする。
- 同じキーの重複するノートオンは、別々のボイスとして扱う。ノートオフは、同じキーで最も古い押下中（held）のボイスをリリースへ移す。これにより、重複したノートの先着順を保持できる。
- ADSRは Attack / Decay / Sustain / Release / Off の状態機械である。時定数に基づく指数的な遷移を使う。再トリガされたボイスは、位相、レベル、フィルタの履歴を初期化して、Attack から始める。

### 発振器、フィルタ、RT

- sine / triangle / saw / square を、数値の波形パラメータ `0..3` として公開した。
- saw と square の不連続点には polyBLEP の補正を適用する。
- ボイスごとにローパスの SVF の状態を持つ。20 Hz〜20 kHz のカットオフ、レゾナンス、両極性のエンベロープ量を適用する。
- ベロシティ感度は、固定の音量から MIDI ベロシティに比例する音量までを連続的に制御する。最後にマスターゲインを適用する。
- すべてのパラメータとボイスの履歴は、既存の BuiltIn と同じ atomic のパターンで保持する。`process_frame`、ノートオン/オフ、リセットは、lock も割り当ても行わない。
- フィルタと包絡の微小な値は 0 へ丸め、非正規化数（denormal）を抑える。
- 大きな固定サイズのボイス配列は、BuiltIn の enum 内で `Box` に保持する。確保は graph とプラグインの生成時だけで、RT処理の中では起きない。

### サンプル単位で正確なノートのイベント

- engine は各フレームのソースサンプルと、`CompiledMidiNote.start_sample` / `end_sample` を比べる。そのフレームのDSP処理の前に、ノートオフを先に、続いてノートオンを投入する。
- ブロックの境界でも、同じ絶対サンプル位置の比較を使う。そのためイベントの位置はブロックのサイズに依存しない。
- 同じトラックに有効な `float.synth` が複数あるときは、すべてのインストゥルメントに同じイベントを配送する。
- タイムラインのサンプルが連続しないとき（シークなど）は、すべてのシンセをリセットする。過去のボイスとフィルタの状態を、シーク後へ持ち越さない。

### ノートの途中からの再生開始

- 途中から始まったノートは**鳴らさない**方針とした。
- 再生の開始位置、またはシーク位置がノートオンより後のとき、仮想のノートオンは作らない。実際のノートオンの境界を通過したノートだけが発音する。
- 理由は、途中から開始するときに位相、ADSR、フィルタの履歴を正しく復元するには、開始点までのプリロールが必要になるためである。即時のシークの RT 経路で不正確な状態を合成することを避ける。
- この動作は `midi_builtin_synth_does_not_trigger_when_playback_starts_mid_note` で固定した。

### フォールバックと永続化の互換

- 有効な BuiltIn `float.synth` がコンパイルされたトラックだけ、旧来のサイン波を抑止する。
- シンセを挿していない MIDI トラック（録音済みや既存のもの）は、旧来のサイン波で従来どおり発音する。
- 永続化のスキーマは変えていない。`float.synth` は既存の `EffectInstance`、parameter map、state blob の経路をそのまま使う。
- 新規のMIDIトラックだけが、UI から1つの undo 可能なバッチでシンセの挿入を受ける。そのため、既存のプロジェクトを読み込んだだけでは内容は変わらない。

## パラメータ

`waveform`、`attack_ms`、`decay_ms`、`sustain`、`release_ms`、`filter_cutoff_hz`、`filter_resonance`、`filter_env_amount`、`velocity_sensitivity`、`gain_db` を `SYNTH_PARAMETERS` として公開した。BuiltIn の状態の保存と復元、`SetEffectParam`、engine のオートメーション、デスクトップの parameter metadata の各経路は、同じ display-domain の値を使う。

## UI

- 波形は、sine / triangle / saw / square のボタン群で選ぶ。
- ADSR、フィルタのカットオフ / レゾナンス / エンベロープ、ベロシティ感度、マスターゲインを、専用のレイアウトで編集できる。
- カットオフと時間のパラメータは、UI では対数スライダーとした。
- Lead / Bass / Pad / Pluck / Keys の5つのプリセットを、フロントエンドで定義した。各プリセットは、全10パラメータの `SetEffectParam` を1つのバッチで適用する。そのため、1回の undo で戻せる。
- en / ja / ko / de のすべてのロケールに、シンセのUIの文言を加えた。

## 変更ファイル

- `crates/float-dsp/src/lib.rs`
- `crates/float-plugin/src/lib.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-tools/src/api.rs`
- `apps/desktop/src/App.tsx`
- `apps/desktop/src/App.test.tsx`
- `apps/desktop/src/styles.css`
- `apps/desktop/src/locales/en.ts`
- `apps/desktop/src/locales/ja.ts`
- `apps/desktop/src/locales/ko.ts`
- `apps/desktop/src/locales/de.ts`
- `docs/reports/0058_builtin_instrument_report.md`

## 追加したテスト

- 16ボイスの割り当てと、最も古いボイスのスチール。
- Attack 中の同じキーの再トリガ、ノートオフ、Release の完了。
- 2つのインスタンスのビット単位のレンダリングの決定性。
- BuiltIn の検出、parameter metadata、状態の往復保存、実際の発音。
- engine のシンセのレンダリングの決定性。
- engine のシンセを挿した RT callback の `assert_no_alloc`。
- ノートの途中から再生したときに発音しない動作。
- 新規のMIDIインストゥルメントトラックの単一バッチ。
- プリセットの全パラメータの単一バッチ。

## 検証の結果

2026-07-13 時点で次を実行し、すべて成功した。

```text
cargo build
cargo clippy --workspace -- -D warnings
cargo fmt --check
cargo test
```

- build が成功。
- clippy の warning は 0。
- fmt の check が成功。
- workspace の unit、integration、persistence、recording、playback、RT allocation、doc test が成功。既存の明示的な ignored の performance test は、従来どおり ignored のまま。

```text
cd apps/desktop
npx tsc -b
npm run build
npx vitest run
```

- TypeScript の build が成功。
- Vite の production build が成功。
- Vitest：13ファイル、51テストが成功。

`git diff --check` も成功した。

## 残課題

- 要件の範囲内に残課題はない。
- 任意項目として挙げられていた、polyBLEP のナイキスト近傍のエネルギーを比較する定量的なスペクトルのテストは未追加である。polyBLEP 自体は、saw と square の生成経路に実装済みである。
