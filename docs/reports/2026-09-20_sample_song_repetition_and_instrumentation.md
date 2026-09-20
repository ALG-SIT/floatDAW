# サンプル3曲の反復構造と楽器編成

対象は Prism Afterglow、Paper Constellations、Tidal Circuit のfactoryサンプル3曲。

## 調査から採用した原則

- モチーフは数音から数小節の短い単位で、同一セクション内に繰り返し現れることで曲を識別できる材料になる。変形しすぎると偶然の音列に聞こえるため、最初は同形で聞かせ、後の反復で一要素ずつ変える。
- 2つのフレーズが似た始まりを持ち、後半がより強い終止へ向かう構造は parallel period として説明できる。A と A′、B と B′の設計に使う。
- 反復の変化は音高だけに頼らない。音価の伸縮、休符、入りの位置、密度、ダイナミクス、楽器の追加・削除で展開を作れる。
- アレンジでは各楽器の機能、音域、密度、強度を分ける。伴奏と主旋律が同時に細かく動く状態を避け、主旋律と伴奏が会話する余白を作る。

参照:

- Berklee Online, “Writing Melodies: 3 Simple Tools” — motifと、過度に早く変形せず繰り返す考え方: <https://online.berklee.edu/takenote/simple-tools-for-better-melodies/>
- Berklee Online, “4 Critical Listening Tips for Songwriters” — motif、休符、反復回数、call and response: <https://online.berklee.edu/takenote/four-critical-listening-tips-for-songwriters/>
- Music Theory for the 21st-Century Classroom, “The Period” — parallel period、a′、repeated phrase: <https://musictheory.pugetsound.edu/mt21c/PeriodForm.html>
- Berklee Online, “Music Composition Techniques and Resources” — sequence、augmentation、diminution: <https://online.berklee.edu/takenote/music-composition-techniques-and-resources/>
- Berklee Online, “Arranging for Songwriters” — 楽器の機能、音域、密度、強度による構成: <https://online.berklee.edu/courses/arranging-for-songwriters-instrumentation-and-production-in-songwriting>

## 実装した形式

32小節を次の8セクションとして扱う。

```text
Intro(A) → A → B → B′ → Bridge → A′ → B″ → Outro
```

- Intro、A、A′は同じ4小節のコード進行とAモチーフを共有する。
- B、B′、B″は同じコード進行とBモチーフを共有する。
- B′とB″は最後の音価と強度だけを変える。最初の3小節は同じ材料を維持する。
- Bridgeだけは別の和声と、長い音を使って耳を休ませる。
- OutroはAの輪郭へ戻り、主音で終止する。
- ドラムは反復する基本グルーヴを維持し、セクション末のフィル、サビのクラップ、ブレイクの間、最終サビの密度で差を作る。

回帰テストは、A系とB系のコード進行が実際に等しいこと、AとA′の旋律材料が一致すること、B系の最初の3小節が一致することをMIDIデータで比較する。

## 楽器編成

シンセはAtmosphereの背景パッドだけに限定した。Bass、Harmony、Motif、Leadはすべて`float.sampler`を使い、各楽器の低・中・高3つのCC0録音を割り当てる。

| 曲 | Bass | Harmony | Motif | Lead |
| --- | --- | --- | --- | --- |
| Prism Afterglow | Electric Bass | Electric Guitar | Piano | Clarinet |
| Paper Constellations | Electric Bass | Piano | Harp | Nylon Guitar |
| Tidal Circuit | Electric Bass | Harp | Xylophone | Clarinet |

音源は既存のFloat Startersと同じファイル、実測root note、tune補正を再利用する。1録音を全鍵盤へ引き伸ばさず、近いroot noteを選ぶことで各楽器の質感を保つ。トラック名にも楽器名を表示する。

## メロディー輪郭の再設計

反復構造を導入した後も、主旋律の隣接音がほぼ毎回変わっていた。コード構成音を順番に選ぶこと自体が目的化し、中心音を聞かせる時間が不足していた。

次の原則でA/Bモチーフの音高を再設計した。

- 各小節に中心となるコード構成音を置き、同じ音を2〜4回反復する。
- 中心音の前後に置く非和声音は半音または全音の装飾音とし、直後に中心音へ戻す。
- 大部分を同音または順次進行にし、跳躍をフレーズ後半とセクション境界へ限定する。
- 5半音を超える跳躍の次は、同音に留まるか反対方向へ動く。
- 音高を動かさない場所でも、音価、休符、velocity、ドラム、楽器密度で推進力を作る。

参照:

- Berklee Online, “Melodic Shapes in Music Arranging” — repeated-noteのline shape、stepwise中心のcircle shape、跳躍を限定して形を組み合わせる方法: <https://online.berklee.edu/takenote/how-to-create-arrangements-for-melodic-shapes/>
- Berklee Online, “What is Melody in a Song?” — conjunct / disjunct motionと歌いやすさ: <https://online.berklee.edu/takenote/conjunct-disjunct-melody-basic-definitions/>
- Music Theory for the 21st-Century Classroom, “Rules of Melody” — tendency toneの解決、4度を超える跳躍後の方向転換: <https://musictheory.pugetsound.edu/mt21c/RulesOfMelody.html>
- Berklee Online, “Voice Leading Paradigms” — 共通音の保持、順次進行、3度以内の移動: <https://online.berklee.edu/takenote/voice-leading-paradigms-for-harmony-in-music-composition/>

小節内の主旋律遷移を生成済みMIDIから集計した。

| 曲 | 同音反復（前→後） | 同音または2半音以内（前→後） | 改善後の5半音超の跳躍 |
| --- | --- | --- | --- |
| Prism | 15.9% → 44.3% | 68.2% → 89.8% | 0 |
| Paper | 5.6% → 30.6% | 75.0% → 90.3% | 2 |
| Tidal | 11.5% → 35.9% | 71.8% → 92.3% | 0 |

回帰テストでは、各曲の小節内遷移の25%以上が同音反復であることと、5半音を超える跳躍後に同方向へ動き続けないことを検査する。

## 検証

- `cargo test -p float-tools --lib`: 15件成功。
- `cargo clippy -p float-tools --all-targets -- -D warnings`: 成功。
- `cargo fmt --all -- --check`: 成功。
- 3曲を通常のGraphCompilerとRT processorで48 kHz全曲レンダリング。警告0、非有限値0、peakはPrism 0.496627、Paper 0.440847、Tidal 0.533396でクリッピングなし。
- `FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP=1 cargo test --workspace`: 成功。通常のCoreML経路に既知のmacOS SIGBUSがあるためCPUフォールバックで検証した。
- `cargo build -p float-desktop --bins`: 成功。
- 実再生経路を`floatctl launch`、`play`、5秒の`capture`、`shutdown`で3曲とも確認。Prism / Paper / Tidalのpeakは0.391290 / 0.250336 / 0.413169、dropped samples、非有限値、silent framesはいずれも0。
- 全曲WAVはiCloud Driveの`Float DAW 反復・実楽器アレンジ版 3曲`へ配置した。前回版は比較用に残した。

メロディー輪郭改善後の全曲レンダリングも警告0、非有限値0。peakはPrism 0.490666、Paper 0.424007、Tidal 0.528590でクリッピングなし。

輪郭改善後にdesktop binaryを再ビルドし、各曲を実再生経路で5秒captureした。Prism / Paper / Tidalのpeakは0.388638 / 0.250336 / 0.388786、dropped samples、非有限値、silent framesはいずれも0。CPUフォールバックでのworkspace全テスト、対象crateのClippy、fmtも成功した。全曲WAVはiCloud Driveの`Float DAW メロディ輪郭改善版 3曲`へ配置し、以前の比較版は残した。

変更は新しく作成するfactoryサンプルへ適用される。保存済みユーザープロジェクトを自動変更しない。schema、Command、権限境界、RT DSPの変更はない。
