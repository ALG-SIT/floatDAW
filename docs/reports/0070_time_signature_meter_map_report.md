# 0070 拍子記号の変更（メーターマップ）実装報告

## 実施結果

プロジェクト単一値だった拍子記号を、起点（origin）と位置付きの変更列を持つ `MeterMap` へ移行した。既存の `TempoMap` と同じく、安定 ID、追加・移動・値変更・削除、起点専用の互換コマンド、Command Bus の検証、構造化 diff、取り消し・やり直し（Undo / Redo）、永続化、MCP schema の公開まで一貫して実装した。

中核の受け入れ条件は満たしている。

- 4/4 → 3/4 で、変更点以後の小節長が 72,000 samples へ変わる数値テスト。
- 4/4 → 3/8 で、Engine のメトロノームの拍間隔が 12,000 samples、小節間隔が 36,000 samples へ、変更点で切り替わる RT テスト。
- schema 6 の単一の `time_signature` を、起点のみの `MeterMap` へ移行する後方互換テスト。

これらはすべて成功している。`apps/desktop` は変更していない。

## 実施内容

### Core / MeterMap

- `MeterChangeId`、`MeterSegment`、`MeterMap`、`MeterGridLine` を追加した。
- map は beat 0 の必須の起点区間と、beat 順に並んだ位置付きの区間列を保持する。
- ID の重複、位置の重複、起点の不在、順序の不正、起点の移動・削除を、型付きエラーで拒否する。
- 拍子の分子は 1 以上、分母は非ゼロかつ 2 の冪、という既存の `TimeSignature::new` の検証を、map の構築・deserialize・全編集コマンドで再利用する。
- `ProjectMeta` の内部表現を単一の `time_signature` から `meter_map` へ移行した。既存の `ProjectMeta::new(..., TimeSignature)` と `time_signature()` は、起点だけを扱う後方互換のファサード（facade）として維持し、`with_meter_map()` / `meter_map()` を追加した。
- プロジェクトのリサンプルは、テンポのサンプルアンカーだけを再計算し、拍ベースの meter map をそのまま保存する。

### Command / Diff / Undo

- `SetTimeSignature { numerator, denominator }`：起点だけを変更し、後続の変更を保持する。
- `AddMeterChange { id, position, numerator, denominator }`：位置付きの変更を追加する。
- `MoveMeterChange { id, position }`：起点以外の変更を移動する。
- `SetMeterChangeValue { id, numerator, denominator }`：位置を保ったまま値を変更する。
- `DeleteMeterChange { id }`：起点以外の変更を削除する。
- 全コマンドを `CommandKind`、`COMMAND_KINDS`、capability、公開された schema、構造検証、プロジェクト依存の検証、apply、コマンド種別の解決へ追加した。
- meter 編集の構造化 diff は、`DiffTarget::Project` または `DiffTarget::MeterChange(id)` と、変更前・変更後の完全な `DiffValue::MeterMap` を返す。
- `DeleteMeterChange` は、テンポ変更の削除と同様に、破壊的操作の権限を要求する。
- 既存のスナップショット履歴により、全 5 コマンドの取り消し・やり直しでプロジェクトが完全に復元することを確認した。

### Engine / 小節・拍グリッド

- `CompiledGraph` は、単一の拍子ではなく、コンパイル時にクローンした `MeterMap` を保持する。
- `MeterMap::grid_line_at_or_after` は、現在の区間の分母から拍の tick 間隔を、分子から小節のアクセント周期を求める。
- 位置付きの変更点は必ず新しい小節頭として扱う。旧拍子の次の拍より前に変更点がある場合も、変更点を先に返し、変更点から新しい分母の拍間隔へ切り替える。
- RT のメトロノームは、各グリッド線をテンポ map でサンプルへ解決し、小節線にはアクセント音、拍の線には通常の音を使う。
- コールバック内は、既存の固定スロットと算術だけを使う。meter map の走査による確保はない。変更点を含む専用テストと、workspace の既存の RT メモリ確保テストで違反 0 を確認した。

### 永続化と後方互換

- プロジェクトの `SCHEMA_VERSION` を 6 から 7 へ更新した。
- schema 7 は完全な `meter_map` を保存し、旧来の単一 `time_signature` フィールドは新規保存しない。
- schema 1〜6 の document に `meter_map` がない場合、既存の `time_signature` を検証して起点のみの `MeterMap` を合成するマイグレーションを追加した。
- manifest のロードのゲートも、schema 6 を旧対応のバージョンとして明示し、schema 7 を現行として受理する。
- schema 6 の単一拍子のマイグレーションと、schema 7 の位置付き map の完全な往復（ラウンドトリップ）を、専用テストで確認した。

### Tool API / MCP schema

- `COMMAND_SCHEMA_VERSION` を 11 から 12 へ更新した。
- 5 つの meter コマンドを、個別の公開コマンド envelope として公開した。
- `ProjectOverview` に完全な `meter_segments` を追加した。既存の `time_signature` のビューは、起点の互換値として維持した。
- 全 meter コマンドが schema から取得できる回帰テストを追加した。

## 主な設計判断

- 位置付きの拍子変更は、その位置を新しい小節頭とする。これにより、任意の拍位置での変更でも小節・拍の位相が一意に定まり、メトロノームのアクセントが変更点で確実に切り替わる。
- map の編集 API、コマンドの配線、diff の payload、権限を TempoMap と対称にした。タスクに列挙された 4 コマンドに加え、既存の `DeleteTempoChange` と対称な `DeleteMeterChange` も実装し、map 編集のライフサイクルを閉じた。
- MeterMap は拍ベースの情報だけを保持する。サンプルへの変換は TempoMap が唯一の責務を持ち、テンポ変更やプロジェクトのリサンプルとの二重の状態を避けた。
- 旧 API は削除せず、起点のファサードとして残した。既存の Core / Tool の呼び出し元を壊さず、新規のコードだけが完全な map を参照できる。

## 追加した中核テスト

- `four_four_to_three_four_switches_bar_length_at_change`
  - 120 BPM / 48 kHz で 4/4 → 3/4 の変更点をサンプル 96,000、次の小節をサンプル 168,000 として解決し、新しい小節長が 72,000 samples であることを確認。
- `denominator_switches_beat_grid_and_change_always_starts_a_bar`
  - 4/4 → 3/8 で、変更点が小節頭、次の 8 分音符が拍、3 拍後が次の小節頭であることを確認。
- `every_meter_command_undoes_and_redoes_exactly`
  - Add / Move / SetValue / Delete / SetOrigin の変更前・変更後の完全な復元を確認。
- `set_time_signature_only_updates_origin_and_preserves_later_changes`
  - 起点の変更後も、位置付き区間の ID、位置、拍子の値が変わらないことを確認。
- `invalid_denominator_is_rejected_without_mutation`
  - 3/6 を拒否し、Command Bus の project が変わらないことを確認。
- `metronome_beat_and_bar_grid_switches_at_meter_change_without_rt_allocations`
  - 4/4 → 3/8 で、サンプル 96,000 の変更点のアクセント、108,000 の新しい 8 分の拍、114,000 のグリッド外、132,000 の次の小節頭のアクセントを確認。全 render コールバックの確保が 0 であることを確認。
- `schema_six_single_time_signature_migrates_to_origin_only_meter_map`
  - schema 6 の 7/8 の単一拍子が、schema 7 の 1 区間の map へ移行することを確認。
- `schema_seven_positioned_meter_map_round_trips`
  - 位置付き変更の ID、beat、拍子の値を、JSON の往復で完全に保持することを確認。
- `schema_v12_publishes_meter_map_commands`
  - 5 つのコマンドすべてが MCP の公開 schema に現れることを確認。

## 変更ファイル

- `crates/float-core/src/project.rs`
- `crates/float-core/src/command.rs`
- `crates/float-core/tests/meter_map_0070.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/runtime.rs`
- `crates/float-engine/tests/export_and_metronome_tests.rs`
- `crates/float-persist/src/schema.rs`
- `crates/float-persist/src/lib.rs`
- `crates/float-persist/tests/persistence.rs`
- `crates/float-tools/src/api.rs`
- `crates/float-tools/src/schema.rs`
- `crates/float-tools/tests/tool_api.rs`
- `docs/reports/0070_time_signature_meter_map_report.md`

## 実行コマンドと結果

- `cargo build`: PASS（workspace、dev profile）
- `cargo clippy --workspace -- -D warnings`: PASS（警告 0）
- `cargo fmt --check`: PASS
- `cargo test`: PASS（workspace 全テスト、失敗 0）
  - `meter_map_0070`: 5 passed
  - `export_and_metronome_tests`: 3 passed
  - `persistence`: 16 passed
  - `tool_api`: 37 passed
  - `playback_phase0`: 55 passed / 2 ignored。ignored は既存のリリースビルド専用の計測テスト。
- `git diff --check`: PASS

## 残課題

- 0070 の Core / Engine / 永続化 / MCP の受け入れ条件に残課題はない。
- 位置付き meter 編集の UI は今回の対象外であり、`apps/desktop` は変更していない。
