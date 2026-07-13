# 0059 内蔵オーディオエフェクト実装レポート

## 実装概要

- BuiltIn `float.delay` / `float.reverb` / `float.limiter` / `float.saturator` / `float.chorus` / `float.gate` を追加した。
- 6 種すべてをステレオ、任意プロジェクトサンプルレート、`ParameterMetadata` 公開、状態保存/復元、`SetEffectParam`、オートメーション、bypass の既存経路へ統合した。
- DSP 履歴とパラメータは `float.synth` と同じ atomic パターンで保持する。最大長バッファは生成時に確保し、サンプル処理中の allocation、lock、I/O は行わない。
- Device Chain に EQ / Compressor と新規 6 種を説明付きで表示する Add Effect ブラウザ、削除、上下移動を追加した。操作は既存 CommandBus の `InsertEffect` / `ReplacePluginChain` を使うため undo 可能。
- en / ja / ko / de の 4 ロケールへ名称、説明、操作文言を追加した。

## FX ごとの設計判断

### StereoDelay (`float.delay`)

- 左右独立の最大 2 秒リングバッファと線形補間 read head を使用する。
- free time は 1〜2,000 ms。tempo sync は 1/16 triplet、1/16、1/16 dotted、1/8 triplet、1/8、1/8 dotted、1/4 triplet、1/4、1/4 dotted、1/2、1/2 dotted、1 bar の 12 段階。
- engine が各 timeline sample の tempo segment を参照して BPM を atomic 更新するため、再生中にテンポチェンジ境界を跨いでも現在テンポへ追従する。read head は時間方向へ平滑化する。
- feedback は 0.95 以下、ping-pong 時は左右を交差帰還する。帰還ループ内に一極 LPF damping を置いた。
- delay time、feedback、mix はサンプル単位で平滑化する。生成直後/リセット直後の初期設定は target へ直接そろえ、インパルス応答のサンプル精度を保つ。

### Reverb (`float.reverb`)

- Freeverb 系の並列 comb 8 本 + 直列 allpass 4 本を各チャンネルに持つ。
- 44.1 kHz 基準の互いに素に近い遅延長を実サンプルレートへスケールし、右チャンネルへ固定 spread を加えた。
- predelay は最大 200 ms の事前確保リングバッファ。room size は comb feedback、damping は comb feedback LPF、width は wet の mid/side spread を制御する。
- mix はサンプル単位で平滑化し、`mix=0` の初期状態はビット単位で完全 dry になる。

### Limiter (`float.limiter`)

- 最大 10 ms の stereo audio/gain リングを生成時に確保する。1〜10 ms の設定値をサンプル数へ丸め、その値を processor latency として報告する。
- 現在サンプルと前サンプル間の midpoint も detector へ含める真ピーク寄り検出を使い、即時 attack、設定 release の gain envelope、最終 ceiling clamp を組み合わせた。
- graph compile 時と parameter 更新時に BuiltIn processor の latency を `CompiledProcessor.latency_samples` へ反映し、既存 `chain_latency` / `compensated_delay` PDC 経路を再計算する。
- 2 track の実レンダリング試験で、5 ms / 48 kHz = 240 samples の dry/limited track alignment を確認した。

### Saturator (`float.saturator`)

- tanh soft clip を 2x で評価する。入力間 midpoint と現在入力を線形 upsample し、2 phase の平均と前回 wet の平均で簡易 half-band low-pass/downsample を行う。
- `drive_db=0` は transfer/filter を実質 bypass して完全透過する。drive 増加時は clean と tanh curve の比率および入力 gain を増やす。
- drive、output trim、mix はサンプル単位で平滑化する。

### Chorus (`float.chorus`)

- 最大 50 ms の左右リングバッファと補間 read head を使用する。
- 2 または 3 voice を固定位相差で配置し、左右にも 90 度の位相差を与える。rate、depth、mix をサンプル単位で平滑化する。

### NoiseGate (`float.gate`)

- stereo linked peak detector、attack/hold/release gain envelope、open threshold より 3 dB 低い close threshold のヒステリシスを使用する。
- hold counter と envelope/gain は atomic 固定状態で、release tail と detector の微小値を明示的にゼロへ丸める。

## RT、安全性、状態

- Delay / Reverb / Limiter / Chorus の全可変長履歴は `new` で最大長を確保する。
- RT processor は `Box` で enum に格納するが、確保は graph/plugin 生成時のみ。
- DSP 出力と再帰状態は `1e-20` 未満をゼロへ丸め、NaN/Inf と denormal を検査するテストを追加した。
- `assert_no_alloc` で 6 種を各 4,096 frames 連続処理し、allocation violation 0 を確認した。
- state blob は既存の `{ kind, parameters }` 形式を再利用し、persist schema は変更していない。各 FX の metadata 全項目で save/load roundtrip を確認した。

## UI

- Device Chain 先頭の「Add Effect」から EQ、Compressor、新規 6 種を説明付きで選択できる。
- 選択時は caller-generated instance UUID を含む単一 `InsertEffect` batch を発行する。
- 各 device に bypass、削除、上へ、下へを表示する。削除/並び替えは `ReplacePluginChain` batch で行う。
- generic parameter metadata editor は新規 6 種にもそのまま適用される。
- en / ja / ko / de にブラウザ、操作、8 種の名称と説明を追加した。

## テスト追加

- Delay: 10 ms impulse の 480 sample 位置、feedback 減衰、120/240 BPM の tempo sync 位置、mix 変更平滑化。
- Reverb: `mix=0` 完全 dry、長時間 impulse response の後半 energy が前半より小さいこと。
- Limiter: sine burst peak が ceiling 以下、lookahead latency sample 数、engine PDC alignment。
- Saturator: drive 0 の透過、drive 増加時の高調波 energy 増加。
- Gate: threshold 下の減衰、attack/release の時間応答。
- 全 FX: process 内 allocation なし、有限値、denormal なし。
- Plugin: discovery、metadata、全 parameter state roundtrip、Limiter RT latency。
- UI: 8 種 catalog、InsertEffect、ReplacePluginChain command payload。

## 変更ファイル

- `Cargo.lock`
- `crates/float-dsp/Cargo.toml`
- `crates/float-dsp/src/lib.rs`
- `crates/float-plugin/src/lib.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-tools/src/api.rs`
- `apps/desktop/src/App.tsx`
- `apps/desktop/src/App.test.tsx`
- `apps/desktop/src/types.ts`
- `apps/desktop/src/styles.css`
- `apps/desktop/src/locales/en.ts`
- `apps/desktop/src/locales/ja.ts`
- `apps/desktop/src/locales/ko.ts`
- `apps/desktop/src/locales/de.ts`
- `docs/reports/0059_builtin_effects_report.md`

## 検証結果

2026-07-13 に以下を実行し、すべて PASS した。

```text
cargo build
cargo clippy --workspace -- -D warnings
cargo fmt --check
cargo test
```

- workspace build 成功。
- clippy warnings 0。
- rustfmt check 成功。
- workspace unit / integration / persistence / playback / PDC / RT allocation / doc tests 成功。

```text
cd apps/desktop
npx tsc -b
npm run build
npx vitest run
```

- TypeScript build 成功。
- Vite production build 成功。
- Vitest: 13 files、53 tests PASS。
- `git diff --check` も PASS。

## 残課題

- 要件範囲内の残課題はない。
- 任意項目の Limiter gain-reduction meter は未実装。
- Saturator の 2x filter は低レイテンシな線形補間 + phase averaging 方式。より急峻な stop-band が必要な場合は長い polyphase half-band FIR への差し替え余地がある。

## コミット

git commit は実施していない。
