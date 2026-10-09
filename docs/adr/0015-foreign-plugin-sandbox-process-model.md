# ADR-0015: 外部プラグインのsandbox processモデル

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

ADR-0014で定めたとおり、第三者CLAPまたはVST3のC++コードがhostのaudio コールバックで動く場合、そのRT動作をFloat DAWは保証できない。SDKを使うVST3をPhase 4の対応ランタイムにする前に、process境界を設ける必要がある。

## 決定

Phase 4では、外部プラグインの各インスタンスにsandbox processを一つ割り当てる方式を既定とする。host側のService supervisorが`float-plugin-host`を起動し、状態を確認して終了させる。hostのRT codeはprocess状態を待たない。

最初の実装では`float-plugin-sandbox`と最小の`float-plugin-host` child binaryを追加する。テストでグラフへ接続するtenantは`vst3:dev.floatdaw.sandbox-gain`であり、グラフ統合とdeadline/bypass動作を確認する。このtenantはSteinberg SDKを使うプロセッサーではない。

## 理由

インスタンスごとにprocessを分けると、プラグインのcrashやhangを他のインスタンスから隔離できる。

## 影響

- 実機計測で共有processの利点が示されるまでは、インスタンスごとのprocess overheadを受け入れる。
- 第三者CLAPのsandbox移行にも同じsupervisor契約を使える。
- 外部プラグインをhost内で直接実行する方式は、対応経路として採用しない。
