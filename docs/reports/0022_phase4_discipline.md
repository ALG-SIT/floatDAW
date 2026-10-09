# 0022 Phase 4 規律の確定作業の報告

日付: 2026-07-07

## 概要

0021 の確定作業に続く残項目を完了した。内容は次のとおり。

- ADR-0035 の表現を、追補（amendment）で訂正した。
- MCP の 2026-07-28 版への移行は、ADR で意図的に保留した。
- SDK 依存の VST3 のテストは、明示的に要求された場合に失敗するようにした。
- 自前 CLAP のバイナリに依存するテストは、事前のビルド順序に依存しないようにした。`cargo test --workspace` の結果が、ビルドの順序で変わらない。
- `test_out.txt` を削除し、`.gitignore` に追加した。

RT のオーディオコールバックの振る舞いは、割り当て、ロック、ファイル I/O、システムコールへ変えていない。追加したランタイムの変更は、テストと、サンドボックスの子プロセスの終了を対象とする非 RT のサービス面、および既存のアトミックな PDC の状態に限られる。

## 実装の要点

### ADR-0035 の追補

`docs/adr/0035-non-zero-dynamic-latency-pdc-resolution.md` に、`Amended (2026-07-07)` を追記した。

追補の内容:

- `resolve_pdc()` は、`chain_latency` と `compensated_delay` をアトミックな store で更新するだけである。
- RT の render は `compensated_delay` をアトミックな Acquire で読み、ソースの索引を調整する。
- RT の経路でディレイラインの resize は起きない。
- フォールバックのディレイ配列は、L/R それぞれ `[AtomicU32; 4096]` である。
- サンドボックスのレイテンシは `MAX_SANDBOX_LATENCY_SAMPLES = 4096` で clamp され、固定の transport レイテンシ 128 サンプルが加えられる。

0021 報告の §6.4 と、`pdc_resolve_during_callback_path_is_allocation_free` を参照する。

既知の制限: 4096 の clamp は、既知の制限として残る。clamp を超えたことの表示は、別の作業（0023）で扱う。clamp の上限の引き上げは、将来、非 RT のグラフの再コンパイル経路で扱う。

### ADR-0037

`docs/adr/0037-mcp-2026-07-28-spec-hold.md` を追加した。

決定: MCP は 2025-11-25 の版のままとする。rmcp が 2026-07-28 版を安定してサポートし、かつ Float がセッションに依存しない Tool API の認証について別の ADR を完成させるまで、移行しない。影響範囲と監視項目を文書化した。

### SDK 依存テストの skip の扱い

`FLOAT_REQUIRE_VST3_SDK` の挙動を追加した。

- `float-vst3` は `sdk_bundle_or_skip()` を公開する。
- `float-vst3` と `float-plugin-sandbox` の SDK バンドルの探索は、このヘルパーを使う。
- `float-engine` の AGain / host の探索は、`FLOAT_REQUIRE_VST3_SDK` が設定されていると、明示的なメッセージで panic する。
- 未設定のときの挙動は、従来どおり明示的な skip として合格にする。

### 自前 CLAP のビルド順序の規律

テストの中で cdylib を自動ビルドするのではなく、明示的な skip / fail を選んだ。これにより、テストの時間と副作用を有界に保つ。

- `FLOAT_REQUIRE_SELF_CLAP=1` を設定すると、自前 CLAP の cdylib がないことが hard fail になる。
- 要求フラグがない状態で cdylib がなければ、`float-self-clap` とエンジンの CLAP ホスト統合テストは、明示的に skip する。
- エンジンのサンドボックス子プロセスのテストは、プロセス内のテスト用の mutex で直列化した。デフォルトの並列な `cargo test` で、子プロセスの時間に依存するテスト同士が干渉しなくなった。
- `sdk_again_sigkill_recovers_to_bypass_and_reports_crashed` は、`pkill -f float-plugin-host` ではなく、自分のサンドボックス子プロセスだけを kill するようにした。

### リポジトリの整理

未追跡の `test_out.txt` を削除し、`.gitignore` に `test_out.txt` を追加した。

## 検証

| コマンド | 結果 | 備考 |
| --- | --- | --- |
| `cargo test -p float-vst3 -- --nocapture` | 合格 | SDK のバンドルを検出し、AGain / ADelay / host-checker のテストを実行。 |
| `FLOAT_REQUIRE_VST3_SDK=1 cargo test -p float-vst3 -- --nocapture` | 合格 | 利用可能なバンドルがある状態で、SDK を必須とした場合。 |
| `FLOAT_REQUIRE_VST3_SDK=1 FLOAT_VST3_AGAIN_BUNDLE=/tmp/float-missing-again.vst3 cargo test -p float-vst3 tests::sdk_backed_again_state_roundtrip_reproduces_output_when_bundle_is_configured -- --exact --nocapture` | 想定どおりの失敗 | AGain のバンドルが必須であり、存在しないことを示す明示的なメッセージで失敗した。 |
| `FLOAT_VST3_AGAIN_BUNDLE=/tmp/float-missing-again.vst3 cargo test -p float-vst3 tests::sdk_backed_again_state_roundtrip_reproduces_output_when_bundle_is_configured -- --exact --nocapture` | 合格 | 要求フラグなしで、明示的な skip メッセージを出す。 |
| `cargo test -p float-plugin-sandbox --test sandbox --features vst3-child -- --nocapture` | 合格 | 9 passed。 |
| `FLOAT_REQUIRE_VST3_SDK=1 cargo test -p float-plugin-sandbox --test sandbox --features vst3-child -- --nocapture` | 合格 | 実際の SDK バンドルで 9 passed。 |
| `find target/debug target/debug/deps -maxdepth 1 \( -name 'libfloat_self_clap.dylib' -o -name 'float_self_clap.dll' -o -name 'libfloat_self_clap.so' \) -print -delete` | 合格 | ビルド順序の検証の前に、既存の自前 CLAP の cdylib の出力を削除した。 |
| `cargo test -p float-engine --test playback_phase0 -- --nocapture` | 合格 | cdylib がない状態で、エンジンの CLAP ホストのテストは明示的に skip された。 |
| `cargo test --workspace` | 合格 | cdylib を削除し、修正した後も、ワークスペースの結果は決定的。 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 合格 | 警告なし。 |
| `cargo fmt --all --check` | 合格 | 整形済み。 |
| `apps/desktop` の `npm test` | 合格 | 1 test passed。 |
| `apps/desktop` の `npx tsc -b` | 合格 | TypeScript のビルド確認。 |
| `apps/desktop` の `npm run build` | 合格 | `tsc -b && vite build` を実行。 |

注記: `apps/desktop` で `npm run tsc` を試したが、`apps/desktop/package.json` に `tsc` のスクリプトがないため失敗した。同等の `npx tsc -b` と `npm run build` は合格する。

## 受け入れの対応表

| # | 条件 | 状態 | 根拠 |
| --- | --- | --- | --- |
| 1 | ADR-0035 を、resize の訂正、アトミックな store / load の事実、事前割り当て、clamp、0023 と将来の作業の注記とともに追補する。 | 達成 | `docs/adr/0035-non-zero-dynamic-latency-pdc-resolution.md`。 |
| 2 | ADR-0037 を、2026-07-28 版の事実、保留の決定、移行条件、影響範囲、監視とともに作成する。 | 達成 | `docs/adr/0037-mcp-2026-07-28-spec-hold.md`。 |
| 3 | `FLOAT_REQUIRE_VST3_SDK=1` の3ケースの検証を記録する。 | 達成 | バンドルがある場合は合格、AGain の上書きが存在しない場合は想定どおりの失敗、要求フラグがない場合は skip で合格。 |
| 4 | クリーンな `cargo test --workspace` が決定的で、自前 CLAP のビルド順序に依存しない。 | 達成 | cdylib の出力を削除し、エンジンの cdylib 欠落時の skip を確認。最終の `cargo test --workspace` は合格。 |
| 5 | 既存のテストスイートが合格する: workspace、clippy、fmt、デスクトップの npm test / tsc / build、SDK のサンドボックス。 | 達成 | 上の検証の表。 |
| 6 | RT の不変条件が保たれ、割り当てゲートが合格する。 | 達成 | `pdc_resolve_during_callback_path_is_allocation_free`、コールバックの割り当てゲート、clippy とテストスイートが合格。 |

## 残る作業

- クランプ超過の表示（0023 の作業）。
- 必要な場合、非 RT のグラフの再コンパイルを通してサンドボックスのレイテンシの上限を引き上げる作業。
- MCP の 2026-07-28 版へ移行する前に、セッションに依存しない Tool API の認証を定める ADR。
