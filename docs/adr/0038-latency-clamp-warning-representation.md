# ADR-0038: レイテンシー clampを警告として表す

- 状態: 採用
- 日付: 2026-07-07
- 担当: Float DAWの保守担当者

## 背景

sandbox childのプラグインが`MAX_SANDBOX_LATENCY_SAMPLES = 4096`を超えるレイテンシーを報告すると、hostは値を4096 サンプルにclampしてPDCを続ける。その結果、遅延補償が不完全であることをUIとTool API経由のAI利用側に伝える必要がある。警告をhealth dataのどこに置くかを決める。

## 決定

`PluginHealth`と直交する警告fieldとして、`PluginHealthSnapshot`と`PluginHealthView`へ`latency_clamped: bool`と`raw_latency: u32`を追加する。`PluginHealth` enumに`LatencyClamped` variantは追加しない。

プラグインは音を出し続け、動作可能なので、clamp中もhealthを`PluginHealth::Available`に保つ。`PreviewFidelity::Degraded`でclamp済みプラグインを含むプレビューをレンダリングした場合は、警告 code `plugin_latency_clamped`を追加し、遅延補償が不完全であると伝える。

## 理由

動作状態と補正精度は別の性質である。clampをhealth enumへ追加すると、既存の`health == PluginHealth::Available`判定がプラグインを利用不能と誤認し、再生中にbypassしたり、不要な再接続・再生成を行ったりするおそれがある。

## 影響

- engineのcrash復旧、bypass、再生シーケンスへ影響させずに警告を伝えられる。
- UIは「Availableだが遅延補償に上限がある」と表示できる。
- AI利用側は自然文ではなく構造化JSONと`PreviewFidelity`から警告を検出できる。
- frontendとAPI serializerでfieldをマッピングする必要がある。`#[serde(default)]`でスキーマ互換性を保つ。
