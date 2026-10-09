# サンプル3曲の反復構造と楽器編成

対象は、factoryサンプルの Prism Afterglow、Paper Constellations、Tidal Circuit の3曲である。

## 調査から採用した原則

- モチーフは数音から数小節の短い単位で、同じセクション内で繰り返されることで曲を識別できる材料になる。変形しすぎると偶然の音列に聞こえる。そのため最初は同じ形で聞かせ、後の反復で一要素ずつ変える。
- 似た始まりを持つ2つのフレーズで、後半がより強い終止へ向かう構造は、parallel period（平行楽節）として説明できる。AとA′、BとB′の設計に使う。
- 反復の変化は音高だけに頼らない。音価の伸縮、休符、入りの位置、密度、ダイナミクス、楽器の追加と削除で展開を作れる。
- アレンジでは各楽器の機能、音域、密度、強度を分ける。伴奏と主旋律が同時に細かく動く状態を避け、主旋律と伴奏が会話する余白を作る。

参照：

- Berklee Online, "Writing Melodies: 3 Simple Tools"：モチーフと、早く変形させすぎず繰り返す考え方。<https://online.berklee.edu/takenote/simple-tools-for-better-melodies/>
- Berklee Online, "4 Critical Listening Tips for Songwriters"：モチーフ、休符、反復の回数、call and response。<https://online.berklee.edu/takenote/four-critical-listening-tips-for-songwriters/>
- Music Theory for the 21st-Century Classroom, "The Period"：parallel period、a′、繰り返すフレーズ。<https://musictheory.pugetsound.edu/mt21c/PeriodForm.html>
- Berklee Online, "Music Composition Techniques and Resources"：sequence（反復進行）、augmentation（拡大）、diminution（縮小）。<https://online.berklee.edu/takenote/music-composition-techniques-and-resources/>
- Berklee Online, "Arranging for Songwriters"：楽器の機能、音域、密度、強度による構成。<https://online.berklee.edu/courses/arranging-for-songwriters-instrumentation-and-production-in-songwriting>

## 実装した形式

32小節を次の8セクションとして扱う。

```text
Intro(A) → A → B → B′ → Bridge → A′ → B″ → Outro
```

- Intro、A、A′は、同じ4小節のコード進行とAモチーフを共有する。
- B、B′、B″は、同じコード進行とBモチーフを共有する。
- B′とB″は、最後の音価と強度だけを変える。最初の3小節は同じ材料を保つ。
- Bridgeだけは、別の和声と長い音を使い、耳を休ませる。
- OutroはAの輪郭へ戻り、主音で終止する。
- ドラムは反復する基本のグルーヴを保つ。セクションの末のフィル、サビのクラップ、ブレイクの間、最終サビの密度で差を作る。

回帰テストは、MIDIデータを比較して次を確かめる。A系とB系のコード進行が実際に等しいこと。AとA′の旋律の材料が一致すること。B系の最初の3小節が一致すること。

## 楽器編成

シンセは、Atmosphereの背景パッドだけに使う。Bass、Harmony、Motif、Leadはすべて `float.sampler` を使う。各楽器には、低・中・高の3つのCC0録音を割り当てる。

| 曲 | Bass | Harmony | Motif | Lead |
|---|---|---|---|---|
| Prism Afterglow | Electric Bass | Electric Guitar | Piano | Clarinet |
| Paper Constellations | Electric Bass | Piano | Harp | Nylon Guitar |
| Tidal Circuit | Electric Bass | Harp | Xylophone | Clarinet |

音源は、既存のFloat Startersと同じファイル、実測の基準音（root note）、チューニング補正を再利用する。1つの録音を全鍵盤へ引き伸ばさない。近い基準音の録音を選ぶことで、各楽器の質感を保つ。トラック名には楽器名を表示する。

## メロディー輪郭の再設計

反復構造を導入した後も、主旋律の隣接音はほぼ毎回変わっていた。コード構成音を順番に選ぶこと自体が目的になり、中心音を聞かせる時間が足りなかった。

次の原則で、AとBのモチーフの音高を設計し直した。

- 各小節に中心となるコード構成音を置き、同じ音を2〜4回繰り返す。
- 中心音の前後に置く非和声音は、半音か全音の装飾音とする。直後に中心音へ戻す。
- 大部分を同音か順次進行にする。跳躍はフレーズの後半とセクションの境界に限る。
- 5半音を超える跳躍の次は、同音にとどまるか、反対方向へ動く。
- 音高が動かない場所では、音価、休符、ベロシティ、ドラム、楽器の密度で推進力を作る。

参照：

- Berklee Online, "Melodic Shapes in Music Arranging"：repeated noteによるline shape、順次進行を中心とするcircle shape、跳躍を限って形を組み合わせる方法。<https://online.berklee.edu/takenote/how-to-create-arrangements-for-melodic-shapes/>
- Berklee Online, "What is Melody in a Song?"：順次進行（conjunct）と跳躍（disjunct）の動き、歌いやすさ。<https://online.berklee.edu/takenote/conjunct-disjunct-melody-basic-definitions/>
- Music Theory for the 21st-Century Classroom, "Rules of Melody"：傾向音（tendency tone）の解決、4度を超える跳躍の後の方向転換。<https://musictheory.pugetsound.edu/mt21c/RulesOfMelody.html>
- Berklee Online, "Voice Leading Paradigms"：共通音の保持、順次進行、3度以内の移動。<https://online.berklee.edu/takenote/voice-leading-paradigms-for-harmony-in-music-composition/>

生成済みのMIDIから、小節内の主旋律の遷移を集計した。

| 曲 | 同音反復（改善前→改善後） | 同音または2半音以内（改善前→改善後） | 改善後の5半音超の跳躍 |
|---|---|---|---|
| Prism | 15.9% → 44.3% | 68.2% → 89.8% | 0 |
| Paper | 5.6% → 30.6% | 75.0% → 90.3% | 2 |
| Tidal | 11.5% → 35.9% | 71.8% → 92.3% | 0 |

回帰テストは2つを確かめる。各曲の小節内の遷移のうち25%以上が同音反復であること。5半音を超える跳躍の後に、同じ方向へ動き続けないこと。

## 検証

- `cargo test -p float-tools --lib`：15件成功。
- `cargo clippy -p float-tools --all-targets -- -D warnings`：成功。
- `cargo fmt --all -- --check`：成功。
- 3曲を、通常のGraphCompilerとRTプロセッサーで48 kHzの全曲にレンダリングした。警告0、非有限値0。peakは Prism 0.496627、Paper 0.440847、Tidal 0.533396 で、クリッピングはない。
- `FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP=1 cargo test --workspace`：成功。通常のCoreML経路には既知のmacOSのSIGBUSがあるため、CPUフォールバックで検証した。
- `cargo build -p float-desktop --bins`：成功。
- 実再生の経路を、`floatctl launch`、`play`、5秒の `capture`、`shutdown` で、3曲とも確認した。peakは Prism 0.391290、Paper 0.250336、Tidal 0.413169。dropped samples、非有限値、無音フレームはいずれも0。

メロディー輪郭の改善後の全曲レンダリングも、警告0、非有限値0だった。peakは Prism 0.490666、Paper 0.424007、Tidal 0.528590 で、クリッピングはない。

輪郭の改善後にdesktopのバイナリを再ビルドし、各曲を実再生の経路で5秒captureした。peakは Prism 0.388638、Paper 0.250336、Tidal 0.388786。dropped samples、非有限値、無音フレームはいずれも0。CPUフォールバックでのworkspace全テスト、対象crateのClippy、fmtも成功した。

変更は、新規に作るfactoryサンプルにのみ適用される。保存済みのユーザープロジェクトは自動では変わらない。schema、Command、権限の境界、RT DSPは変更していない。
