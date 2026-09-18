# 0089 マルチバス実グラフ: 進捗と引き継ぎ（2026-09-14）

[0089 引き継ぎ](0089-handoff-2026-09-13.md) §7 の手順2・3 と、手順7の前提となるバッファ配線を実装した。
ブランチ `codex/multibus-engine-0089`（起点 `598c2b3`、worktree `floatAIDAW-worktrees/multibus-engine`）。
push、PR、Actions は未実施。仕様は [0089 multibus 契約](../tasks/0089-multibus-contract.md)。

## 起点で見つけた欠陥

- ポート付き send があると compile が `UnsupportedPluginBusRouting` で失敗した。
- 1トラックの sandbox は最初の1個だけ処理され、2個目以降と後段の built-in は無視された。
- 転送ブロックは 128 固定で、256 フレームの callback では後半 128 フレームが無音だった。
- gain テスト tenant が typed バス出力に書かず、バス API 経由では常に無音だった。
- resampler が 256 フレーム固定で呼ぶため、512 バッファでは sandbox の2回目のブロックが毎回未準備になった。

## 実装

| コミット | 内容 | 担当 |
|---|---|---|
| `c144efc` | 容量 1024、ブロック毎の frame count、`SandboxBusBlock`、決定的 multibus tenant | Codex GPT-5.6-Luna（レビュー後採用） |
| `bbb5e64` | エンジン所有 atomic バッファ API（スライス版と検証・計数を共有） | オーケストレーター |
| `99ba003` | gain tenant の main バスミラー | オーケストレーター |
| `2975e37` | ステージ実行、全トラック DAG、ポート route、route PDC、degrade 警告 | オーケストレーター（テスト草案は Antigravity Gemini 3.8 Flash） |
| `90e2aab` | sandbox を最大容量で準備し FIFO だけ device buffer に合わせる、audio host 配線 | オーケストレーター |
| `ebc400e` | バイパス中インスタンスのバスタップをゼロ化 | オーケストレーター |
| `267b90a` | resampler を1デバイスコールバック1回に | オーケストレーター（Luna 独立レビュー指摘） |

PDC は当初契約（負の route 遅延は 0 と警告）を撤回した。キック → ベースのコンプ sidechain のような
典型例で1ブロックずれるため。route 送り元トラックの出力側遅延で揃える改訂版を契約 §2 に記載。

## 検証（すべて worktree で実行、共有 `CARGO_TARGET_DIR=target/wt-0089`）

- `cargo fmt --all -- --check`: 成功。`cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- `cargo test --workspace --no-fail-fast`: 90 バイナリ、554 passed / 0 failed（`ebc400e` 時点）。
  その後の `267b90a` では float-desktop 101 passed / 0 failed、desktop clippy 成功を再確認。
  初回実行の float-tools 1件失敗は worktree に `training_venv` と `target/debug/ml-worker` が無い環境要因。
  本体の venv と target を symlink（`info/exclude` で除外）して解消。
- `multibus_graph_0089`: 13 passed。直列チェーン、128/64/100+28/256 混在のビット一致（非無音の式ベース期待値）、
  PDC 整列、aux→sidechain（遅延 256）、pre/post fader、degrade 警告、ポート route 経由のサイクル、
  service 一致、無確保、バッファ変更。
- `float-plugin-sandbox`: 22 passed（gain tenant のバス出力回帰テストは修正を外すと失敗することを確認）。
- ゴールデン WAV `golden_render_0082`: 成功。Miri `shared_cell_miri_smoke`: 成功。
- 実 SDK VST3 は Luna が bundle パス明示で 6/6 と報告。私自身は未再実行。

## レビューで出た事項と判断

Codex GPT-5.6-Luna の読み取り専用レビュー（別系統モデル）:

1. 未準備時に dry を流すのは契約違反という指摘 → 意図した設計（従来の不健康時素通しを遅延を揃えて維持）。契約に明記。
2. バイパス再有効化で古い出力が出る → 計数は崩れない。built-in のバイパスと同じ意味論として契約に明記。
3. resampler の複数回呼び出し → 実在。`267b90a` で修正、回帰テスト追加。

Gemini のテスト草案は aux→sidechain の期待値誤り、不正なサイクル構成、`cfg` による既定無効化、
現状コードでも通る exactly-once テスト、無音同士の一致という問題があり、オーケストレーターが修正した。

## 未完・既知の制限

- バイパス切替中のバスタップ残留修正（`ebc400e`）は RT 再生でしか起きず、回帰テストが無い。
- 外部インスタンスより後段の built-in は、UI からの即時パラメーター変更がブロック単位で反映される（オートメーションはサンプル単位）。
- CLAP と他バックエンドの混在チェーンは従来どおり非対応。
- Bus のチェーンレイテンシが共通出力 lag を超える既存制約は未解決。Bus 経由で解けない route は `plugin_bus_route_latency_uncompensated`。
- in-process fallback（host 不在）の gain tenant は容量 128 のまま。
- ハンドオフ §7 の手順4以降（実バックエンド + floatui のバス選択、製品ビルドでの AU/VST3 固有 GUI、実機マトリクス、
  release 性能 before/after、フロントエンドゲート、native E2E、agent_accept、degrade matrix、PR/Actions）は未実施。
- `codex/multibus-sandbox-0089` と `codex/multibus-tests-0089` は本ブランチに取り込み済み（tests は手動コピー）。
  旧 `codex/multibus-runtime`（41abff6）と native-editors WIP は不要になった。削除はユーザー判断待ち。
