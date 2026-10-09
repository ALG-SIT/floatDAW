# Phase 3 受け入れマトリクス

日付: 2026-06-15

状態の値: 達成 / 部分達成 / 未達成。

| ID | 受け入れ条件 | 状態 | 根拠 |
|---|---|---|---|
| P3-1 | CLAPの最小ホストが、ステレオエフェクト、パラメータのflushと状態、latencyを扱う | 達成 | `float-clap-host-adapter` は、出荷されたバイナリを動的に読み込む。拡張を照会し、パラメータをflushし、状態を読み込み・保存する。sample-offsetのイベントを送る。ステレオEQとコンプレッサーのdescriptorを処理する。 |
| P3-2 | プラグインの状態の保存・読み込み・undoが、内容アドレス型のblobを使う | 達成 | Serviceが状態のblobを検証する。RTの外で、BuiltInまたは保持したCLAPのprocessorを作り直す。新しいgraphを公開し、古いgraphはbasedropで退役させる。 |
| P3-3 | PDC補償の誤差がゼロである | 達成 | BuiltInのlive-delay impulseテストは、正確に一致する。保持したCLAPチェーンのlatencyは、live hostの拡張から照会する。保存されたlatencyのメタデータは信用せず、graphの補償の計算に使う。 |
| P3-4 | オートメーションのCommandが、Availableであり、Tool schemaに含まれる | 達成 | Core capability、Tool API、MCP schema、command-historyのテストがすべて成功している。 |
| P3-5 | 自前のCLAPの出力が、許容範囲のモードでBuiltInと一致する | 達成 | `host_loaded_eq_comp_chain_matches_builtin_and_offline_rt` は、ホストで読み込んだEQ+Compの直列チェーン（平坦ではないもの）をBuiltInと比べる。Peak <= 1e-6、RMS <= 1e-7で判定する。ホスト経由のオフラインとRTの出力は、ビット単位で一致する。 |
| P3-6 | CLAPのライフサイクルのstate machineが検証されている | 達成 | Adapterが、load・instantiate・state・flush・latency・activate・start・process・stop・deactivate・dropの順序を管理する。単一callbackの非再入性を検証する。 |
| P3-7 | BlockEventが、境界・順序・キューが満杯のときを含めて、CLAPのheader timeに対応する | 達成 | scheduledの境界と順序のテストは成功したままである。`block_events_reach_retained_clap_in_order_without_callback_allocations` は、本番のgraph adapterを通す。SPSCキューが満杯のとき、プラグインの溢れmailboxはパラメータごとにlast-write-winsを適用する。 |
| P3-8 | オートメーションの再接続の優先順位が 1 → 2 → 3 → Orphaned の順である | 達成 | `automation_reconnect_uses_exact_slot_plugin_then_orphan_priority`。 |
| P3-9 | オートメーションのRT評価と、lane・手動操作の優先順位 | 達成 | BuiltInと保持したCLAPの経路は、sample-offsetのパラメータイベントを消費する。touch・latch・suspendと、オフラインとRTのテストは成功したままである。 |
| P3-10 | プラグインの失敗は、プレビューを劣化させ、UIとAIに伝わる | 達成 | instantiate、検証済み状態の読み込み、パラメータmapの失敗は、影響したチェーンを迂回する。型付きの`GraphCompileWarning`を出す。これを`PreviewFidelity::Degraded`として伝える。 |
| P3-11 | Bus/sendがRT graphとcommand/historyに接続されている | 達成 | 既存のステレオのpre-fader sendの経路とhistoryのテストは成功したままである。 |
| P3-12 | VST3のscan・instantiate・状態の実験 | Phase 3の範囲で達成（ADR-0013による） | Phase 3の範囲は、隔離されたscan、構造化されたIPC、crashの封じ込めである。SDKを使ったinstantiate・状態はPhase 4へ移した。現在のランタイムは、SDKを使わない実現可能性の検証用の代替である。 |
| P3-13 | RTの経路が、alloc・lock・I/O・syscallを含まない | Floatが所有するコードについて達成 | 保持したadapterのbufferとeventは事前に確保する。callbackでのallocationのテストは、ゼロを報告する。保証は、Floatのホストの接着部分と、出荷している自前のCLAPによって成り立つ。サードパーティ製CLAPのRT安全性は保証しない。境界はADR-0014に記録している。 |
| P3-14 | xrunの最悪時間を、backendのネイティブtimestampから計測する | ソフトウェアで達成 | CPALのtimestampが固定のringに入る。デスクトップの`AudioHost`は、すべての`CallbackTiming`の要約を、常駐の`EngineServiceThread`へ転送する。そこでmetricsを更新する。実機の値は、実機確認の対象として残る。 |
| P3-15 | HTTPのgrantの取り消しUIと、実クライアントによるE2E | 達成 | デスクトップのsetupが、Tokio runtimeと常駐のStreamable HTTP handleを持つ。UIのgrantは、そのregistryを共有する。middlewareは、すべてのrequestを再検証する。デスクトップ常駐のE2Eは、承認・再接続・取り消し・Origin拒否を検証する。 |
| P3-16 | 自動フリーズを含めて、静的な並列化を再検討する | 判断として達成 | ADR-0011は有効のままである。保持したCLAPの64トラックの合成p99は、128フレームで323,333 ns。実機の負荷は、実機のゲートとして残る。 |

## 最終判定

Phase 3のソフトウェアの完了を主張する。ソフトウェアの条件には、部分達成と未達成は残っていない。

残るPhase 3のゲートは、`phase3_hardware_signoff_checklist.md` にある、実機とサードパーティの確認である。

実装の詳細と測定値は、`docs/reports/0015_phase3_completion.md` にある。
