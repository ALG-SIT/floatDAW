# 0064 サイクル再生 + ノートチェイス 実装レポート

## 使用モデル

- GPT-5 Codex

## 実装結果

### プロジェクト保存と Command

- `LoopRegion` を Core のプロジェクト状態へ追加し、`loop_enabled`、`loop_start`、`loop_end` を絶対タイムラインサンプルとして保持するようにした。有効時は `loop_start < loop_end` を Core invariant として検証する。
- `SetLoopRegion` を新規 Command として追加した。`CommandKind`、全 capability 列挙、公開 serde/JsonSchema、apply/validate、構造化 diff (`DiffTarget::Project` / `DiffValue::LoopRegion`)、undo/redo の既存規約へ接続した。
- MCP command schema version を 7 から 8 へ更新した。
- project schema version を 3 から 4 へ更新した。schema 1/2/3 を引き続き読み込み可能とし、schema 3 以前で cycle フィールドが欠落する場合は disabled / 0 / 0 へ移行する。
- サンプルレート変更時は loop の両端も同じ比率で丸めてリサンプルする。
- Tool API と desktop facade の `SetLoop` は runtime-only 更新ではなく `SetLoopRegion` のコミットを通す。保存、history、undo/redo、runtime 反映が同じ経路になった。

### サンプル精度の折返しとデクリック

- コンパイル済みグラフが保存済み loop state を持ち、初期グラフおよび graph publish 時に lock-free transport atomics へ同期する。
- RT callback は `[loop_start, loop_end)` を境界に出力バッファを分割し、`loop_end` の直後に同じ callback 内で `loop_start` から継続レンダーする。transport position は折返し後の正確なサンプルへ更新され、ブロックサイズに依存しない。
- 折返し処理は既存 mixer ramp と同じ 15 ms / sample-rate ベースのランプ長を再利用し、loop end の fade-out と loop start の持続可能な fade-in を最終出力（メトロノームを含む）へ適用する。ランプ状態は RT processor の固定値だけで保持し、callback 中の確保はない。
- オーディオクリップは折返し後の絶対 timeline sample で通常どおり再評価されるため、loop をまたぐクリップも source mapping をずらさず再開する。

### ノートチェイス

- transport に `note_chase_enabled` engine setting を追加し、デフォルトを on とした。facade / Tool の transport view にも公開した。
- BuiltIn instrument は timeline が非連続になった場合に既存 voice state を reset し、開始位置で `note.start < position < note.end` のノートを通常の note-on として再発音する。実 note-on 境界との二重発音は避け、同一サンプルでは従来どおり note-off を先に処理する。
- seek、再生開始、loop wrap は同じ discontinuity 判定を通る。wrap 前の held voice は reset され、loop start で鳴るべきノートだけが chase され、その後の通常 note-off / 次周 note-on もサンプル境界どおり発火する。
- 外部 CLAP は事前確保した note event vector を `NoteOnEvent` / `NoteOffEvent` として process input へマージする。
- VST3 / AU は sandbox 共有メモリへ固定容量の sample-offset note event ring を追加した。VST3 child は固定容量 `IEventList`、AU child は `MusicDeviceMIDIEvent` へ通常の MIDI note-on/off として配送する。
- 外部イベント経路では不連続時に key ごとの note-off を先に送り、chase note-on を続ける。MIDIトラックに外部processorがある場合は旧fallback sineを抑止する。

## 設計判断

### Command と runtime の責務

loop 範囲は編集可能なプロジェクト状態なので `SetLoopRegion` を structural Command とした。これにより proposal compile、commit、graph publish の順序を既存どおり維持でき、publish されたグラフの loop state を transport へ同期できる。Play / Stop / Seek と note-chase setting は引き続き runtime state である。

### 折返しと PDC / レイテンシ

折返し判定は出力 timeline の `loop_end` で行う。各トラックは従来どおり `timeline_sample - compensated_delay` を source sample として扱うため、PDC の基準を変更していない。wrap による source discontinuity は各トラックで検出され、補償後の source position に対して voice reset / chase を行う。したがって PDC の最大レイテンシ計算や delay storage を再構築せず、出力上の loop 境界と既存のトラック整列を両立する。

### RT 安全性

loop 分割、ランプ、chase scan は固定状態とコンパイル済みノート配列だけを使う。CLAP vector は graph compile 時に capacity を確保し、VST3 は固定配列、sandbox は固定共有メモリ slot を使う。loop wrap + chase を `assert_no_alloc` 内で実行する回帰テストを追加した。

## 変更ファイル

- `apps/desktop/src-tauri/src/facade.rs`
- `crates/float-au/src/lib.rs`
- `crates/float-clap-host-adapter/src/lib.rs`
- `crates/float-core/src/command.rs`
- `crates/float-core/src/project.rs`
- `crates/float-core/tests/command_bus_properties.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/src/transport.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-persist/src/lib.rs`
- `crates/float-persist/src/schema.rs`
- `crates/float-persist/tests/persistence.rs`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `crates/float-tools/src/api.rs`
- `crates/float-tools/src/schema.rs`
- `crates/float-tools/tests/tool_api.rs`
- `crates/float-vst3/src/bridge.cpp`
- `crates/float-vst3/src/lib.rs`
- `docs/reports/0064_cycle_playback_note_chase_report.md`

`apps/desktop/src/` は変更していない。

## 追加・更新した主なテスト

- `SetLoopRegion` の validation、structured diff、apply、undo、redo。
- schema 4 cycle roundtrip と schema 3 欠落フィールドの default migration。
- callback途中の loop wrapで source sample mappingと最終transport positionを厳密比較。
- loop wrap + BuiltIn note chase を `assert_no_alloc` で実行し allocation 0 を確認。
- MIDIノート途中からの再生で `float.synth` が発音すること、および engine setting off で発音しないこと。
- loop wrap後のheld note再発音と、同じ周回内のnote-offが次周でも再度releaseすること。
- sandbox のsample-offset note-on/off slot受理。
- 既存のCLAP、VST3、AU、PDC、worker pool、graph swap、metronome、export回帰をworkspace testで確認。

## 検証結果

2026-07-14 に以下を実行し、すべて PASS した。

```text
cargo build
cargo clippy --workspace -- -D warnings
cargo fmt --check
cargo test
git diff --check
```

- `cargo build`: PASS
- clippy: warnings 0
- fmt check: PASS
- workspace tests: PASS
- `float-engine` playback: 51 passed / 2 ignored（既存のrelease-only performance tests）
- `git diff --check`: PASS

## 残課題

- 本タスクの受け入れ条件に対する残課題はない。
- UI配線は対象外のため、`apps/desktop/src/` は後続タスク向けに未変更。

## 作業ツリー要約

最終確認時の `git status --short` では、本タスクのコード・テスト20ファイルと本レポートが未コミットである。加えて、開始前から存在する `tmp/` 配下の未追跡ログがある。これらのログは変更・削除していない。

本タスク対象コードの `git diff --stat` は、レポートを除いて `20 files changed, 1104 insertions(+), 67 deletions(-)`。レポートは未追跡ファイルのため、このstatには含まれない。

git commit / push は実施していない。
