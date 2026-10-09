# ADR-0034: Shared メモリで任意のVST3 パラメーターを駆動する

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

従来のサンドボックス実装ではゲイン（パラメーターID 0）だけを固定し、共有メモリの決まった位置に格納して子プロセスで適用していた。実用的なVST3対応には、フィルターのカットオフ周波数やディレイ時間など、プラグインが公開する任意のパラメーターをRTからサンプル精度かつロックフリーで制御する必要がある。

## 決定

Shared-memory layoutを拡張し、audio blockごとに次のパラメーター イベント領域を設ける。

- `param_count`（`AtomicU32`）
- 最大16件の`param_events`（`[AtomicEvent; 16]`）
- 各イベントの内容: `id`（ParamID）、`offset`（サンプル offset）、`value`（F64値のbit表現）

ホストのRTパスである`push_parameter_event`は、`next_sequence`に対応する次のブロックへ、`compare_exchange_weak`を使ってアトミックにイベントを追加する。`begin_block`では領域を消去しない。UIスレッドなどから非同期に追加されたイベントを消さないよう、`process_block_rt`内で次回処理する将来のブロック（`sequence + 1`）の`param_count`を事前に0へ戻す。

child processはprocess loop内で`input_block`に対応する`param_count`を読み、C++ ブリッジの`add_parameter_change`を通じてVST3 プロセッサーへサンプル精度で適用する。

## 理由

IPC message passingでは、パラメーター変更のたびにsyscallやスレッド切替が発生し、RT スレッドの期限とjitter要件を満たせない。shared メモリの事前確保イベント領域ならコールバック中のロックとメモリ確保なしでパラメーターを渡せる。

## 影響

- 任意のVST3 パラメーターをRT-safe（lock-free、allocation-free）かつサンプル精度でautomationできる。
- AI toolやUIは`{instance_uuid}:vst3:{param_id}`形式のmetadataでパラメーターを指定できる。
- blockあたりのパラメーター イベントは現在最大16件である。極端に密度の高いautomationではイベントを間引く場合がある。
