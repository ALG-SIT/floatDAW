# ADR-0021: Sandbox トランスポートに固定レイテンシーを設けてjitterを吸収する

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

process間sandbox audioにはscheduler jitterがある。PDCが位相を保つには、audio グラフから見えるレイテンシーが決定的でなければならない。

## 決定

Phase 4のsandbox トランスポートでは、固定の最悪時レイテンシーを使う。hostは最新の入力 シーケンスより固定block一つ分遅れて読み取る。したがってsandbox-gainの報告値は次のとおりである。

`processor_latency_samples + 128 transport samples`

コールバック時点で対象出力 blockを読めない場合、そのblockは無音にし、underrun counterを増やす。明示的なunhealthy状態では即時bypassできる。この段階ではグラフのPDCが時間変動するadaptive レイテンシー compensationを使わない。

## 理由

固定レイテンシーにすると、配送できたblockの位置がjitterでグラフ上を移動しない。

## 影響

- deterministic プロセッサーのレイテンシーが0でも、sandbox経路は128 サンプルのトランスポート レイテンシーを加える。
- childが遅延または終了した場合、位相ずれやhost xrunではなく、上限のある無音とunderrun イベントが発生する。
