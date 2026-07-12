# 0054 録音機能 実装レポート

実施日: 2026-07-12  
担当: Codex

## 結果

タスク 0054 のソフトウェア側受け入れ条件を完了した。CPAL/midir の実入力、NullBackend の合成入力、RT-safe ring、Service 側 WAV writer、BLAKE3 content-addressed media import、停止時の Command バッチ確定、undo、MIDI note 化、カウントイン、ライブ表示、ACL/facade/TypeScript/UI を接続した。

モック E2E は「アーム相当の対象指定 → 合成入力 → 停止 → `AddMediaAsset + AddClip` の単一履歴 → サンプル照合 → undo」を固定し、MIDI についても既知 note-on/off のタイムスタンプを tick 単位で照合している。

## 主な実装差分

- `float-engine`
  - `AudioInputAdapter` / `AudioInputStream` / input device types を追加。
  - CPAL input device 列挙・選択・入力 stream を追加。全 sample format を事前確保 scratch で f32 変換する。
  - NullBackend に合成入力 stream と block injection を追加。
  - `AudioInputSink` → `rtrb` → `AudioRecordingWriter` → float WAV の経路を追加。
  - overflow を `BackendEvent::InputOverflow` と atomic drop counter で公開。
  - input peak、capture samples、MIDI received note/latest sample を atomic monitor で公開。
  - midir input port 列挙・接続と固定サイズ `MidiInputEvent` ring を追加。
  - note-on/off pairing、sample → tempo-map tick 変換、未終了 note の stop close を追加。
  - 音声の `Record Audio N`（`AddMediaAsset + AddClip`）、MIDI の `Record MIDI N`（notes を含む `AddClip`）を単一 Command batch で確定。
  - 0/1/2 bar の count-in sample 計算と、入力 prefix を正確に捨てる RT gate を追加。
- desktop façade / ACL
  - transient arm、input source、count-in、start/stop、input enumeration を追加。
  - 音声 disk writer は専用非 RT thread で 4 ms ごとに ring を排出する。
  - 停止後に WAV を既存 `MediaImportService` へ渡し、BLAKE3 hash 名の original/proxy として登録する。
  - `recording_inputs` / `arm_recording` / `start_recording` / `stop_recording` を Tauri handler、permissions、main capability、ACL lint に同期。
- React UI
  - Audio/MIDI track header の arm button と種類別 input selector。
  - transport の record button、count-in selector。
  - recording preview frames、input overflow alert、runtime status polling。
  - live monitor 型として input level / received MIDI note を `types.ts` まで同期（状態 API で取得可能）。
- 文書
  - `docs/adr/0054-midi-input.md` に midir 採用判断を記録。

## スレッド / バッファ設計

Audio callback は CPAL が stream open 時に確保した format-conversion scratch を再利用し、各 f32 sample を単一 producer の bounded `rtrb` へ push するだけである。callback 内に heap allocation、mutex、filesystem I/O はない。ring full 時は待機せず sample を drop し、atomic counter を加算する。

Service 側 disk writer thread が consumer を排出して temporary 32-bit float WAV に追記する。停止順序は input stream stop → writer stop flag → 最終 drain/finalize → media import/CAS → graph compile を含む Command commit。writer thread の起動より前に stream open/start を完了させ、open failure 時に孤立 writer thread が残らないようにした。

MIDI callback も 4 field の Copy event を bounded ring へ push するだけである。note pairing、sorting、tempo-map conversion、clip construction は callback 外で行う。UI monitor は `AtomicU32/AtomicU64` のみを読み、record arm/input/count-in 自体は project/history に含めない。

Count-in は project tempo map と拍子から整数 sample 数を算出する。transport を pre-roll 位置へ seek して metronome/play を開始し、入力 gate が count-in に相当する sample prefix を正確に除外する。確定 clip の placement は record 開始時に保存した transport sample のままである。

## クレート選定

- Audio: 既存 `cpal 0.18.1` を input に拡張。
- Ring: 既存 `rtrb 0.3.4`。single producer/single consumer と bounded/非 blocking 特性を利用。
- WAV: 既存 workspace `hound 3.5.1`。
- MIDI: `midir 0.11.0`。OS MIDI API を engine 内へ隔離できる。0.10 は Linux で CPAL と異なる ALSA 世代をリンクして競合するため不採用。詳細は ADR 参照。
- CAS: 既存 `float-media::MediaImportService` の BLAKE3 import を再利用。

## 受け入れテスト

`crates/float-engine/tests/recording_0054.rs` に 5 test を追加した。

1. 1 kHz 既知正弦波を NullBackend input へ注入し、1024 frames、placement sample 12345、rendered signal、`Record Audio 1` history、undo 後の clip 消滅を検証。
2. 8 sample ring へ 32 samples を RT pushし、allocation 0 と 24 sample overflow event を検証。
3. callback block をまたぐ count-in gate が 4 samples を正確に除外することを検証。
4. MIDI offsets 12000/36000/48000/60000 samples を 120 BPM で 480000/960000 tick 等へ変換し、2 notes、単一 history、undo を検証。
5. 4/4・120 BPM の 1/2 bar count-in が 96000/192000 samples になることを検証。

`TrackHeader.test.tsx` では arm active state、input selector、Audio/MIDI device filtering を検証した。既存 `capability_lint` も新規4 command の handler/permission/capability 完全一致を検証する。

## 指定検証結果

最終作業ツリーで以下を実行し、すべて成功した。

| コマンド | 結果 |
|---|---|
| `cargo build` | PASS |
| `cargo clippy -- -D warnings` | PASS（warning 0） |
| `cargo fmt --check`（workspace のため `cargo fmt --all --check`） | PASS |
| `cargo test` | PASS（既存の明示的 ignored performance test を除き failure 0） |
| `apps/desktop: npx tsc -b` | PASS |
| `apps/desktop: npx vitest run` | PASS（11 files / 39 tests） |
| `apps/desktop: npm run build` | PASS（tsc + Vite production build） |

## maluyuu 手動確認チェックリスト

### マイク / オーディオ入力

- [ ] macOS のマイク権限を許可し、input selector に内蔵/外部マイクが列挙される。
- [ ] Audio track を arm し、選択した input で record → stop すると録音波形 clip が playhead 開始位置へ生成される。
- [ ] 録音中に入力 level と伸長 preview が更新される。
- [ ] 1 bar / 2 bar count-in で metronome pre-roll 後の演奏だけが clip に入る。
- [ ] 長時間/高負荷録音で overflow が起きた場合、赤い `Input overflow` 表示が出る。
- [ ] stop 後の Undo/Redo で録音 clip が消滅/復元する。
- [ ] 保存・再起動後も content-addressed media から録音が再生される。

### MIDI キーボード

- [ ] MIDI input selector に接続 keyboard が列挙される。
- [ ] MIDI track を arm して record し、受信 note のライブ表示が更新される。
- [ ] note-on/off、velocity、演奏タイミング、録音停止時点まで保持した note が piano roll に反映される。
- [ ] stop 後の Undo/Redo で MIDI clip が消滅/復元する。
- [ ] device disconnect/reconnect 後に再列挙・再選択して録音できる。

## 未解決事項 / 将来項目

ソフトウェア受け入れゲートに未解決事項はない。実機固有の permission、driver、device timestamp の確認は上記手動チェックに分離した。

タスク外として指定された loop recording、punch in/out、takes/comping は未実装。加えて将来は multi-channel input routing、direct/input monitoring audio、SysEx/CC recording、device hotplug event の専用 UI、長時間録音 recovery journal を検討する。
