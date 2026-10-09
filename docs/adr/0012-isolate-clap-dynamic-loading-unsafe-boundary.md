# ADR-0012: CLAPの動的ロードに伴うunsafe境界を隔離する

- 状態: 採用
- 日付: 2026-06-13
- 担当: Float DAWの保守担当者

## 背景

`clack-host`は安全なライフサイクル・処理wrapperを提供するが、外部の動的ライブラリをロードするには、公開されたCLAP entry pointを信頼する必要があり、呼び出し側に`unsafe`操作が発生する。Floatのworkspace crateでは、それ以外のunsafeコードを禁止している。

## 決定

unsafeコードは`float-clap-host-adapter`と`float-self-clap`だけに許可する。アダプター内の単一ロード関数が、instantiateからactivate、process、stop、deactivate、destroyまでライブラリのentry pointを保持する。`float-self-clap`には手書きのunsafe blockを追加しない。必要なC ABI entry pointは`clack_export_entry!` macroで生成する。Core、engine、DSP、プラグインモデル、persistence、Tool、desktop crateでは引き続きunsafeを禁止する。

## 理由

動的ロードに必要なunsafe操作を小さなアダプターに限定し、その後の処理には`clack-host`の安全なwrapperを使う。

## 影響

- 動的loaderのレビュー対象を一つの小さなアダプターへ限定する。
- 任意の第三者binaryを通常のプロジェクトで受け入れるには、独立scannerと後続のsandbox方針が必要である。
