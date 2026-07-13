# 0058 内蔵インストゥルメント実装レポート

## 実装概要

- BuiltIn `float.synth` を追加し、16 ボイスのポリフォニック減算シンセとして実装した。
- MIDI トラックのコンパイル済みノートを note on/off イベントとして、各サンプルのプロセッサ処理直前に `float.synth` へ渡す経路を追加した。
- `float.synth` がない既存 MIDI トラックは、従来の固定 AR サイン波レンダラをそのまま使用する。
- desktop の新規 MIDI トラック作成を `AddTrack + InsertEffect(builtin:float.synth)` の単一バッチに変更した。
- Device Chain に専用シンセ UI と 5 種類のファクトリープリセットを追加した。

## 設計判断

### ボイス管理

- ボイス数は固定 16。RT 中にコンテナの確保や拡張は行わない。
- 各 note on は空きボイスを先頭から取得する。空きがなければ、単調増加する age が最小のボイス、すなわち最古ノートをスチールする。
- 同一キーの重複 note on は別ボイスとして扱い、note off は同一キーの最古の held voice を release へ移す。重複ノートの先着順を保持できる。
- ADSR は Attack / Decay / Sustain / Release / Off の状態機械で、時定数ベースの指数遷移を使う。再トリガされたボイスは位相、レベル、フィルタ履歴を初期化して Attack から開始する。

### 発振器・フィルタ・RT

- sine / triangle / saw / square を数値 waveform パラメータ `0..3` で公開した。
- saw と square の不連続点には polyBLEP 補正を適用した。
- ボイスごとにローパス SVF 状態を持ち、20 Hz〜20 kHz の cutoff、resonance、両極性 envelope amount を適用する。
- velocity sensitivity は固定音量から MIDI velocity 比例までを連続制御し、最後に master gain を適用する。
- 全パラメータとボイス履歴は既存 BuiltIn と同じ atomic パターンで保持する。`process_frame`、note on/off、reset はロック・割当なし。
- 微小なフィルタ／包絡値をゼロへ丸め、デノーマルを抑止する。
- 大きい固定ボイス配列は BuiltIn enum 内で `Box` に保持するが、確保はグラフ／プラグイン生成時のみで、RT 処理中には発生しない。

### サンプル正確なノートイベント

- engine は各フレームの source sample と `CompiledMidiNote.start_sample/end_sample` を比較し、そのフレームの DSP 処理前に note off、続いて note on を投入する。
- ブロック境界でも同じ絶対 sample 比較を使うため、イベント位置はブロックサイズに依存しない。
- 複数の有効な `float.synth` が同一トラックにある場合は、全インストゥルメントへ同じイベントを配送する。
- タイムライン sample が連続しない場合は全シンセをリセットし、過去のボイス／フィルタ状態をシーク後へ持ち越さない。

### ノート途中からの再生開始

- **鳴らさない** 方針とした。
- 再生開始／シーク位置が note on より後の場合、仮想 note on を生成しない。実際の note on 境界を通過したノートだけが発音する。
- 理由は、途中開始時の位相、ADSR、フィルタ履歴を正しく復元するには開始点までのプリロールが必要であり、即時シークの RT 経路で不正確な状態を合成しないため。
- この動作は `midi_builtin_synth_does_not_trigger_when_playback_starts_mid_note` で固定した。

### フォールバックと永続化互換

- 有効な BuiltIn `float.synth` がコンパイルされたトラックだけ旧サイン波を抑止する。
- シンセ未挿入の録音済み／既存 MIDI トラックは旧サイン波で従来どおり発音する。
- persist schema は変更していない。`float.synth` は既存の `EffectInstance`、parameter map、state blob 経路をそのまま使う。
- 新規 MIDI トラックだけが UI の単一 undo 可能バッチでシンセ挿入を受けるため、既存プロジェクトをロードしただけでは内容を書き換えない。

## パラメータ

`waveform`, `attack_ms`, `decay_ms`, `sustain`, `release_ms`, `filter_cutoff_hz`, `filter_resonance`, `filter_env_amount`, `velocity_sensitivity`, `gain_db` を `SYNTH_PARAMETERS` として公開した。BuiltIn の state 保存／復元、`SetEffectParam`、engine automation、desktop parameter metadata の各経路から同じ display-domain 値を使用する。

## UI

- 波形は sine / triangle / saw / square のボタン群。
- ADSR、filter cutoff / resonance / envelope、velocity sensitivity、master gain を専用レイアウトで編集できる。
- cutoff と時間パラメータは UI 上で対数スライダーにした。
- Lead / Bass / Pad / Pluck / Keys の 5 プリセットをフロント側で定義した。各プリセットは全 10 パラメータの `SetEffectParam` を単一 Batch で適用するため、1 回の undo で戻せる。
- en / ja / ko / de の全ロケールへシンセ UI 文言を追加した。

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

## テスト追加

- 16 ボイス割当と最古ボイススチール。
- Attack 中の同一キー再トリガ、note off、Release 完了。
- 2 インスタンスのビット単位レンダリング決定性。
- BuiltIn discovery、parameter metadata、state roundtrip、実発音。
- engine のシンセレンダリング決定性。
- engine のシンセ入り RT callback `assert_no_alloc`。
- ノート途中から再生した場合に発音しない動作。
- 新規 MIDI インストゥルメントトラックの単一バッチ。
- プリセット全パラメータの単一バッチ。

## 検証結果

以下を 2026-07-13 に実行し、すべて PASS した。

```text
cargo build
cargo clippy --workspace -- -D warnings
cargo fmt --check
cargo test
```

- build 成功。
- clippy は warnings 0。
- fmt check 成功。
- workspace の unit / integration / persistence / recording / playback / RT allocation / doc tests が成功。既存の明示的 ignored performance tests は従来どおり ignored。

```text
cd apps/desktop
npx tsc -b
npm run build
npx vitest run
```

- TypeScript build 成功。
- Vite production build 成功。
- Vitest: 13 files、51 tests PASS。

`git diff --check` も PASS した。

## 残課題

- 要件範囲内の残課題はない。
- 任意項目として挙げられていた polyBLEP のナイキスト近傍エネルギーを比較する定量スペクトルテストは未追加。polyBLEP 自体は saw / square の生成経路に実装済み。

## コミット

git commit は実施していない。
