# ADR-0035: 非ゼロ動的レイテンシと PDC 動的再解決

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

VST3 プラグイン（例: `host-checker`, `adelay` 等）の中には、再生中に動作状態やパラメータ変更に応じて、動的に自身のレイテンシ（処理遅延）を変更するものがあります。
ホストはプラグインから報告されるレイテンシ変更の通知（`IComponentHandler::restartComponent(kLatencyChanged)`）を正しく受け取り、DAW全体のプラグイン遅延補正（PDC: Plugin Delay Compensation）を動的に再計算して適用しなければ、出力音声の位相がずれたり、再生の同期が崩れたりします。

## Decision

以下の通り、動的レイテンシ変更の検知と PDC 再解決シーケンスを決定・実装しました。

1. **C++ Bridge からの通知**:
   - `FloatComponentHandler::restartComponent` において、引数 `flags` に `kLatencyChanged` (値 8, `1 << 3`) が渡された際、共有メモリ上のアトミック領域 `restart_component_flags` の対応するビットをセット。
2. **子プロセスの再設定**:
   - 子プロセスはメインループ内で `restart_component_flags` の `1 << 3` ビットをポーリング監視。
   - 検知時、VST3 に対して `setActive(false)` -> `setActive(true)` などの再設定プロセスを実行し、最新のレイテンシサンプル数を `IAudioProcessor::getLatencySamples()` から取得。
   - 取得した新しいレイテンシ値を共有メモリの `child_delay_samples` に書き込み、フラグをリセット。
3. **ホスト側の PDC 再解決**:
   - ホストは `dynamic_latency_samples()` を監視し、初期値からの変更を検出した際、`AudioGraph::resolve_pdc()` をトリガー。
   - `resolve_pdc()` は各トラックの `compensated_delay` (AtomicU32) をアトミックに更新し、再生を停止したりグリッチを発生させたりすることなく、RT スレッドの補正ディレイラインの長さを動的に同期。

## Consequences

### Positive
- `host-checker` やルックアヘッド型リミッターのような動的レイテンシ変動プラグインをロードした際、DAWが再生中に遅延補正を即座に再適用でき、位相ずれを自動的に解決できるようになった。
- 再計算および適用処理がアトミックかつ非同期で行われるため、オーディオの瞬時遮断（ドロップアウト）や xrun を発生させない。

### Negative
- レイテンシが頻繁に変更されると、PDCの再計算頻度が高くなり、ディレイバッファの長さの頻繁なリサイズによるノイズが発生する可能性がある（通常、レイテンシ変更は頻繁には発生しない想定）。

## Alternatives Considered

- **固定最大レイテンシ割り当て**: 常にプラグインの最大想定レイテンシで固定ディレイを挿入する方法。しかし、リソースの無駄が多く、常に不必要な遅延が発生するため却下。

## Amended (2026-07-07)

Task 0021 closeout review (§6.4) clarified that the Negative section above used
too broad a phrase when it referred to frequent "delay buffer length resize".
The implemented RT path does not resize delay lines during PDC re-resolution.

The implementation reality is:

- `resolve_pdc()` only performs atomic stores to `chain_latency` and
  `compensated_delay` (`AtomicU32`).
- RT render performs an Acquire load of `compensated_delay` and adjusts the
  source index from the already allocated buffers.
- No delayline resize is performed by the RT render path.
- The local fallback delay arrays are preallocated as `[AtomicU32; 4096]` for
  left and right.
- Sandbox-reported plugin latency is clamped to
  `MAX_SANDBOX_LATENCY_SAMPLES = 4096`, then the fixed 128-sample transport
  latency is added before PDC reporting.

The regression `pdc_resolve_during_callback_path_is_allocation_free` is the
current guard for this behavior, alongside the 0021 report §6.4.

The 4096-sample clamp is a known limitation. Surfacing clamp overflow detection
is assigned to task 0023. Raising the cap dynamically must be handled by a
future non-RT graph recompilation path, not by RT delayline resizing.
