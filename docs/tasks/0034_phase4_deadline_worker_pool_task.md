# タスク0034: 締切を考慮したワーカープール（トラックの静的並列化）

## 0. スコープと境界(厳守)

`crates/float-engine`のRTグラフ処理を、単一のコールバックスレッドで逐次処理する方式から、**締切を考慮してワーカー間でトラックを静的に分割し、並列レンダリングする方式**へ拡張する。変更範囲は`crates/float-engine`と、必要最小限の`crates/float-core`のスケジューリング型に限る。可能な限りエンジン内に閉じる。**float-ml / apps/ml-worker / float-tools / apps/desktop / float-vst3 / float-plugin-sandboxには触れない**。

**受け入れ条件: RT不変を必須とする。**
1. RTコールバック内でメモリ確保、ロック、ファイルI/O、システムコールを行わない。既存のallocation-gatedテスト（`builtin_effect_callback_path_is_allocation_free` / `pdc_resolve_during_callback_path_is_allocation_free` / `pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free` / `null_backend_callback_loop_is_allocation_free` / `graph_swap_stress_remains_allocation_free_on_rt_thread` / `full_event_queue_coalesces_to_latest_set_param_without_allocating` / `block_events_reach_retained_clap_in_order_without_callback_allocations`）を**違反0のまま維持**し、ワーカー経路のallocation-gatedテストも**追加**する。
2. ワーカーは事前確保したジョブバッファーと作業領域だけを使い、最大コールバックフレーム数に合わせて容量を決める。RTスレッドでのジョブ配布・集約にメモリ確保やロックを持ち込まない（seqlockやロックフリー構造を使う）。
3. **xrunを防ぐことを最優先する。** ワーカーが締切に間に合わない場合は前回完了したバッファーへ切り替え、xrunカウンターを増やす。音声出力は止めない。並列版の出力は逐次版とビット単位で一致させる（ゴールデンテスト）。順序に依存しない加算構造を使い、決定性を保つ。

## 1. 実装方針(設計図に沿う)

- トラックを静的に分割し、各トラック（またはグラフノード群）を独立したジョブとして、事前確保したステレオ作業領域へレンダリングする。最終ミックスは決定的に加算する。
- ワーカーのスレッドは起動時に作成し、コールバック内では生成しない。ジョブ記述子と世代番号はseqlockなどで公開する。RTコールバックはジョブを配布し、締切まで待つ。締切までに揃わなければ前回のバッファーへ切り替える。
- グラフ交換と整合させる。既存の`graph_swap_stress_remains_allocation_free_on_rt_thread`テストを維持する。
- 逐次版と並列版の出力がゴールデンテストでビット単位に一致することを確認する。
- ワーカー数と締切時間を設定できる。ワーカーが1つの場合も（実質的に逐次処理となるが）動作する。

## 2. 不変制約

- 変更範囲はfloat-engineを中心とする。`unsafe`は使わない（workspaceでは`unsafe_code = "forbid"`）。ロックフリー処理にはatomicを使う。
- allocation-gatedテスト違反0を維持し、ワーカープール経路のテストを追加する。
- NullBackend の合成タイミングは run-to-run 2倍程度のばらつきがあり、性能値をデバイス性能主張に使わない(報告書に明記)。性能改善の主張はしない。実機サインオフは別。
- 決定性: 並列出力 == 逐次出力(bit-exact)。

## 3. 成果物

- ワーカープールを実装する（事前確保、seqlock、締切超過時の切り替え、xrunカウンター）。
- テストでは並列版と逐次版のビット単位の一致、締切超過時の切り替えとxrun加算、ワーカー経路のallocation-gated、グラフ交換との整合、1〜N個のワーカーでの動作を確認する。
- 報告書 `docs/reports/0034_phase4_deadline_worker_pool.md`(ステータス・受け入れマトリクス・テスト名・検証結果・未達正直列挙・性能は実機委ねの明記)。
- 必要に応じて、ワーカープールの構造、締切超過時のxrun処理、決定性の保証をADRに記録する。

## 4. 受け入れ条件(テスト名付き)

1. 並列レンダ出力が逐次と bit-exact。
2. 締切を超えたとき前回のバッファーへ切り替わり、xrunカウンターが増える（音声出力は続く）。
3. allocation-gated 違反0(既存 + worker 経路の新規テスト)。
4. `graph_swap_stress_remains_allocation_free_on_rt_thread`テストを維持する。
5. 1〜N個のワーカーで動作する（1個の場合は逐次処理と同等）。
6. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。
7. 変更が float-engine(+最小 core)に限定(`git status`)。
