# 0047 リアルタイム・パラメータプレビュー／commit ポップ解消レポート

実施日: 2026-07-10

## 結果

Track volume / pan のドラッグ値を、CommandBus・diff・history・draft・revision・graph publish を経由せず active compiled graph の target atomic へ送る `preview_track_param` 経路を追加した。UI は 25 ms（最大 40 Hz）の leading + trailing throttle を使い、commit 前 preview flush、commit 完了後 cancel の順序を保証する。pointercancel / Escape では pending preview を cancel してから committed 値を送り戻す。

callback 出力の隣接サンプル差を測る回帰テストを先に追加し、旧 5 ms 経路がクリック閾値を超える機序を再現した。修正後は大デルタ commit と preview 連打後 commit の双方で不連続・xrun・graph swap が 0 になった。

## Part 2: 計測とポップの機序

計測条件は 48 kHz、64 frames/callback、定常値 0.25 の mono source（stereo 出力）、クリック閾値 `abs(sample[n] - sample[n-1]) > 0.00075` とした。チャンネルごとに callback 境界をまたいで検出している。

### 修正前

旧 5 ms（240 samples）を再現する mechanistic regression の保守的な実振幅線形値:

```text
param_callback_baseline ramp_ms=5 threshold=0.0007500
per_sample_delta=0.0010312 discontinuities=240
```

計測ハーネス作成中、長さだけを暫定 15 ms にした従来の dB 線形補間でも次を実測した。

```text
threshold=0.0005000 discontinuities=1084 max_delta=0.0015939
```

原因は commit が current を直接書くことではない。0046 の経路は target atomic を更新しておりランプ自体も動作していたが、`current_gain_db -> target_gain_db` を線形補間していた。dB の線形変化は実振幅では指数変化になるため、大デルタ時は終盤の隣接差が大きい。pan -1→+1 も 5 ms では片チャンネルの変化量が大きすぎた。

### 修正

- gain target/current の atomic 境界は維持し、RT 内の補間だけを実振幅の per-sample linear ramp に変更した。
- ramp を 15 ms（48 kHz で 720 samples）へ変更した。実振幅の最大差を閾値以下にしつつ、25 ms の UI preview 周期より短く、操作追従を鈍らせない値である。
- pan も同じ 15 ms target ramp を継続する。
- RT callback に lock、allocation、I/O、syscall は追加していない。
- mute/solo の既存即時切替は維持した。

### 修正後

```text
param_callback_measurement case=large_commit threshold=0.0007500
discontinuities=0 max_delta=0.0006945 xruns=0 graph_swaps=0

param_callback_measurement case=preview_then_commit threshold=0.0007500
discontinuities=0 max_delta=0.0003438 xruns=0 graph_swaps=0
```

大デルタケースは volume -40→0 dB と pan -1→+1 を再生継続中に commit した。preview ケースは -40→0 dB を20段階で runtime-only 更新し、その後通常 commit した。preview 前後の `EngineSnapshot` が完全一致することもテストし、project、revision、history、draft に影響しないことを確認した。

## Part 1: 実装

### Backend

- Tauri `preview_track_param { track, value }`、DesktopFacade、EngineServiceThread request、EngineService、PlaybackRuntime、CompiledGraph の軽量経路を追加した。
- volume / pan は target atomic のみ更新して15 ms rampを開始する。current は RT callback だけが更新する。
- mute は runtime atomic を直接更新できる。solo preview は全トラックの可聴集合を再計算する payload が必要なため、今回のUI対象外とし commit 経路を維持した。
- command registration、custom permission、main capability の一致テストも更新した。
- preview request は revision notification、busy、state reload、compile/publish を発生させない。

### Frontend

- TrackHeader と Mixer の Gain / Pan に runtime preview を接続した。
- `RealtimeParamPreview` は 25 ms の leading + trailing throttle。`commit()` は `await flush()` → `await commit()` → `cancel()` の順で実行する。
- preview invoke は `run()` を通さないため UI busy と全状態 reload を発生させない。通常 commit は従来どおり `apply_batch` を1回だけ実行し、ドラッグ1回 = history 1 entry を維持する。
- pointercancel / Escape は pending timer を先に破棄し、ローカル表示と runtime target を committed gain/pan に戻す。
- 純粋ロジックの Vitest で throttle の trailing 値、flush-before-commit、commit後に残存送信なし、cancel-before-revert を検証した。

## 設計判断と既知の制限

- 今回は実機症状の必須範囲である track volume / pan を完了した。clip gain と effect param preview は次送りとした。両者は現在も pointer-up commit であり、effect は hosted/sandbox parameter event の寿命と frame offset、clip gain は専用 ramp state をそれぞれ設計する必要があるため、track 経路へ無理に同居させていない。
- mute/solo は従来どおり即 commit、即時切替である。mute の backend preview primitive は存在するがUI drag対象ではない。
- frontend の preview invoke error は commit 経路を妨げない。ただし継続的な IPC 障害をUIへ表示する診断は未実装である。

## 検証

- `cargo fmt --all`: PASS
- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- callback discontinuity regression 3件: PASS
- `cargo test --workspace`: コード由来のテストはPASS。既知のsandbox制約により `float-desktop --test facade_flow` の Unix socket bind と TCP bind の2件だけ `Operation not permitted` でFAIL（同テストの残り4件はPASS）。
- `npx tsc -b --pretty false`: PASS
- `npm test`: PASS（8 files、28 tests）
- `npm run build`: PASS（tsc + Vite production build）

