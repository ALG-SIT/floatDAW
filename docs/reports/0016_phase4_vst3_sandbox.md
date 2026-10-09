# 0016 Phase 4 VST3 サンドボックスの報告

対象: 外部プラグインのサンドボックスの基盤と、最初の VST3 バックエンドの対応

## 状況

部分達成である。実装済みなのは、専用の `float-plugin-sandbox` クレート、`float-plugin-host` の子プロセス、Service 側の起動と停止を扱う supervisor、待機なし（wait-free）のホスト側サンドボックスゲインの橋渡し、`vst3:dev.floatdaw.sandbox-gain` のライブの `CompiledGraph` へのルーティングである。SDK を使った Steinberg VST3 のコンポーネントとコントローラの読み込みは未実装であり、完了とは扱わない。

Phase 3 はソフトウェアとしては完了しているが、実機での確認は未了である。本報告の対象外は、静的なトラック並列化と自動フリーズである。

## 実装

- `crates/float-plugin-sandbox` を追加した。
- `float-plugin-host` の子プロセスのバイナリを追加した。
- Service 側での起動、ポーリング、停止のための `SandboxSupervisor` を追加した。
- `SandboxGainChain` を追加した。アトミックなパラメータの受け渡し、固定長の遅延線、不健全時のバイパスを持つ。ホストのコールバックからプロセスをポーリングしない。
- `PluginBackendKind::Vst3` の ID `dev.floatdaw.sandbox-gain` を、ライブの `CompiledGraph` のエフェクト経路に接続した。
- `EffectInstance::set_param` を公開した。テストや呼び出し側は、コマンドバスを経由せずに、パラメータ付きのエフェクトのフィクスチャを組み立てられる。

## ADR

- ADR-0015: プラグインのインスタンスごとに1つのサンドボックスプロセスを使う。プロセス内での外部コードの実行は採らない。
- ADR-0016: 目標は、共有メモリの固定ブロックリングである。今回実装したのは、待機なしのホスト側の橋渡しの部分だけである。
- ADR-0017: Service 側でハートビートとクラッシュを検出する。RT が見るのは、アトミックな健全性の状態だけである。
- ADR-0018: 互換性の対象は、公式の Steinberg VST3 SDK 3.8 以降である。SDK のアダプタは延期している。
- ADR-0019: オフラインのサンドボックス描画は、決定的な対象に限って同期的に行う。それ以外のプレビューは劣化させる。

## 受け入れの対応表

| # | 条件 | 状態 | 根拠 |
|---|---|---|---|
| 1 | 実際の VST3 のサンプルプラグインをサンドボックスでインスタンス化し、ライブの `CompiledGraph` で音を確認する | 未達成 | ライブのグラフは `vst3:dev.floatdaw.sandbox-gain` をルーティングする。SDK を使った実際の VST3 の読み込みは未実装。 |
| 2 | 再生中にサンドボックスを SIGKILL しても xrun が起きず、ノードがバイパスされ、Degraded と健全性が表面化する | 部分達成 | `SandboxGainChain::mark_unhealthy` のバイパスをテスト済み。SIGKILL からグラフの健全性への伝播、および UI と AI への表示は未完了。 |
| 3 | VST3 の状態の blob の保存、読み込み、undo で出力が再現する | 未達成 | 内容アドレス方式の既存の blob の仕組みは利用できる。VST3 SDK の状態ストリームとの統合は未実装。 |
| 4 | プロセス間のレイテンシを PDC で補償し、位相誤差がゼロである | 部分達成 | `pdc_aligns_tracks_through_vst3_sandbox_latency_exactly` で、サンドボックスゲインのレイテンシに対するグラフの PDC を確認。実際のプロセス間の転送遅延は未計測。 |
| 5 | サンプルオフセット付きのパラメータイベントが橋渡しを通過する | 部分達成 | `sandbox_bridge_bypasses_when_unhealthy` で、橋渡しのイベントのオフセットが保持されることを確認。既存の RT イベントの列挙型は、ライブ再生でサンドボックスの `"gain"` を指定できない。 |
| 6 | ホストのコールバックは、割り当て、ロック、ファイル I/O、システムコールを行わず、リングの読み取りは待機なしである | 部分達成 | サンドボックスゲインの RT メソッドは、アトミックと固定の格納領域を使う。ワークスペースの clippy と、割り当てを検査するテストは合格。実際の共有メモリのリングは延期。 |
| 7 | オフライン描画は、サンドボックスを扱うか、Degraded と表示する | 部分達成 | `vst3_sandbox_gain_runs_in_live_compiled_graph_and_offline_matches_rt` で、決定的なサンドボックスゲインのオフラインと RT がビット単位で一致。SDK を使う一般の VST3 のオフライン方針は ADR のみ。 |
| 8 | Phase 0〜3 のテストが通り、プラグインなしのゴールデンがビット単位で一致し続ける | ソフトウェアテストでは達成 | `cargo test --workspace` が合格。既存のゴールデンとビット単位のテストを含む。Phase 3 の実機確認は本報告の範囲外。 |

## 検証

合格:

- `cargo test -p float-plugin-sandbox -- --nocapture`
- `cargo test -p float-plugin-sandbox -p float-engine vst3_sandbox -- --nocapture`
- `cargo test -p float-engine pdc_aligns_tracks_through_vst3_sandbox_latency_exactly -- --nocapture`
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cd apps/desktop && npm test`
- `cd apps/desktop && npx tsc --noEmit`
- `cd apps/desktop && npm run build`

clippy を通すため、サンドボックス以外の既存の警告を2件修正した。オートメーションの列挙型に `Default` の derive を追加したことと、CLAP アダプタの範囲ループをイテレータに置き換えたことである。

## 計測

デバイス性能は計測していない。NullBackend と合成のタイミングは実行ごとにばらつくため、デバイス性能の根拠として使わない。対象テストは、意味の正しさだけを確かめる。

## 既知の欠落

- 公式 Steinberg SDK を使う VST3 のアダプタの crate は未実装。
- 実際の VST3 のサンプルプラグインは、読み込みも処理もしていない。
- プロセス間の音声転送は、まだ真の共有メモリではない。
- 子プロセスのハートビートは、最小限の `ready` とプロセス終了の監視である。検出遅延を計測した定期的なハートビートではない。
- 停止したサンドボックスプロセスの健全性と `PreviewFidelity::Degraded` は、デスクトップの UI と API の状態へまだ伝えていない。
- サンドボックスのパラメータをサンプルオフセットのイベントでライブに操作するには、既存の RT イベントのアドレスの列挙型を、バックエンドに依存しないプラグインのパラメータ形式に広げる必要がある。
- 内容アドレス方式の blob を使う VST3 の状態の保存、読み込み、undo は、今後の作業である。
