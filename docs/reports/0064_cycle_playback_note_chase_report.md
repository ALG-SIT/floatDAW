# 0064 サイクル再生 + ノートチェイス 実装レポート

## 実装の結果

### プロジェクトの保存と Command

- `LoopRegion` を Core のプロジェクト状態に加えた。`loop_enabled`、`loop_start`、`loop_end` を、絶対のタイムラインサンプルとして保持する。有効な場合は、Core の不変条件として `loop_start < loop_end` を検証する。
- `SetLoopRegion` を新しい Command として加えた。`CommandKind`、全 capability の列挙、公開の serde / JsonSchema、apply / validate、構造化 diff（`DiffTarget::Project` / `DiffValue::LoopRegion`）、undo / redo の既存の規約へ接続した。
- MCP の command schema の version を 7 から 8 へ更新した。
- project schema の version を 3 から 4 へ更新した。schema 1 / 2 / 3 は引き続き読み込める。schema 3 以前でサイクルのフィールドがない場合は、disabled / 0 / 0 へ移行する。
- サンプルレートを変えたときは、ループの両端も同じ比率で丸めてリサンプルする。
- Tool API とデスクトップ facade の `SetLoop` は、runtime だけの更新ではなく、`SetLoopRegion` の commit を通す。これにより、保存、history、undo / redo、runtime への反映が同じ経路になる。

### サンプル精度の折り返しとデクリック

- コンパイル済みのグラフは、保存済みの loop state を持つ。初期のグラフと、graph publish のときに、lock-free な transport atomics へ同期する。
- RT callback は、`[loop_start, loop_end)` を境界として出力バッファを分割する。`loop_end` の直後に、同じ callback の中で `loop_start` から続けてレンダリングする。transport の position は、折り返しの後の正確なサンプルへ更新される。ブロックサイズに依存しない。
- 折り返しの処理は、既存の mixer の ramp と同じ、15 ms / sample-rate ベースの ramp 長を再利用する。loop end の fade-out と、loop start の fade-in を、最終出力（メトロノームを含む）へ適用する。ramp の状態は RT processor の固定値だけで保持し、callback の中で確保は行わない。
- オーディオクリップは、折り返しの後の絶対のタイムラインサンプルで、通常どおり再評価される。そのため、ループをまたぐクリップも source のマッピングをずらさずに再開する。

### ノートチェイス

- transport に `note_chase_enabled` のエンジン設定を加えた。既定は有効である。facade と Tool の transport view にも公開した。
- BuiltIn instrument は、タイムラインが非連続になったときに、既存のボイスの状態をリセットする。開始位置で `note.start < position < note.end` のノートを、通常のノートオンとして再発音する。実際のノートオンの境界との二重発音は避ける。同じサンプルでは、従来どおりノートオフを先に処理する。
- シーク、再生開始、ループの折り返しは、同じ非連続の判定を通る。折り返しの前の押下中（held）のボイスはリセットされる。ループ開始で鳴っているべきノートだけがチェイスされる。その後の通常のノートオフと、次の周回のノートオンも、サンプル境界どおりに発火する。
- 外部の CLAP は、事前に確保したノートイベントの vector を、`NoteOnEvent` / `NoteOffEvent` として process の入力へマージする。
- VST3 / AU には、サンドボックスの共有メモリに、固定容量のサンプルオフセット付きノートイベントのリングを加えた。VST3 の子は固定容量の `IEventList` へ、AU の子は `MusicDeviceMIDIEvent` へ、通常の MIDI のノートオン/オフとして配送する。
- 外部のイベント経路では、非連続のときに、キーごとのノートオフを先に送り、そのあとにチェイスのノートオンを続ける。MIDI トラックに外部 processor がある場合は、旧来のサイン波フォールバックを抑止する。

## 設計判断

### Command と runtime の責務

ループ範囲は、編集可能なプロジェクト状態である。そのため `SetLoopRegion` を構造的な Command とした。これにより、提案のコンパイル、commit、graph publish の順序を既存のとおり保てる。publish されたグラフの loop state を、transport へ同期できる。
再生、停止、シーク、ノートチェイスの設定は、引き続き runtime の状態である。

### 折り返しと PDC / レイテンシ

折り返しの判定は、出力のタイムラインの `loop_end` で行う。各トラックは従来どおり `timeline_sample - compensated_delay` を source のサンプルとして扱う。そのため PDC の基準は変えていない。
折り返しによる source の非連続は、各トラックで検出する。補償後の source position に対して、ボイスのリセットとチェイスを行う。そのため、PDC の最大レイテンシの計算や delay storage を作り直す必要はない。出力上のループ境界と、既存トラックの整列を両立させる。

### RT の安全性

ループの分割、ramp、チェイスのスキャンは、固定の状態とコンパイル済みノートの配列だけを使う。CLAP の vector は、グラフのコンパイル時に容量を確保する。VST3 は固定の配列を使う。サンドボックスは固定の共有メモリのスロットを使う。
ループの折り返しとチェイスを `assert_no_alloc` の中で実行する回帰テストを加えた。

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

`apps/desktop/src/` は変更していない。UI の配線は本レポートの範囲外である。0066 で対応した。

## 追加と更新した主なテスト

- `SetLoopRegion` の検証、構造化 diff、apply、undo、redo。
- schema 4 のサイクルの往復保存と、schema 3 で欠けたフィールドの既定値への移行。
- callback の途中でループを折り返すとき、source のサンプルマッピングと最終の transport position を厳密に比較する。
- ループの折り返しと BuiltIn のノートチェイスを `assert_no_alloc` の中で実行し、メモリ確保が 0 であることを確認する。
- MIDI ノートを途中から再生したとき、`float.synth` が発音すること。エンジン設定が off のときは発音しないこと。
- ループの折り返しの後に、押下中のノートが再発音されること。同じ周回内のノートオフが、次の周回でも再びリリースすること。
- サンドボックスのサンプルオフセット付きノートオン/オフのスロットを受理すること。
- 既存の CLAP、VST3、AU、PDC、ワーカープール、グラフ差し替え、メトロノーム、エクスポートの回帰を workspace テストで確認する。

## 検証の結果

2026-07-14 時点で次を実行した。いずれも成功した。

```text
cargo build
cargo clippy --workspace -- -D warnings
cargo fmt --check
cargo test
git diff --check
```

- `cargo build`：成功
- clippy：warning 0
- fmt check：成功
- workspace のテスト：成功
- `float-engine` の playback：51 件成功 / 2 件 ignored（既存のリリース専用の性能テスト）
- `git diff --check`：成功

## 残課題

- 本タスクの要件に対する残課題はない。
- `apps/desktop/src/` は本レポートの時点では未変更である。
