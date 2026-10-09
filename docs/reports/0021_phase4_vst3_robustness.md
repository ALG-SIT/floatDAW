# 0021 VST3 堅牢化と動的 PDC 統合の報告

## 1. 概要

本報告は、プラグイン・サンドボックスにおける VST3 プラグインの堅牢化と、高度な機能の統合を扱う。次の3点を実装し、検証した。

1. 正式な teardown シーケンス（安全な終了処理）
2. 共有メモリ経由のパラメータ汎化（サンプル精度のパラメータ駆動）
3. 非ゼロ・動的レイテンシの PDC 再解決（HostChecker による動的 PDC 追従）

## 2. 実装

### 2.1 C++ VST3 ブリッジ（`crates/float-vst3/src/bridge.cpp`）

- IComponentHandler の実装: `FloatComponentHandler` を定義し、`IEditController` へ登録した。プラグインからホストへの通知を受け取れる。
- teardown 順序: `FloatVst3Handle` のデストラクタで、`setProcessing(false)` → `setActive(false)` → `disconnect` → `IEditController::terminate()` → `IComponent::terminate()` の順にリソースを解放する。
- パラメータ列挙・変換 API: VST3 からパラメータ情報（名前、ID、ステップ数など）を取得する API と、plain-normalized の相互変換 API を追加した。

### 2.2 プラグイン・サンドボックス（`crates/float-plugin-sandbox/src/lib.rs`）

- 共有メモリのパラメータ領域: 各リングバッファブロックに `param_count`（AtomicU32）と `param_events`（[AtomicEvent; 16]）を定義した。
- 穏やかな teardown: `shutdown_child` は、共有メモリの health を `IntentionallyClosed` に変更してから、子プロセスの自然終了を待つ。ハングしたときの安全弁として、タイムアウト後に強制終了する二段構えとする。

### 2.3 ホストエンジンとツール API（`crates/float-engine/src/graph.rs` ほか）

- 汎用パラメータパース: 任意のパラメータ ID（`"vst3:{param_id}"` など）をパースし、サンプルオフセットを保ったまま RT の経路で駆動する。
- 動的 PDC の適用: 子プロセスのレイテンシ変更を検知すると `AudioGraph::resolve_pdc()` を呼ぶ。各トラックの補正遅延（`compensated_delay`）を、RT スレッドからも読める形でアトミックに再計算して適用する。

## 3. 発生した不具合と修正

### 3.1 パラメータイベントが子プロセスへ届かない（Count 0）

- 原因: 以前の `begin_block` は、ホスト側の `input_sequence.load() + 1` のブロックに対応する `param_event_count` を無条件に `0` にしていた。そのため、`begin_block` より前に UI スレッドやテストコードが `push_parameter_event` で書いたパラメータ変更が、`begin_block` の実行で消えていた。
- 修正: `begin_block` 内での `param_event_count` のリセットを廃止した。代わりに `process_block_rt` の完了時、次の周回に備えて**将来のブロック（`sequence + 1`）**のパラメータ数を `0` にする。これにより、非同期に積まれたイベントが保存され、子プロセスに届く。

### 3.2 レイテンシ変更フラグが子で検知されない（Assert 128 == 128）

- 原因: VST3 SDK の `kLatencyChanged` は `1 << 3`（値 8）である。一方、子プロセスのポーリング部は `flags & (1 << 1)` を調べていた。`1 << 1` は `kIoChanged` のビットである。そのため、HostChecker がレイテンシ変更時に `restartComponent(8)` を呼んでも、子プロセスはそれを無視し、`child_delay_samples` が更新されなかった。
- 修正: 子プロセス側のチェックビットマスクとフラグのクリア処理を `1 << 3`（8）に直し、VST3 規格と一致させた。

## 4. 検証結果

### 4.1 自動統合テストの実行

修正後、実機の VST3 バンドル（`host-checker.vst3` など）を使う統合テストを含め、すべてのテストスイートが合格した。

```bash
cargo test --test sandbox --features vst3-child -- --nocapture
```

**テスト出力:**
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

- `vst3_formal_teardown_does_not_crash`: 正式な終了シーケンスが、エラーなしで終了することを確認。
- `vst3_parameter_generalization`: サンプル精度で任意の VST3 パラメータを駆動できることを確認。
- `vst3_dynamic_latency_pdc_resolution`: `host-checker` のパラメータ操作に伴うレイテンシ変更の通知を受け取り、ホスト側で PDC を動的に再計算して適用する一連の流れが完了することを確認。

## 5. ADR

本報告の設計上の決定は、次の ADR に記録した。

- [ADR-0033: VST3 正式 Teardown シーケンスの確立](../adr/0033-vst3-formal-teardown-sequencing.md)
- [ADR-0034: 共有メモリ経由の汎用 VST3 パラメータ駆動](../adr/0034-generalised-vst3-parameter-driving-shm.md)
- [ADR-0035: 非ゼロ動的レイテンシと PDC 動的再解決](../adr/0035-non-zero-dynamic-latency-pdc-resolution.md)
- [ADR-0036: サンドボックス RT デッドライン突破時の Bypass / Pass-through フォールバック](../adr/0036-rt-jitter-deadline-bypass-fallback-sandbox.md)

## 6. 確定作業（closeout）

実施日: 2026-07-07

範囲: 新規機能の再実装は行わない。RT 安全性、skip の扱い、teardown の対象、全検証の実走結果を確定した。

### 6.1 0020 の step 0 の実走結果

未実施だった「再生中に実 AGain の VST3 子プロセスを SIGKILL し、ホストが xrun なしで継続し、該当ノードをバイパスし、health が `Crashed` に遷移して表示される」経路を、SDK 環境で実行した。

実行:

```bash
cargo build -p float-plugin-sandbox --bin float-plugin-host --features vst3-child
cargo test -p float-engine sdk_again_sigkill_recovers_to_bypass_and_reports_crashed --test playback_phase0 -- --nocapture
```

結果:

- `sdk_again_sigkill_recovers_to_bypass_and_reports_crashed ... ok`
- 対象のバンドル: `target/vst3sdk-xcode/VST3/Release/again.vst3`
- health: `Available` を確認した後、`float-plugin-host` を SIGKILL すると `Crashed` に遷移した。
- バイパス: kill の後の render は、ドライ入力 0.5 をそのまま通した。AGain の処理値 0.125 にはならず、バイパスされている。
- xrun: 本テストは `NullBackend` / オフライン描画の合成経路であり、実オーディオデバイスの xrun カウンタは持たない。RT の継続性は、コールバック内の panic と割り当てがないこと、処理の継続、バイパス出力で確認した。実機の xrun 0 は、次の実機確認の項目とする。
- 表示: `service.snapshot().plugin_health()[0].health == Crashed` で、Service と API への表示を確認した。デスクトップ / UI / AI の表示は同じ snapshot の経路を読むが、実 UI の目視は未実施。

0020 の受け入れ #1 と #7 は、実 AGain 子プロセスの SIGKILL による、engine と API への表示まで達成した。実機オーディオデバイスの xrun 0 と、デスクトップの目視確認は、合成条件の注記付きで次の作業へ引き継ぐ。

### 6.2 全検証スイートの結果

| コマンド | 結果 | 備考 |
|---|---:|---|
| `cargo test --workspace` | 合格 | 全ワークスペースのテストが通過。`playback_phase0`: 29 passed / 2 ignored（release 限定の計測）。`sandbox`: 9 passed。 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 合格 | 警告 0。C++ ブリッジの未使用・デバッグ出力の警告も除去した。 |
| `cargo fmt --all --check` | 合格 | 整形済み。 |
| `cd apps/desktop && npm test` | 合格 | Vitest: 1 file / 1 test passed。 |
| `cd apps/desktop && npx tsc --noEmit` | 合格 | TypeScript のエラー 0。 |
| `cd apps/desktop && npm run build` | 合格 | `tsc -b && vite build` が成功。 |
| `cargo test -p float-plugin-sandbox --test sandbox --features vst3-child -- --nocapture` | 合格 | 実 VST3 の統合テスト 9 passed。AGain / ADelay / host-checker を ADR-0029 のパスから自動検出して実行。 |

補足: 初回の `cargo test --workspace` では、`float-self-clap` の cdylib が未生成のため、CLAP ホスト系の3件が失敗した。`cargo build -p float-self-clap` の後、該当スイートと最終の `cargo test --workspace` は合格した。上表が最終結果である。

### 6.3 0021 の受け入れマトリクス

| # | 受け入れ項目 | 状態 | 根拠 |
|---:|---|---|---|
| 0 | 0020 step 0: 実 AGain 子プロセスの SIGKILL の確定 | 達成（実機 xrun は注記付き） | `sdk_again_sigkill_recovers_to_bypass_and_reports_crashed` を実行。health は `Available → Crashed`、バイパス出力を確認。NullBackend の合成のため、実デバイスの xrun 0 は未計測。 |
| 1 | VST3 の正式な teardown | 達成 | `vst3_formal_teardown_does_not_crash` が、AGain / ADelay / host-checker の3例で `IntentionallyClosed` まで確認。 |
| 2 | 汎用の VST3 パラメータ駆動 | 達成 | `vst3_parameter_generalization`、`backend_neutral_vst3_param_id_drives_sandbox_gain_test_live`、AGain のゲイン 0.5 の出力を確認。 |
| 3 | 非ゼロ・動的のレイテンシ / PDC 再解決 | 達成 | `vst3_dynamic_latency_pdc_resolution` で、host-checker のパラメータ 1002 により `dynamic_latency_samples()` が変わることを確認。`pdc_resolve_during_callback_path_is_allocation_free` を追加。 |
| 4 | RT のデッドライン / バイパスのフォールバックが変わらない | 達成 | `sigkill_child_falls_back_without_blocking_host`、`sdk_again_sigkill_recovers_to_bypass_and_reports_crashed`、`heartbeat_deadline_detects_hung_child_as_crashed` が合格。RT の経路から、デバッグ用の I/O を除去した。 |
| 5 | Phase 0〜3 が合格し、プラグインなしのゴールデンがビット単位で一致し、0017〜0020 が合格する | 達成 | `cargo test --workspace` が合格。既存のゴールデン、ビット単位の一致、グラフ差し替え、RT の割り当てテストを含む。 |
| 6 | RT の不変条件（割り当て・ロック・ファイル I/O・システムコールの禁止） | 達成 | `cargo clippy -D warnings` が合格。既存の割り当てゲートが合格。`pdc_resolve_during_callback_path_is_allocation_free` で、`resolve_pdc()` とコールバックの render の割り当て違反が 0。 |

### 6.4 動的 PDC の RT 安全性

確認結果:

- `CompiledProcessor.latency_samples`、`CompiledTrack.chain_latency`、`CompiledTrack.compensated_delay` は `AtomicU32` である。
- `CompiledGraph::resolve_pdc()` は既存のトラックとプロセッサを走査し、`chain_latency` と `compensated_delay` をアトミックに書き込むだけである。RT のコールバック用のバッファの割り当てや再割り当ては行わない。
- RT の render は `compensated_delay.load(Ordering::Acquire)` を読み、`source_sample = timeline_sample - compensated_delay` としてソースの索引をずらす。補正用のディレイラインを resize する実装ではない。
- サンドボックス / VST3 の子プロセス側の動的なプラグインレイテンシは、`MAX_SANDBOX_LATENCY_SAMPLES = 4096` に clamp される。transport の固定レイテンシ 128 サンプルを加えると、PDC に報告するのは最大 4224 サンプルである。ローカルのフォールバックのディレイ配列は、L/R それぞれ `[AtomicU32; 4096]` で事前に確保している。
- ADR-0035 の Negative にある「ディレイバッファ長の resize」という表現は、実装よりも広い。コード上に resize はないため、RT の修正は不要である。このため ADR-0037 は作成しない。

追加・確認した割り当てゲートのテスト:

- `pdc_resolve_during_callback_path_is_allocation_free`
- 内容: コンパイル済みのグラフを事前に構築し、`graph.render_offline_block()`、再生中に相当する `graph.resolve_pdc()`、次のブロックの render を、`assert_no_alloc::assert_no_alloc` の中で実行する。
- 結果: 割り当て違反 0。

### 6.5 SDK 依存テストの skip の扱い

実装の方針:

- ADR-0029 の文書化されたパス `target/vst3sdk-xcode/VST3/Release/*.vst3` を、自動検出の対象として追加・確認した。
- 対象: `float-vst3` の AGain / ADelay / host-checker の検出、`float-engine` の AGain の検出、`float-plugin-sandbox` と engine の SDK 依存テスト。
- バンドルがない場合は、`eprintln!` で skip の理由を明示する。無音の return は行わない。
- `float-plugin-host` も、`FLOAT_PLUGIN_HOST` が未設定のとき `target/debug/float-plugin-host` / `target/release/float-plugin-host` を自動検出する。

確認:

- SDK の環境がある場合: `cargo test -p float-plugin-sandbox --test sandbox --features vst3-child -- --nocapture` が、AGain / ADelay / host-checker を検出して実行された。
- host が未ビルドの場合: `sdk_again_sigkill_recovers_to_bypass_and_reports_crashed` が、skip の理由を明示することを確認した。その後、host をビルドした条件で実行し、合格した。

### 6.6 teardown の対象プラグイン

`vst3_formal_teardown_does_not_crash` は、確定作業の前は AGain の1例だけだった。確定作業で次の3例を対象にし、いずれも `Available → shutdown_child() → IntentionallyClosed` を確認した。

- AGain: `target/vst3sdk-xcode/VST3/Release/again.vst3`
- ADelay: `target/vst3sdk-xcode/VST3/Release/adelay.vst3`
- host-checker: `target/vst3sdk-xcode/VST3/Release/host-checker.vst3`

### 6.7 残課題と次への引き継ぎ

- Windows での VST3 の読み込み、`VirtualLock`、名前付きの共有メモリ。
- 子プロセスの RT 優先度の、実 OS での設定と計測。
- 実機での64トラックの確認。現状の64トラックの計測は合成値である。
- step 0 の実機オーディオデバイスの xrun 0 と、デスクトップ / UI の目視確認。engine と API への表示は完了している。
