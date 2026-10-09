# ステータス: 完了

タスク0032のPhase 4で、MIDI編集とピアノロールを実装した。

## 受け入れマトリクス

| # | 条件 | 結果 | 根拠 |
|---|---|---|---|
| 1 | MIDI のクリップとノートのモデルが JSON で往復する | 合格 | `midi_clip_roundtrips_through_json`。既存の persist の `save_load_roundtrip_preserves_complete_project` が workspace のテストで合格した |
| 2 | MIDI 編集が CommandBus の5段階（validate、dry-run、diff、権限、commit / propose）、undo、schema、注入の境界を通る | 合格 | `midi_note_commands_commit_diff_and_undo_through_command_bus`; `schema_v4_capabilities_publish_embedding_analysis`; `phase4_midi_commands_are_published` |
| 3 | ノートイベントの RT 経路が割り当て検査（allocation-gated）を通る | 合格 | `midi_note_synth_callback_path_is_allocation_free`。割り当て違反は0 |
| 4 | 内蔵シンセの決定性 | 合格 | `midi_builtin_synth_is_bit_exact` |
| 5 | ピアノロールの UI によるコマンド編集 | 合格 | `apps/desktop/src/App.test.tsx` の `piano roll command helpers`。UI は Batch コマンドを通じて MIDI ノートの追加、表示、選択、移動、長さ変更、削除、ベロシティ編集を行う |
| 6 | build / test / clippy / fmt | 合格 | `cargo test --workspace --all-targets`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo fmt --all -- --check`; `npm test -- --run`; `npx tsc -b`; `npm run build` |
| 7 | プラグイン、意味層、ML は未変更 | 合格 | `git diff --name-only` で、`float-core`、`float-engine`、`float-tools` の schema とテスト、`apps/desktop`、本報告書だけに変更があることを確認 |

## 追加・変更ファイル

- `crates/float-core/src/command.rs`: MIDI ノートのコマンドを実装した。追加、削除、移動、長さ変更、ベロシティ。コマンドは既存のスナップショットを通じて利用可能、安全、差分計算可能、undo 可能であり、schema に公開している。
- `crates/float-core/tests/command_bus_properties.rs`: MIDI コマンドの undo と注入境界、MIDI クリップの JSON 往復のテスト。
- `crates/float-engine/src/event.rs`: 割り当てのない `RtEvent::NoteOn` / `NoteOff` のブロックイベントのペイロードを追加した。
- `crates/float-engine/src/graph.rs`: MIDI クリップのノートをサンプル範囲にコンパイルし、決定的な最小限の sine シンセをレンダリングする。
- `crates/float-engine/tests/playback_phase0.rs`: MIDI の RT 割り当て検査と、シンセの決定性のテスト。
- `crates/float-tools/src/schema.rs`: `COMMAND_SCHEMA_VERSION` を 4 に上げた。
- `crates/float-tools/tests/tool_api.rs`: Phase 4 の MIDI コマンドの schema の利用可能性のテスト。
- `apps/desktop/src/*`: MIDI クリップの型付け、ピアノロール UI、MIDI トラックとクリップの作成、コマンドヘルパーのテスト、オーディオコンテンツの serde の形状の修正。
- `docs/reports/0032_phase4_midi_pianoroll.md`: 本報告書。

## RT の不変条件

MIDI ノートは、グラフのコンパイル時に `CompiledMidiNote` の値へ変換し、絶対サンプルの開始と終了を持たせる。RT のコールバックは、事前に確保したベクタを走査して決定的なサンプルを計算するだけである。割り当て、ロック、I/O は行わない。新しいノートの RT イベントのバリアントは、コピー可能な単純なペイロードである。キューがあふれても、ノートのイベントには SetParam の合体用メールボックスを使わない。note-on と note-off を合体させると順序の意味が壊れるためである。

## コマンドの同型性

MIDI の編集は通常の `Command` のバリアントであり、UI と AI の編集と同じ validate、dry-run、diff、権限、commit / propose の経路を通る。注入境界のテストでは、AI のアクターと、命令のように見える MIDI トラック名を使う。Core は名前をデータとして扱い、ポリシーはコマンドの種類と構造化された diff に基づく。

## 既知の限界

- 内蔵の MIDI 楽器は意図的に最小限にしている。決定的な sine の合成で、短いアタックとリリース以外のエンベロープはない。楽器の選択、サステイン、ピッチベンドには対応しない。
- ピアノロールの編集は、ドラッグ操作ではなくボタンとスライダによるコマンド駆動である。ノートを表示し、共通の Batch API を通じて追加、移動、長さ変更、ベロシティ、削除に対応する。
- `float-core` の `Project` 自体は serde で直接シリアライズしていない。project.json の往復は `float-persist` が担う。workspace の永続化の往復テストは合格した。

## 引き継ぎ

今後の作業では、次の3点を検討する。
- 複数選択の編集で、ノートの値の完全一致を超えて重複を区別する必要がある場合は、ノートの識別情報を豊かにする。
- ピアノロールにドラッグ操作を加える。
- プラグインの MIDI 入力が対象に入った時点で、MIDI ノートのイベントをホストされた楽器へ流す。
