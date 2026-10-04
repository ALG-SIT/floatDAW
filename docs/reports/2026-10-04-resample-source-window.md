# 96 kHz起動時の波形ずれと約97秒以降の無音

## 原因と再現

ユーザーがデモ「万華鏡キャラバン」で波形と音の不一致、1:37付近以降の無音を報告した。保存済みprojectは48 kHz、STEM長とAudioClipContent.source_lenは9,303,009 frames。96 kHz起動時にproxyとtimeline extentは18,606,018 framesへ変換されたが、source_start/source_lenを変換していなかった。そのため本来193.8126875秒の音声範囲が96.90634375秒で終わった。

UIはsource_start/source_lenをそのままwaveform queryへ渡し、その範囲をclip幅へ描く。古いsource_lenは96 kHz音声の前半だけを選び、波形を2倍の時間幅へ配置していた。frontendの独立したrate変換バグは確認されていない。

修正前releaseを保存し、隔離config sample_rate=96000 / buffer_size=512 / foreign backends disabledで完成プロジェクトのコピーを開いた。live stateは96 kHz、extent18,606,018、source_len9,303,009。96 kHz graphのまま全曲を48 kHz PCM24へexportした結果、110〜180秒のRMS・peakは完全に0だった。証拠: ignored `tmp/demo-source-rate-audit-20261004/before-state.json`, `before-proof.json`, `before-master48.wav`。

## 修正

[ADR-0106](../adr/0106-resample-all-sample-domain-project-ranges.md)に従い、Coreのresampleで音声のsource開始位置・長さを同率で変換する。同じsnapshotのabsolute marker、absolute automation、Creative Intent section rangeも変換し、musical位置・MIDI・stretch/pitch/loop・ID・状態を保持する。整数比とchecked conversionで丸め、表現不能な変換は既存のArithmeticOverflow errorとして返す。schema、RT処理、外部プラグイン、音楽素材・Mix設定は変更しない。

## 検証

- 修正前にCoreの失敗テストがsource_start48,000 / expected96,000を確認。修正後にsource範囲、48→96→48、44.1 kHz丸め、absolute/musical保持、2^53超の精度、半端丸め、i64/u64 overflow、Intent overflow拒否のテストがPASS。
- Engine統合テストで、trimされたclipの配置・source offset/lengthの変換、同じ秒位置の660 Hz信号、96 kHz保存・再open・再生を確認。Core修正が最初のEngineテストcompile中に入ったため、Engine統合テスト独自の修正前FAILは記録していない。
- 中間releaseのKaleido 96 kHz graphから曲全体をexportし、完成48 kHz masterで活動している1秒窓の音声欠落0。96 kHz保存→再openのfull masterもPCM完全一致。
- 同runtimeでKaleido全15STEMの5/99/150/190秒に各64 rawframesをwaveform queryし、covered start/endが正しく、min/max各sampleが新96 kHzproxyの実サンプルと完全一致することを確認した。合計60箇所。粗いPeakPyramidの値を厳密なサンプル一致と取り違えないため、base bin未満のraw queryを使った。
- 最終署名bundleとinstalled appは80/80ファイルSHA256一致。新binary SHA256は`85b1ca0146cc5e0ae3db6d9b95603efd5095b84c26a799c184ce38fcb306cd7f`。旧installed appはignored作業ディレクトリへbackupした。
- `/Applications/Float DAW.app`のnative WKWebViewから実際のユーザーprojectを開き、UR22C /96 kHz /callback512設定のまま曲全体とtailを収録した。19,108,352 frames /199.045333秒、peak0.841395、RMS0.123384、nonfinite/clip/xrun delta/capture dropsは0。110〜130秒のRMS0.113309、140〜160秒0.140610、175〜190秒0.137721。最初のcapture開始からplayまでの1,984 silent frames以外に完全無音のframeはなかった (`native-entire-song-96.wav`, `native-full-acceptance.json`)。
- 同じユーザーprojectの全15STEMにも5/99/150/190秒のraw waveform比較60箇所を実施し、全sampleとcoverageが一致した (`native-waveform-coverage.json`)。ネイティブ2:14再生時の全曲波形・playheadを`native-after97.png`へ保存した。
- 96 kHz RT収録を48 kHzへ2:1 downsampleし、2〜190秒の100ms RMS envelopeを完成48 kHz masterと比較した。capture delay10ms、相関0.998481、RMSE0.215908 dB、平均RMS差+0.025471 dB、活動1880窓の欠落0。新96 kHz graphのoffline masterとの相関0.999923、RMSE0.047221 dB (`native-full-envelope.json`)。DSP・resampleのrate差を含む完成48 kHz版との比較をPCM完全一致とは呼ばない。
- 通常終了→通常アプリ起動→同じprojectをrecentから再openし、96 kHz/512・19トラック・メディア警告なし・停止0:00・全曲波形表示を確認した (`native-normal-reopen.png`, `native-normal-reopen-ax.txt`)。
- ユーザーの2プロジェクトのproject.jsonと各15 originalsのSHA256を作業前後で比較し、すべて不変。UR22C /96 kHz /512設定を保持した (`protected-user-data-after.json`)。
- 最終packageのfactory overrideを外して5曲を生成し、foreign backends全無効で96 kHz graphのまま全曲exportした。全曲で非有限0・活動1秒窓の欠落0。96 kHz保存→再open→全曲exportは各初回96 kHz masterとPCM完全一致。Kaleidoのraw waveform比較60箇所もPASS (`package-final/bundle-96k-acceptance-summary.json`, `package-final/five-96-full-acceptance.json`)。appのcodesign deep/strict、DMG checksum VALID。

## 前回検証の限界と残る条件

前回のproxy修復後の実機収録は前半10秒に限定されていた。5曲のPCM完全一致は96 kHz起動後に48 kHzで再openしてからexportした結果で、live 96 kHz graphの後半欠落を検出できなかった。今回の受け入れは新rate graphのまま全曲をrenderする条件へ修正する。

すでに旧実装で96 kHz保存された不正source範囲は、ユーザーの意図したtrimと識別できず、自動伸長しない。今回確認した実プロジェクトの保存rateは48 kHzであり、新しい読込変換で修正できる。公開CI・他OS・人間の聴感審査はローカル数値検証と区別する。

## 丸めの既知の境界

48→44.1 kHzのような非整数比では、既存Media resamplerの出力framesはfloor、Coreのsample範囲はnearestに丸めるため、終端に最大1出力frameの差があり得る。現在の48→96 kHzは整数比でこの差がなく、今回の約97秒欠落とは別の精度条件である。

## 同梱5曲の全尺結果

完成48 kHz masterとの差は新96 kHz graphから48 kHzへexportした活動1秒窓のRMS最大差。DSPのrate差を含む。

| Demo | frames (48 kHz, tail込み) | 欠落窓 | 最大RMS差 | 96 kHz保存再open PCM |
| --- | ---: | ---: | ---: | --- |
| kaleido | 9,495,009 | 0 | 0.480 dB | 一致 |
| trailblazer | 10,308,923 | 0 | 0.614 dB | 一致 |
| fanfare | 9,659,294 | 0 | 0.756 dB | 一致 |
| pixel | 8,077,714 | 0 | 0.153 dB | 一致 |
| midnight | 11,859,692 | 0 | 0.435 dB | 一致 |

## 最終品質ゲート

最終sourceの`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`の全non-ignored unit/integration/doc test、`cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` (1/1) はすべてPASS。前提不足のignored testを実機結果として扱わない。

`APPLE_SIGNING_IDENTITY=- npm run bundle`はproduction frontend buildとrelease appを含めPASS、e2e featureなし。新しい`npm test`は55 files /560 Vitest +9 sidecar tests PASS。`scripts/agent_accept.sh --bin-dir target/release --work tmp/demo-source-rate-audit-20261004/agent-accept --keep`はpeak0.5 /48,640 frames /discontinuities0、`scripts/plugin_degrade_matrix.sh --bin-dir target/release --work tmp/demo-source-rate-audit-20261004/degrade --keep`は15組合せPASS。discovery credentialsは記録に含めず、agent-accept自身が作成したlaunch.jsonを検証後に除去した。`git diff --check`もPASS。コマンド台帳はignored `quality-gates.json`に保存した。公開CIはpush未実施のため未実行。
