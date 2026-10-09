# 0054 録音機能 実装レポート

2026-07-12 時点の結果である。

## 結果

ソフトウェア側の受け入れ条件を満たした。CPAL と midir の実入力、NullBackend の合成入力、リアルタイム安全なリングバッファ、Service 側の WAV writer、BLAKE3 によるコンテンツアドレス方式のメディア取り込み、停止時の Command バッチの確定、undo、MIDI のノート化、カウントイン、ライブ表示、ACL / facade / TypeScript / UI を接続した。

モックの E2E は、「arm 相当の対象指定 → 合成入力 → 停止 → `AddMediaAsset + AddClip` の単一の履歴 → サンプルの照合 → undo」を検証する。MIDI は、既知の note-on / off のタイムスタンプを tick 単位で照合する。

## 主な実装

- `float-engine`
  - `AudioInputAdapter`、`AudioInputStream`、入力デバイスの型を追加した。
  - CPAL の入力デバイスの列挙、選択、入力ストリームを追加した。全サンプルフォーマットを、事前に確保した scratch で f32 に変換する。
  - NullBackend に、合成入力のストリームと block injection を追加した。
  - `AudioInputSink` → `rtrb` → `AudioRecordingWriter` → float WAV の経路を追加した。
  - overflow は、`BackendEvent::InputOverflow` と、アトミックなドロップカウンタで通知する。
  - 入力のピーク、キャプチャしたサンプル数、MIDI の受信ノートと最新のサンプルを、アトミックなモニターで公開する。
  - midir の入力ポートの列挙と接続、固定サイズの `MidiInputEvent` のリングバッファを追加した。
  - note-on と note-off のペアリング、サンプルから tempo map の tick への変換を行う。停止時に、終わっていないノートを閉じる。
  - 音声は `Record Audio N`（`AddMediaAsset + AddClip`）、MIDI は `Record MIDI N`（ノートを含む `AddClip`）として、単一の Command バッチで確定する。
  - 0 / 1 / 2 小節のカウントインのサンプル数を計算する。入力の先頭を正確に捨てるリアルタイムのゲートを追加した。
- desktop の facade と ACL
  - 一時的な arm、入力のソース、カウントイン、開始と停止、入力の列挙を追加した。
  - 音声のディスク writer は、専用の非リアルタイムのスレッドで、4 ms ごとにリングを排出する。
  - 停止後、WAV を既存の `MediaImportService` に渡す。BLAKE3 のハッシュ名で、original と proxy として登録する。
  - `recording_inputs`、`arm_recording`、`start_recording`、`stop_recording` を、Tauri の handler、permissions、main capability、ACL lint に同期した。
- React UI
  - Audio と MIDI のトラックヘッダーの arm ボタンと、種類別の入力のセレクタ。
  - トランスポートの録音ボタンと、カウントインのセレクタ。
  - 録音プレビュー領域、入力 overflow の警告、実行状態のポーリング。
  - ライブモニターとして、入力のレベルと受信した MIDI のノートを表示する。`types.ts` まで同期し、状態 API で取得する。
- 文書
  - `docs/adr/0054-midi-input.md` に、midir を採用した判断を記録した。

## スレッドとバッファの設計

Audio のコールバックは、CPAL がストリームを開くときに確保した format 変換の scratch を再利用する。各 f32 のサンプルを、単一プロデューサーの有界な `rtrb` へ push するだけである。コールバック内には、ヒープ確保、mutex、ファイル I/O はない。リングが満杯のときは待たずにサンプルを捨て、アトミックなカウンタを加算する。

Service 側のディスク writer スレッドが、コンシューマーを排出して、一時的な 32 bit float WAV に追記する。停止の順序は次のとおり。入力ストリームの停止 → writer の停止フラグ → 最後の drain と finalize → メディア取り込みと CAS → graph のコンパイルを含む Command のコミット。writer スレッドを起動する前に、ストリームの open と start を完了させる。open に失敗したときに、孤立した writer スレッドが残らないようにするためである。

MIDI のコールバックも、Copy 型の4フィールドのイベントを、有界なリングへ push するだけである。ノートのペアリング、ソート、tempo map の変換、clip の構築は、コールバックの外で行う。UI のモニターは `AtomicU32` / `AtomicU64` だけを読む。録音の arm、入力、カウントインそのものは、project と履歴には含めない。

カウントインは、project の tempo map と拍子から、整数のサンプル数を算出する。transport をプリロールの位置へ移動し、メトロノームと再生を開始する。入力のゲートが、カウントインに相当するサンプルの先頭を正確に除外する。確定した clip の配置は、録音を開始した時点に保存した transport のサンプル位置のままである。

## クレートの選定

- Audio：既存の `cpal 0.18.1` を、入力に拡張して使う。
- Ring：既存の `rtrb 0.3.4`。単一プロデューサー / 単一コンシューマーで、有界かつ非ブロッキングの特性を利用する。
- WAV：既存の workspace の `hound 3.5.1`。
- MIDI：`midir 0.11.0`。OS の MIDI API を engine の内側に隔離できる。0.10 は Linux で CPAL と異なる ALSA の世代をリンクして競合するため、採用しなかった。詳細は ADR に記録している。
- CAS：既存の `float-media::MediaImportService` の BLAKE3 による取り込みを再利用する。

## 受け入れテスト

`crates/float-engine/tests/recording_0054.rs` に、5つのテストを加えた。

1. 既知の 1 kHz の正弦波を NullBackend の入力へ注入する。1024 フレーム、配置サンプル 12345、レンダリングされた信号、`Record Audio 1` の履歴、undo 後の clip の消滅を検証する。
2. 8 サンプルのリングへ 32 サンプルをリアルタイムで push する。メモリ確保が 0 であること、24 サンプルの overflow イベントを検証する。
3. コールバックのブロックをまたぐカウントインのゲートが、4 サンプルを正確に除外することを検証する。
4. MIDI のオフセットを 12000 / 36000 / 48000 / 60000 サンプルとし、120 BPM で 480000 / 960000 tick などへ変換する。2つのノート、単一の履歴、undo を検証する。
5. 4/4、120 BPM の 1/2 小節のカウントインが、96000 / 192000 サンプルになることを検証する。

`TrackHeader.test.tsx` では、arm の有効状態、入力のセレクタ、Audio と MIDI のデバイスの絞り込みを検証した。既存の `capability_lint` も、新しい4つの command について、handler、permission、capability が完全に一致することを検証する。

## 検証の結果

最終の作業ツリーで次を実行し、すべて成功した。

| コマンド | 結果 |
|---|---|
| `cargo build` | 成功 |
| `cargo clippy -- -D warnings` | 成功（warning 0） |
| `cargo fmt --all --check`（workspace 全体） | 成功 |
| `cargo test` | 成功（明示的に ignore されている既存の性能テストを除き、失敗 0） |
| `apps/desktop`：`npx tsc -b` | 成功 |
| `apps/desktop`：`npx vitest run` | 成功（11ファイル、39テスト） |
| `apps/desktop`：`npm run build` | 成功（tsc と Vite の本番ビルド） |

## 実機での確認項目

以下は実機でのみ確認できる項目である。ソフトウェア側の自動テストの対象外である。

### マイクとオーディオ入力

- [ ] macOS のマイクの権限を許可し、入力のセレクタに内蔵または外部のマイクが列挙される。
- [ ] Audio トラックを arm し、選んだ入力で録音して停止すると、録音の波形の clip が、プレイヘッドの開始位置にできる。
- [ ] 録音中、入力のレベルと伸びていくプレビューが更新される。
- [ ] 1 小節 / 2 小節のカウントインの後、メトロノームのプリロールの後の演奏だけが clip に入る。
- [ ] 長時間または高負荷の録音で overflow が起きたとき、赤い「Input overflow」の表示が出る。
- [ ] 停止後の Undo / Redo で、録音の clip が消えたり戻ったりする。
- [ ] 保存と再起動の後も、コンテンツアドレス方式のメディアから録音が再生される。

### MIDI キーボード

- [ ] MIDI の入力のセレクタに、接続したキーボードが列挙される。
- [ ] MIDI トラックを arm して録音すると、受信したノートのライブ表示が更新される。
- [ ] note-on / off、ベロシティ、演奏のタイミング、録音を停止した時点まで保持したノートが、ピアノロールに反映される。
- [ ] 停止後の Undo / Redo で、MIDI の clip が消えたり戻ったりする。
- [ ] デバイスの取り外しと再接続の後、再列挙して選び直せば録音できる。

## 未解決事項と将来の項目

ソフトウェア側の受け入れゲートに、未解決の事項はない。実機に固有の権限、ドライバ、デバイスのタイムスタンプの確認は、上の実機での確認項目に分けた。

現在の未実装の範囲は、ループ録音、パンチイン / アウト、テイクとコンピングである（0054 のタスクの対象外）。将来は、多チャンネル入力のルーティング、ダイレクトモニタリングと入力モニタリングの音声、SysEx / CC の録音、デバイスのホットプラグのイベントを扱う専用 UI、長時間録音の復旧のジャーナルを検討する。
