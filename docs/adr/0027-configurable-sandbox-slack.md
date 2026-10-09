# ADR-0027: Sandbox トランスポートのslackを設定可能にする

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

ADR-0021はsandbox レイテンシーを128-frame block一つに固定した。この設定はdeterministic gain fixtureやAGain級の軽いプロセッサーには適するが、重い実プラグインではchild RT priorityを延期した状況下で期限を逃す可能性がある。

## 決定

現行テストでは既定値を1 blockに保ち、トランスポート slackを`SANDBOX_TRANSPORT_LATENCY_BLOCKS`として表現する。ringは8 blockのままにし、将来ランタイムまたは設定からread offsetを指定できる余地を残す。

## 理由

レイテンシーをグラフ logicへ直接埋め込まず定数として表現すれば、現在の挙動を保ちながらread offsetを変更できる。

## 影響

- 現行PDCは`processor_latency + 128` samplesのままである。
- 合成試験やNullBackend試験だけでは、重いプラグインや実機での動作を実証できないとレポートに記載する。
- 第三者VST3の広範な読み込みを承認する前に、read offsetとring depthを利用者またはengineから設定できるようにする。
