# Music worker chunkとtransport履歴の保持条件

## 原因と修正

Musicのworkerは、chunk全体のtransport履歴を記録してからAudioとMasterを処理する。compile時のlatency planは128 framesについて保持条件を検査するが、poolは最大4096 framesを受け付ける。この差により、長いcontent lagで必要な過去のtimeline位置を上書きし、loop後のown-faderが誤った時刻を参照していた。

`CompiledGraph::retains_parallel_transport_history`は、準備済みlatency planの全output lagについて、`lag + actual_chunk_frames <= 131072`を検査する。Masterのoutput lagも含め、加算のoverflowは拒否する。`DeadlineWorkerPool::try_render_callback`はこの条件を、state lease取得、履歴記録、job公開、DSP処理より前に検査する。拒否時はfalseを返し、既存の直列rendererがcompile時の128-frame単位へ分割する。poolのscratch上限とtrack上限も従来どおり先に検査する。

履歴ringの容量、scratchの確保量、deadline、state lease、retirement、RT安全性の方針は維持する。通常の512/4096-frame chunkは、content lagとともにringへ収まる場合にworkerで処理する。

## 実行した反例

public serviceから、Masterを先頭に置いた8 AudioのMusic projectを準備した。各Audioは既存の`test.latency`を2個持ち、実際のdelay合計は129568 framesである。Masterにも32-frame delayを置き、最大content lagを129600 framesとした。全Audioのown-faderには既存fixtureのHold automationを使い、200704-frameの非loop clipをproject loop `[0, 200704)`で再生する。48 kHz、compile quantum 128、pool 2 workers、max_frames 4096、Configured deadline 100 msを使用した。

履歴は実callbackだけで蓄積した。49 callback後の最初のwrapで、offset 512のPCMはworkerが`0.056888882`、独立した直列callbackが`0.06383039`となった。実worker render counterは400、submission watermarkは100、xrunは0だった。`red-counters.log`はown-faderのPCM assertionでexit 101となった。

修正後は同じ反例がexit 0となり、双方のPCMは`0.06383039`で一致した。unsafeな4096-frame chunkのworker render counterとsubmission watermarkはともに0で、全51 callbackが直列出力と一致する。Masterの実delayを含む到着時刻も比較する。

## 境界の回帰試験

`music_multicore_transport_history_boundary_and_normal_chunks`は、独立した直列callbackと最初のloop wrapを越えて全PCMとAudio/Master meterを比較する。callbackにはallocation/freeの検査とviolation counter 0のassertionを適用し、各loop segmentの実worker render数を確認する。stateful Masterの時間進行も同じPCM比較で検査する。

| 最大content lag | callback frames | workerで処理したAudio数 | xrun |
| ---: | ---: | ---: | ---: |
| 129600 | 1471 | 1120 | 0 |
| 129600 | 1472 | 1120 | 0 |
| 129600 | 1473 | 16 | 0 |
| 384 | 512 | 3152 | 0 |
| 384 | 4096 | 408 | 0 |

1472 framesは保持容量ちょうどの条件である。1473-frame callbackは通常は直列へ戻り、loop端で分かれた短い2 segmentだけがworkerへ入る。Masterを除いたsource lagだけで判定すると、この1473-frame境界試験が失敗する。`usize::MAX`とring容量を越えるframesも拒否する。

## 呼び出しと準備の境界

- `GraphCompiler`はservice構築時と編集後の候補compile時にlatency planと128-frame scratchを準備し、compile quantumで履歴保持を検査する。worker admissionは、その時点で採用されたgraphのoutput lagを読み、実chunkの条件を追加する。
- `EngineService::take_rt_processor_with_worker_pool`はruntimeへ委譲し、`DeadlineWorkerPool::new`が非RTで容量検査、scratch確保、worker生成を行う。`take_rt_processor`の自動poolもこの経路を使う。
- `RtProcessor::process`はphysical callbackをloop端で分割し、イベントがなく採用済みgraphの場合に各segmentを`try_render_callback`へ渡す。拒否時は`render_callback_segment`から`render_block_impl_context`へ進み、compile quantum単位で履歴記録とDSPを処理する。workerへ公開してから同じsegmentを直列で再実行する経路は追加しない。
- publicなpoolの`try_render_with_callback_start`と内部の簡易entryも同じadmissionへ合流する。poolのscratchはmax_framesで独立に確保し、semantic graphの128-frame scratchへ大きなchunkを書き込む方式は維持して避ける。
- desktopの既存project読み込みは、`boot.rs`から`float-tools/src/project.rs`でprojectとmediaを読み、service構築後に`EngineServiceThread::spawn`がRT processorを取り出す。対象Music graphが8 Audio以上なら自動poolを準備する。
- 新規Music projectはMasterのみでRT processorを取り出す。取り出し後にAudioを追加してもpoolの新設は行わず、再open、service再作成、明示pool APIという既存の境界を維持する。既にpoolがあるprocessorでは、graphの採用後も実chunkごとに保持条件を再判定する。

## 検証結果

raw logと同名の`.exit`は、引き継ぎartifact directory `engine/transport-history-fix/`に保存した。専用の既存`target-engine`、`CARGO_BUILD_JOBS=2`、`CARGO_INCREMENTAL=0`を使用し、`RUSTFLAGS`と`CARGO_ENCODED_RUSTFLAGS`をunsetした。

| コマンド | 結果 | log |
| --- | --- | --- |
| `cargo test -p float-engine --lib music_multicore_transport_history_long_lag_first_wrap_matches_serial -- --nocapture --test-threads=1`（修正前） | exit 101、PCM不一致 | `red-counters.log` |
| 同じコマンド（修正後） | exit 0、1 passed | `green.log` |
| `cargo test -p float-engine --lib music_multicore_transport_history -- --nocapture --test-threads=1` | exit 0、2 passed | `boundary-green-2.log` |
| `cargo build -p float-plugin-sandbox --bin float-plugin-host -p float-self-clap` | exit 0 | `helper-build.log` |
| `cargo test -p float-engine --lib -- --test-threads=1` | exit 0、508 passed、40 ignored | `lib.log` |
| `cargo test -p float-engine --test playback_phase0 --test state_lease_activation -- --test-threads=1` | exit 0、90 passed/3 ignored、13 passed | `integration.log` |
| `cargo clippy -p float-engine --all-targets -- -D warnings` | exit 0 | `clippy.log` |
| `cargo fmt -p float-engine -- --check` | exit 0 | `fmt.log` |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | exit 0、1 passed | `miri.log` |

広いtest実行の前に同じworktreeのhelperとself-CLAPをbuildし、`FLOAT_PLUGIN_HOST=$CARGO_TARGET_DIR/debug/float-plugin-host`と`FLOAT_SELF_CLAP_PATH=$CARGO_TARGET_DIR/debug/libfloat_self_clap.dylib`を指定した。最初のtest作成時のaccessor名のcompile errorと、active graph取得前のtest setup errorもlogに保持した。

元の独立reviewとfreezeは保存したまま、新しいcommitについて元の8 pathと本報告書のGit blob・SHA-256を別のfreezeへ記録する。残るgateはCoordinatorによるfresh read-only reviewである。workspace全体、GUI、device/SRC、release性能は今回の再実行範囲外で、defaultのLegacy選択、installed app、実曲、設定は変更していない。
