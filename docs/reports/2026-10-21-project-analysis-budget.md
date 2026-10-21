# Project Analysisの処理範囲とメモリ

## 処理範囲

Project Analysisはpreview renderの12,000,000 frame上限から独立し、最大43,200,000 frameを解析する。48 kHzでは15分、96 kHzでは7.5分に相当する。上限を超える要求は範囲を切り詰め、結果の`truncated`をtrueにする。

## メモリと解析

オフラインエンジンは解析対象のstereo float PCMを一度だけメモリへ確保する。上限時のPCMは345.6 MBである。Loudnessはbiquad filter stateと固定長のsliding windowを使い、全長のchannelコピーやweighted PCMを作らない。診断はPCMを走査しながら区間を記録する。Spectrumは各channelを4096 frame以下の窓に分けてFFTを行う。

解析指標は従来と同じK-weighting、400 ms/100 msのintegrated loudness窓、3秒の最大short-term loudness窓、4倍oversampling true peak、silence/clipping閾値、スペクトル窓と正規化を使う。処理時間は対象frame数に応じて増える。

## 指標と性能の比較

旧実装のcommit `17fb5984` と新実装を、同じ48 kHz stereo fixtureで比較する。full analysis結果は無音、4秒の440 Hz sine、250 msのsine、5秒の二つのburstからなるgated stereoについて旧実装の固定値と照合する。新実装と旧実装の差は、integrated loudness最大`1.45e-13 dB`、その他の比較値は`1e-9`以内である。

3,000,000 frame（62.5秒）のstereo sineをrelease buildで旧・新それぞれ3回測定した。入力PCM生成を含む実行時間は旧実装の中央値0.27秒（範囲0.27–0.46秒）、新実装の中央値0.24秒（範囲0.24–0.42秒）だった。最大常駐メモリは旧実装の中央値146,456,576 bytes（範囲146,456,576–146,472,960 bytes）、新実装は30,277,632 bytes（3回同値）で、中央値は79.3%減少した。初回の時間値は初回起動の影響を含む。このfixtureの結果を実運用の長時間レンダー速度の保証値とはしない。

## 検証

- `cargo test -p float-dsp`
- `cargo test -p float-tools project_analysis_budget_is_independent_and_bounded`
- `cargo test -p float-tools --test tool_api analyze_project_rejects_empty_ranges`
- `cargo fmt --all -- --check`
- `cargo clippy -p float-dsp --all-targets -- -D warnings`
- `cargo clippy -p float-tools --all-targets -- -D warnings`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace`
- `npm run build`
- `cargo build --release -p float-dsp --example analysis_memory_measure`
- `/usr/bin/time -l target/release/examples/analysis_memory_measure`（旧・新各3回）
