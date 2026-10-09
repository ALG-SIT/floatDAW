# ステータス

部分達成。Phase 4 のオフラインのデノイズと音源分離の IPC 経路は `float-ml` と `ml-worker` に実装し、対象を絞ったテストは合格した。workspace の build、fmt、clippy は合格する。workspace の全体のテストは、既存かつ範囲外の `float-engine` の再生テスト2件の失敗でブロックされている。

# 受け入れマトリクス

| ID | 受け入れ条件 | 状態 | 根拠 |
| --- | --- | --- | --- |
| 1 | デノイズジョブの IPC 往復で、処理済みの音声が返る | 合格 | `denoise_job_round_trips_over_ipc_and_returns_audio` |
| 2 | 音源分離ジョブの IPC 往復で、複数のステムが返る | 合格 | `separation_job_round_trips_over_ipc_and_returns_two_stems_from_wav` |
| 3 | worker が不在またはクラッシュしてもホストは壊れず、縮退が維持される | 合格 | `offline_jobs_degrade_when_worker_is_unavailable`、既存の `crash_restarts_then_permanently_degrades_without_panic` |
| 4 | 0026〜0027 のライフサイクルの回帰が維持される | `float-ml` / `ml-worker` は合格。workspace のテストは範囲外のためブロック | 既存の supervisor のテストは、`TMPDIR=/private/tmp cargo test -p float-ml -p float-ml-worker` で引き続き合格する |
| 5 | RT の不変条件は未変更 | 合格 | 変更したのは `crates/float-ml`、`apps/ml-worker`、本報告書だけ。`float-ml` は `float-engine` に依存しないまま |
| 6 | 変更範囲の制限 | 部分達成 | コードの変更は `crates/float-ml` と `apps/ml-worker` に限る。本報告書は、タスクの要求により `docs/reports` に追加した |
| 7 | `cargo build/test/clippy/fmt --workspace` | 部分達成 | `cargo fmt --check`、`cargo build --workspace`、`cargo clippy --workspace --all-targets -- -D warnings` は合格。`cargo test --workspace` は、下記の範囲外の `float-engine` のテストで失敗する |

# 追加・変更ファイル

| ファイル | 変更内容 |
| --- | --- |
| `crates/float-ml/src/lib.rs` | オフラインの音声 IPC の型、デノイズと分離のジョブ、出力、worker のリクエストとレスポンスのバリアント、supervisor のメソッドを追加 |
| `apps/ml-worker/src/main.rs` | PCM / WAV の音声読み込み、決定的なデノイズ、決定的な2ステムの分離、worker へのディスパッチを追加 |
| `apps/ml-worker/tests/supervisor.rs` | デノイズの往復、デノイズの決定性、分離の往復とステム数、worker が利用できない場合の縮退のテストを追加 |
| `docs/reports/0033_phase4_source_separation_denoise.md` | 本報告書 |

# 軽量な手法

デノイズは `DenoiseMethod::ClassicalNoiseGate` を使う。ブロックごとの RMS による決定的なノイズフロアの推定と、低レベルのフレームの減衰で構成する。意図的に古典的な DSP の仮実装であり、製品品質のデノイザではない。

音源分離は `SeparationMethod::MidSideTwoStem` を使う。ステレオの mid / side 分割により、`vocal` と `accompaniment` の2つのステムに分ける。モノラル入力では、入力を `vocal` として返し、無音を `accompaniment` として返す。

両方の手法は、既存の長さプレフィックス付き JSON の IPC 経路を通じて、`ml-worker` の内部だけで動く。`unsafe` は追加していない。

# 検証

合格:

- `cargo fmt --check`
- `TMPDIR=/private/tmp cargo build --workspace`
- `TMPDIR=/private/tmp cargo clippy --workspace --all-targets -- -D warnings`
- `TMPDIR=/private/tmp cargo test -p float-ml -p float-ml-worker`

対象を絞ったテストの結果:

- `float-ml`：3 passed
- `float-ml-worker` の結合テスト：13 passed

workspace のテストのブロッカー（未解決）:

- `TMPDIR=/private/tmp cargo test --workspace` は、`crates/float-engine/tests/playback_phase0.rs` で失敗した。
- 失敗したテスト: `pdc_aligns_tracks_through_sandbox_gain_test_latency_exactly`、`sandbox_gain_test_runs_in_live_compiled_graph_and_offline_matches_rt`
- これらのファイルとクレートは、タスク0033で編集を許可された範囲の外である。

# 既知の限界と未実施の項目

- Demucs などの重いモデルは統合していない。
- デノイズと音源分離用の ONNX フィクスチャは追加していない。
- 音源分離の品質は、ルーティングを確かめる水準にとどまる。mid / side の分割は、実世界の音源分離として頑健ではない。
- デノイズの品質も、ルーティングを確かめる水準にとどまる。ゲートは、小さい音量の必要な素材も減衰させうる。
- 製品 API への公開は、意図的に追加していない。

# 引き継ぎ

今後の作業では、次のように進める。
- モデルを使う `DenoiseMethod` / `SeparationMethod` のバリアントを追加する。
- 必要に応じて、既存の ORT の EP 選択とセッションのライフサイクルを再利用する。
- 出力をキャッシュ可能にする場合は、モデルのキャッシュキーを追加する。
- 製品 API の入口は、別のタスクで公開する。
