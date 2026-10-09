# 96 kHz起動時の波形ずれと約97秒以降の無音

## 原因と再現

ユーザーがデモ「万華鏡キャラバン」で、波形と音の不一致と、1:37付近以降の無音を報告した。保存済みプロジェクトは48 kHzで、STEMの長さとAudioClipContent.source_lenは9,303,009フレームである。96 kHzで起動すると、proxyとtimeline extentは18,606,018フレームに変換された。しかし、source_start/source_lenは変換されなかった。そのため、本来193.8126875秒の音声範囲が96.90634375秒で終わっていた。

UIはsource_start/source_lenをそのままwaveform queryへ渡し、その範囲をclip幅に描く。古いsource_lenは、96 kHz音声の前半だけを選んでいた。その結果、波形を2倍の時間幅へ配置していた。frontendに独立したrate変換の不具合は確認されていない。

修正前のreleaseを保存し、隔離configで完成プロジェクトのコピーを開いた。設定は sample_rate=96000 / buffer_size=512 / foreign backends disabled である。live stateは96 kHz、extentは18,606,018、source_lenは9,303,009だった。96 kHzのグラフのまま全曲を48 kHz PCM24へexportした。その結果、110〜180秒のRMSとpeakは完全に0だった。証拠は、ignoredの `tmp/demo-source-rate-audit-20261004/before-state.json`、`before-proof.json`、`before-master48.wav` である。

## 修正

[ADR-0106](../adr/0106-resample-all-sample-domain-project-ranges.md)に従い、Coreのresampleで、音声のsource開始位置と長さを同じ比率で変換する。同じsnapshotのabsolute marker、absolute automation、Creative Intent section rangeも変換する。musical位置、MIDI、stretch/pitch/loop、ID、状態は保持する。整数比とchecked conversionで丸める。表現できない変換は、既存のArithmeticOverflow errorとして返す。schema、RT処理、外部プラグイン、音楽素材、Mix設定は変更しない。

## 検証

- 修正前に、Coreの失敗テストがsource_start 48,000 / expected 96,000を確認した。修正後は、次のテストが成功した。source範囲、48→96→48、44.1 kHzの丸め、absolute/musicalの保持、2^53超の精度、端数の丸め、i64/u64のoverflow、Intent overflowの拒否。
- Engine統合テストでは、trimされたclipの配置とsource offset/lengthの変換、同じ秒位置の660 Hz信号、96 kHzでの保存・再open・再生を確認した。Core修正が、Engine統合テストの最初のcompile中に入った。そのため、Engine統合テスト単独の修正前の失敗は記録していない。
- 中間releaseのKaleido 96 kHzグラフから曲全体をexportした。完成した48 kHzのマスターと比べると、活動している1秒窓の音声欠落は0だった。96 kHzで保存して再openした後のフルマスターも、PCMが完全に一致した。
- 同じruntimeで、Kaleidoの全15STEMについて、5・99・150・190秒の位置で各64 rawフレームのwaveform queryを行った。covered start/endは正しかった。min/maxの各サンプルは、新しい96 kHz proxyの実サンプルと完全に一致した。合計60箇所である。粗いPeakPyramidの値を厳密なサンプル一致と取り違えないよう、base bin未満のraw queryを使った。
- 最終の署名済みbundleとインストール済みappは、80/80ファイルのSHA256が一致した。新しいbinaryのSHA256は `85b1ca0146cc5e0ae3db6d9b95603efd5095b84c26a799c184ce38fcb306cd7f` である。旧インストール版のappは、ignoredの作業ディレクトリへバックアップした。
- `/Applications/Float DAW.app` のnative WKWebViewで、実際のユーザープロジェクトを開いた。UR22C / 96 kHz / callback 512の設定のまま、曲全体とtailを収録した。収録は19,108,352フレーム、199.045333秒である。peakは0.841395、RMSは0.123384だった。nonfinite・clip・xrunの増分・capture dropsは0。110〜130秒のRMSは0.113309、140〜160秒は0.140610、175〜190秒は0.137721だった。最初のcapture開始からplayまでの1,984フレームの無音を除き、完全無音のフレームはなかった（`native-entire-song-96.wav`、`native-full-acceptance.json`）。
- 同じユーザープロジェクトの全15STEMに対し、5・99・150・190秒のraw waveform比較60箇所を行った。全サンプルとcoverageが一致した（`native-waveform-coverage.json`）。ネイティブの2分14秒の再生時に、全曲の波形とplayheadを `native-after97.png` へ保存した。
- 96 kHzのRT収録を48 kHzへ2:1でdownsampleし、2〜190秒の100 msのRMS包絡線を、完成した48 kHzのマスターと比較した。captureの遅延は10 ms、相関は0.998481、RMSEは0.215908 dB、平均RMS差は+0.025471 dBだった。活動している1880窓の欠落は0だった。新しい96 kHzグラフのofflineマスターとの相関は0.999923、RMSEは0.047221 dBだった（`native-full-envelope.json`）。DSPとresampleのrate差を含むため、完成した48 kHz版との比較は、PCMの完全一致とはみなさない。
- 通常終了後、通常のアプリを起動した。同じプロジェクトをrecentから再openし、96 kHz / 512、19トラック、メディア警告なし、停止中の0:00、全曲の波形表示を確認した（`native-normal-reopen.png`、`native-normal-reopen-ax.txt`）。
- ユーザーの2つのプロジェクトについて、project.jsonと各15個のoriginalのSHA256を作業前後で比較した。すべて変わっていない。UR22C / 96 kHz / 512の設定も保持されている（`protected-user-data-after.json`）。
- 最終packageのfactory overrideを外して5曲を生成した。foreign backendsはすべて無効にした。96 kHzのグラフのまま全曲をexportした。全曲で非有限値は0、活動1秒窓の欠落は0だった。96 kHzで保存して再open後に全曲をexportした結果は、初回の96 kHzマスターとPCMが完全に一致した。Kaleidoのraw waveform比較60箇所も成功した（`package-final/bundle-96k-acceptance-summary.json`、`package-final/five-96-full-acceptance.json`）。appのcodesign deep/strictとDMGのchecksumは有効だった。

## 前回検証の限界と残る条件

前回のproxy修復後の実機収録は、前半10秒に限られていた。5曲のPCM完全一致は、96 kHzで起動した後に48 kHzで再openしてからexportした結果である。そのため、live 96 kHzグラフの後半の欠落は検出できなかった。今回の受け入れは、新しいrateのグラフのまま全曲をrenderする条件に修正した。

旧実装で96 kHzで保存された不正なsource範囲は、ユーザーが意図したtrimと区別できない。そのため、自動では伸長しない。今回確認した実プロジェクトの保存rateは48 kHzであり、新しい読み込み時の変換で修正できる。

公開CI、他のOS、人間による聴感審査は、ローカルの数値検証とは区別する。

## 丸めの既知の境界

48→44.1 kHzのような非整数比では、既存のMedia resamplerの出力フレームはfloorで丸める。一方、Coreのsample範囲はnearestで丸める。そのため、終端に最大1出力フレームの差が生じうる。現在の48→96 kHzは整数比であり、この差は生じない。今回の約97秒の欠落とは、別の精度の条件である。

## 同梱5曲の全尺結果

完成48 kHzマスターとの差は、新しい96 kHzグラフから48 kHzへexportした、活動1秒窓のRMSの最大差である。DSPのrate差を含む。

| Demo | frames (48 kHz, tail込み) | 欠落窓 | 最大RMS差 | 96 kHz保存再open PCM |
| --- | ---: | ---: | ---: | --- |
| kaleido | 9,495,009 | 0 | 0.480 dB | 一致 |
| trailblazer | 10,308,923 | 0 | 0.614 dB | 一致 |
| fanfare | 9,659,294 | 0 | 0.756 dB | 一致 |
| pixel | 8,077,714 | 0 | 0.153 dB | 一致 |
| midnight | 11,859,692 | 0 | 0.435 dB | 一致 |

## 最終品質ゲート

最終sourceに対する次の検証は、すべて成功した。`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（ignoredではないunit/integration/docテストすべて）、`cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`（1/1）。前提を満たさずignoredになっているテストは、実機結果としては扱わない。

`APPLE_SIGNING_IDENTITY=- npm run bundle` は、production frontend buildとrelease appを含めて成功した。e2e featureは無効である。新しい `npm test` は、55ファイル・560件のVitestと9件のsidecarテストが成功した。`scripts/agent_accept.sh --bin-dir target/release --work tmp/demo-source-rate-audit-20261004/agent-accept --keep` は、peak 0.5、48,640フレーム、discontinuities 0だった。`scripts/plugin_degrade_matrix.sh --bin-dir target/release --work tmp/demo-source-rate-audit-20261004/degrade --keep` は、15組み合わせすべてが成功した。`git diff --check` も成功した。コマンドの記録はignoredの `quality-gates.json` に保存した。公開CIは未実行である。
