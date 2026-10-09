# リアルタイム・パラメータプレビューと commit のポップ解消レポート

## 結果

track の volume と pan のドラッグ値を、CommandBus、diff、history、draft、revision、graph publish を経由せず、アクティブな compiled graph の target atomic へ直接送る `preview_track_param` の経路を追加した。UI は 25 ms（最大 40 Hz）の leading と trailing の throttle を使う。commit の前には preview を flush し、commit の完了後に cancel する順序を保証する。pointercancel と Escape では、保留中の preview を cancel してから、committed の値を送り戻す。

callback の出力で隣接するサンプルの差を測る回帰テストを先に追加し、旧 5 ms の経路がクリックの閾値を超える仕組みを再現した。修正後は、大きな差の commit と、preview を連打した後の commit の両方で、不連続、xrun、graph swap がいずれも 0 になった。

## 第 2 部: 計測とポップの仕組み

計測の条件は、48 kHz、64 frames/callback、定常値 0.25 の mono source（stereo 出力）、クリックの閾値 `abs(sample[n] - sample[n-1]) > 0.00075` とした。チャンネルごとに、callback の境界をまたいで検出している。

### 修正前

旧 5 ms（240 samples）を再現する、回帰テストの保守的な実振幅の線形値:

```text
param_callback_baseline ramp_ms=5 threshold=0.0007500
per_sample_delta=0.0010312 discontinuities=240
```

計測ハーネスを作る途中で、長さだけを暫定的に 15 ms にした、従来の dB の線形補間でも次のように測定された。

```text
threshold=0.0005000 discontinuities=1084 max_delta=0.0015939
```

原因は、commit が current を直接書くことではない。0046 の経路は target atomic を更新しており、ramp も動作していた。問題は、`current_gain_db -> target_gain_db` を線形に補間していたことである。dB の値を線形に変えると、実振幅では指数的な変化になる。そのため、差が大きいときは終盤の隣接サンプルの差が大きくなる。pan を -1 から +1 に変えるときも、5 ms では片方のチャンネルの変化量が大きすぎた。

### 修正

- gain の target と current の atomic の境界は維持する。RT 内の補間だけを、実振幅の per-sample linear ramp に変更した。
- ramp を 15 ms（48 kHz で 720 samples）に変更した。実振幅の最大の差を閾値以下に抑えつつ、25 ms の UI preview の周期より短く、操作への追従を鈍らせない長さである。
- pan も同じ 15 ms の target ramp を使う。
- RT callback には、lock、allocation、I/O、syscall を追加していない。
- mute と solo の既存の即時切り替えは維持する。

### 修正後

```text
param_callback_measurement case=large_commit threshold=0.0007500
discontinuities=0 max_delta=0.0006945 xruns=0 graph_swaps=0

param_callback_measurement case=preview_then_commit threshold=0.0007500
discontinuities=0 max_delta=0.0003438 xruns=0 graph_swaps=0
```

大きな差のケースは、再生を続けたまま volume を -40 dB から 0 dB に、pan を -1 から +1 に変えて commit した。preview のケースは、-40 dB から 0 dB を 20 段階で runtime だけ更新し、その後に通常の commit を行った。preview の前後で `EngineSnapshot` が完全に一致することもテストし、project、revision、history、draft に影響しないことを確認した。

## 第 1 部: 実装

### バックエンド

- Tauri の `preview_track_param { track, value }`、DesktopFacade、EngineServiceThread の request、EngineService、PlaybackRuntime、CompiledGraph の、軽量な経路を追加した。
- volume と pan は、target atomic だけを更新して 15 ms の ramp を開始する。current は RT callback だけが更新する。
- mute は、runtime の atomic を直接更新できる。solo の preview は、全トラックの可聴集合を再計算する payload が必要になるため、今回の UI の対象外とし、commit の経路を維持する。
- command の登録、custom permission、main capability の一致のテストも更新した。
- preview の request は、revision の通知、busy、state の再読み込み、compile と publish を発生させない。

### フロントエンド

- TrackHeader と Mixer の Gain と Pan に、runtime の preview を接続した。
- `RealtimeParamPreview` は 25 ms の leading と trailing の throttle を使う。`commit()` は、`await flush()`、`await commit()`、`cancel()` の順で実行する。
- preview の invoke は `run()` を通さないため、UI の busy と全状態の再読み込みは発生しない。通常の commit は従来どおり `apply_batch` を 1 回だけ実行し、ドラッグ 1 回につき history は 1 件を維持する。
- pointercancel と Escape では、先に保留中の timer を破棄し、ローカルの表示と runtime の target を committed の gain と pan に戻す。
- 純粋なロジックの Vitest で、throttle の trailing の値、commit の前の flush、commit 後に送信が残らないこと、revert の前の cancel を検証した。

## 設計判断と既知の制限

- 今回は、実機の症状に必要な範囲である track の volume と pan を完了した。clip gain と effect param の preview は今後の作業とした。両者は現在も pointer-up で commit している。effect はホスト型とサンドボックス型のプラグインの parameter event の寿命と frame offset を、clip gain は専用の ramp の state を、それぞれ設計する必要がある。そのため、track の経路に無理に同居させていない。
- mute と solo は、従来どおり即時に commit して即時に切り替える。mute の backend の preview の基盤は存在するが、UI のドラッグの対象ではない。
- フロントエンドで preview の invoke が失敗しても、commit の経路は妨げられない。ただし、IPC の障害が続いていることを UI に表示する診断は未実装である。

## 検証

- `cargo fmt --all`: PASS
- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- callback の不連続の回帰テスト 3 件: PASS
- `cargo test --workspace`: 変更由来のテストは PASS。既知の実行環境の制約により、`float-desktop --test facade_flow` のうち Unix socket の bind と TCP の bind の 2 件だけが `Operation not permitted` で FAIL した（同テストの残り 4 件は PASS）。
- `npx tsc -b --pretty false`: PASS
- `npm test`: PASS（8 files、28 tests）
- `npm run build`: PASS（tsc と Vite の production build）
