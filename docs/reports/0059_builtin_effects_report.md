# 0059 内蔵オーディオエフェクト実装レポート

## 実装の概要

- BuiltIn の `float.delay` / `float.reverb` / `float.limiter` / `float.saturator` / `float.chorus` / `float.gate` を追加した。
- 6種すべてを、ステレオ、任意のプロジェクトのサンプルレート、`ParameterMetadata` の公開、状態の保存と復元、`SetEffectParam`、オートメーション、bypass の既存の経路へ統合した。
- DSP の履歴とパラメータは、`float.synth` と同じ atomic のパターンで保持する。最大長のバッファは生成時に確保する。サンプル処理の中では、メモリ確保、lock、I/O を行わない。
- Device Chain に、EQ / Compressor と新規の6種を説明つきで表示する Add Effect ブラウザを加えた。削除と上下の移動も加えた。操作は既存の CommandBus の `InsertEffect` / `ReplacePluginChain` を使うため、undo できる。
- en / ja / ko / de の4ロケールに、名称、説明、操作の文言を加えた。

## エフェクトごとの設計判断

### StereoDelay（`float.delay`）

- 左右独立の最大2秒のリングバッファと、線形補間の read head を使う。
- フリータイムは 1〜2,000 ms。テンポ同期は12段階：1/16 triplet、1/16、1/16 dotted、1/8 triplet、1/8、1/8 dotted、1/4 triplet、1/4、1/4 dotted、1/2、1/2 dotted、1 bar。
- engine が各 timeline サンプルのテンポ区間を参照して、BPM を atomic に更新する。そのため、再生中にテンポの変化点をまたいでも、現在のテンポに追従する。read head は時間方向に平滑化する。
- feedback は 0.95 以下。ping-pong のときは、左右を交差させて帰還する。帰還のループの中に、一極の LPF による damping を置いた。
- delay time、feedback、mix はサンプル単位で平滑化する。生成直後とリセット直後の初期設定は、target へ直接そろえる。インパルス応答のサンプル精度を保つためである。

### Reverb（`float.reverb`）

- Freeverb 系。各チャンネルに、並列の comb 8本と、直列の allpass 4本を持つ。
- 44.1 kHz 基準の、互いに素に近い遅延長を、実際のサンプルレートへスケールする。右チャンネルには固定の spread を加える。
- predelay は最大200 msの事前確保のリングバッファ。room size は comb の feedback で、damping は comb の feedback に入る LPF で、width は wet の mid / side spread で制御する。
- mix はサンプル単位で平滑化する。`mix=0` の初期状態は、ビット単位で完全に dry になる。

### Limiter（`float.limiter`）

- 最大10 msのステレオの audio / gain リングを、生成時に確保する。1〜10 ms の設定値はサンプル数に丸め、その値を processor の latency として報告する。
- 現在のサンプルと前のサンプルの中点も detector に含める。これにより真のピークに近い検出になる。即時の attack、設定どおりの release の gain envelope、最後の ceiling clamp を組み合わせた。
- graph のコンパイル時と、パラメータの更新時に、BuiltIn processor の latency を `CompiledProcessor.latency_samples` へ反映する。既存の `chain_latency` / `compensated_delay` の PDC 経路を再計算する。
- 2トラックの実際のレンダリングのテストで、5 ms / 48 kHz = 240 samples の dry と limited のトラックの整列を確認した。

### Saturator（`float.saturator`）

- tanh のソフトクリップを、2倍のオーバーサンプリングで評価する。入力の間の中点と現在の入力を、線形に upsample する。2つの phase の平均と、前回の wet の平均で、簡易的な half-band の low-pass / downsample を行う。
- `drive_db=0` のとき、transfer と filter は実質 bypass され、完全に透過する。drive を増やすと、clean と tanh のカーブの比率と、入力のゲインが増える。
- drive、output trim、mix はサンプル単位で平滑化する。

### Chorus（`float.chorus`）

- 最大50 msの左右のリングバッファと、補間の read head を使う。
- 2または3の voice を、固定の位相差で配置する。左右には、さらに90度の位相差を与える。rate、depth、mix をサンプル単位で平滑化する。

### NoiseGate（`float.gate`）

- ステレオの linked な peak detector と、attack / hold / release の gain envelope を使う。open threshold より 3 dB 低い close threshold で、ヒステリシスを持つ。
- hold の counter と、envelope / gain は atomic の固定の状態で持つ。release の tail と detector の微小な値は、明示的に 0 へ丸める。

## RT、安全性、状態

- Delay / Reverb / Limiter / Chorus のすべての可変長の履歴は、`new` で最大長を確保する。
- RT processor は `Box` で enum に格納する。確保は graph とプラグインの生成時だけ行う。
- DSP の出力と再帰の状態は、`1e-20` 未満を 0 へ丸める。NaN、Inf、非正規化数を検査するテストを加えた。
- `assert_no_alloc` の下で、6種をそれぞれ 4,096 frames ずつ連続して処理し、メモリ確保の違反が 0 であることを確認した。
- state blob は、既存の `{ kind, parameters }` 形式を再利用する。永続化のスキーマは変えていない。各エフェクトのメタデータのすべての項目で、保存と読み込みの往復を確認した。

## UI

- Device Chain の先頭の「Add Effect」から、EQ、Compressor、新規の6種を、説明つきで選べる。
- 選ぶと、呼び出し側が生成した instance UUID を含む、単一の `InsertEffect` のバッチを発行する。
- 各デバイスに、bypass、削除、上へ、下へを表示する。削除と並べ替えは `ReplacePluginChain` のバッチで行う。
- 汎用の parameter metadata エディタは、新規の6種にもそのまま適用される。
- en / ja / ko / de に、ブラウザ、操作、8種の名称と説明の文言を加えた。

## 追加したテスト

- Delay：10 ms のインパルスが 480 サンプルの位置に現れること、feedback による減衰、120 / 240 BPM のテンポ同期の位置、mix 変更の平滑化。
- Reverb：`mix=0` で完全に dry であること。長いインパルス応答の後半の energy が、前半より小さいこと。
- Limiter：サイン波のバーストの peak が ceiling 以下であること。lookahead の latency のサンプル数。engine の PDC の整列。
- Saturator：drive が 0 のときの透過。drive を増やすと、高調波の energy が増えること。
- Gate：threshold より下での減衰。attack と release の時間の応答。
- 全エフェクト：process の中でメモリ確保がないこと。値が有限であること。非正規化数がないこと。
- Plugin：検出、metadata、全パラメータの状態の往復、Limiter のリアルタイム latency。
- UI：8種の catalog、`InsertEffect`、`ReplacePluginChain` の command payload。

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

## 検証の結果

2026-07-13 時点で次を実行し、すべて成功した。

```text
cargo build
cargo clippy --workspace -- -D warnings
cargo fmt --check
cargo test
```

- workspace の build が成功。
- clippy の warning は 0。
- rustfmt の check が成功。
- workspace の unit、integration、persistence、playback、PDC、RT allocation、doc test が成功。

```text
cd apps/desktop
npx tsc -b
npm run build
npx vitest run
```

- TypeScript の build が成功。
- Vite の production build が成功。
- Vitest：13ファイル、53テストが成功。
- `git diff --check` も成功。

## 残課題

- 要件の範囲内に残課題はない。
- 任意項目だった Limiter の gain-reduction メーターは、この時点では未実装だった。後続の 0071a で、内蔵 dynamics（compressor、limiter、gate）の GR を公開して対応済みである。
- Saturator の2倍オーバーサンプリングのフィルタは、低遅延の線形補間と phase の平均による方式である。より急峻な stop-band が必要になった場合は、長い polyphase half-band FIR へ差し替える余地がある。
