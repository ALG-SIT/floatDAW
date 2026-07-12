# 0059: 内蔵オーディオエフェクト拡充(Delay / Reverb / Limiter / Saturator / Chorus / Gate)

## 背景
内蔵エフェクトは現在 ThreeBandEq と Compressor の2種のみ(float-dsp)。
実用的なミックスができる最小セットへ拡充する。

## 要件

### 1. float-dsp: 新規エフェクト 6 種
いずれもステレオ、サンプルレート可変、ParameterMetadata でパラメータ公開、RT 安全
(process 内 alloc 禁止、デノーマル対策必須。バッファは new/prepare 時に確保)。
1. **StereoDelay**: time(ms、1〜2000)+ tempo sync モード(1/16〜1小節、付点/三連)、
   feedback、ping-pong 切替、フィードバックループ内 LPF(damping)、mix。
2. **Reverb**: Freeverb 系(comb×8 + allpass×4/ch、ステレオ広がり)を基本とし、
   predelay(0〜200ms)、room size、damping、width、mix。
3. **Limiter**: lookahead(1〜10ms)真ピーク寄りリミッタ(ceiling、release)。
   lookahead 分のレイテンシを既存 PDC(compensated_delay)経路へ正しく報告すること。
4. **Saturator**: tanh ソフトクリップ、drive / output trim / mix。エイリアス対策として
   2x オーバーサンプリング(ハーフバンド or ポリフェーズ)を入れる。
5. **Chorus**: LFO 変調ディレイ(rate / depth / voices 2-3 / mix)。
6. **NoiseGate**: threshold / attack / hold / release、ヒステリシス付き。

### 2. float-engine 統合
- HostedProcessorKind の builtin 経路(ThreeBandEq/Compressor と同じ)へ 6 種を追加。
- plugin_id は "float.delay" / "float.reverb" / "float.limiter" / "float.saturator" /
  "float.chorus" / "float.gate" の系で統一。
- state 保存/復元(プロジェクト persist)、SetEffectParam、オートメーション、bypass 貫通。
- パラメータ変更はクリックレス(既存の de-click / スムージングパターンを踏襲)。
- tempo sync delay はテンポマップの現在テンポに追従(再生中のテンポチェンジ跨ぎも破綻しない事)。

### 3. UI(apps/desktop)
- Device Chain タブに「Add Effect」ボタン → 内蔵エフェクトブラウザ(6種+EQ+Comp の一覧、
  説明付き)→ 選択で InsertEffect バッチ発行(undo 可)。
- エフェクト削除(チェーンから除去)と並び替え(上へ/下へで可、既存 ReplacePluginChain 活用)。
- Limiter のゲインリダクション表示など高度なメータは任意(残課題で良い)。
- 文言は i18n(t())対応(en/ja/ko/de 全ロケールにキー追加)。

### 4. テスト(DSP 特性の定量検証を必須とする)
- Delay: インパルス応答でディレイタイムのサンプル正確性、feedback 減衰率。
- Reverb: インパルス応答が指数減衰すること、mix=0 で完全ドライ。
- Limiter: 正弦バーストで出力ピークが ceiling を超えないこと、レイテンシ報告値の検証。
- Saturator: drive=0 付近でほぼ透過、THD の増加傾向確認(簡易で可)。
- Gate: threshold 下で減衰、attack/release 時定数の挙動。
- 全 FX: process で alloc しない(assert_no_alloc)、NaN/denormal を出さない。
- 既存テスト全緑維持。

## 検証(全て PASS させること)
- `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check && cargo test`
- `cd apps/desktop && npx tsc -b && npm run build && npx vitest run`

## 成果物
- コミットはしない(レビューは呼び出し側)。
- 作業結果まとめを `docs/reports/0059_builtin_effects_report.md` に保存。
  内容: 各 FX の設計判断(構造・オーバーサンプリング・PDC)、変更ファイル、検証結果、残課題。
