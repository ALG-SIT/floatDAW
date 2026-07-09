# タスク0034: Phase 4 deadline-aware worker pool(静的トラック並列化)

担当: **Codex**(RT 規律・allocation-gated 不変が核)。設計図: `docs/phase2_static_track_parallelism_design.md`(preallocated stereo scratch / seqlock generation / missed-deadline は前回完了バッファへ fallback + xrun カウンタ)。設計書 v3 §「Phase 2: 静的トラック分割 + preallocated job buffer(RT安定確認後のみ)/ Phase 3+: deadline-aware worker pool」。

## 0. スコープと境界(厳守)

`crates/float-engine` の RT グラフ処理を、単一コールバックスレッド逐次から **deadline-aware worker pool による静的トラック並列レンダ**へ拡張する。変更してよいのは `crates/float-engine`(+必要最小限で `crates/float-core` のスケジューリング関連型があれば。ただし極力 engine 内に閉じる)。**float-ml / apps/ml-worker / float-tools / apps/desktop / float-vst3 / float-plugin-sandbox には触れない**(別エージェントが並行で触る)。

**RT 不変(絶対・partial equals failure):**
1. RT コールバック内で alloc / lock / file I/O / syscall を行わない。既存の allocation-gated テスト(`builtin_effect_callback_path_is_allocation_free` / `pdc_resolve_during_callback_path_is_allocation_free` / `pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free` / `null_backend_callback_loop_is_allocation_free` / `graph_swap_stress_remains_allocation_free_on_rt_thread` / `full_event_queue_coalesces_to_latest_set_param_without_allocating` / `block_events_reach_retained_clap_in_order_without_callback_allocations`)を**違反0のまま維持**し、worker pool 経路にも allocation-gated テストを**追加**する。
2. worker は preallocated job buffer/scratch のみ使用(最大コールバックフレーム数でサイズ確定)。ジョブ配布・集約に RT スレッドで確保・ロックを持ち込まない(seqlock/lock-free 構造)。
3. **xrun ゼロ最優先**: worker の deadline miss 時は前回完了バッファへ fallback し xrun カウンタを増やす(音を止めない)。出力は逐次版とビット一致(golden)を保つ(並列化は順序非依存の加算構造で、決定性を壊さない)。

## 1. 実装方針(設計図に沿う)

- 静的トラック分割: 各トラック(またはグラフノード群)を独立ジョブとし、preallocated stereo scratch へレンダ。最終ミックスは決定的な加算。
- worker pool: 起動時にスレッドを preallocate(コールバック内で spawn しない)。ジョブ記述子と generation を seqlock 等で publish。RT コールバックはジョブを投げて deadline まで待ち、揃わなければ前回バッファ fallback。
- graph swap(既存の graph 差し替え)と整合。既存の swap stress テストを維持。
- 逐次版と並列版の出力一致(golden / bit-exact)をテストで固定。
- worker 数・deadline は設定可能。1 worker(=実質逐次)でも成立。

## 2. 不変制約

- 変更範囲: float-engine 中心。`unsafe` は極力避け、必要なら最小・正当化しコメント(ただし workspace は `unsafe_code = "forbid"`。lock-free は atomics で実装し unsafe を書かないこと)。
- allocation-gated 違反0を維持し、worker pool 経路のテストを追加。
- NullBackend の合成タイミングは run-to-run 2倍程度のばらつきがあり、性能値をデバイス性能主張に使わない(報告書に明記)。性能改善の主張はしない。実機サインオフは別。
- 決定性: 並列出力 == 逐次出力(bit-exact)。

## 3. 成果物

- worker pool 実装(preallocated / seqlock / deadline fallback / xrun カウンタ)。
- テスト: 並列==逐次の bit-exact / deadline miss 時 fallback + xrun 加算 / allocation-gated(worker 経路)/ graph swap 整合 / 1..N worker で成立。
- 報告書 `docs/reports/0034_phase4_deadline_worker_pool.md`(ステータス・受け入れマトリクス・テスト名・検証結果・未達正直列挙・性能は実機委ねの明記)。
- 必要なら ADR(worker pool 構造・deadline/xrun ポリシー・決定性保証)。

## 4. 受け入れ条件(テスト名付き)

1. 並列レンダ出力が逐次と bit-exact。
2. deadline miss で前回バッファ fallback し xrun カウンタ増加(音は継続)。
3. allocation-gated 違反0(既存 + worker 経路の新規テスト)。
4. graph swap stress 維持。
5. 1..N worker で成立(worker=1 は逐次同等)。
6. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。
7. 変更が float-engine(+最小 core)に限定(`git status`)。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。RT 不変の担保方法。性能は実機サインオフに委ねる旨。未達・既知の限界。

作業完了後コミットしないこと。報告書必須。web 調査可。
