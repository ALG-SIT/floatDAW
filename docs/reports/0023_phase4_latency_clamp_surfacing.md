# 報告書: 0023 sandbox latency clamp 超過の検知と surfacing (engine → Tool API → desktop)

## 1. 概要と作業結果

本タスクでは、sandbox 子プロセスのプラグインが補償上限値 `MAX_SANDBOX_LATENCY_SAMPLES = 4096` を超える遅延（latency）を報告した場合に、その値を clamp して音声処理を継続する一方、**clamp が発生している事実と生の latency 値を検知し、ホストエンジン、Tool API、およびデスクトップUIへ伝達して可視化（surfacing）する仕組み**を実装しました。

主要な実装事項は以下の通りです：
- **共有メモリの拡張**: 従来の health / heartbeat 領域と同様、ロックフリーでリアルタイム安全（alloc/lock/syscallフリー）なアトミック領域に `LATENCY_CLAMPED` (52 バイト目) および `RAW_LATENCY_SAMPLES` (56 バイト目) スロットを追加。
- **超過・動的遷移検知**: 子プロセスの起動時、および `restartComponent(kLatencyChanged)` による動的遅延変更時に、超過判定を行いクランプ状態と生遅延サンプル数を共有メモリに反映。
- **直交する警告フィールドの設計 (ADR-0038)**: 動作状態（`PluginHealth::Available`）を維持したまま、クランプ情報を警告情報として直交して追加。
- **Tool API の構造化**: AI が把握できる `PreviewFidelity::Degraded` への `plugin_latency_clamped` 警告コードの追加。
- **デスクトップ UI 表示**: `PluginHealthIndicator` を切り出し、警告状態を警告色（オレンジ）および実遅延値付きでレンダリング。

---

## 2. 設計判断 (ADR-0038)

クランプ警告情報の表現にあたり、`PluginHealth` enum に新 variant (例: `LatencyClamped`) を追加するのではなく、直交するフィールド `latency_clamped: bool` と `raw_latency: u32` を追加する設計（ADR-0038）を採用しました。

- **理由**:
  1. クランプ状態においてもプラグイン自体は正常に動作し、音を出力し続けています。
  2. 主要な生命状態としての `Available` 判定を壊すと、ホスト側のクラッシュ自動復旧シーケンスやバイパス処理が誤動作する危険性がありました。
  3. 直交する警告フィールドにすることで、生命状態と警告状態を分離し、既存の堅牢な復旧シーケンスを維持しながら警告情報を追加できます。

---

## 3. 実装構成

### sandbox層 (`float-plugin-sandbox`)
- [lib.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-plugin-sandbox/src/lib.rs):
  - アトミックオフセット定数 `LATENCY_CLAMPED`, `RAW_LATENCY_SAMPLES` の定義。
  - `SandboxTransport` 内でのゲッター `latency_clamped()`, `raw_latency_samples()`。
  - `initialize`, `spawn_vst3_again`, および `run_vst3_audio_child` における遅延書き込み処理の追加。
  - `SandboxGainChain` に `is_latency_clamped()`, `raw_latency_samples()` を公開。

### engine/service層 (`float-engine`)
- [graph.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/graph.rs):
  - `PluginHealthSnapshot` 構造体に `latency_clamped` / `raw_latency` フィールドを追加。
  - `Graph::plugin_health()` にて各 sandbox gain インスタンスから値をポーリングしスナップショットに充填。

### Tool API層 (`float-tools`)
- [api.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools/src/api.rs):
  - `PluginHealthView` 構造体に `latency_clamped` / `raw_latency` フィールドを追加。
  - `plugin_health_views` でのスナップショットからのマッピング。
  - `preview_fidelity_with_health` 内で、クランプ検知時に `PreviewWarning` (コード `"plugin_latency_clamped"`) を追加してプレビューを `Degraded` と判定。

### desktop層 (`apps/desktop`)
- [types.ts](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/types.ts):
  - `PluginHealthView` 型定義に `latency_clamped` / `raw_latency` を追加。
- [App.tsx](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/App.tsx):
  - `PluginHealthIndicator` という純粋な React プレゼンテーションコンポーネントを切り出し。
  - クランプ状態にあるとき、警告カラーを追加しつつ、`Available · running (Warning: 報告 latency ○○ samples / 補償上限 4096 samples)` をレンダリング。
- [styles.css](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/styles.css):
  - `.plugin-health.clamped` スタイルを追加（警告色 `#ffb703`）。
- [App.test.tsx](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/App.test.tsx) [NEW]:
  - `PluginHealthIndicator` のレンダリングおよび表示分岐を同期的にテストする Vitest を追加。

---

## 4. 受け入れマトリクス

| # | 要求された受け入れ条件 | 状態 | 備考 / 実証手段 |
|---|---|---|---|
| 1 | 4096 超の latency 報告で clamp フラグ + 生 latency 値がホスト snapshot に現れる | 達成 | `tests/sandbox.rs` の `vst3_latency_clamp_surfacing` にて実証。 |
| 2 | 動的遷移(超過↔非構造)にフラグが追従する | 達成 | 同テスト内において、超過状態 (0.5) -> 通常状態 (0.0) 遷移時のクランプ解除を確認。 |
| 3 | health の既存 semantics が不変で「動作中 + warning」が表現され、ADR-0038 に記録されている | 達成 | `docs/adr/0038-latency-clamp-warning-representation.md` に設計意図を記録。 |
| 4 | Tool API overview と PreviewFidelity に clamp が構造化データとして現れる | 達成 | `api.rs` 末尾のテストモジュールにて検証。 |
| 5 | desktop health カードに warning 表示 (実値込み) が入り、Vitest で分岐検証済み | 達成 | `apps/desktop/src/App.test.tsx` を追加し、分岐パターンとテキスト検証がパス。 |
| 6 | allocation-gated テストで clamp 経路の violation 0 | 達成 | `playback_phase0.rs` に `pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free` を追加し、アロケーション回数が 0 回であることを検証。 |
| 7 | 既存テスト全緑: `cargo test --workspace` / clippy / fmt / `apps/desktop` npm test, tsc, build / VST3 SDK 実走 | 達成 | すべてのチェックとビルドが正常終了。 |
| 8 | RT 不変条件維持 | 達成 | allocation-gated テスト、clippy および atomic 経由のみの変更により検証。 |

---

## 5. 検証コマンドと結果

### A. Sandbox 統合テスト
```bash
FLOAT_REQUIRE_VST3_SDK=1 cargo test -p float-plugin-sandbox --test sandbox
```
*出力結果:*
```
running 10 tests
...
test vst3_latency_clamp_surfacing ... ok
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.24s
```

### B. Allocation-gated テスト
```bash
cargo test -p float-engine --test playback_phase0 pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free
```
*出力結果:*
```
running 1 test
test pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 31 filtered out; finished in 0.02s
```

### C. Tool API テスト
```bash
cargo test -p float-tools
```
*出力結果:*
```
running 4 tests
test api::tests::test_plugin_health_views_mapping ... ok
test api::tests::test_preview_fidelity_with_health_clamped ... ok
...
test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s
```

### D. Desktop Vitest
```bash
npm test
```
*出力結果:*
```
✓ src/state.test.ts (1 test) 2ms
✓ src/App.test.tsx (3 tests) 4ms

Test Files  2 passed (2)
     Tests  4 passed (4)
```

### E. Desktop Build & Typecheck
```bash
npm run build
```
*出力結果:*
```
vite v8.0.16 building client environment for production...
✓ built in 107ms
```

### F. Rust Code Checks (clippy & fmt)
```bash
cargo clippy --all-targets -- -D warnings
cargo fmt -- --check
```
*出力結果:* (双方エラーなく正常終了)

---

## 6. 変更ファイル一覧

- **[M]** [crates/float-plugin-sandbox/src/lib.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-plugin-sandbox/src/lib.rs): 共有メモリ拡張、超過検出、ホストゲッター
- **[M]** [crates/float-plugin-sandbox/tests/sandbox.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-plugin-sandbox/tests/sandbox.rs): 統合テスト `vst3_latency_clamp_surfacing` 追加
- **[M]** [crates/float-engine/src/graph.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/graph.rs): `PluginHealthSnapshot` へのフィールド追加および mapping
- **[M]** [crates/float-engine/tests/playback_phase0.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/tests/playback_phase0.rs): `pdc_resolve_with_clamped_sandbox_plugin_is_allocation_free` テスト追加
- **[M]** [crates/float-tools/src/api.rs](file:///Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools/src/api.rs): `PluginHealthView` フィールド追加、マッピングテストおよび `PreviewFidelity` 警告追加
- **[M]** [apps/desktop/src/types.ts](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/types.ts): 型定義更新
- **[M]** [apps/desktop/src/App.tsx](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/App.tsx): `PluginHealthIndicator` の切り出しと警告表示レンダリング
- **[M]** [apps/desktop/src/styles.css](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/styles.css): `.plugin-health.clamped` スタイル追加
- **[N]** [apps/desktop/src/App.test.tsx](file:///Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/App.test.tsx): Vitest自動テストの新規追加
- **[N]** [docs/adr/0038-latency-clamp-warning-representation.md](file:///Volumes/FastSSD02/dev/floatAIDAW/docs/adr/0038-latency-clamp-warning-representation.md): ADR-0038 の作成

---

## 7. 残課題

- **補償上限の動的引き上げ**:
  - 本タスクの範囲外とした「graph再コンパイル経由での delayline 再確保による 4096 サンプル制限自体の解消」は、将来の設計変更タスクとして持ち越します。
