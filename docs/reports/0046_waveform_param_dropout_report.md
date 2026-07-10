# 0046 波形 ground truth・再生中パラメータ dropout 修正レポート

実施日: 2026-07-10

## 結果

- 最初に `/Users/maluyuu/Documents/floatDAW` を読み取り専用で診断した。元プロジェクトにはキャッシュを含め書き込んでいない。
- 実プロジェクトの media/proxy/clip はすべて 15,168,000 frames（48 kHz、316秒）だった。タスク記載の「約27秒」と実ファイルは一致しない（original 174 MB、proxy 116 MB）。
- 修正前から全 4/512/2048/8192 bins が全域に非ゼロ値を返した。実プロジェクトには peak cache 自体がなく、resident `MediaBuffer` も全域を保持していた。従って、この ground truth に関して A（古いcache）とB（不完全raw buffer）は直接原因ではない。
- 再生中100回の track parameter commit は修正前 `graph_swaps=100`、修正後 `graph_swaps=0`。両方とも resident audio の手動callbackでは無音/xrunは0だが、修正前は各操作がプラグインを含むグラフの stop/start・再生成を必ず誘発する構造だった。これが実機dropoutの根本原因である。

## Part 1: 実プロジェクト診断

追加した読み取り専用ハーネス:

```text
cargo run -p float-engine --example diagnose_waveform_project -- /Users/maluyuu/Documents/floatDAW
```

修正前実測（主要行）:

```text
project=/Users/maluyuu/Documents/floatDAW decision=UseCurrent
media_id=MediaId(e136d01a-3593-43bd-a195-3dfad3b16d88)
original=/Users/maluyuu/Documents/floatDAW/media/original/b6c10...a9c.wav
proxy=/Users/maluyuu/Documents/floatDAW/media/proxy/b6c10...a9c-48000.wav
buffer_frames=15168000 channels=2 sample_rate=48000
cache=/Users/maluyuu/Documents/floatDAW/cache/peaks/b6c10...a9c-48000.fpk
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

### 確定事項と0044/0045の総括

0045は30秒の合成WAVだけでバックエンド切詰めを否定していた。今回は実プロジェクトでも、要求範囲、buffer、pyramid、および全返却binが一致することを確認した。現在の実プロジェクトからは「先頭N binsだけが非ゼロ」というバックエンド部分返却は再現せず、cacheも存在しなかった。従って、今回確認できた波形ground truthではレンダラーへ渡る入力は全域であり、0044以前のviewport cacheと0045以前のquad枯渇が過去の部分描画原因だった、という0045の結論は実データでも支持される。

ただし従来APIは、将来不整合cacheや範囲外clipが発生した場合に暗黙クランプを隠す構造だった。実データで直接発火しなかったA/Cも、再発防止として修正した。

### 防御実装

- peak format v1ロード時に channels/frames/base_bin、base level、全levelの倍化構造を検証する。
- `PeakPyramid::matches_buffer` で frames/channels/base levelを実bufferと照合する。
- project open時に一致するcacheだけを採用し、不一致・破損・旧cacheは全bufferから再構築して一時ファイル経由で置換する。
- `register_playback_media_with_peaks` でも不一致pyramidを拒否して再構築する。
- 従来のbinary `query_peaks` は維持し、`query_peaks_with_coverage` を追加した。返却値は `start_frame/end_frame/clamped` を含む。
- Timelineは新APIを使い、要求範囲でなく実coverageを `PeakData.startFrame/endFrame` に設定する。クランプ時はconsole warningを出す。

### コピー上の修正後実測

元プロジェクトを `/private/tmp/floatdaw-0046.V8KjNV/project` にコピーし、コピーだけでcache再構築した。

```text
cache=.../cache/peaks/b6c10...a9c-48000.fpk exists=true load=true
cached_frames=15168000 frames_match=true base_bin=256
query bins=4    returned_bins=4    nonzero=0..=3       (4/4)       can_serve=true path=pyramid
query bins=512  returned_bins=512  nonzero=0..=511     (512/512)   can_serve=true path=pyramid
query bins=2048 returned_bins=2048 nonzero=0..=2047    (2048/2048) can_serve=true path=pyramid
query bins=8192 returned_bins=8192 nonzero=0..=8191    (8192/8192) can_serve=true path=pyramid
ORIGINAL_CACHE_UNCHANGED=yes
```

## Part 2: callback計測と修正

`playback_phase0::track_param_commits_keep_playing_callbacks_continuous` はtransportを継続したまま、64-frame callbackの間に volume/pan commitを100回適用し、callback全無音、無音frame、xrun、graph swapを計測する。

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

- `CommandKind::is_structural()` を前提に、shape不変でatomic同期可能な batch（track volume/pan/mute/solo、clip gain、effect param、およびaudio graphへ影響しないrename/intent）をcompile前に分類する。
- CommandBus proposal/commit、revision、structured diff、history、draft semanticsは従来どおり実行する。commit後に現在の `CompiledGraph` のatomicsを更新し、graphをpublishしない。
- track gain/pan target、mute、solo可聴状態、clip gainをatomic化した。effect paramは既存RT-safe processor parameter経路へ流す。
- gain/panは48 kHzで240 samples（5 ms）のper-sample linear ramp。RT callbackでlock、allocation、I/Oは追加していない。
- shape照合またはeffect parameter反映に失敗した場合だけ、安全側にfull compile/publishへfallbackする。
- undo/redoは意味論を優先し、現状どおりsnapshot compile/publishを行う。

preview_track_paramは今回は追加していない。commit dropout解消と履歴非生成preview APIは独立したUI/IPC設計になるため、次タスク候補とした。

## 検証

- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `cargo test --workspace`: コード由来のテストはPASSしたが、sandboxがUnix socket/TCP bindを `Operation not permitted` で拒否し、`float-desktop --test facade_flow` の2件だけ環境要因でFAIL（4件はPASS）。失敗箇所は既存bridge/HTTP server bindで、本変更経路ではない。
- stale peak cache rebuild test: PASS
- 100-command callback continuity test: PASS
- `npx tsc -b --pretty false`: PASS
- `npm test`: PASS（6 files、23 tests）
- `npm run build`: PASS

## 既知の制限

- 実プロジェクトはタスク記載の約27秒ではなく316秒だった。別の27秒版プロジェクトが意図されていた場合は、その入力でも同じハーネスを再実行する必要がある。
- JSON coverage APIは明示性と後方互換を優先して `number[]` を返す。旧binary APIも存続する。将来、coverage metadata付きbinary IPCへまとめれば転送コストを下げられる。
- mute/soloは操作の意味どおり即時に無音/復帰する。クリック対策rampはgain/panに適用した。


---

## 追記 (0046b): 波形部分描画の真の根本原因 — 頂点バッファのストライドバグ

実施: 2026-07-10 夜 (Claude によるライブ実機調査)

0046本編の修正後もユーザー実機で「ビューポート左端しか波形が描画されず、スクロールしても常に左端のみ」が再現した。データ層 (query/coverage/cache) は本編の実測どおり健全だったため、実行中のアプリに対して vite HMR チャネル経由のライブ計測を実施した (実プロジェクトのコピーを使用)。

### ライブ計測の決定的証拠

同一フレームで3つの値を突き合わせた:

1. `visibleWaveformColumns` の出力: **1620カラム、x=0..1620 (ビューポート全域)** — 正しい
2. レンダラ内部カウンタ: **1623 quads生成、カラム欠落なし、cap未到達** — 正しい
3. `gl.readPixels` によるフレームバッファ実測 (レーン中央走査線の波形色ヒストグラム、16バケット): **[49,42,36,0,0,0,0,0,0,0,0,0,0,0,0,0] — 左端3バケット(~306px)のみ** — 症状そのもの

つまり quad は全域分生成されているのに、GPU に届いていなかった。

### 根本原因

`WebGL2Renderer.pushQuad`:

```ts
const base = this.quadCount * VERTS_PER_QUAD * FLOATS_PER_VERTEX; // float単位
setVert(v, base + 0, ...); // setVert内部で idx * FLOATS_PER_VERTEX を再乗算
```

`setVert` は頂点インデックスを受け取る設計なのに、呼び出し側が float オフセットを渡していたため、quad N の実書き込み位置が N*216 float (正しくは N*36) になっていた。一方 `bufferSubData` のアップロード長と `drawArrays` の頂点数は正しい quadCount 基準のため、**先頭の約1/6の quad だけが GPU に転送され、残りはゼロ (縮退三角形) を描画**していた。quad は ruler → レーン → クリップ本体 → 波形カラム (左から右) の順に積まれるため、「常にビューポート左端の一部だけ波形が出る」という観測と正確に一致する。

このバグは 0043 のWebGL導入時から存在し、0044 (quad予算枯渇の修正)・0045 (キャッシュ範囲の修正) は実在した二次問題を直したものの、主因ではなかった。テストが通り続けたのは、jsdom 環境ではGL頂点パッキングを検証できず、幾何計算のみをテストしていたため。

### 修正と検証

- `base = this.quadCount * VERTS_PER_QUAD` (頂点インデックス単位) に修正。
- 頂点パッキングを `packQuadVertices` として純関数に抽出し、「quad N が float [N*36,(N+1)*36) を正確に占有する」ことを検証する回帰テスト (`quadPacking.test.ts`) を追加。
- 修正後の実機フレームバッファ実測: ヒストグラム **[49,42,49,41,102,102,95,41,102,102,102,102,102,102,102,90] — 全16バケットで波形を検出** (振幅の強弱も自然に反映)。
- `tsc` / vitest 25件 / `npm run build` 全てPASS。

### 教訓

- 「テストが通る」ことと「画面に出る」ことの間には、GPUアップロード境界という盲点があった。フレームバッファの readPixels による自己検証は、GUI アクセスが無い環境でも視覚的正しさを機械的に確認できる有効な手段だった。
