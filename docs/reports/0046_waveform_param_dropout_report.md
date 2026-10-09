# 波形データの診断と再生中の音切れの修正

## 結果

- 実プロジェクトを読み取り専用で診断した。キャッシュを含め、元のプロジェクトへの書き込みはない。
- 実プロジェクトの media、proxy、clip は、すべて 15,168,000 frames（48 kHz、316 秒）だった。想定していた約 27 秒とは一致しない（original 174 MB、proxy 116 MB）。
- 修正前から、4、512、2048、8192 のすべての bins が全域に非ゼロの値を返していた。実プロジェクトには peak cache 自体がなく、resident の `MediaBuffer` は全域を保持していた。したがって、この ground truth に関しては、古い cache（A）と不完全な raw buffer（B）は直接の原因ではない。
- 再生中の track パラメータの commit 100 回で、修正前は `graph_swaps=100`、修正後は `graph_swaps=0` だった。どちらも resident audio の手動 callback では無音と xrun は 0 だった。ただし修正前は、各操作がプラグインを含むグラフの stop、start、再生成を必ず引き起こす構造だった。これが実機の dropout の根本原因である。

## 第 1 部: 実プロジェクトの診断

`PROJECT_PATH`に診断対象のプロジェクトを指定する。出力例の`<project>`は同じパスを表す。

```text
cargo run -p float-engine --example diagnose_waveform_project -- "$PROJECT_PATH"
```

修正前の実測（主要な行）:

```text
project=<project> decision=UseCurrent
media_id=MediaId(e136d01a-3593-43bd-a195-3dfad3b16d88)
original=<project>/media/original/b6c10...a9c.wav
proxy=<project>/media/proxy/b6c10...a9c-48000.wav
buffer_frames=15168000 channels=2 sample_rate=48000
cache=<project>/cache/peaks/b6c10...a9c-48000.fpk
exists=false load=false cached_frames=0 frames_match=false base_bin=0 levels=[]
clip=ClipId(130dc8c1-28b0-4817-991c-283995c74fa3)
source=[0, 15168000) requested_frames=15168000 pyramid_frames=15168000 base_bin=256
levels=[(256,59250),(512,29625),(1024,14813),(2048,7407),(4096,3704),
        (8192,1852),(16384,926),(32768,463),(65536,232),(131072,116),
        (262144,58),(524288,29),(1048576,15),(2097152,8),(4194304,4),
        (8388608,2),(16777216,1)]
query bins=4    returned_bins=4    nonzero=0..=3       (4/4)       can_serve=true path=pyramid
query bins=512  returned_bins=512  nonzero=0..=511     (512/512)   can_serve=true path=pyramid
query bins=2048 returned_bins=2048 nonzero=0..=2047    (2048/2048) can_serve=true path=pyramid
query bins=8192 returned_bins=8192 nonzero=0..=8191    (8192/8192) can_serve=true path=pyramid
```

### 確定事項と 0044、0045 との関係

0045 は、30 秒の合成 WAV を使ってバックエンドの切り詰めを否定していた。今回の診断では、実プロジェクトでも、要求範囲、buffer、pyramid、返却されたすべての bin が一致することを確認した。現在の実プロジェクトからは、「先頭 N bins だけが非ゼロ」というバックエンドの部分的な返却は再現しなかった。cache も存在しなかった。
したがって、今回確認できた波形の ground truth では、レンダラーに渡る入力は全域である。0044 以前の viewport の cache と、0045 以前の quad の枯渇が、過去の部分描画の原因だったという 0045 の結論は、実データでも支持される。

ただし、従来の API は、将来に不整合な cache や範囲外の clip が生じた場合に、暗黙のクランプを隠す構造だった。実データでは直接発火しなかった A と C も、再発を防ぐため修正した。

### 防御の実装

- peak format v1 を読み込むとき、channels、frames、base_bin、base level、各 level の倍化の構造を検証する。
- `PeakPyramid::matches_buffer` で、frames、channels、base level を実際の buffer と照合する。
- プロジェクトを開くとき、一致する cache だけを採用する。不一致、破損、旧形式の cache は、全 buffer から再構築し、一時ファイルを経由して置き換える。
- `register_playback_media_with_peaks` でも、不一致の pyramid は拒否して再構築する。
- 従来のバイナリの `query_peaks` は維持し、`query_peaks_with_coverage` を追加した。返却値は `start_frame`、`end_frame`、`clamped` を含む。
- Timeline は新しい API を使い、要求した範囲ではなく実際の coverage を `PeakData.startFrame` と `PeakData.endFrame` に設定する。クランプが生じたときは console に警告を出す。

### コピーでの修正後の実測

元のプロジェクトを `/private/tmp/floatdaw-0046.V8KjNV/project` にコピーし、コピーだけで cache を再構築した。

```text
cache=.../cache/peaks/b6c10...a9c-48000.fpk exists=true load=true
cached_frames=15168000 frames_match=true base_bin=256
query bins=4    returned_bins=4    nonzero=0..=3       (4/4)       can_serve=true path=pyramid
query bins=512  returned_bins=512  nonzero=0..=511     (512/512)   can_serve=true path=pyramid
query bins=2048 returned_bins=2048 nonzero=0..=2047    (2048/2048) can_serve=true path=pyramid
query bins=8192 returned_bins=8192 nonzero=0..=8191    (8192/8192) can_serve=true path=pyramid
ORIGINAL_CACHE_UNCHANGED=yes
```

## 第 2 部: callback の計測と修正

`playback_phase0::track_param_commits_keep_playing_callbacks_continuous` は、transport を再生したまま、64 frame の callback の間に volume と pan の commit を 100 回適用する。そして、無音の callback、無音の frame、xrun、graph swap を計測する。

修正前:

```text
param_callback_measurement commands=100 callbacks=100
silent_callbacks=0 silent_frames=0 xruns=0 graph_swaps=100
```

修正後:

```text
param_callback_measurement commands=100 callbacks=100
silent_callbacks=0 silent_frames=0 xruns=0 graph_swaps=0
```

### 実装

- `CommandKind::is_structural()` を前提に、shape が変わらず atomic で同期できる batch を、compile の前に分類する。対象は、track の volume、pan、mute、solo、clip gain、effect param、および audio graph に影響しない rename と intent である。
- CommandBus の proposal と commit、revision、structured diff、history、draft の意味は従来どおり実行する。commit の後に、現在の `CompiledGraph` の atomics を更新し、graph は publish しない。
- track の gain と pan の target、mute、solo の可聴状態、clip gain を atomic にした。effect param は、既存の RT-safe な processor のパラメータの経路に流す。
- gain と pan は、48 kHz で 240 samples（5 ms）の per-sample linear ramp で変化させる。RT callback には、lock、allocation、I/O を追加していない。
- shape の照合、または effect param の反映に失敗したときだけ、安全側に倒して full compile と publish を行う。
- undo と redo は意味を優先し、現状どおり snapshot の compile と publish を行う。

`preview_track_param` は今回は追加しなかった。commit の dropout の解消と、履歴を作らない preview API は、独立した UI と IPC の設計が必要になるため、今後の候補として残す。

## 検証

- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `cargo test --workspace`: 変更由来のテストは PASS した。ただし、実行環境が Unix socket と TCP の bind を `Operation not permitted` で拒否したため、`float-desktop --test facade_flow` の 2 件だけが環境要因で FAIL した（4 件は PASS）。失敗箇所は既存の bridge と HTTP server の bind であり、今回の変更の経路ではない。
- stale peak cache の再構築テスト: PASS
- 100 command の callback 継続性テスト: PASS
- `npx tsc -b --pretty false`: PASS
- `npm test`: PASS（6 files、23 tests）
- `npm run build`: PASS

## 既知の制限

- 実プロジェクトは、想定していた約 27 秒ではなく 316 秒だった。別の 27 秒のプロジェクトを想定していた場合は、その入力で同じハーネスを再実行する必要がある。
- JSON の coverage API は、明示性と後方互換性を優先して `number[]` を返す。旧バイナリの API も残している。将来、coverage の metadata を付けたバイナリの IPC にまとめれば、転送のコストを下げられる。
- mute と solo は、操作の意味どおり即時に無音になり、復帰する。クリックを防ぐための ramp は gain と pan に適用した。

---

## 追記（0046b）: 波形の部分描画の真の根本原因は、頂点バッファのストライドのバグ

本編（0046）の修正後も、実機で「ビューポートの左端にしか波形が描画されず、スクロールしても常に左端だけに出る」という症状が再現した。データの層（query、coverage、cache）は、本編の実測どおり健全だった。そこで、実行中のアプリに対して、vite の HMR チャネル経由でライブの計測を行った。計測には、実プロジェクトのコピーを使った。

### ライブ計測の決定的な証拠

同一フレームで 3 つの値を突き合わせた。

1. `visibleWaveformColumns` の出力: **1620 カラム、x=0..1620（ビューポート全域）**。正しい。
2. レンダラー内部のカウンタ: **1623 quads を生成。カラムの欠落なし。cap には未到達**。正しい。
3. `gl.readPixels` によるフレームバッファの実測（レーン中央の走査線で、波形の色のヒストグラムを 16 バケットで集計）: **[49,42,36,0,0,0,0,0,0,0,0,0,0,0,0,0]。左端の 3 バケット（約 306 px）だけ**。これが症状そのものである。

つまり、quad は全域分が生成されていたが、GPU には届いていなかった。

### 根本原因

`WebGL2Renderer.pushQuad` は次のように書かれていた。

```ts
const base = this.quadCount * VERTS_PER_QUAD * FLOATS_PER_VERTEX; // float単位
setVert(v, base + 0, ...); // setVert内部で idx * FLOATS_PER_VERTEX を再乗算
```

`setVert` は頂点のインデックスを受け取る設計である。しかし呼び出し側が float のオフセットを渡していたため、quad N の実際の書き込み位置は、N × 216 float（正しくは N × 36）になっていた。
一方、`bufferSubData` のアップロード長と、`drawArrays` の頂点数は、正しい quadCount を基準にしている。そのため、**先頭の約 1/6 の quad だけが GPU に転送され、残りはゼロ（縮退した三角形）として描画されていた**。
quad は、ruler、レーン、クリップ本体、波形のカラムの順に、左から右へ積まれる。そのため、「常にビューポートの左端の一部だけに波形が出る」という観測と一致する。

このバグは、0043 で WebGL を導入したときから存在していた。0044（quad の予算枯渇の修正）と 0045（cache の範囲の修正）は、実在した二次的な問題を直したものであり、主因ではなかった。テストが通り続けていたのは、jsdom の環境では GL の頂点のパッキングを検証できず、幾何の計算だけをテストしていたためである。

### 修正と検証

- `base = this.quadCount * VERTS_PER_QUAD`（頂点のインデックスの単位）に修正した。
- 頂点のパッキングを、純粋関数 `packQuadVertices` として切り出した。quad N が float の `[N*36, (N+1)*36)` を正確に占めることを検証する回帰テスト（`quadPacking.test.ts`）を追加した。
- 修正後の実機のフレームバッファの実測: ヒストグラムは **[49,42,49,41,102,102,95,41,102,102,102,102,102,102,102,90]。全 16 バケットで波形を検出**した。振幅の強弱も自然に反映されている。
- `tsc`、vitest（25 件）、`npm run build` はすべて PASS。

### テストの盲点

「テストが通る」ことと「画面に正しく出る」ことの間には、GPU へのアップロードの境界という盲点があった。readPixels によるフレームバッファの自己検証は、GUI にアクセスできない環境でも、視覚的な正しさを機械的に確認できる有効な方法だった。
