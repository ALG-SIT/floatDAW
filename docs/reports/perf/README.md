# オーディオエンジンの性能計測

同じベンチマークを 0.2.0 と変更後のエンジンでビルドし、CPU時間、処理時間、音切れを比較する。追加するのは example と計測スクリプトだけで、エンジンとプラグインの処理は変更しない。

## 3種類の測定

| 測定 | 対象 | 入力 |
|---|---|---|
| `run_sandbox_bench.py` | 1本のホストスレッドから子プロセスへのブロック転送と前ブロックの受領 | SDK不要の deterministic gain、ステレオ固定値 |
| `run_engine_e2e_bench.py` | グラフ、音声クリップ、ホスト転送を含む headless エンジン | 生成した音声トラックと deterministic gain 子プロセス |
| `run_real_project_bench.py` | 実曲の指定区間、ベンダープラグインを含む処理 | 利用者が用意したプロジェクトのコピー（macOS） |

IPC測定は `SandboxGainChain` の `process_bus_buffers_rt_block_with_transport` を呼び、エンジンと同じ receipt 読み取りを通る。子ごとの3回の offline priming と完了待ちを済ませてから warmup に入る。計測開始の最初のcallbackは1周期後に置き、warmup末尾との連続送信を避ける。周期は `buffer / sample_rate`、期限は開始時刻からの絶対時刻で求める。遅れたcallbackの追い付き処理も期限超過として残す。

macOSのpaced IPCホストは既存の安全なAPIでMach time-constraintを要求し、適用結果をJSONの `host_scheduling` に残す。`--standard-host` で通常優先度の対照測定ができる。Windowsのホストは通常優先度で動く。子のスケジューリングは各バージョンの実装のままとし、比較は同じOS・同じホスト方針で行う。`throughput` は待機とホストの優先度要求を省いた別のストレス試験である。

エンジン測定は公開automationの `import_media_new_track` と `apply_batch` を通してプロジェクトを作る。deterministic gainはエフェクトであり、楽器ではない。self-CLAPはプロセス内で動き、MIDI probe tenantにはグラフから選べる公開の楽器IDがないため、SDK不要の測定は音声トラックを使う。context-gain tenantは基準版で再生進行後も無音になる試行があったため採用せず、既存の `sandbox-gain-test` を使う。各runの測定後に短い音声captureを取り、無音のrunは失敗として残す。停止10秒、再生20秒が既定値で、再生位置の進行、実バッファ、実サンプルレートを検査する。バッファごとに終了を待って再起動する。

## ビルドと実行

Python 3と `psutil` が必要である。`python3 -c 'import psutil'` で確認する。足りない場合はworktree内のvenvに入れる（macOS: `python3 -m venv tmp/bench-venv`、続いて `tmp/bench-venv/bin/python -m pip install psutil`）。以降はそのPythonを使う。Windowsでは同じ操作を `python` と `tmp\bench-venv\Scripts\python.exe` で行う。

リポジトリのルートから実行する。出力先は試行ごとに新しいディレクトリにする。

### macOS

```sh
zsh -lic 'export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_JOBS=4; cargo build --release -p float-plugin-sandbox --bin float-plugin-host --example sandbox_ipc_bench && cargo build --release -p float-desktop --bin float-desktop --bin floatctl'

# 単体のIPC測定
./target/release/examples/sandbox_ipc_bench --host ./target/release/float-plugin-host --children 32 --buffer 256 --sample-rate 48000 --seconds 20 --warmup 3 --json tmp/ipc-single.json

# 全セルを3回。反復ごとにセルの順序を反転する
python3 scripts/bench/run_sandbox_bench.py --bench target/release/examples/sandbox_ipc_bench --host target/release/float-plugin-host --buffers 128,256,512,1024 --children 8,32 --repeats 3 --out tmp/ipc-before

python3 scripts/bench/run_engine_e2e_bench.py --floatctl target/release/floatctl --desktop target/release/float-desktop --host target/release/float-plugin-host --config-dir tmp/e2e-config-before --out tmp/e2e-before --tracks 32 --buffers 128,256,512,1024 --repeats 3

# Pはリポジトリ外の使い捨てコピー。原本を渡さない
python3 scripts/bench/run_real_project_bench.py --floatctl target/release/floatctl --desktop target/release/float-desktop --host target/release/float-plugin-host --project "$P" --project-is-copy --config-dir tmp/real-config-before --out tmp/real-before --buffers 128,256,512,1024 --start-sample 7056000 --window 20 --repeats 3
```

### Windows（PowerShell）

MSVC Build ToolsとWebView2を用意する。インストール済みアプリを経由せず、同じworktreeでビルドしたexeを指定する。

```powershell
$env:CARGO_TARGET_DIR = "$PWD\target"
$env:CARGO_BUILD_JOBS = "4"
cargo build --release -p float-plugin-sandbox --bin float-plugin-host --example sandbox_ipc_bench
cargo build --release -p float-desktop --bin float-desktop --bin floatctl

.\target\release\examples\sandbox_ipc_bench.exe --host .\target\release\float-plugin-host.exe --children 32 --buffer 256 --sample-rate 48000 --seconds 20 --warmup 3 --json tmp/ipc-single.json
python scripts/bench/run_sandbox_bench.py --bench target/release/examples/sandbox_ipc_bench.exe --host target/release/float-plugin-host.exe --buffers 128,256,512,1024 --children 8,32 --repeats 3 --out tmp/ipc-before
python scripts/bench/run_engine_e2e_bench.py --floatctl target/release/floatctl.exe --desktop target/release/float-desktop.exe --host target/release/float-plugin-host.exe --config-dir tmp/e2e-config-before --out tmp/e2e-before --tracks 32 --buffers 128,256,512,1024 --repeats 3
```

ストレス試験はIPC runnerに `--mode throughput` と別の `--out` を渡す。短い確認には `--buffers 256 --children 8,32 --seconds 5 --warmup 1 --repeats 1` を使う。エンジン側の短い確認は `--tracks 8 --buffers 256 --window 5 --stopped-window 2 --warmup 1 --repeats 1` で実行できる。

`FLOAT_CONFIG_DIR` と `FLOAT_DESKTOP_BIN`、`FLOAT_PLUGIN_HOST` はrunnerが子プロセスごとに指定する。設定先は空か、このrunnerが作った所有マーカー付きのディレクトリに限る。終了はその起動で得たPIDと子孫だけを確認する。プロジェクトの内容や個人設定をリポジトリへ保存する操作は行わない。

## 数値の読み方

各runのJSONには、commit、`git status --porcelain`、使用した全バイナリのSHA-256、OS、CPU、論理コア数、rustc、Python、psutil、直前の上位CPUプロセスを保存する。ビルド後にソースを変更せず、cleanなcommitで比較する。ビルドのコマンドとfeatureも報告へ添える。0.3.0側でもベンチマークを同じ内容で適用し、同じrelease設定で再ビルドする。実曲はプラグインの版、音色、プロジェクトの内容と区間もそろえる。

CPUはホストと子孫を別プロセスから約100msごとに読む。user/sys秒の差分を実測秒で割った値が「コア分」である。PIDの再利用は生成時刻で区別する。途中で終了したプロセスは最後に観測した値までを集計する。OSが返さないcontext switchは `null` とする。IPCの開始・終了ハンドシェイクでwarmupと集計・JSON書き出しをCPU測定から外す。ハンドシェイクとスナップショット数ms分のずれは `elapsed_seconds` と `process_tree.window_seconds` で確認する。

IPCのp50/p99/maxは各callbackで測ったホスト処理時間であり、sleepを含まない。`deadline_overruns` は起床遅れも含む。`blocks_processed` はホストcallback回数、`published_child_blocks` は実際に公開できた子ブロックの合計である。`submission_failures`、`not_ready_receipts`、子ごとの進行も併記する。子が進まない `valid=false` の低CPU値を改善の根拠に使わない。

エンジンのcallback値は、区間末尾の `runtime_metrics` が保持する直近4096callbackの統計である。短い区間では開始前のcallbackも含む。JSONにはこの範囲と前後の生データを残す。xrunと `tracks[].plugin_health[].underruns` は独立した累積カウンタの前後差で読む。callbackの予算比は `時間 / (buffer / sample_rate)` とする。null backendの再同期はbackendのイベント列に現れるが、engineのxrunカウンタとは一致しない。イベント列には保持上限があるため、その件数を正確な区間xrun数と扱わない。null backendの値と、Core Audio/WASAPIによる実デバイスの評価は分ける。

各セルを最低3回測り、`summary.json` と `summary.md` の中央値を使う。失敗run、停止した再生、xrun、sandbox underrun、unpaced stressの結果も生JSONと一緒に保持する。負荷の高い他プロセスやカウンタの取得失敗を注記し、再試行には別の出力先を使う。

before/afterの表には、各セルのuser/sysコア分、context switch、callback p50/p99/maxと予算比、xrun、underrun、公開失敗数を並べる。小さいほどよい指標の改善倍率は `before / after` とする。例えば「sys CPU 9.4 → x コア分、9.4/x 倍改善」と書き、実測値を代入する。ゼロ除算になる場合は両方の値をそのまま示す。起動、実時間の処理、unpaced throughputを別表で比較する。

## 検証

```sh
python3 -m unittest discover -s scripts/bench -v
cargo test -p float-plugin-sandbox --example sandbox_ipc_bench
cargo clippy -p float-plugin-sandbox --all-targets -- -D warnings
cargo fmt --all -- --check
```

Windowsでは `python3` を `python` に替える。macOSのcargoは上のビルドと同じlogin shell・target・jobsで実行する。
