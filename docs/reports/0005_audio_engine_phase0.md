# Audio Engine Phase 0 実装レポート

- 日付: 2026-06-11
- 範囲: `AudioBackendAdapter`、WAV の取り込みとプロキシ、Phase 0 の再生グラフ、Engine Service
- 結果: 完了
- プラットフォーム: Apple Silicon（`arm64`）、macOS 27.0 build 26A5353q
- ツールチェーン: Rust/Cargo 1.90.0

## 結果の要約

Phase 0 では、次の1本のエンドツーエンドの経路が動く。

```text
WAV
  -> float-media: decode / hash / copied original / project-rate f32 proxy
  -> AddMediaAsset Command
  -> AddTrack + AddClip Commands
  -> EngineService draft compile validation
  -> CommandBus commit
  -> SharedCell graph publish
  -> NullBackend or CpalBackend callback
  -> atomic save_project
```

ワークスペースの自動テストの結果は、52件成功、0件失敗、1件無視。無視されたテストは、既存の10,000回の basedrop 採用ゲートの全件版である。CI 向けの規模の版は有効のまま残す。新しいプロダクト経路の入れ替えテストは、RT ループが動き続けている間に、500回のコミット済みの編集を行う。

今回追加した自前のコードには、`unsafe` のブロックも `unsafe impl` もない。

## Phase 0 の明示的な範囲

- プロキシの再生は、すべて `Arc<[f32]>` としてメモリに常駐させる。mmap と先読みのストリーミングは Phase 1 の作業である。
- ピークのピラミッドは生成しない。
- 受け付ける取り込み形式は WAV だけである。入力は RIFF/RF64 の WAVE ヘッダを持つ必要がある。
- MP3、AAC、FLAC などの圧縮形式や、その他の取り込み形式は後のフェーズの作業である。
- グラフの構成は Audio Track のみ。
  `ClipPlayer -> clip gain/fades -> Track gain/balance pan -> mute/solo -> Master sum`
- バス、センド、プラグイン、PDC、録音、書き出しは実装しない。
- `StretchMode::Rate` と `FitMusicalLength` は、グラフのコンパイル時に拒否する。
- 任意の最適化である `original == proxy` は実装しない。すべての取り込みで、コピーした原本と、別の f32 の WAV プロキシを書き出す。同じサンプルレートの f32 WAV の場合も同様である。

## モジュールの構成と公開API

### float-core

純粋なプロジェクト状態のサポートだけを追加した。

- `CommandKind::AddMediaAsset`
- `AddMediaAsset { asset: MediaAsset }`
- `Command::AddMediaAsset`
- `DiffTarget::Media`
- `DiffValue::MediaAsset`
- `Project::media_asset`

このコマンドは `Available` かつ `Safe` である。ID の重複と、必須のプロキシおよびハッシュの参照を検証する。変更するのは不変のプロジェクトの下書きだけで、構造的な差分と履歴に参加し、I/O を含まない。

### float-media

公開API:

- `MediaImportService`
- `ImportedMedia`
- `MediaBuffer`
- `MediaError`

`MediaImportService::import_wav` は次を行う。

1. プロジェクトのファイルを作る前に、WAV のヘッダを拒否する。
2. 元のソースのバイト列そのものに対して BLAKE3 を計算する。
3. `media/original/{hash}.wav` にコピーする。
4. Symphonia 0.6 で WAV／PCM をデコードし、インターリーブした f32 にする。
5. ソースのサンプルレートがプロジェクトのサンプルレートと異なる場合は、Rubato 0.16.2 の FFT によるサンプルレート変換を行う。
6. PCM f32 の WAV を `media/proxy/{hash}-{project_sr}.wav` に書き出す。
7. `MediaAsset(storage_mode = CopiedOriginal)` と、メモリに常駐する `MediaBuffer` を返す。

原本とプロキシのすべてのファイル I/O は `float-media` に閉じ込める。RT のグラフが受け取るのは、クローンしたサンプルの `Arc` のハンドルだけである。

### float-engine/backend

バックエンドに依存しない公開API:

- `AudioBackendAdapter`
- `AudioOutputStream`
- `StreamRequest`
- `DeviceInfo`
- `BackendCapabilities`
- `AudioSampleFormat`
- `SupportedBufferSize`
- `CapabilitySupport`
- `BackendEvent`
- `AudioError` / `AudioErrorKind`
- `CpalBackend` / `CpalOutputStream`
- `NullBackend` / `NullOutputStream`

CPAL 0.18.1 の import は `backend/cpal_backend.rs` に閉じ込める。

`NullBackend` はハードウェアのデバイスを列挙せず、呼び出し側が所有する出力バッファを通して、固定サイズのコールバックを手動で駆動する。CI とゴールデンテストは、このバックエンドだけを使う。

### float-engine/graph

公開API:

- `PlaybackMedia`
- `GraphCompiler`
- `CompiledGraph`
- `GraphCompileError`

`GraphCompiler` は、すべてのクリップの開始位置を `ClipPlacement::resolve_to_sample` で解決する。コンパイル済みのクリップは、`Arc<[f32]>` のサンプルへの直接の参照を持つ。RT はメディアのレジストリもハッシュマップの検索も行わない。

中央のパンは、バランスの意味（`L=1, R=1`）を使う。そのため、ステレオで0 dB のパススルーはビット単位で一致する。モノラルのプロキシはステレオに複製する。3チャンネル以上のプロキシでは、Phase 0 は最初の2チャンネルを再生する。チャンネル配置とダウンミックスの方針は未解決のままである。

### float-engine/runtime

公開API:

- `PlaybackRuntime`
- `RtProcessor`
- `RuntimeMetrics`
- `RuntimeShutdownError`
- `TransportControl`
- `RtEventSender`
- `BlockEvent`
- `RtEvent::SetParam`
- `RtTrackParameter::{GainDb, Pan}`

`SharedCell<CompiledGraph>` は、Service からの公開と RT からの読み取りの間だけで使う。引退した各グラフには、drop の監査を付ける。`PlaybackRuntime::shutdown` は、バックエンドが所有する `RtProcessor` が drop されることを求める。そのうえで最後のグラフをキューに入れ、Service が所有する Collector を実行し、グラフの回収を assert し、`Collector::try_cleanup` を呼ぶ。

Phase 0 には、プラグインの制御側はない。実装したグラフの監査が、v3.2 の手順のプロダクト経路の基盤になる。

```text
publish new graph
  -> RT releases old Shared
  -> Service Collector reclaims old graph
  -> only then retire plan completes
```

### RT のイベントキュー

主要なイベントの経路は、あらかじめ確保した `rtrb` の SPSC キューである。

キューが満杯のとき、SetParam のイベントは `(TrackId, parameter)` ごとに、あらかじめ確保した固定数のアトミックなメールボックスへ統合する。各メールボックスは有界の seqlock で読み取り、最新の値だけを保持する。RT は、キューの先頭とメールボックスのイベントを `sample_offset` で統合する。

オフセット `0`、中央、最後のサンプル（`block_len - 1`）、および `offset == block_len` の拒否をテストしている。容量1のキューが満杯のときの last-write-wins もテストしている。

### float-engine/service

統合の層は `float-engine` に置く。グラフのコンパイル、公開、トランスポートとイベントのランタイム、バックエンドに面した RT からの切り離しを所有するためである。まだアプリのシェルは存在しない。

公開API:

- `EngineService`
- `EngineServiceThread`
- `EngineServiceError`
- `EngineServiceThreadError`
- `service_user_context`

`EngineService::apply_batch` は、まず Core の提案の下書きを取得し、その下書きをコンパイルしてから、`CommandBus::commit_draft` を呼ぶ。そのため、対応していないグラフが、この Service の経路を通じてコミット済みのプロジェクト状態になることはない。

`EngineServiceThread` は、名前を付けた `float-audio-service` のスレッドで動く。適用、取り込み、イベントの追加、保存、回収、シャットダウンのための、同期的なリクエストとレスポンスの操作を公開する。Service がそのスレッドへ移る前に、`RtProcessor` を切り離す。

## CPAL の能力とイベントの対応

| 項目 | CPAL アダプタの結果 |
| --- | --- |
| サンプルフォーマット | 対応しているすべての出力構成から報告する |
| 対応するバッファサイズ | 別々の範囲、または `Unknown` として報告する |
| 既定のサンプルレート | 既定の出力構成から報告する |
| 排他モード | `Unknown`。CPAL には、開く前に移植可能な形で問い合わせる方法がない |
| 共有モード | `Unknown`。CPAL には、開く前に移植可能な形で問い合わせる方法がない |
| リアルタイム優先度の利用可否 | 開く前は `Unknown`。実行時の `RealtimeDenied` は構造化されたイベントに対応づける |
| 権限の拒否 | `cpal::ErrorKind::PermissionDenied` から対応づける |
| デバイスが使えない、または使用中 | 構造化されたエラーとイベントに対応づける |
| xrun とストリームの無効化 | 構造化されたストリームのイベントに対応づける |
| ホットプラグ | CPAL には、移植可能なプッシュ通知がない。アダプタはデバイス ID をポーリングして差分を取る |
| 既定デバイスの変更 | アダプタのポーリングが、現在の既定の ID と比較する |

最初の `poll_events` の呼び出しは基準線を確立する。合成された変更は出さない。

CPAL のデータコールバックは、f32 への変換バッファをストリームを開くときに確保する。ホストのコールバックが `max_callback_frames` を超えた場合、そのコールバックは無音にし、`BackendEvent::CallbackBufferTooLarge` を制御側に公開する。

ASIO は実装しておらず、対応しているとも主張しない。Cargo は次の定義を予約している。

```toml
asio = ["cpal/asio"]
```

ASIO のドライバ、SDK、配布、実行時のテストは行っていない。

## ゴールデンオーディオの結果

すべての Exact のケースは、`f32::to_bits()` によってサンプルごとに比較する。

| ケース | モード | 結果 |
| --- | --- | --- |
| 4フレームのブロック境界をまたぐ絶対配置 | Exact | 合格 |
| クリップ／ソース範囲の途中へのシーク | Exact | 合格 |
| 重ならない複数のクリップ | Exact | 合格 |
| ステレオ、トラックのゲイン0 dB、中央のパン | Exact | 合格 |
| ミュートされたトラック | Exact | 合格 |
| 1つのトラックのソロが、別のトラックを抑える | Exact | 合格 |
| プラグインなしのオフライン／NullBackend のレンダリング | Exact | 合格 |

Rubato のサンプルレート変換は、Exact としてはテストしない。そのインポートのテストは、目標のフレーム数、サンプルレート、f32 のプロキシの形式、コピーした原本、BLAKE3 の同一性を確かめる。

## RT の計測

計測の条件:

- release と debug のビルド
- 48 kHz、ステレオ出力
- 128 フレーム／ブロック
- 10,000 ブロック
- 計測するすべてのブロックにわたって、1つのモノラルのクリップが継続して有効
- クリップの読み取り、トラックのゲインとパン、ミュート／ソロの確認、マスターの合算が有効
- CPU に固定していない通常のテストスレッド
- すべてのコールバックを `assert_no_alloc` で囲む

Release の結果:

```text
median:                 584 ns
p99:                    750 ns
max:                 12,583 ns
allocation violations:    0
```

Debug の参考値:

```text
median:              12,458 ns
p99:                 17,042 ns
max:                 72,208 ns
allocation violations:    0
```

48 kHz の128フレームのブロックの周期は 2.667 ms である。これらの数値はテストしたホストの参考値であり、xrun を保証するものではない。プラットフォームのオーディオのトレースの代わりにもならない。

## 再生グラフの入れ替えの負荷試験

プロダクト経路のテスト:

- `SetTrackParam(Pan)` の編集を500回行う。
- 編集のたびに、`EngineService` のドラフトのコンパイル、CommandBus のコミット、グラフの公開を通す。
- NullBackend のコールバックは、別のスレッドで動き続ける。
- RT のコールバックは、継続して `assert_no_alloc` で囲む。
- 結果: クラッシュ0件、メモリ確保の違反0件、順序の assert の失敗0件。
- `graph_swaps = 500`
- `graphs_retired = 501`（最終シャットダウンの引退を順序どおりに含む）

別の basedrop のゲートは次のとおり。

- 通常の CI: 256回の入れ替え
- 無視されている手動のゲート: 10,000回の入れ替え
- Miri のスモーク: 32回の入れ替え

## 統合された Service の流れのテスト

`engine_service_flow` は次を確かめる。

```text
generate f32 WAV
  -> MediaImportService::import_wav
  -> AddMediaAsset commit
  -> AddTrack + AddClip batch
  -> save_project
  -> NullBackend playback
```

あわせて、専用の Service スレッドが、RT が処理を続ける前にコミットと公開を行えること、そして順序どおりにシャットダウンできることを確かめる。

## AddMediaAsset の差分

| 領域 | 変更前 | 変更後 |
| --- | --- | --- |
| コマンドのカタログ | メディアを登録するコマンドなし | `CommandKind::AddMediaAsset` |
| コマンドのペイロード | なし | 解決済みの `MediaAsset` を完全に持つ |
| 利用可否 | 該当なし | `Available` |
| 権限 | 該当なし | `Safe` |
| 検証 | プロジェクトの集約だけ | ID の重複と、プロキシ／ハッシュが空でないこと |
| 構造的な差分 | メディアの対象と値がない | `DiffTarget::Media` / `DiffValue::MediaAsset` |
| 永続化のスキーマ | `MediaAsset` は既に保存される | 変更なし |
| I/O の所有 | 取り込みの経路がない | float-core の外に残す |

## 手動の CPAL の例

手順:

```text
ffmpeg -hide_banner -loglevel error \
  -f lavfi -i 'sine=frequency=440:duration=0.15:sample_rate=44100' \
  -c:a pcm_f32le /tmp/float-phase0-test.wav

cargo run -p float-engine --example play_timeline -- \
  /tmp/float-phase0-test.wav \
  /tmp/float-phase0-manual.floatproj
```

観測された結果:

```text
played=14400 frames sample_rate=96000
device="Steinberg UR22C Streaming/Music"
project=/tmp/float-phase0-manual.floatproj
graph_swaps=2 retired=3
```

44.1 kHz のソースは、デバイスとプロジェクトのレートである 96 kHz にリサンプルされた。生成されたプロジェクトには、`project.json`、`manifests/current.json`、コピーした原本、f32 のプロキシが含まれていた。オーディオの出力は、構造化されたバックエンドのエラーなしで完了した。

## unsafe の棚卸し

自前の変更: なし。

推移的に使う unsafe は、オーディオのプラットフォーム、遅延した回収、ロックフリーのキュー、デコード、リサンプルを実装する依存クレートの内部に残る。CPAL／CoreAudio、basedrop、rtrb、Symphonia、Rubato を含む。

## ADR 候補

1. **コミットの前にコンパイルする Service の方針**:
   EngineService は、提案の下書きをコミットする前にコンパイルする。再生できないスナップショットが、再生の Service を通じてコミットされるのを防ぐ。
2. **Phase 0 のメモリ常駐のプロキシ**:
   `Arc<[f32]>` を Phase 0 の正規の経路とする。mmap と先読みは、Core のメディアの記録を変えずに Phase 1 で置き換える。
3. **バックエンドの能力の三値**:
   非対応と、問い合わせ不能は区別する。CPAL で移植可能な形では分からない値を、対応している、または対応していないと示してはならない。
4. **バックエンドのトポロジイベントのポーリング**:
   デバイスと既定デバイスの変更は、移植可能な通知の層、またはホスト固有の通知の層が必要と判断されるまで、スナップショットのポーリングで扱う。
5. **SetParam の溢れ時の統合**:
   キューが満杯のとき、SetParam はパラメータごとにあらかじめ確保したアトミックなメールボックスを使う。ジェスチャーとバイパスの予約は Phase 3 の拡張として残す。
6. **Phase 0 の正確さのためのバランスパン**:
   中央では両チャンネルを正確に保つ。後で定電力のパンの法則に変える場合は、意図的に行い、テストを伴う動作の変更とする。
7. **RT からの切り離しを明示したシャットダウン**:
   Collector の後始末の前に、バックエンドのストリームと RT プロセッサを drop しなければならない。失敗は、黙って漏らしたり panic させたりせず、構造化して報告する。

## 未解決の課題

- Phase 1 の mmap と先読みのプロキシのストリーミング、および有界なメモリの方針。
- ピークのピラミッドの生成と無効化。
- 圧縮された取り込み形式と、より詳しい WAV やチャンネル配置のメタデータ。
- `ExternalOriginalWithProxy` と `ProxyOnlyRecovered` の Service のワークフロー。
- 同じサンプルレートの f32 の原本とプロキシの重複を除く最適化。
- デバイスがプロジェクトのレートを開けない場合の、プロジェクトのレートとデバイスのレートの調整。
- マルチチャンネルのダウンミックスとチャンネル配置の方針。Phase 0 はモノラルの複製か、ステレオの最初のペアを使う。
- ホスト API が提供する場合の、ネイティブのプッシュ型のホットプラグと既定デバイスの通知。
- 絶対時刻でスケジュールされたイベントと、ブロックをまたぐ配分。
- ジェスチャーとバイパスのイベントの予約、およびプラグインのプロセッサのライフサイクル。
- 実際の CPAL の負荷での、デバイスごとの xrun とコールバック時間の計測。
- Windows の WASAPI の共有ランタイムのテスト、および macOS と Windows の CI のデバイスラボ。

## 次のタスクへの引き継ぎ

Tauri のシングルウェブビューと最小限の Tool API のタスクについて:

- `EngineServiceThread` は Tauri の Core プロセスに置く。
- ウェブビューには、薄いファサードの操作だけを渡す。バッチの適用、不変の状態の参照、トランスポートの制御、バックエンドとランタイムのイベントの購読。
- CPAL の型と `RtProcessor` は、Tauri の IPC で公開しない。
- `play`、`stop`、`seek` は `TransportControl` を呼ぶ。これらはプロジェクトの Command ではない。
- 取り込むファイルは、`MediaImportService` を通してから `AddMediaAsset` に入れる。
- UI と Tool API の編集は、`EngineServiceThread::apply_batch` を通して既存の CommandBus の経路を使う。
- v3.3 の要件どおり、ウェブビューは1つから始め、Tauri のコマンドの権限は既定で拒否する。
- オーディオ設定の UI では、`BackendCapabilities` の unknown の値を明示して表示する。

## 実行したコマンドと出力の要約

```text
cargo test --workspace --locked
  52 passed, 0 failed, 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed, 0 warnings

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed, 0 warnings

cargo fmt --all -- --check
  passed

cargo test -p float-media
  3 passed

cargo test -p float-engine --all-targets -- --nocapture
  basedrop: 2 passed, 1 ignored
  Engine Service flow: 2 passed
  playback/RT: 10 passed

cargo test --release -p float-engine --test playback_phase0 \
  rt_block_time_distribution_is_reported -- --exact --nocapture
  median 584 ns / p99 750 ns / max 12,583 ns / alloc violations 0

cargo test --release -p float-engine --test playback_phase0 \
  graph_swap_stress_remains_allocation_free_on_rt_thread -- --exact
  500 swaps passed / alloc violations 0

cargo run -p float-engine --example play_timeline -- \
  /tmp/float-phase0-test.wav /tmp/float-phase0-manual.floatproj
  CPAL playback and save passed at 96 kHz
```

## コミット

```text
de68418 feat: add wav import and media registration
29922ec feat: implement phase 0 audio playback engine
```
