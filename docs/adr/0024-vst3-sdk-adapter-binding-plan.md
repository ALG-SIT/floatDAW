# ADR-0024: VST3 SDK アダプターのbinding方針

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

Task 0018ではSteinberg VST3 SDKを使うプラグインが必要だが、外部C++ ABI codeをhostのaudio processへ持ち込めない。公式VST3 SDK 3.8以降はMIT licenseであり、引き続き採用対象とする。

## 決定

将来のVST3 SDK アダプター境界として専用の`float-vst3` crateを作り、`float-engine`からlinkしない。現時点ではSDK checkoutの検出と型付きunavailable エラーを実装する。SDK-backed module 読み込み、factory、component/controller、stream-state、`processReplacing` bindingは未実装である。

実装経路は次のとおりとする。

- 公式SDKのexampleをhost process外でCMake buildする。
- `float-plugin-host`だけがSDKをlink/loadする。
- C++ ABIとunsafe wrapper codeを`float-vst3`内に保つ。
- CIで再現可能な検証にAGainなどのSDK example plug-inを使う。

## 理由

VST3 SDK codeを専用crateとsandbox childへ隔離し、host engineがC++ ABIやunsafe wrapperに依存しないようにする。

## 影響

- host processはVST3をlinkも読み込みもしない。
- SDKがない場合、偽の処理を挿入せずunavailable/degradedとして表示する。
- Task 0018では主要なC++統合を完了していない。後続作業で実際のSDK ABI ブリッジを実装・検証する。
