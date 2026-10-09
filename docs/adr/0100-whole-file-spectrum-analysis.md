# ADR-0100: 全ファイルのスペクトル要約を較正する

- Status: Accepted
- Date: 2026-10-03
- Owners: Float DAW maintainers

## 背景

`analyze_interleaved`のスペクトル要約が入力末尾のwindowだけを使い、powerも正規化していなかった。この値はaudio analysisとtraining recordで使われる。

## 決定と理由

入力全体を上限付きの重複しないwindowに分ける。radix-2 FFTとHann window power normalizationで片側band powerを求め、各channelのmean-square寄与をchannel間で平均してdBFSで報告する。centroidは同じwindow群の正規化magnitude weightから求める。binは20 HzからNyquistまでとし、48 kHz時に12 kHz超も含める。stereoはchannel別に解析し、逆相音声が相殺しないようにする。

これにより`SpectrumSummary`の値を全入力の代表値へ修正する。schema-v1 recordには旧last-window/未正規化計算の値が含まれる可能性があるため、再生成または別version管理なしに新測定と同じtraining setへ混在させない。短window較正では1 kHz、amplitude 0.25のtoneと同じ長さのsilent 末尾を使い、active lengthを128–4096 frameで測った。全体mean-square energyに対するband-power最大偏差はactive 128 frameで0.67 dB、より長い全条件で0.16 dB以内だった。極短または非定常な断片にはfinite-window推定誤差が残る。

`mix_features` v2は独立した契約で変更しない。7つのrelative-energy bandとspectral-centerを別計算し、既存record/modelのfeature値を固定する（`crates/float-dsp/src/mix_features.rs`）。

## 影響

新旧`SpectrumSummary`値の意味が異なるため、training data作成時に測定versionを揃える必要がある。mix featureとその既存契約は影響を受けない。

## 検証

記載したtone/silent-tail条件でwindow長ごとの偏差を測定する。既存`mix_features`契約テストで値が不変であることを確認する。
