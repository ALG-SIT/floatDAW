# オフラインの一括解析とステム書き出し

## 処理と結果

`analyze_audio_bulk`は、1回のService要求でproject、revision、plugin health、media参照、compiler設定を取得する。`targets`には1〜32件を渡す。`kind`と省略可能な`range`は全件に共通である。各結果のtarget、revision、range、render_scope、fidelityは、単件の`analyze_audio`と同じ意味を持つ。結果は入力順に返る。

```json
{
  "method": "analyze_audio_bulk",
  "params": {
    "targets": [
      {"type": "track", "track_id": "<track UUID>"},
      {"type": "track", "track_id": "<bus UUID>"}
    ],
    "kind": "full",
    "range": {"start_sample": 48000, "end_sample": 384000}
  }
}
```

共有Agentカタログと`agent_call`から呼び出す。既存のMCP `agent_call`、desktop automationの`agent_call`もこのカタログを使うため、専用のTauri commandは追加しない。ACP許可リストとPartner測定分類にも登録し、編集範囲の検証では同じrangeのtrackを重複除去して32件単位で一括解析する。各結果のrevision・可聴範囲・fidelity検査は維持する。解析はReadOnly権限で使用でき、編集権限を昇格しない。

解析とステムの同時実行数は、利用可能CPU数と2の小さい方を上限とする。解析のステレオPCMは既存の1件96 MBの上限を維持する。mediaは不変の参照を共有し、graph、内蔵DSP、プラグイン子プロセスは各itemが独立して所有する。外部プラグインのsample library使用量はvendorが決めるため、PCM上限と区別する。特定vendorの並行実行制限は、この変更では確認していない。

単件renderのキュー容量とキャッシュは従来のままとする。一括解析は取得済みのimmutable inputsから独立したgraphを作る。Serviceあたり同時に1つのbulk snapshot leaseだけを許可し、重複要求は`OfflineRenderBusy`で拒否する。leaseは全workerのjoin後、成功・失敗の両方でDropにより解放する。既存の単件render laneとexportのadmissionは別であり、2という上限は全Service操作の合計ではなく各batchの上限である。ステムでは、source trackのsolo、send、master FXを維持する。Busはsourceのsoloを解除し、上流全体を処理したBus returnをmaster入力で選ぶ。

ステムの出力先は入力順に予約し、全workerの終了後に既存のpublication処理へ渡す。失敗、キャンセル、worker panicでも開始済みworkerをjoinしてからstagingを片付ける。既存ファイルの保護、publication時のrollback、manifestの扱いは既存処理を使う。進捗は完了したitem数に基づき、callbackを直列化する。

結果の`peak_active_analyses`は同時に実行していた解析item数、export artifactの`peak_active_workers`は同時に実行していたステムitem数である。設定上限やCPU使用率とは区別する。

## 検証

依存のないschedulerテストはCargoを使わず実行できる。

```sh
rustc --edition=2024 --test crates/float-engine/src/offline_batch.rs -o "$TMPDIR/offline-batch-tests"
"$TMPDIR/offline-batch-tests"
```

engine側のfixtureには、同じ不変mediaを参照するAudio source、stateful delay、send Bus、master FXを含める。通常のテストは非ゼロPCMのserial/parallel完全一致、準備済みgraph内のBarrierによる実際の重なり、両WAVを閉じた後の失敗・キャンセルとstaging削除を検査する。既存の実ステムexportキャンセル試験は、完了順に依存せず最初のitem完了でキャンセルする。

Cargoの実行枠を取得してから、次を実行する。

```sh
cargo test -p float-engine --lib offline_batch -- --test-threads=1
cargo test -p float-engine --lib service::offline_graph_cache_tests::actual_stem_export_cancellation_preserves_existing_outputs -- --exact
cargo test -p float-tools --lib bulk_analysis_matches_serial_and_preserves_order_and_revision
cargo clippy -p float-engine -p float-tools --all-targets -- -D warnings
```

## release計測

fixtureは48 kHz、8/32 Audio source、共通send Busとmaster FX、8秒の固定mediaである。選択範囲はsample 48000〜384000。解析とWAVステム書き出しを別々に計測する。1 workerをserial基準、2 workersをparallelとして、同じrelease executableで比較する。これは同一release内のA/Bであり、過去の配布binaryの計測値とは区別する。

releaseビルドの実行枠を取得し、test executableを作る。

```sh
cargo test -p float-engine --release --lib offline_batch_release_benchmark --no-run --message-format=json
```

出力JSONの`profile.test=true`かつ`target.name="float_engine"`の`executable`を指定する。

```sh
python3 scripts/benchmark_offline_batch.py \
  --test-bin /absolute/path/to/release/deps/float_engine-<hash> \
  --output /absolute/path/to/new-evidence-directory \
  --repetitions 5
```

各測定を新しいprocessで実行する。coldは最初のrun、warmは同じprocess内で同じfixtureを1回実行した後のrunを測る。OSのpage cache削除は行わない。vendorのロード完了、cold disk、プラグインキャッシュ維持を意味する名称として使わない。

scriptは全ログ、測定ごとのJSONL、binary SHA-256、中央値とspeedupを保存する。解析summaryと入力順のWAV bytesのBLAKE3を記録し、serial/parallelの全反復で一致を検査する。digest計算とWAV再読込も計測時間に含める。1/2 workerの実行順を交互にし、testが実行されなかった場合や測定recordが欠けた場合は失敗する。計測値は実際にrelease executableを実行した結果から作る。

### 2026-11-07の測定値

Apple M4 Max（16 logical CPU、64 GiB）、macOS 27.3、Rust 1.97.0で計測した。各条件5回の中央値を表に示す。8/32 sourceに加えてsend Busを1つ書き出すため、各batchのitem数は9/33である。計測中は別worktreeのRustビルドが並行していた。同じrelease executableの1 workerと2 workersを比較し、過去の配布物の値は使っていない。

| 処理 | source数 | 状態 | serial（秒） | parallel（秒） | serial / parallel |
| --- | ---: | --- | ---: | ---: | ---: |
| analysis | 8 | cold | 1.988 | 1.126 | 1.76× |
| analysis | 8 | warm | 1.969 | 1.139 | 1.73× |
| analysis | 32 | cold | 21.707 | 11.520 | 1.88× |
| analysis | 32 | warm | 21.800 | 11.686 | 1.87× |
| stems | 8 | cold | 1.803 | 1.053 | 1.71× |
| stems | 8 | warm | 1.804 | 1.027 | 1.76× |
| stems | 32 | cold | 21.407 | 11.697 | 1.83× |
| stems | 32 | warm | 21.479 | 11.718 | 1.83× |

全80測定で、serialのpeak activeは1、parallelは2だった。解析summaryおよびWAV bytesのdigestは、各fixtureの全反復・cold/warm・worker数で一致した。計測したtest executableのSHA-256は`55b98c1067777711a2159eb7028ac6536917a52b1a4722e437a18d0ab2037d16`である。fixtureは内蔵delayを使う。外部プラグイン、実機RT再生、transport経由のキャンセルは別の検証項目である。
