# サンプル3曲の旋律とアレンジ改善

対象: Prism Afterglow (`pulse`)、Paper Constellations (`keys`)、Tidal Circuit (`layers`)。
改善の基準は、未コミットだった既存の32小節アレンジである。

## 原因と変更

- リードの直前音だけを見たオクターブ選択で、主旋律がMIDI 57–61付近まで下降していた。一方、Sampled Motifは小節ごとに異なるパターンとオクターブを選び、最大23–30半音の跳躍を含んでいた。伴奏の方が高域で動き、主旋律を追いにくかった。
- 主旋律をMIDI 72–88、Sampled Motifを55–71、和音を48–71の範囲に分けた。主旋律は曲全体の声部進行を計算し、元のフレーズの音を優先する。必要なときだけ、同じ和音の構成音を選ぶ。跳躍は7半音以内、非和声音は2半音以内で構成音へ解決し、終音は主音に固定する。
- Sampled Motifは、曲ごとの短いリズムを繰り返し、コードの構成音から近い音を選ぶ。音量を6 dB下げ、リードは6 dB上げた。伴奏を左右に少し振り、和音とサンプラーのリリースも短縮した。
- Tidal CircuitのF# minorに対するA minor指定をA majorへ、F7指定をC#7へ修正した。C#7のE#は、主音へ向かう意図的な導音として残す。
- 「音高が16種類以上」「和音のピッチクラスが8種類以上」という従来の判定は、広い音域や余分な半音を要求していた。そこで、7音以上という最低限の多様性に加え、音域の分離、声部進行、解決、重複ノートの不在、小節境界、終止を直接検証する。

## ドラムと構成

- Prism: 四つ打ちを基礎とし、サビでクラップを重ねる。スネアからタムへつなぐフィルを入れる。
- Paper: シンコペーションを保つ。弱いスネアのゴーストノートと、控えめなタムのフィルを入れる。
- Tidal: ブロークンビート、ゴーストノート、スネアを挟んだタムのフィルを入れる。
- 通常パートよりサビ、最終サビの密度を高める。4小節ごとの転換では、通常のハットなどを引いてフィルの場所を作る。大きな転換では、フィルを2拍に広げる。
- ブレイクは、キックと長いリード音を中心に間を作る。最終小節は、ドラムの頭打ち、ベースとリードの主音、主和音で終止する。サンプラーは休む。
- タムはFloat Drumsで実装されているMIDI 41/45/48を使う。Floatのドラムで対応していないクラッシュなどには依存しない。

## 検証結果

比較は、48 kHz、内蔵音源と同梱サンプル、32小節＋4秒の余韻による、通常のGraphCompiler／RTプロセッサーを通したオフラインレンダリングで行った。

| 曲 | Motif最大跳躍（修正前→後） | 修正後のLead音域 | 全曲peak（前→後） | 全曲RMS（前→後） |
| --- | --- | --- | --- | --- |
| Prism | 30→3半音 | 72–88 | 0.338425→0.394041 | 0.066450→0.069518 |
| Paper | 23→2半音 | 73–86 | 0.339543→0.382544 | 0.060988→0.061857 |
| Tidal | 23→3半音 | 73–88 | 0.338931→0.382413 | 0.070546→0.069019 |

3曲ともレンダリング警告は0、非有限値は0、peakは0.99未満。数値はクリッピングや音源欠落の検証であり、聴感上の好みを自動判定したものではない。

修正前に追加した音域・フィルの回帰テストは失敗し、修正後は成功した。既存の強拍の構成音・順次解決テストも維持している。

実再生経路でも、各曲を `floatctl launch --project P --no-audio --http-port 0`、`play`、`capture out.wav --seconds 3`、`shutdown` の順で確認した。

| 曲 | capture frames | peak | RMS | dropped samples / non-finite |
| --- | --- | --- | --- | --- |
| Prism | 144640 | 0.171436 | 0.049651 | 0 / 0 |
| Paper | 144384 | 0.182678 | 0.047428 | 0 / 0 |
| Tidal | 129280 | 0.171619 | 0.049255 | 0 / 0 |

デバッグビルドのNullBackendでの確認であり、実オーディオ機器のレイテンシーやxrunの性能を保証するものではない。Tidalは3秒の要求に対して収録フレーム数が短い。この点は上表のとおり。

- `npm ci`、`npm run build`、`npm test`: 成功、420 tests。
- `cargo fmt --all -- --check`: 成功。
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功。検証用exampleの最終変更後も、対象crateのClippyを再実行して成功した。
- `cargo build -p float-desktop --bins`: 成功。
- `scripts/agent_accept.sh`: 成功。peak 0.5、frames 48384、discontinuities 0。
- `python -m pytest training`: 成功。
- 通常の`cargo test --workspace`: MLワーカーのCoreML経路で失敗した。単独の推論要求でもSIGBUSを再現し、macOSクラッシュレポートの先頭は`Espresso::inner_product_kernel_cpu::get_biases()`。ワーカーの4件と、それを利用するTool APIの3件に影響する。今回ML実装は変更していない。
- `FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP=1 cargo test -p float-ml-worker --test supervisor`: CPUフォールバックで15件成功。通常のCoreML経路が直ったことを意味しない。
- `FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP=1 cargo test --workspace`: 成功、618 passed / 8 ignored。実機・release計測などのignoredテストは、成功件数に含めない。
- GitHub Actions: 未実行（未プッシュ）。

## 再現と成果物

```sh
cargo run -p float-tools --example render_factory_samples -- artifacts/sample-review
```

未使用の出力ディレクトリを指定すると、3つの自己完結したプロジェクトと全曲のWAVを生成し、peak／RMSを出力する。時間変換にはfloat-coreのTempoMapを使う。

今回のWAV、生成プロジェクト、MIDI比較、実再生のキャプチャ、テストログは`artifacts/sample-quality/`に保存している（Git管理外）。`before/`と`after/`で比較できる。

変更は新規に作るfactoryサンプルに適用される。保存済みのユーザープロジェクトを自動で書き換えるmigrationは行わない。CommandBus、RT DSP、schema、権限境界は変更していない。
