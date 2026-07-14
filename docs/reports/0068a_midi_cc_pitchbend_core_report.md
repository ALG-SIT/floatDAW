# 0068a MIDI CC / ピッチベンド core/engine/synth/plugin 実装報告

## 使用モデル

- OpenAI Codex (GPT-5)

## 実施結果

設計書 `docs/design/0068_midi_cc_pitchbend.md` を正典として、MIDI CC / PitchBend / ChannelPressure のデータモデル、編集コマンド、永続化、内蔵シンセ再生、コントローラチェイス、CLAP/VST3/AU 配送、MCP schema を実装した。

中核受け入れ条件は専用テストで確認済みである。

- MIDI clip の PitchBend が `float.synth` の実レンダリング音高を 440 Hz から約 493.88 Hz（+2半音）へ変更する。
- CC64 sustain と CC1 filter modulation が内蔵シンセへ作用する。
- seek / 非連続再生 / loop 折返し相当位置で、直前の PitchBend / CC / ChannelPressure が既定値リセット後に再送される。
- schema 5 の `events` 欠落 MIDI clip は schema 6 へ空 events として移行する。
- CLAP raw MIDI、VST3 `IMidiMapping` parameter、AU music-device MIDI、VST3/AU 共通 sandbox SHM に PB/CC が保持・配送される。
- controller chase を含む RT callback allocation guard は違反 0。

UI (`apps/desktop`) は変更していない。

## 実施内容

### Core データモデル

- `MidiEventKind` を追加した。
  - `PitchBend { value: u16 }` (`0..=16383`, center `8192`)
  - `ControlChange { controller: u8, value: u8 }` (`0..=127`)
  - `ChannelPressure { value: u8 }` (`0..=127`)
- `MidiEvent { at: BeatTick, kind: MidiEventKind }` を追加した。
- `MidiClipContent.events: Vec<MidiEvent>` を `#[serde(default)]` 付きで追加し、旧 JSON の欠落 field を空配列として読む。
- clip validation に event position と typed MIDI value range の検査を追加した。
- split / start trim / end trim で MIDI events を notes と同じ clip-local 時間規約に従って分割・移動・除外する。

### Command / diff / capability

- 以下の available command を追加した。
  - `AddMidiEvents { clip, events }`
  - `DeleteMidiEvents { clip, indices }`
  - `MoveMidiEvents { clip, indices, delta_ticks }`
  - `SetMidiEventValue { clip, index, value }`
- index bounds、重複 index、負方向移動時の BeatTick 下限、event kind ごとの value range を検証する。
- event list は時刻順に安定 sort し、同時刻 event の入力順を保持する。
- structured diff に `DiffValue::MidiEvents` を追加した。
- 既存 snapshot history により batch の undo/redo で event list を完全復元する。
- capability catalog と published command schema に4コマンドを追加した。

### Engine / controller chase

- `RtEvent` に `PitchBend` / `ControlChange` / `ChannelPressure` を追加した。
- MIDI events を graph compile 時に absolute sample へ変換し、callback 内では固定 vector の走査だけで sample-accurate dispatch する。
- 内蔵 instrument と external MIDI processor の両経路で、非連続 source sample を検出すると controller chase を実行する。
- chase は PitchBend center、ChannelPressure zero、clip 内に存在する各 CC の zero を先に送り、その位置より前の最新値を再送する。これにより過去の stale state を残さず seek / loop start の状態を復元する。
- controller chase は note chase の on/off と独立して常時行い、note chase setting の既存意味を変更していない。
- event dispatch、chase、external queue push は callback 内 allocation 0。

### `float.synth`

- global PitchBend state を追加し、全 voice の oscillator frequency に既定 ±2 semitone range で適用した。
- CC64 sustain pedal を実装した。pedal on 中の note-off は voice release を保留し、pedal off で保留 voice を release する。
- CC1 mod wheel を filter cutoff modulation として実装した。
- ChannelPressure は状態を保持するが、設計許容どおり音響処理上は無害に無視する。
- unknown CC は無害に無視する。

### CLAP / VST3 / AU / sandbox

- CLAP retained block event を MIDI note 専用 vector から、native note event と raw MIDI event を共存できる型へ拡張した。
- 既存 note-on/off は CLAP native note event のまま維持し、PB/CC/pressure のみ raw MIDI 1.0 (`E0` / `B0` / `D0`) で配送する。
- sandbox SHM の既存 note event slot を raw 3-byte MIDI message に一般化し、VST3/AU child の既存 block delivery 経路で読む。
- VST3 bridge は初期化時に `IMidiMapping` の controller assignment を固定配列へ cache し、callback では PB/CC/pressure を normalized parameter queue へ変換する。RT 中の mapping query / allocation はない。
- AU は typed `AuMidiEvent` を既存 `MusicDeviceMIDIEvent` 経路へ渡す。GraphCompiler に AU sandbox processor の構築経路を追加した。

### Persist / MCP schema

- `float-persist::SCHEMA_VERSION`: `5 -> 6`。
- schema 1～5 を引き続き受理し、ロード後 metadata を schema 6 へ正規化する。
- `float-tools::COMMAND_SCHEMA_VERSION`: `10 -> 11`。
- capabilities と4つの新 command schema の回帰テストを更新した。

## 主な設計判断

- Delete/Move は設計書が許容する index 指定を採用した。重複する同値 event も曖昧なく編集できるためである。
- controller chase は「最新値だけ送る」前に protocol default を送る。seek 元で保持された PB/CC が、seek 先に該当 event がない場合も残留しないようにするためである。
- chase 対象 event は seek/loop 到達 sample より厳密に前 (`event.sample < source_sample`) とし、到達 sample 上の event は通常 dispatch で1回処理する。
- CLAP note を raw MIDI へ置換せず native note event のまま残した。既存外部 instrument の note dialect 互換を維持しながら controller 語彙だけを拡張するためである。
- VST3 controller は legacy event を component へ直接渡さず、VST3 規約どおり `IMidiMapping` を介して parameter changes に変換した。

## 追加・更新した中核テスト

- `midi_event_commands_validate_commit_diff_and_undo`
  - 4 command、typed validation、diff、undo を確認。
- `synth_pitch_bend_changes_rendered_frequency_by_two_semitones`
  - DSP 出力の 440 Hz と +2半音 frequency ratio を数値確認。
- `midi_clip_pitch_bend_changes_builtin_synth_rendered_pitch`
  - clip event → graph dispatch → `float.synth` output が 440 Hz / 約493.88 Hzになることを確認。
- `synth_cc64_holds_released_voice_until_pedal_is_lifted`
  - pedal release まで voice が保持されることを確認。
- `synth_cc1_changes_filter_response`
  - CC1 による render output 差を確認。
- `controller_chase_replays_latest_pitch_bend_cc_and_pressure_at_discontinuities`
  - seek/loop相当の2位置で PB/CC/pressure の既定値と直近値の送信列を数値確認。
- `controller_chase_restores_pitch_bend_on_seek_and_loop_wrap`
  - seek先が約493.88 Hz、wrap先が440 Hzへ戻ることを実レンダリングで確認。
- `loop_wrap_and_note_chase_are_allocation_free`
  - PB/CC events を含む loop wrap callback で allocation violation 0。
- `schema_five_midi_clip_without_events_migrates_to_empty_events`
  - schema 5 / events欠落の後方互換。
- `midi_expression_events_round_trip_in_schema_six`
  - PB/CC persist roundtrip。
- CLAP/VST3/AU/sandbox の配送契約テスト
  - raw bytes、VST3 mapping controller/normalized value、SHM保持を確認。
- `phase4_midi_commands_are_published`
  - MCP に4 command schema が公開されることを確認。

## 変更ファイル

- `crates/float-core/src/clip.rs`
- `crates/float-core/src/command.rs`
- `crates/float-core/tests/command_bus_properties.rs`
- `crates/float-core/tests/command_vocabulary_0051.rs`
- `crates/float-core/tests/time_clip_properties.rs`
- `crates/float-dsp/src/lib.rs`
- `crates/float-plugin/src/lib.rs`
- `crates/float-engine/src/event.rs`
- `crates/float-engine/src/graph.rs`
- `crates/float-engine/src/recording.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-clap-host-adapter/src/lib.rs`
- `crates/float-plugin-sandbox/src/lib.rs`
- `crates/float-plugin-sandbox/tests/sandbox.rs`
- `crates/float-vst3/src/lib.rs`
- `crates/float-vst3/src/bridge.cpp`
- `crates/float-au/src/lib.rs`
- `crates/float-persist/src/lib.rs`
- `crates/float-persist/src/schema.rs`
- `crates/float-persist/tests/persistence.rs`
- `crates/float-tools/src/schema.rs`
- `crates/float-tools/tests/tool_api.rs`
- `docs/reports/0068a_midi_cc_pitchbend_core_report.md`

## 実行コマンドと結果

- `cargo build`: PASS (`dev` profile、22.42s)
- `cargo clippy --workspace -- -D warnings`: PASS（警告0、13.30s）
- `cargo test`: PASS（workspace全テスト、失敗0）
  - `float-engine/tests/playback_phase0.rs`: 55 passed / 2 ignored。ignored は既存 release-only measurement tests。
  - `float-persist/tests/persistence.rs`: 14 passed。
  - `float-tools/tests/tool_api.rs`: 36 passed。
  - `float-plugin-sandbox/tests/sandbox.rs`: 13 passed。
- `cargo fmt --check`: FAIL。今回の変更対象外かつ変更禁止の `apps/desktop/src-tauri/src/commands.rs` と `apps/desktop/src-tauri/src/lib.rs` に既存 rustfmt 差分が2箇所あるため。0068a の変更ファイルには fmt 差分なし。
- `cargo fmt --check -p float-au -p float-clap-host-adapter -p float-core -p float-dsp -p float-engine -p float-persist -p float-plugin-sandbox -p float-plugin -p float-tools -p float-vst3`: PASS。
- `git diff --check`: PASS。

## 残課題

- 0068a の core/engine/synth/plugin/persist/MCP の中核受け入れ条件に残課題なし。
- workspace exact `cargo fmt --check` を緑にするには、タスクで変更禁止された `apps/desktop` の既存2箇所を rustfmt する必要がある。本タスクでは禁止範囲を優先して変更していない。
- UI CC/PB lane は設計どおり 0068b の対象であり未実装。

## git status --short 要約

- 本タスクの tracked 変更は core / DSP / engine / plugin adapters / persist / tools の22ファイル。
- 本報告書は新規 untracked file。
- `apps/desktop` の tracked diff はない。
- 作業開始前から存在した `.floatdaw/`、`autosave/`、`manifests/`、`project.json`、`crates/float-core/tests/clip_crossfade_0069.rs`、`tmp/*` の untracked files には触れていない。
- commit / push / reset / clean は実行していない。

## git diff --stat 要約

- 報告書作成後の tracked 実装差分: 22 files changed, 1692 insertions(+), 99 deletions(-)。
- `git diff --stat` は untracked の本報告書を集計しない。
