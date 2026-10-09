# 報告: 0023 サンドボックスのレイテンシ clamp 超過の検知と表示（engine → Tool API → デスクトップ）

## 1. 概要と結果

sandbox の子プロセスのプラグインが、補償上限 `MAX_SANDBOX_LATENCY_SAMPLES = 4096` を超える遅延（レイテンシ）を報告した場合の扱いを実装した。遅延は上限に clamp（丸め）して音声処理を継続する。同時に、**clamp が発生した事実と生のレイテンシ値を検知し、ホストエンジン、Tool API、デスクトップ UI へ伝えて表示する**。

主要な実装は次のとおり。

- **共有メモリの拡張**: 既存の health / heartbeat 領域と同様に、ロックフリーでリアルタイム安全（割り当て・ロック・システムコールなし）なアトミック領域へ、`LATENCY_CLAMPED`（52 バイト目）と `RAW_LATENCY_SAMPLES`（56 バイト目）のスロットを追加した。
- **超過と動的な遷移の検知**: 子プロセスの起動時と、`restartComponent(kLatencyChanged)` による動的な遅延変更の時に、超過を判定する。clamp の状態と生の遅延サンプル数を共有メモリに反映する。
- **直交する警告フィールドの設計（ADR-0038）**: 動作状態（`PluginHealth::Available`）を保ったまま、clamp の情報を警告として直交して追加する。
- **Tool API の構造化**: `PreviewFidelity::Degraded` に、AI が扱える `plugin_latency_clamped` の警告コードを追加する。
- **デスクトップ UI の表示**: `PluginHealthIndicator` を切り出し、警告の状態を警告色（オレンジ）と、実際の遅延値付きで描画する。

## 2. 設計判断（ADR-0038）

clamp の警告情報の表し方として、`PluginHealth` の enum に新しい variant（例: `LatencyClamped`）を追加する代わりに、直交するフィールド `latency_clamped: bool` と `raw_latency: u32` を追加する（ADR-0038）。

理由:

1. clamp の状態でも、プラグインは正常に動作し、音を出力し続けている。
2. 動作状態の `Available` の判定を変えると、ホスト側のクラッシュからの自動復旧やバイパスの処理が誤って動く危険がある。
3. 警告のフィールドを直交させると、動作状態と警告の状態が分かれる。既存の復旧の手順を保ったまま、警告の情報を追加できる。

## 3. 実装の構成

### sandbox 層（`float-plugin-sandbox`）

- [lib.rs](../../crates/float-plugin-sandbox/src/lib.rs):
  - アトミックなオフセットの定数 `LATENCY_CLAMPED`、`RAW_LATENCY_SAMPLES` を定義。
  - `SandboxTransport` に、ゲッター `latency_clamped()`、`raw_latency_samples()` を追加。
  - `initialize`、`spawn_vst3_again`、`run_vst3_audio_child` で、遅延の書き込み処理を追加。
  - `SandboxGainChain` に `is_latency_clamped()`、`raw_latency_samples()` を公開。

### engine / service 層（`float-engine`）

- [graph.rs](../../crates/float-engine/src/graph.rs):
  - `PluginHealthSnapshot` 構造体に `latency_clamped`、`raw_latency` のフィールドを追加。
  - `Graph::plugin_health()` で、各 sandbox gain のインスタンスから値をポーリングし、スナップショットに入れる。

### Tool API 層（`float-tools`）

- [api.rs](../../crates/float-tools/src/api.rs):
  - `PluginHealthView` 構造体に、`latency_clamped`、`raw_latency` のフィールドを追加。
  - `plugin_health_views` で、スナップショットから写す。
  - `preview_fidelity_with_health` で、clamp を検知したとき、`PreviewWarning`（コード `"plugin_latency_clamped"`）を追加し、プレビューを `Degraded` と判定する。

### デスクトップ層（`apps/desktop`）

- [types.ts](../../apps/desktop/src/types.ts):
  - `PluginHealthView` の型定義に `latency_clamped`、`raw_latency` を追加。
- [App.tsx](../../apps/desktop/src/App.tsx):
  - 純粋な React の表示コンポーネント `PluginHealthIndicator` を切り出した。
  - clamp の状態のとき、警告色を付けて次の文字列を描画する: `Available · running（Warning: 報告 latency ○○ samples / 補償上限 4096 samples）`
- [styles.css](../../apps/desktop/src/styles.css):
  - `.plugin-health.clamped` のスタイルを追加（警告色 `#ffb703`）。
- [App.test.tsx](../../apps/desktop/src/App.test.tsx)（新規）:
  - `PluginHealthIndicator` の描画と表示の分岐を同期的に検証する Vitest を追加。

## 4. 受け入れの対応表

| # | 受け入れ条件 | 状態 | 備考 / 実証手段 |
|---|---|---|---|
| 1 | 4096 を超える latency の報告で、clamp フラグと生の latency 値がホストのスナップショットに現れる | 達成 | `tests/sandbox.rs` の `vst3_latency_clamp_surfacing` で実証。 |
| 2 | 動的な遷移（超過 ↔ 非超過）にフラグが追従する | 達成 | 同テスト内で、超過の状態（0.5）から通常の状態（0.0）への遷移で、clamp が解除されることを確認。 |
| 3 | health の既存の意味が変わらず、「動作中 + 警告」を表せ、ADR-0038 に記録されている | 達成 | `docs/adr/0038-latency-clamp-warning-representation.md` に設計の意図を記録。 |
| 4 | Tool API の overview と PreviewFidelity に、clamp が構造化データとして現れる | 達成 | `api.rs` 末尾のテストモジュールで検証。 |
| 5 | デスクトップの health カードに、実値を含む警告が表示され、Vitest で分岐を検証済み | 達成 | `apps/desktop/src/App.test.tsx` を追加し、分岐とテキストの検証が合格。 |
| 6 | 割り当てゲートのテストで、clamp の経路の違反が 0 | 達成 | `playback_phase0.rs` に `pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free` を追加し、割り当て回数が 0 回であることを検証。 |
| 7 | 既存のテストがすべて合格: `cargo test --workspace`、clippy、fmt、`apps/desktop` の npm test・tsc・build、VST3 SDK の実行 | 達成 | すべてのチェックとビルドが正常終了。 |
| 8 | RT の不変条件が保たれる | 達成 | 割り当てゲートのテスト、clippy、アトミック経由のみの変更で検証。 |

## 5. 検証コマンドと結果

### A. Sandbox の統合テスト

```bash
FLOAT_REQUIRE_VST3_SDK=1 cargo test -p float-plugin-sandbox --test sandbox
```

出力結果:

```
running 10 tests
...
test vst3_latency_clamp_surfacing ... ok
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.24s
```

### B. 割り当てゲートのテスト

```bash
cargo test -p float-engine --test playback_phase0 pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free
```

出力結果:

```
running 1 test
test pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.02s
```

### C. Tool API のテスト

```bash
cargo test -p float-tools
```

出力結果:

```
running 4 tests
test api::tests::test_plugin_health_views_mapping ... ok
test api::tests::test_preview_fidelity_with_health_clamped ... ok
...
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s
```

### D. デスクトップの Vitest

```bash
npm test
```

出力結果:

```
✓ src/state.test.ts (1 test) 2ms
✓ src/App.test.tsx (3 tests) 4ms

Test Files  2 passed (2)
     Tests  4 passed (4)
```

### E. デスクトップのビルドと型検査

```bash
npm run build
```

出力結果:

```
vite v8.0.16 building client environment for production...
✓ built in 107ms
```

### F. Rust のコード検査（clippy と fmt）

```bash
cargo clippy --all-targets -- -D warnings
cargo fmt -- --check
```

出力結果: 両方ともエラーなく正常終了。

## 6. 残課題

- 補償上限の動的な引き上げ: 本タスクの範囲外とした。graph の再コンパイルを通じて delayline を再確保し、4096 サンプルの制限自体をなくす作業は、将来の設計変更として持ち越す。
