# 0068a MIDI CC / ピッチベンド core/engine/synth/plugin 実装報告

## 実施結果

設計書 `docs/design/0068_midi_cc_pitchbend.md` を正典として、MIDI CC / PitchBend / ChannelPressure のデータモデル、編集コマンド、永続化、内蔵シンセの再生、コントローラのチェイス、CLAP / VST3 / AU への配送、MCP schema を実装した。

中核の受け入れ条件は、専用のテストで確認した。

- MIDI クリップの PitchBend により、`float.synth` の実際のレンダリングの音高が 440 Hz から約 493.88 Hz（+2 半音）へ変わる。
- CC64 の sustain と CC1 の filter modulation が、内蔵シンセに作用する。
- seek、非連続の再生、ループの折り返しに相当する位置で、直前の PitchBend / CC / ChannelPressure が、既定値にリセットされたあとに再送される。
- schema 5 の `events` が欠けた MIDI クリップは、schema 6 へ空の events として移行する。
- CLAP の raw MIDI、VST3 の `IMidiMapping` の parameter、AU の music-device MIDI、VST3 / AU 共通のサンドボックス共有メモリ（SHM）で、PB / CC が保持され、配送される。
- コントローラのチェイスを含む RT コールバックのメモリ確保の違反は 0。

UI（`apps/desktop`）は変更していない。

## 実施内容

### Core のデータモデル

- `MidiEventKind` を追加した。
  - `PitchBend { value: u16 }`（`0..=16383`。中央は `8192`）
  - `ControlChange { controller: u8, value: u8 }`（`0..=127`）
  - `ChannelPressure { value: u8 }`（`0..=127`）
- `MidiEvent { at: BeatTick, kind: MidiEventKind }` を追加した。
- `MidiClipContent.events: Vec<MidiEvent>` を `#[serde(default)]` 付きで加えた。旧 JSON で欠けているフィールドは、空の配列として読む。
- クリップの検証に、イベントの位置と、型付きの MIDI 値の範囲の検査を加えた。
- split、開始の trim、終了の trim で、MIDI events を notes と同じクリップ内の時間の規約に従って分割、移動、除外する。

### Command、diff、capability

- 次の 4 つのコマンドを追加した。
  - `AddMidiEvents { clip, events }`
  - `DeleteMidiEvents { clip, indices }`
  - `MoveMidiEvents { clip, indices, delta_ticks }`
  - `SetMidiEventValue { clip, index, value }`
- index の範囲、重複した index、負の方向の移動での BeatTick の下限、イベントの種類ごとの値の範囲を検証する。
- イベントの一覧は時刻順に、安定したソートを行う。同じ時刻のイベントは、入力の順序を保つ。
- 構造化された diff に `DiffValue::MidiEvents` を加えた。
- 既存のスナップショット履歴により、一括操作の取り消し / やり直しでイベントの一覧を完全に復元する。
- capability カタログと公開されるコマンド schema に、4 つのコマンドを加えた。

### Engine とコントローラのチェイス

- `RtEvent` に `PitchBend` / `ControlChange` / `ChannelPressure` を加えた。
- MIDI イベントは、graph のコンパイル時に絶対のサンプル位置へ変換する。コールバックの中では、固定のベクタを走査するだけで、サンプル単位の正確な送出を行う。
- 内蔵の instrument と、外部の MIDI processor の両方の経路で、非連続のソースサンプルを検出すると、コントローラのチェイスを実行する。
- チェイスは、まずプロトコルの既定値を送る。PitchBend は中央、ChannelPressure は 0、クリップ内に存在する各 CC は 0。そのあと、その位置より前の最新の値を再送する。これにより、過去の古い状態を残さず、seek と loop start の状態を復元する。
- コントローラのチェイスは、note のチェイスの on / off とは独立して、常に行う。note のチェイスの既存の設定の意味は変えていない。
- イベントの送出、チェイス、外部キューへの push は、いずれもコールバックの中で確保を行わない。

### `float.synth`

- グローバルの PitchBend の状態を加えた。全 voice の oscillator の周波数へ、既定の ±2 半音の範囲で適用する。
- CC64 の sustain pedal を実装した。pedal が on の間の note-off は、voice の release を保留する。pedal を off にすると、保留した voice を release する。
- CC1 の mod wheel を、filter cutoff の modulation として実装した。
- ChannelPressure は状態を保持するが、設計で許容されたとおり、音には影響させない。
- 未知の CC は、無害に無視する。

### CLAP / VST3 / AU / サンドボックス

- CLAP の retained block event を、MIDI の note 専用のベクタから、native note event と raw MIDI event を共存できる型へ拡張した。
- 既存の note-on / off は、CLAP の native note event のまま維持する。PB / CC / pressure だけを、raw MIDI 1.0（`E0` / `B0` / `D0`）で配送する。
- サンドボックス SHM の既存の note event スロットを、raw 3 バイトの MIDI メッセージへ一般化した。VST3 / AU の子プロセスが、既存のブロック配送の経路で読む。
- VST3 のブリッジは、初期化の時に `IMidiMapping` のコントローラ割り当てを、固定の配列にキャッシュする。コールバックでは、PB / CC / pressure を、正規化された parameter のキューへ変換する。RT の中で mapping の問い合わせや確保は行わない。
- AU は、型付きの `AuMidiEvent` を既存の `MusicDeviceMIDIEvent` の経路へ渡す。GraphCompiler に、AU サンドボックスの processor を構築する経路を加えた。

### Persist と MCP schema

- `float-persist::SCHEMA_VERSION` を 5 から 6 に更新した。
- schema 1〜5 は引き続き受け入れる。ロード後に metadata を schema 6 へ正規化する。
- `float-tools::COMMAND_SCHEMA_VERSION` を 10 から 11 に更新した。
- capabilities と 4 つの新しいコマンド schema の回帰テストを更新した。

## 主な設計判断

- Delete / Move は、設計書が許容する index による指定を採用した。重複する同じ値のイベントも、曖昧さなく編集できるためである。
- コントローラのチェイスでは、最新の値だけを送る前に、プロトコルの既定値を送る。seek 元で保持された PB / CC が、seek 先に該当するイベントがない場合にも残らないようにするためである。
- チェイスの対象のイベントは、seek / loop の到達サンプルより厳密に前（`event.sample < source_sample`）とする。到達サンプルの上のイベントは、通常の送出で 1 回だけ処理する。
- CLAP の note は raw MIDI へ置き換えず、native note event のまま残した。既存の外部 instrument の note の表現との互換を保ちつつ、コントローラの語彙だけを拡張するためである。
- VST3 のコントローラは、旧来の event を component へ直接渡さない。VST3 の規約どおり、`IMidiMapping` を介して parameter changes へ変換する。

## 追加と更新した中核のテスト

- `midi_event_commands_validate_commit_diff_and_undo`
  - 4 つのコマンド、型付きの検証、diff、取り消しを確認した。
- `synth_pitch_bend_changes_rendered_frequency_by_two_semitones`
  - DSP 出力の 440 Hz と、+2 半音の周波数の比を数値で確認した。
- `midi_clip_pitch_bend_changes_builtin_synth_rendered_pitch`
  - クリップのイベントから、graph の送出、`float.synth` の出力まで、440 Hz / 約 493.88 Hz になることを確認した。
- `synth_cc64_holds_released_voice_until_pedal_is_lifted`
  - pedal を離すまで、voice が保持されることを確認した。
- `synth_cc1_changes_filter_response`
  - CC1 による render 出力の差を確認した。
- `controller_chase_replays_latest_pitch_bend_cc_and_pressure_at_discontinuities`
  - seek / loop に相当する 2 つの位置で、PB / CC / pressure の既定値と直近の値の送信列を数値で確認した。
- `controller_chase_restores_pitch_bend_on_seek_and_loop_wrap`
  - seek 先は約 493.88 Hz、wrap 先は 440 Hz へ戻ることを、実際のレンダリングで確認した。
- `loop_wrap_and_note_chase_are_allocation_free`
  - PB / CC のイベントを含む loop wrap のコールバックで、メモリ確保の違反が 0 であることを確認した。
- `schema_five_midi_clip_without_events_migrates_to_empty_events`
  - schema 5 で `events` がない場合の後方互換。
- `midi_expression_events_round_trip_in_schema_six`
  - PB / CC の永続化の往復（ラウンドトリップ）。
- CLAP / VST3 / AU / サンドボックスの配送の契約テスト
  - raw bytes、VST3 の mapping のコントローラと正規化された値、SHM での保持を確認した。
- `phase4_midi_commands_are_published`
  - MCP に 4 つのコマンド schema が公開されることを確認した。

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

- `cargo build`：合格（dev profile）
- `cargo clippy --workspace -- -D warnings`：合格（warning 0）
- `cargo test`：合格（workspace 全体、失敗 0）
  - `float-engine/tests/playback_phase0.rs`：55 passed / 2 ignored。ignored は既存のリリースビルド専用の計測テスト
  - `float-persist/tests/persistence.rs`：14 passed
  - `float-tools/tests/tool_api.rs`：36 passed
  - `float-plugin-sandbox/tests/sandbox.rs`：13 passed
- `cargo fmt --check`（workspace 全体）：不合格。今回の変更の対象外の `apps/desktop/src-tauri/src/commands.rs` と `apps/desktop/src-tauri/src/lib.rs` に、既存の rustfmt の差分が 2 箇所あるため。0068a の変更ファイルに fmt の差分はない。
- `cargo fmt --check -p float-au -p float-clap-host-adapter -p float-core -p float-dsp -p float-engine -p float-persist -p float-plugin-sandbox -p float-plugin -p float-tools -p float-vst3`：合格
- `git diff --check`：合格

## 残課題

- 0068a の core / engine / synth / plugin / persist / MCP の中核の受け入れ条件に、残課題はない。
- workspace 全体の `cargo fmt --check` を通すには、`apps/desktop` の既存の 2 箇所を rustfmt する必要がある。この箇所は今回の変更対象外のため未修正のままである。
- UI の CC / PB のレーンは、設計どおり 0068b の対象であり、未実装である。
