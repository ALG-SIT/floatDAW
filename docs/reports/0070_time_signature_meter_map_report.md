# 0070 拍子記号の変更（メーターマップ）実装報告

## 使用モデル

- OpenAI Codex (GPT-5)

## 実施結果

プロジェクト単一値だった拍子記号を、origin と位置付き変更列を持つ `MeterMap` へ移行した。既存 `TempoMap` と同じく安定ID、追加・移動・値変更・削除、origin専用互換コマンド、Command Bus検証、structured diff、Undo/Redo、永続化、MCP schema公開まで一貫して実装した。

中核受け入れ条件は閉じている。4/4→3/4で変更点以後の小節長が72,000 samplesへ変わる数値テスト、4/4→3/8でEngineメトロノームの拍間隔が12,000 samples、小節間隔が36,000 samplesへ変更点で切り替わるRTテスト、schema 6の単一 `time_signature` をorigin-only `MeterMap`へ移行する後方互換テストがすべて緑である。`apps/desktop` は変更していない。

## 実施内容

### Core / MeterMap

- `MeterChangeId`、`MeterSegment`、`MeterMap`、`MeterGridLine` を追加した。
- mapはbeat 0の必須origin segmentと、beat順の位置付きsegment列を保持する。
- ID重複、位置重複、origin不在、順序不正、originの移動・削除を型付きエラーで拒否する。
- 拍子の分子は1以上、分母は非ゼロかつ2の冪という既存 `TimeSignature::new` の検証を、map構築・deserialize・全編集コマンドで再利用する。
- `ProjectMeta` の内部表現を単一 `time_signature` から `meter_map` へ移行した。既存 `ProjectMeta::new(..., TimeSignature)` と `time_signature()` はoriginだけを扱う後方互換facadeとして維持し、`with_meter_map()` / `meter_map()` を追加した。
- project resampleはtempo sample anchorだけを再計算し、beat-domainのmeter mapをそのまま保存する。

### Command / Diff / Undo

- `SetTimeSignature { numerator, denominator }`: originだけを変更し、後続変更を保持する。
- `AddMeterChange { id, position, numerator, denominator }`: 位置付き変更を追加する。
- `MoveMeterChange { id, position }`: 非origin変更を移動する。
- `SetMeterChangeValue { id, numerator, denominator }`: 位置を保ったまま値を変更する。
- `DeleteMeterChange { id }`: 非origin変更を削除する。
- 全コマンドを `CommandKind`、`COMMAND_KINDS`、capability、published schema、構造検証、project依存検証、apply、command kind解決へ追加した。
- meter編集のstructured diffは `DiffTarget::Project` または `DiffTarget::MeterChange(id)` と、before/afterの完全な `DiffValue::MeterMap` を返す。
- `DeleteMeterChange` はテンポ変更削除と同様にdestructive permissionとした。
- 既存snapshot historyにより、全5コマンドのUndo/Redoがprojectを完全復元することを確認した。

### Engine / 小節・拍グリッド

- `CompiledGraph` は単一拍子ではなくコンパイル時にcloneした `MeterMap` を保持する。
- `MeterMap::grid_line_at_or_after` は現在segmentの分母から拍tick間隔を、分子から小節アクセント周期を求める。
- 位置付き変更点は必ず新しい小節頭として扱う。旧拍子の次拍より前に変更点がある場合も変更点を先に返し、変更点から新分母の拍間隔へ切り替える。
- RTメトロノームは各grid lineをtempo mapでsampleへ解決し、bar lineにはaccent click、beat lineにはnormal clickを使う。
- callback内は既存の固定スロットと算術だけを使用し、meter map走査によるallocationはない。変更点を含む専用テストとworkspace既存RT allocation testsで違反0を確認した。

### Persistence / 後方互換

- project `SCHEMA_VERSION` を6から7へ更新した。
- schema 7は完全な `meter_map` を保存し、旧単一 `time_signature` fieldは新規保存しない。
- schema 1〜6のdocumentに `meter_map` がない場合、既存 `time_signature` を検証してorigin-only `MeterMap`を合成するmigrationを追加した。
- manifest load gateもschema 6を旧対応versionとして明示し、schema 7をcurrentとして受理する。
- schema 6単一拍子のmigrationと、schema 7位置付きmapの完全round-tripを専用テストで確認した。

### Tool API / MCP schema

- `COMMAND_SCHEMA_VERSION` を11から12へ更新した。
- 5つのmeter commandを個別のpublished command envelopeとして公開した。
- `ProjectOverview` に完全な `meter_segments` を追加し、既存 `time_signature` viewはorigin互換値として維持した。
- 全meter commandがschemaから取得できる回帰テストを追加した。

## 主な設計判断

- 位置付き拍子変更はその位置を新しい小節頭とした。これにより任意beat位置の変更でもbar/beat位相が一意になり、メトロノームaccentが変更点で確実に切り替わる。
- map編集API、command wiring、diff payload、permissionをTempoMapと対称にした。タスクに列挙された4コマンドに加え、既存 `DeleteTempoChange` の対称となる `DeleteMeterChange` も実装し、map編集のライフサイクルを閉じた。
- MeterMapはbeat-domainだけを保持する。sample anchorはTempoMapが唯一の変換責務を持ち、tempo変更やproject resampleとの二重状態を避けた。
- 旧APIは削除せずorigin facadeとして残した。既存Core/Tool呼び出し元を壊さず、新規コードだけが完全mapを参照できる。

## 追加した中核テスト

- `four_four_to_three_four_switches_bar_length_at_change`
  - 120 BPM / 48 kHzで4/4→3/4変更点をsample 96,000、次小節をsample 168,000として解決し、新小節長72,000 samplesを確認。
- `denominator_switches_beat_grid_and_change_always_starts_a_bar`
  - 4/4→3/8で変更点をbar、次の8分音符をbeat、3拍後を次barとして確認。
- `every_meter_command_undoes_and_redoes_exactly`
  - Add/Move/SetValue/Delete/SetOriginのbefore/after完全復元を確認。
- `set_time_signature_only_updates_origin_and_preserves_later_changes`
  - origin変更後も位置付きsegmentのID、位置、拍子値が不変であることを確認。
- `invalid_denominator_is_rejected_without_mutation`
  - 3/6を拒否し、Command Bus projectが不変であることを確認。
- `metronome_beat_and_bar_grid_switches_at_meter_change_without_rt_allocations`
  - 4/4→3/8でsample 96,000の変更点accent、108,000の新8分beat、114,000の非grid、132,000の次bar accentを確認し、全render callback allocation 0を確認。
- `schema_six_single_time_signature_migrates_to_origin_only_meter_map`
  - schema 6の7/8単一拍子がschema 7の1 segment mapへ移行することを確認。
- `schema_seven_positioned_meter_map_round_trips`
  - 位置付き変更のID、beat、拍子値をJSON round-tripで完全保持することを確認。
- `schema_v12_publishes_meter_map_commands`
  - 5 commandすべてがMCP公開schemaに現れることを確認。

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
- `cargo clippy --workspace -- -D warnings`: PASS（警告0）
- `cargo fmt --check`: PASS
- `cargo test`: PASS（workspace全テスト、失敗0）
  - `meter_map_0070`: 5 passed
  - `export_and_metronome_tests`: 3 passed
  - `persistence`: 16 passed
  - `tool_api`: 37 passed
  - `playback_phase0`: 55 passed / 2 ignored。ignoredは既存release-only measurement test。
- `git diff --check`: PASS

## 残課題

- 0070のCore/Engine/Persistence/MCP受け入れ条件に残課題なし。
- 位置付きmeter編集UIはタスク対象外であり、`apps/desktop` は変更していない。

## 作業ツリー運用

- 作業開始前から存在した `.floatdaw/`、`autosave/`、`manifests/`、`project.json`、`tmp/*` の未追跡ファイルには触れていない。
- commit / push / reset / cleanは実行していない。
