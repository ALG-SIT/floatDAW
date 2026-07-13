# 0061 監査メモ(Claude、0056〜0060 実行中の読査で発見)

## High: センドの二重レンダリングによる状態破壊
`graph.rs render_block_impl`: センドループが `self.tracks[send.source].render_sample(...)` を
再呼び出しする。メインループで既に同トラックを render 済みのため、
ステートフルな builtin プロセッサ(EQ の OnePole state / Compressor の envelope)が
1サンプルにつき2回進む → フィルタ実効周波数が変わり、コンプの挙動も破綻。
CPU も倍。修正案: メインループでトラック出力をスクラッチに1回だけ書き、
センドはその値を再利用(タップポイントはポストフェーダー)。

## High: Bus トラックのエフェクトチェーンが機能していない
- compile() は Bus トラックもコンパイルする(processors 付き)が、
  render では Audio|Midi のみ直接レンダー。Bus はセンド経由でのみ音を受けるが、
  センドループは destination の `apply_mix`(gain/pan/mute)しか適用せず
  processors を通さない。→ Bus に挿したエフェクトが無音で素通り。

## High: Master トラックが完全に無視されている
- compile() のフィルタが Audio|Midi|Bus のみ。Master の volume/pan/mute/エフェクトが
  出力に一切反映されない。マスターフェーダーが飾り。
  (UI 側がどう見せているかは要確認)

## Medium: デノーマル対策なし
float-plugin の builtin EQ(OnePole state)/ Compressor(envelope)、float-dsp 側も同様。
無音が続くと denormal で CPU スパイクの恐れ。FTZ/DAZ 設定 or 微小 DC 注入 or
`f32::abs() < 1e-20 → 0` フラッシュを入れる。0059 の新 FX は対策必須と task 済み。

## Medium: DSP 実装の二重管理
float-dsp の ThreeBandEq/Compressor(&mut self、オフライン/CLAP 用)と
float-plugin の atomic ベース RT 実装が別物として並存。係数・挙動が乖離し得る。
共通コアへの統合を検討(少なくとも係数計算の共有)。

## Low: リバースクリップのフェード域
fade_gain はリバース後の relative で評価される → フェードが音素材側に追従する。
一般的な DAW はタイムライン側固定。仕様として明記 or 修正。

## Low: リバース時の境界チェック順
render_sample で `relative >= source_len` の判定をリバース前 index で行っている。
timeline_len > source_len の場合(ループ導入後は特に)必ず見直すこと。

## Low: CompiledMidiNote::render_sample の非効率
サンプル毎に周波数 2^x powf 再計算。0058 のシンセ置換で解消予定。

## 確認事項
- メディア SR ≠ エンジン SR のときのリサンプリング有無(float-media)
- 出力の ±1.0 超過時の挙動(cpal の f32→int 変換は飽和するか)
- 録音 writer / エクスポートのエッジ(0052/0054 実装)
- WSOLA の位相/クリック(0053)
