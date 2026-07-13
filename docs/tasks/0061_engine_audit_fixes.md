# 0061: エンジン監査で発見した問題の修正(センド二重レンダリング / Bus・Master チェーン / デノーマル)

## 背景
全体点検(コードレビュー)で `crates/float-engine/src/graph.rs` のレンダリングパスに
以下の問題を発見した。いずれもオーディオの正しさに関わる。

## 発見された問題と修正要件

### 1. High: センドのソーストラック二重レンダリング
`render_block_impl` のセンドループが `self.tracks[send.source].render_sample(...)` を
呼び直している。メインループで同トラックは既に render 済みのため:
- ステートフルな builtin プロセッサ(EQ の OnePole、Compressor の envelope、
  0058 の synth、0059 の delay/reverb 等)が1サンプルにつき2回進み、
  フィルタ実効特性が変わる・エコーが倍速になる等、音が壊れる。
- CPU も無駄に倍かかる。

修正: 各トラックの1サンプル出力(ポストフェーダー値)を1回だけ計算し、
センドはその値を再利用する。既存の worker pool 用 AtomicU32 スクラッチと同様の
事前確保パターン(compile 時に per-track の atomic ペア確保等)で RT 安全に実装する。
render 中の alloc/lock は禁止。

### 2. High: Bus トラックのエフェクトチェーンが素通り
Bus トラックは compile されるがメインループでは直接レンダーされず、センドループも
destination の `apply_mix`(gain/pan/mute)しか適用しないため、Bus に挿した
エフェクト(processors)が一切かからない。

修正: センドの合算入力を Bus トラックの processors に通してから
apply_mix → マスターへ加算する順序にする。Bus→Bus のセンドは現状の対応範囲を
調査し、少なくとも「Audio/Midi→Bus」の1段は正しく動くこと。多段や循環は
compile 時に検出済みならその整理を維持、なければ1段のみサポートと明記。

### 3. High: Master トラックが無視されている
compile() のフィルタが Audio|Midi|Bus のみで、Master の volume/pan/mute と
エフェクトチェーンが最終出力に反映されない(UI のマスターフェーダーが飾り)。

修正: Master トラックをコンパイルし、全トラック合算後の最終出力に
Master の processors(builtin のみで可)→ gain/pan/mute を適用する。
Master の gain/pan 変更も既存の mix ramp(de-click)対象にする。
メータリング(take_track_meters)にも Master のポストフェーダー値が乗るようにする。

### 4. Medium: 旧 builtin EQ/Compressor のデノーマル対策
`crates/float-plugin/src/lib.rs` の builtin ThreeBandEq(OnePole state)と
Compressor(envelope)にデノーマルフラッシュ(1e-20 未満切り捨て等、0058/0059 と
同じパターン)を追加する。float-dsp 側の同名実装にも同様の対策を入れる。

### 5. 検証で確認すること
- センド付きトラックの出力がセンド無し時と(センド寄与を除き)ビット一致すること。
- ステートフル FX を挿したトラック+センドで、FX 状態が1サンプル1回だけ進むこと
  (例: delay のインパルス応答がセンド有無で変わらない)。
- Bus に gain 系 FX を挿してセンドを送ると出力に反映されること。
- Master の volume 変更が最終出力に反映され、mute で無音になること。
- 旧プロジェクト(Master にエフェクトなし、volume 0dB)の出力が修正前と一致
  (回帰なし)であること。
- `assert_no_alloc` 系 RT テストが引き続き PASS すること。
- 既存テスト全緑 + 上記の新規回帰テストを追加。

## 検証(全て PASS させること)
- `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check && cargo test`
- `cd apps/desktop && npx tsc -b && npm run build && npx vitest run`
  (注意: 別エージェントが apps/desktop のフロントエンドを並行編集中の可能性がある。
   フロントエンドのソースには手を触れないこと。vitest が他者の変更で失敗した場合は
   自分の変更起因でないことを確認の上、レポートに記載すれば良い)

## 成果物
- コミットはしない(レビューは呼び出し側)。
- 作業結果を docs/reports/0061_engine_audit_fixes_report.md に保存。
  内容: 各修正の設計(特にセンド再構築のデータフロー)、変更ファイル、検証結果、残課題。
