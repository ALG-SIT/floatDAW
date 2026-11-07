# 外部Batchの予算とWindows ACP子プロセス

## 変更

外部Tool APIのBatch既定値を64から4,096へ引き上げた。CommandBusは引き続きコマンド数と影響するエンティティ数を検査し、全件成功か全件失敗で適用する。呼び出し側の明示的なCommandPolicy、権限、revision検査、破壊的変更の一回限りの承認を維持する。履歴予算の既定値は独立した4,096件のままとする。

Agent向けのBatch schema、操作説明、制作skill、現行ADRとACPガイドを合わせた。ブランチの累積64コマンド、トラックプリセットの64コマンド、ACPチャネルの容量64は、それぞれ専用の上限として維持する。Agent APIのJSON引数上限512 KiBも維持するため、4,096件以内でも内容によって拒否される。製品版と独立したTool API／MCP／schemaの版は変更しない。

Windowsの通常ACPアダプターと終了処理の`taskkill`に、既存の子プロセスと同じ`CREATE_NO_WINDOW`（`0x0800_0000`）を適用した。ConPTYログインの実装は変更していない。

## 検証

macOS arm64、rustc 1.97.0で実行した。Cargoはすべて`CARGO_INCREMENTAL=0`、`-j 4`、専用worktree内の`target-batch-acp`を指定した。desktop全体はビルドしていない。

| 実行 | 終了値・結果 |
| --- | --- |
| `cargo test -j 4 -p float-core` | 0、166件成功 |
| `cargo test -j 4 -p float-tools --test shared_production_contract --test tool_api` | 0、16件＋46件成功、性能probe 1件ignored |
| `cargo test -j 4 -p float-tools --lib -- --skip templates::tests::factory_demos_build_offline_and_render_every_section --skip templates::tests::factory_demo_instances_never_share_project_track_or_clip_ids` | 0、69件成功、2件除外 |
| `cargo fmt --all -- --check` | 0 |
| `cargo clippy -j 4 -p float-core -p float-tools --all-targets -- -D warnings` | 0 |
| `clippy-driver --edition 2024 --test apps/desktop/src-tauri/tests/acp_process_policy.rs -D warnings -o target-batch-acp/acp-process-clippy-tests` | 0 |
| `target-batch-acp/acp-process-clippy-tests` | 0、macOSの2件成功 |

共通Agent JSON入口で65件と4,096件を受理すること、4,097件の拒否、4,096件目が不正な場合の全件取り消し、古いrevisionの拒否、project・revision・履歴の保持、4,096件のUndo／Redoを確認した。ReadOnly／ProposeOnlyでは4,096件の実行を拒否する。既存の破壊的承認テストを66件のBatchへ拡張し、承認前の状態保持、正確な一回限りの適用、古いrevisionの承認拒否を確認した。Coreの明示的64件制限も履歴予算4,096件から独立して機能する。

ACPの軽量テストは、本番の2か所が共通ポリシーを呼ぶことと、Unixで引数・パイプ入出力が維持されることを検査する。Windows条件付きテストはPowerShell子プロセスの`GetConsoleWindow()`が0となり、パイプ経由で結果を返すことを検査する。Windowsでのコンパイル・実行、通常接続・切断時の画面表示、ConPTYログインの実機確認はCoordinatorのWindows検証に残る。

## release性能

変更前の既定64件と変更後の既定4,096件を、同一の64コマンドfixtureで比較した。fixtureは48 kHzの空プロジェクトへMIDIトラックを一つ作り、muteを交互に変更する。各標本に新しいEngineServiceThreadとプロジェクトを作り、Batch生成後の`execute_commands_at_revision`だけを計時する。各条件でプロセスを5回起動し、各プロセス20標本、計100標本を採った。RSSは`/usr/bin/time -l`によるテストプロセス全体の最大値である。

| 既定予算／fixture | latency中央値 | 最小〜最大 | 最大RSSの5回中央値 |
| --- | --- | --- | --- |
| 変更前64／64コマンド | 38 µs | 30〜281 µs | 18.953125 MiB |
| 変更後4,096／64コマンド | 39 µs | 32〜66 µs | 23 MiB |
| 変更後4,096／4,096コマンド | 1,705 µs | 1,550〜2,492 µs | 39.8125 MiB |

同一fixtureの中央値は38から39 µsだった。RSSにはプロセス起動・ライブラリ・fixture全体が含まれ、測定間のばらつきもあるため、予算変更だけによる増加量とは扱わない。4,096件の結果は新しい上限の追加測定であり、変更前との同条件比較は64件の行同士で行う。プラグインや大規模プロジェクト、JSON転送、GUI、実音声の性能はこのfixtureの範囲外とする。

## 保存した失敗

- Batch既定値の回帰テストは変更前に終了101（実値64、期待4,096）。65件の外部Batchも変更前に終了101で拒否された。
- ACPモジュール自体を直接`rustc --test`した初回は終了1、`pub(super)`がcrate rootで使えないE0433。モジュールを読む軽量テスト入口を追加し、次の実行は未接続の呼び出しを検出して終了101、その後に本番2か所を接続した。
- 初回のcore/tools実行は終了101。新テストの`AgentToolDescription.name`を実際のフィールド`method`へ修正した。
- 次のcore/tools全体実行は、既存factory demoレンダリング中にツールの420秒タイムアウト。正常終了のexitは取得できなかった。後のプロセス確認では当該Cargo／子テストは終了しており、再実行は上表の対象範囲へ絞った。
- tools対象テストの初回は終了101。システムPythonに`onnxruntime`がなく、既存モデルfixture生成が失敗した。既存training環境で`onnxruntime`と`numpy`を実際にimportし、その`bin`を当該コマンドのPATHへ明示して再実行した結果は終了0。パッケージの導入は行っていない。

生ログ、各終了値、5回ずつの性能測定、集計JSONは外部証拠ディレクトリ`/Users/maluyuu/hermes-migration-20261029/data/projects/float-daw/improvements-20261107/batch-acp`に保存した。workspace全体のテスト／Clippyとdesktop全体のビルドは、この限定作業では実行していない。
