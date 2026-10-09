# マルチバスの実グラフと検証（2026-09-14）

対象の起点: `598c2b3`。[プラグインホストの検証条件](0089-handoff-2026-09-13.md)に記録した、インスタンスごとのバッファ配線と決定的なサンドボックスの試験を実装した。仕様は[マルチバスの契約](../tasks/0089-multibus-contract.md)による。

## 起点で見つかった欠陥

- ポート付きの send があると、compile が `UnsupportedPluginBusRouting` で失敗した。
- 1 トラックの sandbox は最初の 1 個だけを処理し、2 個目以降と後段の built-in を無視していた。
- 転送ブロックは 128 固定だったため、256 フレームの callback では後半の 128 フレームが無音になった。
- gain テスト tenant は typed バスへ出力せず、バス API 経由では常に無音だった。
- resampler は 256 フレーム固定で呼ばれるため、512 バッファでは sandbox の 2 回目のブロックが毎回未準備になった。

## 実装

| コミット | 内容 |
|---|---|
| `c144efc` | 容量 1024、ブロック毎の frame count、`SandboxBusBlock`、決定的な multibus tenant |
| `bbb5e64` | エンジン所有の atomic バッファ API（スライス版と検証・計数を共有） |
| `99ba003` | gain tenant の main バスのミラー |
| `2975e37` | ステージ実行、全トラックの DAG、ポートの route、route の PDC、degrade の警告 |
| `90e2aab` | sandbox を最大容量で準備し、FIFO だけ device buffer に合わせる。audio host の配線 |
| `ebc400e` | バイパス中のインスタンスのバスタップをゼロ化 |
| `267b90a` | resampler を 1 デバイスコールバックにつき 1 回呼ぶように修正 |

PDC は当初の契約（負の route 遅延は 0 とし、警告を出す）を撤回した。キック → ベースのコンプ sidechain のような典型例で 1 ブロックずれるためである。route の送り元トラックの出力側の遅延で揃える改訂版を、契約 §2 に記載した。

## 検証（すべて worktree で実行。共有の `CARGO_TARGET_DIR=target/wt-0089`）

- `cargo fmt --all -- --check`: 成功。`cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- `cargo test --workspace --no-fail-fast`: 90 バイナリ、554 passed / 0 failed（`ebc400e` 時点）。
  その後の `267b90a` では、float-desktop の 101 passed / 0 failed と、desktop の clippy 成功を再確認した。
  初回の実行で float-tools の 1 件が失敗したのは、worktree に `training_venv` と `target/debug/ml-worker` がない環境要因によるものだった。本体の venv と target を symlink（`info/exclude` で除外）して解消した。
- `multibus_graph_0089`: 13 passed。直列チェーン、128 / 64 / 100+28 / 256 混在のビット一致（無音でない式ベースの期待値）、PDC の整列、aux → sidechain（遅延 256）、pre / post fader、degrade の警告、ポート route 経由のサイクル、service の一致、無確保、バッファの変更。
- `float-plugin-sandbox`: 22 passed。gain tenant のバス出力の回帰テストは、修正を外すと失敗することを確認した。
- ゴールデン WAV `golden_render_0082`: 成功。Miri の `shared_cell_miri_smoke`: 成功。
- 実 SDK の VST3 は、bundle パスを明示して 6/6 と報告された。本体では未再実行。

## レビューで出た事項と判断

読み取り専用の独立レビューで、次の 3 点が指摘された。

1. 未準備のときに dry を流すのは契約違反という指摘 → 意図した設計である。従来の不健康時の素通しを、遅延を揃えて維持する。契約に明記した。
2. バイパスの再有効化で古い出力が出るという指摘 → 計数は崩れない。built-in のバイパスと同じ意味論として契約に明記した。
3. resampler の複数回呼び出し → 実在する問題。`267b90a` で修正し、回帰テストを追加した。

テスト草案には、次の問題があった。aux → sidechain の期待値の誤り、不正なサイクル構成、`cfg` による既定の無効化、現状のコードでも通る exactly-once テスト、無音同士の一致。いずれも修正した。

## 未完・既知の制限

- バイパス切替中のバスタップの残留の修正（`ebc400e`）は、RT の再生でしか起きず、回帰テストがない。
- 外部インスタンスより後段の built-in は、UI からの即時のパラメーター変更がブロック単位で反映される（オートメーションはサンプル単位）。
- CLAP と他のバックエンドの混在チェーンは、従来どおり非対応である。
- Bus のチェーンのレイテンシが共通出力の lag を超える既存の制約は未解決である。Bus 経由で解けない route は `plugin_bus_route_latency_uncompensated` となる。
- in-process fallback（host 不在）の gain tenant は、容量 128 のままである。
- ハンドオフ §7 の手順 4 以降は未実施である。内容は、実バックエンドと floatui によるバス選択、製品ビルドでの AU / VST3 固有の GUI、実機のマトリクス、release 性能の before / after、フロントエンドの gate、ネイティブ E2E、agent_accept、degrade matrix、PR と Actions。
- `codex/multibus-sandbox-0089` と `codex/multibus-tests-0089` は本ブランチに取り込み済み（tests は手動でコピーした）。旧 `codex/multibus-runtime`（`41abff6`）と native-editors の WIP は不要になった。削除の可否は、ユーザーの判断待ちである。
