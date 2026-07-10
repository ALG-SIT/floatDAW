# 0046: 波形描画の実プロジェクト実測修正 + 再生中パラメータ操作の音切れ解消

0045 (docs/reports/0045_waveform_latency_report.md) 後も**実機で波形の部分描画が再発**している。0044・0045と2回連続で「テストは通るが実機で直らない」状態のため、今回は**合成データのテストではなく、ユーザーの実プロジェクトを入力にした実測**を最初に行い、原因を確定してから修正すること。

## Part 1: 波形描画 — 実プロジェクトでのground truth調査

### 実測手順 (必須・最初にやる)

ユーザーの実プロジェクトは `/Users/maluyuu/Documents/floatDAW` にある (読み取りのみ可、変更禁止。必要なら一時ディレクトリにコピーして使う)。対象メディアは約27秒/48kHzのWAV 1本。

`crates/float-engine` に診断用の統合テストまたは `examples/` バイナリを追加し、実プロジェクトを開いて以下を出力すること:

1. プロジェクトが参照する media_id、原本/プロキシのパス、`MediaBuffer::frames()`
2. `cache/peaks/` のキャッシュファイルの有無・`PeakPyramid::load` の結果・**pyramid.frames() と MediaBuffer::frames() の一致**・base_bin・levels構成
3. フロントが送るのと同一パラメータでの `Service::query_peaks` 呼び出し結果:
   - クリップ全ソース範囲、bins = 4 / 512 / 2048 / 8192 の各ケース
   - 返却bins数と、**返却データのうち非ゼロ(min≠0またはmax≠0)のbinが範囲のどこに分布するか** (例: 全8192bin中、非ゼロは先頭N binのみ、等)
4. `can_serve` の真偽 (どのケースでpyramid経路/rawフォールバック経路に入るか)

### 有力仮説 (実測で確定させること)

- **仮説A: 古い/不完全なピークキャッシュ**。`PeakPyramid::load` は `frames` をメディア実体と照合していない。過去のビルドで作られた部分的なキャッシュがロードされ続けると、`query()` が `end_frame.min(self.frames)` でクランプし、以降のどんなフロント修正でも直らない。→ 修正: ロード時に `pyramid.frames == buffer.frames` を検証し、不一致なら破棄して再構築+キャッシュ書き直し。フォーマットversionの扱いも確認。
- **仮説B: rawフォールバック経路が参照する `self.media` のバッファが完全でない** (streaming.rs のprefetch ring等、常駐していない領域がゼロ/古い)。→ 修正: フォールバックは完全なデータソースから読む、またはピラミッドを常に全域で構築する。
- **仮説C: フロントの要求範囲と返却範囲の暗黙の不一致**。バックエンドが範囲をクランプしても返却binsは要求数のまま返るため、フロントは全範囲をカバーしていると誤認する。→ 修正: `query_peaks` の返却に実際にカバーした範囲を含める (API拡張可、後方互換に注意)、またはクランプ発生をエラーにする。フロントは返却範囲をPeakDataのstartFrame/endFrameに使うこと。

### 要求

- 実測ログをレポートに載せ、原因を一意に確定する。
- 確定した原因に対する修正 + 上記仮説のうち構造的に危険なもの (A: キャッシュ無検証、C: 暗黙クランプ) は原因でなくても防御を入れる。
- 修正後、同じ診断ハーネスを再実行して非ゼロbinが全域に分布することを実測で示す。

## Part 2: 再生中のGain/Pan/Mute/Solo操作で音が大幅に途切れる

### 症状
- 再生中にトラックのボリュームやパンを操作 (pointer-upでの `set_track_param` commit) すると、音が大幅に途切れる。

### 調査 (計測必須)
1. `set_track_param` のcommit経路を追う: CommandBus適用 → グラフ再コンパイル → RTへのswap。どの段階で音が途切れるかを、再生継続中にコマンドを連続適用する統合テスト (NullBackend/手動callback) で callback出力の連続性・無音区間・xrunとして計測する。
2. グラフswapの実装 (crates/float-engine/src/runtime.rs, graph.rs) を確認: swap時に再生位置・プリロール・デクリック処理がどうなっているか。パラメータだけの変更でもフルコンパイル+swapになっていないか。メディアprefetch/ワーカープールが再起動されていないか。

### 修正方針
- **パラメータのみの変更 (volume/pan/mute/solo、クリップゲイン、エフェクトparam) はグラフ再コンパイルせず、RT-safeな軽量経路で適用する**: 例として、コンパイル済みグラフのトラックパラメータを atomic (AtomicU32のf32 bits等) にし、Service threadから直接書き換える。コマンド適用・diff・undo/redo・draft の意味論は現状のまま維持し、「構造が変わらないコマンド列なら再コンパイルをスキップして atomic 更新」という最適化として実装する (構造変更の判定は既存の構造変更判定ロジックを利用)。
- ザラつき防止に、gain/panのRT側は数ms程度の短いスムージング (per-sample linear ramp) を入れる (クリック音対策。RTでアロケーションしないこと)。
- 修正後、同じ統合テストで「再生中に連続100回 set_track_param しても callback 出力が途切れない (無音ギャップ・xrunなし)」ことを検証する。

### 追加 (できれば)
- UI側: ドラッグ中の連続プレビューが可能になるなら、pointer-up の commit とは別に、ドラッグ中の値を軽量経路へ流す `preview_track_param` (履歴に残らない) を追加。工数が大きければ次タスクに回してよい (レポートに判断を記載)。

## 制約

- 既存のコマンド/diff/undo/draft体系・query_peaks API の後方互換を維持 (拡張は可)。
- RTスレッド: ロック・アロケーション・I/O禁止を維持。
- cargo fmt/check/clippy、既存テスト、tsc/vitest/`npm run build` 全通し。
- ユーザーの実プロジェクト `/Users/maluyuu/Documents/floatDAW` は読み取りのみ。書き込み・変更・移動禁止 (キャッシュ再構築の検証はコピーで行う)。

## 完了時の作業

- レポートを **docs/reports/0046_waveform_param_dropout_report.md** に保存: 実測ログ (Part 1の診断出力、Part 2のcallback連続性計測)、確定した根本原因、0044/0045で直らなかった理由の総括、実装内容、既知の制限、テスト結果。
