# basedrop 採用ゲート PoC レポート

- 日付: 2026-06-11
- 範囲: Float DAW Phase 0 の RT メモリ採用ゲート
- 結果: 合格
- プラットフォーム: Apple Silicon（`arm64`）、macOS 27.0 build 26A5353q
- 安定版ツールチェーン: Rust/Cargo 1.90.0
- Miri 用ツールチェーン: Rust 1.98.0-nightly（2026-06-10）、Miri 0.1.0

## ゲートの結果

| 基準 | 結果 | 根拠 |
| --- | --- | --- |
| 1. グラフ差し替えの負荷試験 10,000回 | 合格 | RT 処理の継続中に全10,000世代を観測した。10,001 個の processor を生成し、Collector の後に10,001 件の Drop を確認した。クラッシュ、リーク、順序の assert 違反はない |
| 2. RT ループのメモリ確保・解放がゼロ | 合格 | `assert_no_alloc` の thread-local guard で、`SharedCell::get`、グラフ処理、`Shared` の drop、計測記録を囲んだ。debug と release の両方で違反は0件 |
| 3. Miri による検査 | 合格 | `SharedCell`/`Shared` と2スレッドの差し替えを含む、32回に縮小したテストが完走した。Miri のエラーはない |
| 4. 用途の限定 | 合格 | `SharedCell` は現在のグラフの「RT 読み取り／Service 差し替え」の1箇所だけで使う。PoC に FIFO 転送は存在せず、`rtrb` も不要なため追加していない |

採用ゲートは合格と判定する。現時点で epoch 方式へ移行する根拠はない。

## PoC の構成

PoC は製品 API に含めず、`crates/float-engine/tests/` の integration test として実装した。

- 固定128サンプルのスタックバッファを処理する、専用の擬似 RT スレッド。
- `Vec<CompiledNode>` 内の Plugin ノードが `Shared<RtPluginProcessor>` を直接保持する。
- グラフと processor を構築し、`SharedCell::replace` を実行するのは Service スレッドだけである。
- 各世代を RT 側が処理し、ローカルの `Shared` を drop した後に、Service 側が retire を開始する。
- `RetirePlan` が旧グラフ、旧 processor の参照、control を追跡する。
- Collector が graph と processor の Drop マーカーを確認した後にだけ、control を deactivate して drop する。
- graph、processor、control の Drop を行うスレッドが Service スレッドであることも assert する。

通常の CI は256回の差し替えを実行する。10,000回版は ignored テストとして明示的に実行する。Miri のジョブは32回の差し替えだけを実行する。

## 計測

### 全件ゲート、release

```text
swaps:                         10,000
processors created/dropped:   10,001 / 10,001
total elapsed:                12.621 ms
RT changed-block duration:    median 250 ns / p99 500 ns / max 12,416 ns
Collector delay (swap count): median 7 / p99 15 / max 15
Collector delay (time):       median 8 us / p99 30 us / max 54 us
allocation violations:        0
```

### 全件ゲート、debug

```text
swaps:                         10,000
processors created/dropped:   10,001 / 10,001
total elapsed:                61.837 ms
RT changed-block duration:    median 2,583 ns / p99 3,583 ns / max 16,375 ns
Collector delay (swap count): median 7 / p99 15 / max 15
Collector delay (time):       median 46 us / p99 116 us / max 154 us
allocation violations:        0
```

RT の所要時間は、新しいグラフ世代を観測した1ループを計測したものである。`SharedCell::get`、128サンプルのダミーグラフの走査、RT 側の `Shared` の解放を含む。Collector は16回の差し替えごとに呼び出すため、この PoC では遅延は最大15回の差し替え分に収まる。値は CPU に固定していない試験スレッドでの参考計測であり、オーディオの締切を保証するものではない。

## Miri の結果

実行コマンド:

```text
cargo +nightly miri test -p float-engine --test basedrop_adoption_gate \
  shared_cell_miri_smoke -- --exact --nocapture
```

検査した範囲:

- Service 側のグラフ差し替え32回
- RT 側の同時実行による `SharedCell::get`
- RT 側の `Shared` の clone と drop
- Collector による回収
- graph、processor、control の retire の順序
- Collector の `try_cleanup`

関連する出力:

```text
running 1 test
test shared_cell_miri_smoke ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out
```

Miri の診断やエラーのテキストは出力されなかった。実行時間は約11.45秒。メモリ確保のフックは `cfg(miri)` の下で無効化している。基準2は、実際のグローバルアロケータを使って別に検証しているためである。Miri は basedrop の並行処理と retire の経路をすべて実行する。

## unsafe の棚卸し

PoC 自身のコードには、`unsafe` のブロックも `unsafe impl` もない。`float-engine/src/lib.rs` は引き続き `#![forbid(unsafe_code)]` を指定する。

2つのゲート用依存クレートが間接的に使う unsafe:

| 場所 | 理由 |
| --- | --- |
| `basedrop` 0.1.3 の内部 | 生のコレクタのノード、アトミックなポインタの公開、遅延した `Box::from_raw`、ハンドルと共有ポインタに対する `Send`/`Sync` の実装 |
| `assert_no_alloc` 1.1.2 の内部 | `GlobalAlloc` を実装し、生のメモリ確保と解放を `System` に委譲する |

PoC は `assert_no_alloc::AllocDisabler` を integration test のグローバルアロケータとして登録するだけで、独自のアロケータは実装していない。

## 依存関係

`crates/float-engine` の dev-dependencies にのみ追加した。

```toml
basedrop = "=0.1.3"
assert_no_alloc = {
    version = "1.1.2",
    default-features = false,
    features = ["warn_debug", "warn_release"],
}
```

`Cargo.lock` には `basedrop` 0.1.3 と `assert_no_alloc` 1.1.2 が記録されている。`float-engine` に実行時（製品）の依存関係は追加しておらず、`float-core` も変更していない。

## フォールバックの推奨

推奨: 移行しない。epoch 方式の設計は待機状態で保持する。

`docs/rt-memory-fallback.md` には、必要な `RetiredGraphQueue + epoch` の代替案が書かれている。移行には、PoC の作成に2〜4エンジニアリング日、安全性の検証に2〜3日を見込む。Float DAW が生ポインタと epoch の正しさを自ら保持することになるため、長期的なリスクは高くなる。

次の場合に basedrop を再評価する。

- 負荷、メモリ確保、Miri、sanitizer、または対象プラットフォームのテストが失敗する。
- Rust の更新により、basedrop のメモリオーダリングやポインタのモデルに問題が出る。
- 未解決の soundness や移植性の問題があり、かつ依存クレートの保守が止まる。
- 複数の RT 読み取り側、重なり合うコールバック、コールバックの外へのグラフ参照の受け渡しが必要になる。
- Collector のキューの増加や、回収までの遅延が実運用で無制限に伸びる。

## 実行したコマンドと出力の要約

```text
cargo test -p float-engine --test basedrop_adoption_gate \
  graph_swap_stress_ci -- --exact --nocapture
  256 passed; allocation violations 0

cargo test -p float-engine --test basedrop_adoption_gate \
  graph_swap_stress_full_10000 -- --ignored --exact --nocapture
  debug: 10,000 passed in 61.837 ms; allocation violations 0

cargo test --release -p float-engine --test basedrop_adoption_gate \
  graph_swap_stress_full_10000 -- --ignored --exact --nocapture
  release: 10,000 passed in 12.621 ms; allocation violations 0

cargo +nightly miri test -p float-engine --test basedrop_adoption_gate \
  shared_cell_miri_smoke -- --exact --nocapture
  1 passed; no Miri diagnostics

cargo test --workspace --locked
  workspace passed; float-engine gate tests 2 passed, full test 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  completed with 0 warnings
```

GitHub Actions のワークフローは、安定版でフォーマット、Clippy、ワークスペースのテストを実行する。加えて、`shared_cell_miri_smoke` を対象に、nightly の Miri ジョブを別に実行する。
