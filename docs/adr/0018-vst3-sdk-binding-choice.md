# ADR-0018: VST3 SDK bindingの選択

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

Steinberg VST 3 SDK 3.8がMIT licenseになり、以前のlicense上の障壁がなくなった。Phase 4では、unsafe codeとC++ ABIをFloat host processの外に保つbinding方針が必要である。

## 決定

Phase 3の実現可能性確認用代替実装をVST3対応として扱わず、sandbox process内の専用アダプター crateから公式Steinberg VST 3 SDK 3.8以降を使う。community版の`vst3-sys` bindingは実装補助として評価できるが、互換性の基準は公式SDKのABIとサンプル plug-inに置く。

Task 0016はSDK アダプターを完成させず、最初のVST3 バックエンド tenant名をsandbox グラフ経路へ接続する範囲に限る。

## 理由

公式SDKのABIとサンプル plug-inを互換性の基準にすれば、実際のVST3 componentとの適合を評価できる。SDK境界をsandbox内に置くことで、unsafe FFIをhost processへ持ち込まない。

## 影響

- MIT licenseの条件を守り、Steinbergの商標規則に従ってSDKを利用する。
- unsafe FFIは後続のアダプター crate内に隔離する。
- component/controller、プロセッサー setup、状態 stream、サンプル plug-in処理を実装するまで、SDK対応VST3として受け入れない。
