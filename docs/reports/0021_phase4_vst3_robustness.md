# Codex タスク 0021 報告書: VST3 堅牢化と動的 PDC 統合

## 1. タスク概要

本タスク（タスク0021）では、プラグイン・サンドボックス環境における VST3 プラグインの堅牢化と高度な機能統合を目的とし、以下の3つの主要機能を実装・検証しました。

1. **正式な Teardown シーケンスの確立** (安全な終了処理)
2. **共有メモリ経由のパラメータ汎化** (サンプル精度のパラメータ駆動)
3. **非ゼロ・動的レイテンシの PDC 再解決** (HostChecker による動的 PDC 追従)

本報告書では、実装の詳細、発生した不具合とその修正内容、および自動検証結果についてまとめます。

---

## 2. 実装および変更内容

### 2.1. C++ VST3 Bridge (`crates/float-vst3/src/bridge.cpp`)
- **IComponentHandler の実装**: `FloatComponentHandler` を定義し、`IEditController` へ登録。プラグインからホストへの通知を受信可能にしました。
- **teardown 順序の厳密化**: `FloatVst3Handle` のデストラクタにおいて、`setProcessing(false)` -> `setActive(false)` -> `disconnect` -> `IEditController::terminate()` -> `IComponent::terminate()` の順で安全にリソースを解放するシーケンスを実装。
- **パラメータ列挙・変換 API**: VST3 からパラメータ情報（名前、ID、ステップ数等）を取得する API および plain-normalized 相互変換 API を追加。

### 2.2. プラグイン・サンドボックス (`crates/float-plugin-sandbox/src/lib.rs`)
- **共有メモリパラメータ領域の拡張**: 各リングバッファブロックに `param_count` (AtomicU32) と `param_events` ([AtomicEvent; 16]) を定義。
- **穏やかな teardown**: `shutdown_child` は、共有メモリの health を `IntentionallyClosed` に変更した上で子プロセスの自然終了を待機。ハング時の安全弁としてタイムアウト後に強制終了する二段構えを構築。

### 2.3. ホストエンジンとツール API (`crates/float-engine/src/graph.rs` 他)
- **汎用パラメータパース**: 任意のパラメータID（`"vst3:{param_id}"` 等）をパースし、サンプルオフセットを保持したまま RT-path で駆動可能に拡張。
- **動的 PDC の適用**: 子プロセスのレイテンシ変更検知時、`AudioGraph::resolve_pdc()` をトリガーし、RT スレッドで動作する各トラックのディレイラインの長さをアトミックに再計算・適用。

---

## 3. 主要な不具合と解決策

実装フェーズおよび統合テストの実行において、以下の 2 つの重要な問題を発見し、解決しました。

### ① パラメータイベントが子プロセスへ届かない問題 (Count 0)
- **原因**: 以前の `begin_block` は、ホスト側の `input_sequence.load() + 1` のブロックに対応する `param_event_count` を無条件で `0` にクリアしていました。しかし、UIスレッドやテストコードが `begin_block` 呼び出しより前に `push_parameter_event` で書き込んだパラメータ変更が、`begin_block` の実行によって全て消去されていました。
- **解決策**: `begin_block` 内での `param_event_count` リセットを廃止。代わりに、`process_block_rt` が完了して次の周回に備えるタイミングで、**将来のブロック (`sequence + 1`)** のパラメータ数を事前に `0` にクリアするよう設計変更。これにより、非同期に積まれたイベントが安全に保存され、子プロセスへ届くようになりました。

### ② レイテンシ変更フラグが子プロセス側で検知されない問題 (Assert 128 == 128)
- **原因**: VST3 SDKにおける `kLatencyChanged` フラグは `1 << 3` (値 8) で定義されていますが、Rust 子プロセスのポーリング監視部で `flags & (1 << 1) != 0` と誤ったビットマスク (1 << 1 = kIoChanged) をチェックしていました。その結果、HostChecker がレイテンシ変更時に `restartComponent(8)` を呼び出しても、子プロセス側がそれを無視し、`child_delay_samples` が更新されませんでした。
- **解決策**: 子プロセス側のチェックビットマスクおよびフラグクリア処理を `1 << 3` (8) に修正し、VST3 規格との整合性を確保しました。

---

## 4. 検証結果

### 4.1. 自動統合テストの実行
修正後、実機 VST3 バンドル (`host-checker.vst3` 等) を使用した統合テストを含むすべてのテストスイートが正常にパスしました。

```bash
cargo test --test sandbox --features vst3-child -- --nocapture
```

**テスト出力ログ:**
```text
test intentional_shutdown_is_not_reported_as_crash ... ok
test vst3_formal_teardown_does_not_crash ... ok
test sigkill_child_falls_back_without_blocking_host ... ok
test cross_process_shared_memory_gain_returns_fixed_latency_output ... ok
test vst3_parameter_generalization ... ok
test vst3_dynamic_latency_pdc_resolution ... ok
test heartbeat_deadline_detects_hung_child_as_crashed ... ok

test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.07s
```

- `vst3_formal_teardown_does_not_crash`: 正式な終了シーケンスがエラーなしでクリーンに終了することを確認。
- `vst3_parameter_generalization`: サンプル精度で任意のVST3パラメータが駆動できることを検証。
- `vst3_dynamic_latency_pdc_resolution`: `host-checker` へのパラメータ操作に伴うレイテンシ変更通知を受け取り、ホスト側で PDC を動的に再計算して適用する一連のシーケンスが正常に完了することを確認。

---

## 5. 作成した ADR ドキュメント

本タスクの設計決定事項を以下の ADR に記録・保存しました。
- [ADR-0033: VST3 正式 Teardown シーケンスの確立](file:///Volumes/FastSSD02/dev/floatAIDAW/docs/adr/0033-vst3-formal-teardown-sequencing.md)
- [ADR-0034: 共有メモリ経由の汎用 VST3 パラメータ駆動](file:///Volumes/FastSSD02/dev/floatAIDAW/docs/adr/0034-generalised-vst3-parameter-driving-shm.md)
- [ADR-0035: 非ゼロ動的レイテンシと PDC 動的再解決](file:///Volumes/FastSSD02/dev/floatAIDAW/docs/adr/0035-non-zero-dynamic-latency-pdc-resolution.md)
- [ADR-0036: サンドボックス RT デッドライン突破時の Bypass / Pass-through フォールバック](file:///Volumes/FastSSD02/dev/floatAIDAW/docs/adr/0036-rt-jitter-deadline-bypass-fallback-sandbox.md)

---

## 6. Closeout(検証・受け入れ確定)

実施日: 2026-07-07  
対象: Antigravity 実装済み 0021 の検証・規律詰め。新規機能の再実装は行わず、RT 安全性、skip 規律、teardown 対象、全検証の実走結果を確定した。

### 6.1. step 0 実走結果(0020 #1/#7 closeout)

未実行だった「再生中に実 AGain VST3 child を SIGKILL し、host が xrun なしで継続、該当ノードを bypass、health が `Crashed` に遷移して surfacing される」経路を SDK 環境で実走した。

実行:

```bash
cargo build -p float-plugin-sandbox --bin float-plugin-host --features vst3-child
cargo test -p float-engine sdk_again_sigkill_recovers_to_bypass_and_reports_crashed --test playback_phase0 -- --nocapture
```

結果:

- `sdk_again_sigkill_recovers_to_bypass_and_reports_crashed ... ok`
- 対象 bundle: `target/vst3sdk-xcode/VST3/Release/again.vst3`
- health: `Available` 確認後、`float-plugin-host` SIGKILL 後に `Crashed` へ遷移。
- bypass: kill 後の render は dry input 0.5 を通し、AGain 処理値 0.125 ではなく bypass されることを確認。
- xrun: 本テストは `NullBackend`/offline render の synthetic 経路であり実オーディオデバイス xrun カウンタは持たない。RT 継続性は callback panic/alloc なし、処理継続、bypass 出力で確認。実機 xrun 0 は次の実機サインオフ項目に残す。
- surfacing: `service.snapshot().plugin_health()[0].health == Crashed` により Service/API surfacing を確認。desktop/UI/AI 表示は同 snapshot 経路を読むため、実 UI 目視は未実施。

0020 受け入れ #1/#7 は、実 AGain child SIGKILL の engine/API surfacing まで達成。実機オーディオデバイス xrun 0 と desktop 目視は synthetic caveat 付きで次タスクへ引き継ぐ。

### 6.2. 全検証スイート結果

| コマンド | 結果 | 備考 |
|---|---:|---|
| `cargo test --workspace` | PASS | 全 workspace test 通過。`playback_phase0`: 29 passed / 2 ignored(release-only measurement)。`sandbox`: 9 passed。 |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS | warning 0。C++ bridge の unused/debug 出力警告も除去。 |
| `cargo fmt --all --check` | PASS | format clean。 |
| `cd apps/desktop && npm test` | PASS | Vitest: 1 file / 1 test passed。 |
| `cd apps/desktop && npx tsc --noEmit` | PASS | TypeScript error 0。 |
| `cd apps/desktop && npm run build` | PASS | `tsc -b && vite build` 成功。 |
| `cargo test -p float-plugin-sandbox --test sandbox --features vst3-child -- --nocapture` | PASS | 実 VST3 統合 9 passed。AGain / ADelay / host-checker を ADR-0029 パスから自動検出して実走。 |

補足: 初回 `cargo test --workspace` は `float-self-clap` cdylib 未生成により CLAP host 系 3 件が失敗した。`cargo build -p float-self-clap` 後に該当 suite および最終 `cargo test --workspace` は PASS。最終結果は上表の通り。

### 6.3. 0021 受け入れマトリクス

| # | 受け入れ項目 | 状態 | 根拠 |
|---:|---|---|---|
| 0 | 0020 step 0: 実 AGain child SIGKILL closeout | 達成(実機 xrun は caveat) | `sdk_again_sigkill_recovers_to_bypass_and_reports_crashed` 実走。health `Available -> Crashed`、bypass output 確認。NullBackend synthetic のため実デバイス xrun 0 は未計測。 |
| 1 | VST3 正式 teardown | 達成 | `vst3_formal_teardown_does_not_crash` が AGain / ADelay / host-checker 3 例で `IntentionallyClosed` まで確認。 |
| 2 | 汎用 VST3 parameter driving | 達成 | `vst3_parameter_generalization`、`backend_neutral_vst3_param_id_drives_sandbox_gain_test_live`、AGain gain 0.5 出力確認。 |
| 3 | 非ゼロ・動的 latency/PDC 再解決 | 達成 | `vst3_dynamic_latency_pdc_resolution` で host-checker parameter 1002 により `dynamic_latency_samples()` 変化を確認。`pdc_resolve_during_callback_path_is_allocation_free` 追加。 |
| 4 | RT deadline/bypass fallback 不変 | 達成 | `sigkill_child_falls_back_without_blocking_host`、`sdk_again_sigkill_recovers_to_bypass_and_reports_crashed`、`heartbeat_deadline_detects_hung_child_as_crashed`。RT 経路の debug I/O を除去。 |
| 5 | Phase 0-3 緑 / no-plugin golden bit-exact / 0017-0020 緑 | 達成 | `cargo test --workspace` PASS。既存 golden/bit-exact/graph-swap/RT alloc tests を含む。 |
| 6 | RT 不変(alloc/lock/file I/O/syscall 禁止) | 達成 | `cargo clippy -D warnings` PASS、既存 allocation gates PASS、`pdc_resolve_during_callback_path_is_allocation_free` で `resolve_pdc()` + callback render の allocation violation 0。 |

### 6.4. 動的 PDC RT 安全性

確認結果:

- `CompiledProcessor.latency_samples`、`CompiledTrack.chain_latency`、`CompiledTrack.compensated_delay` は `AtomicU32`。
- `CompiledGraph::resolve_pdc()` は既存 track/processor を走査し、`chain_latency` と `compensated_delay` を atomic store するだけで、RT callback 用の buffer alloc/realloc は行わない。
- RT render は `compensated_delay.load(Ordering::Acquire)` を読み、`source_sample = timeline_sample - compensated_delay` として source index をずらす。補正 delayline を resize する実装ではない。
- sandbox/VST3 子側の動的 plugin latency は `MAX_SANDBOX_LATENCY_SAMPLES = 4096` に clamp され、transport 固定 latency 128 samples を加えた最大 4224 samples を PDC に報告する。local fallback の delay arrays は `[AtomicU32; 4096]` x L/R で事前確保済み。
- ADR-0035 の Negative にある「ディレイバッファ長 resize」表現は実装実態より広い。コード上は resize なしなので RT 修正は不要、ADR-0037 は作成しない。

追加/確認した allocation-gated test:

- `pdc_resolve_during_callback_path_is_allocation_free`
- 内容: compiled graph を事前構築し、`graph.render_offline_block()`、再生中相当の `graph.resolve_pdc()`、次 block render を `assert_no_alloc::assert_no_alloc` 内で実行。
- 結果: allocation violation 0。

### 6.5. SDK-gated skip 封鎖

実装方針:

- ADR-0029 documented path `target/vst3sdk-xcode/VST3/Release/*.vst3` を自動検出対象に追加/確認。
- 対象: `float-vst3` の AGain / ADelay / host-checker discovery、`float-engine` の AGain discovery、`float-plugin-sandbox`/engine tests の SDK-backed tests。
- bundle が無い場合は `eprintln!` で explicit skip reason を出す。silent return は禁止。
- `float-plugin-host` も `FLOAT_PLUGIN_HOST` 未設定時に `target/debug/float-plugin-host` / `target/release/float-plugin-host` を自動検出する。

確認:

- SDK 環境あり: `cargo test -p float-plugin-sandbox --test sandbox --features vst3-child -- --nocapture` が AGain / ADelay / host-checker を検出して実走。
- host 未ビルド時: `sdk_again_sigkill_recovers_to_bypass_and_reports_crashed` は explicit skip message を出すことを確認。その後 host build 済み条件で実走 PASS。

### 6.6. teardown 対象プラグイン

`vst3_formal_teardown_does_not_crash` は closeout 前は AGain 1 例のみだった。closeout で以下 3 例を対象化し、すべて `Available -> shutdown_child() -> IntentionallyClosed` を確認した。

- AGain: `target/vst3sdk-xcode/VST3/Release/again.vst3`
- ADelay: `target/vst3sdk-xcode/VST3/Release/adelay.vst3`
- host-checker: `target/vst3sdk-xcode/VST3/Release/host-checker.vst3`

### 6.7. 変更ファイル一覧(git)

`git status --short` / `git diff --name-only` から再構成した 0021 closeout 時点の変更ファイル:

- `Cargo.lock`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/src/service.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-plugin-sandbox/Cargo.toml`
- `crates/float-plugin-sandbox/src/bin/float-plugin-host.rs`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `crates/float-tools/src/api.rs`
- `crates/float-vst3/src/bridge.cpp`
- `crates/float-vst3/src/lib.rs`
- `docs/adr/0033-vst3-formal-teardown-sequencing.md`
- `docs/adr/0034-generalised-vst3-parameter-driving-shm.md`
- `docs/adr/0035-non-zero-dynamic-latency-pdc-resolution.md`
- `docs/adr/0036-rt-jitter-deadline-bypass-fallback-sandbox.md`
- `docs/reports/0021_phase4_vst3_robustness.md`

作業中に `test_out.txt` が untracked として存在するが、0021 closeout の成果物ではないため変更一覧から除外する。

### 6.8. 残課題・次への引き継ぎ

- Windows VST3 load / `VirtualLock` / named shm。
- child RT priority の実 OS 設定と測定。
- 実機 64 track サインオフ。現状の 64tr は synthetic measurement。
- step 0 の実機 audio device xrun 0 と desktop/UI 目視確認。engine/API surfacing は完了。
