# Musicの独立Audioと直列Masterを組み合わせたworker実行

## 対象と呼び出し元

`SemanticMusicMaking`の独立Audioを既存の`DeadlineWorkerPool`へ分配し、全sourceの完了後にcallback側で固定順の加算とMaster処理を行う。明示Masterを含むグラフを、Masterの検証だけ外して旧source rendererへ渡す方式から分離した。

実際の呼び出しは`EngineService::take_rt_processor` → `PlaybackRuntime::take_rt_processor` → `RtProcessor::process` → `DeadlineWorkerPool::try_render_callback`である。取り出す時点で対象のMusicグラフにAudioが8本以上あれば、非RT側で2 worker、4096 frames、256 source分のpoolを準備する。構築の拒否、少数track、容量超過、対象外のroutingは直列rendererを使う。8本という境界は、この実装単位の適用条件であり、全DSP共通の損益分岐点の認定は別途行う。取り出した後のグラフ変更は同じ容量内で再判定する。取り出す時点でpoolを付けなかったprocessorは、そのまま直列で動く。

Musicのdefault/boot selector、旧strict profileのvalidator、版番号、installed app、実曲、設定は維持した。通常の起動は既存のLegacy選択に従う。

## 音声と所有権

- worker job indexからMasterを除外し、グラフ中のMasterの位置に依存せずAudioへ対応させる。加算順序は直列rendererのtrack順と同じである。
- Musicのsourceは、transport mapでsource/content timeを求め、既存のsource処理、processor処理、fader、main-output PDC delayを順に実行する。旧worker rendererのtimeline時刻だけの処理と区別する。
- transport mapの記録と、Masterのprocessor/fader処理を直列rendererと共有する。active/bypassの宣言latencyとdry履歴を維持し、Masterはcallback側で1回だけ実行する。
- poolは公開前にrendering state leaseを取り、最後のworker完了を確認するまで保持する。workerが公開先を取得した時点でgenerationが一致するjobだけを実行する。公開先の置換前に取得済みの旧graphは`Shared`の所有権で維持する。
- deadline missでは前回の同一generation/transport epoch/geometryの完成出力を1回再利用し、in-flightが続く間は無音を返す。旧sourceやMasterの再実行を避ける。旧jobが公開先の置換後にgraphを取得した場合は、generation不一致として処理を中止する。
- shared stateを持つ候補のadoptionは旧worker完了まで待つ。callbackは待機・joinを行わず、そのcallbackを無音で完了する。poolのretirementとthread joinは既存の非RT reaperが担当する。
- Musicの自動poolは、実際のcallback framesとproject sample rateから時間予算を設定し、半分を固定順mix、Master、出力処理等のreserveへ割り当てる。予算の起点は`RtProcessor::process`のcapture gate通過後の時刻で、loop segment間で共有する。OSのpreemptionとdevice全体のdeadline保証は別の認定対象である。
- 未対応グラフの直列選択をdeadline判定より先に行う。イベントが残っているcallbackも既存の直列event処理を使い、物理callback終端のoffset agingを維持する。Musicのparameter event拒否は従来どおりである。

## 弁別テスト

`service/m1_semantic_service_tests/music_multicore_tests.rs`がpublic serviceから確認する。

1. Masterを先頭に置いたグラフについて、内蔵limiter active/bypassのPCMと384-frameの到着時刻を直列出力と比較する。
2. 通常の`take_rt_processor`で8 Audioの実worker render counterが増え、PCMが直列出力と一致する。
3. EQのactive→bypass→active adoptionを独立した直列callbackと比較する。
4. own-fader automation、PDC、loop端を跨ぐ150-frame callback、seek、track/Master peak meterを直列callbackと比較する。
5. workerをclaim後に保持した状態で候補を公開し、旧generationのまま無音、旧jobのgeneration中止、完了後の候補adoptionとworker再開を確認する。
6. 候補の公開を伴わないdeadline missで、sourceの処理回数、同じjobの再公開防止、Master meterの未更新、回復を確認する。
7. seek後のgeneration不一致で、前transport epochの音声を再利用しないことを確認する。
8. Bus/sendグラフでworkerのsubmissionとrender counterが0のまま、直列音声と一致する。

callback試験は`assert_no_alloc`に加えてviolation counterを0と比較する。worker counterはpool構築数やjob公開数ではなく、worker loopが実際にsource処理を完了した回数である。

最初の失敗は、Masterグラフでsubmission watermarkが0というassertionだった（`multicore-red.log`）。初期実装でsemantic graphの128-frame scratchへ1024 framesを書いた失敗は、worker自身の事前確保scratchへ出力する修正で解消した。held jobの公開後に候補を置換すると、旧workerはgeneration gateで中止する。この場合の正しいcounterは、旧jobを無理に完了させる24ではなく、初回8＋回復後8の16である。

## 残る実装範囲

| 項目 | この実装単位の扱い |
| --- | --- |
| TaskRegion DAGの多段実行 | 既存のstatic-track分割を使用。TaskRegion全体のschedulerは残る |
| Bus/group/send/plugin port routing | 直列fallback |
| MIDI/instrument | 直列fallback |
| AU/CLAP/VST3、staged/hosted chain | 直列fallback。内蔵processorに限定 |
| Apple audio workgroups等 | 既存poolのdefault schedulingのまま。workgroup統合は残る |
| 空・少数trackで取り出した後のpool追加 | 再作成または明示pool APIが必要 |
| device/SRCを含む実時間性能認定 | 別の検証対象 |
| new-engineへの全面移行、default変更 | Coordinator側の互換性認定に従う |

## 実行証拠

検証元は`a71cde924e7f3afd4b8c958f35c7e0fb47164740`からの本変更である。最終sourceのSHA-256は引き継ぎ側の`multicore-source-final.json`に保存する。専用`target-engine`、`CARGO_BUILD_JOBS=2`、`CARGO_INCREMENTAL=0`を使用した。

| 実行 | 結果 | raw log |
| --- | --- | --- |
| `cargo fmt -p float-engine -- --check` | exit 0 | `multicore-fmt-final2.log` |
| `cargo clippy -p float-engine --all-targets -- -D warnings` | exit 0 | `multicore-clippy-final2.log` |
| `cargo test -p float-engine --lib -- --test-threads=1` | 506 passed、40 ignored | `multicore-lib-final.log` |
| `cargo test -p float-engine --test playback_phase0 --test state_lease_activation -- --test-threads=1` | 90 passed/3 ignored、13 passed | `multicore-integration.log` |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 1 passed | `multicore-miri-final.log` |
| releaseの同一fixture計測 | 全12 runがexit 0 | `multicore-lossless-*.log` |

各最終logと同名の`.exit`に終了値を保存した。integrationとMiriの後に変更したRust箇所は、lib test専用moduleのdeadline条件とignored benchmarkだけである。production sourceの3ファイルと各integration testのsourceは同一である。

広いlib実行の初回はhelper未設定、次はself-CLAP fixture不足で失敗した。専用targetで`cargo build -p float-plugin-sandbox --bin float-plugin-host`と`cargo build -p float-self-clap`を実行し、その絶対パスを`FLOAT_PLUGIN_HOST`と`FLOAT_SELF_CLAP_PATH`へ指定した最終runが成功した。性能試験を追加した際の整数型のcompile errorも修正し、失敗logを保持した。workspace全体、GUI、実deviceはこのworkerでは実行対象に含めていない。

## release計測

Apple M4 Max、16 CPU、macOS 27.3、48 kHz、stereo 512 frames、内蔵EQを持つ8/32 Audioと内蔵limiter付きMasterを使用した。クリップ1024 framesをloopし、各modeを別processで3回実行した。16 callbackの直列PCM比較と64 callbackのwarm-up後に4096 callbackを連続実行する。device待機のないthroughput計測である。

表1に、欠落のない区間の平均値を示す。並列modeのtest用Configured予算は1秒、reserveは0.5秒とした。各runでxrun 0と実worker render数32768/131072をassertし、実行を省略したcallbackを高速化へ数えない。CPU時間は`/usr/bin/time -l`によるprocess全体のuser/sysで、準備・PCM比較・warm-up・終了処理を含む。wallは4096 callbackの測定区間である。

| Audio | mode | wall ms/4096 callbacks | 平均 μs/callback | user CPU s | sys CPU s | xrun |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 8 | serial | 1246.587 | 304.342 | 1.267 | 0.003 | 0 |
| 8 | parallel-throughput | 643.392 | 157.078 | 1.970 | 0.013 | 0 |
| 32 | serial | 4054.952 | 989.979 | 4.093 | 0.040 | 0 |
| 32 | parallel-throughput | 1459.464 | 356.314 | 4.463 | 0.027 | 0 |

今回のfixtureでは並列のwall時間が短く、user CPU時間は両track数とも増えた。独立sourceの並列化とworkerのspinがCPUを同時に使用するため、wall時間の短縮とCPU時間の削減を分けて評価する。

別に、通常の`take_rt_processor`が設定する実callback相当の予算でも、待機なしのstress計測を実行した。8 Audioは3 runともxrun 0で、平均170.106 μs/callback、user 2.100秒、sys 0.013秒だった。32 Audioはxrunが1774/524/440、実worker render数が74688/114448/117088だった。この32 Audioの測定はfallbackでsource処理を省略した区間を含むため、速度向上の根拠から外した。通常予算での32 Audio、OS scheduling、device待機、SRCを含む認定は残る。raw logは`multicore-bench-*.log`、全24 runの値と集計は`multicore-benchmark-results.json`に保存する。

今回の変更は、対応グラフで実workerがAudioを処理し、直列Master/PDC/meterへ接続する有限単位である。通常Musicの全面移行と性能認定は、上記の残り項目に従って扱う。

## 2026-11-08 追記: 自動worker poolの安定化

### 変更

- **worker待機**: 発行後は最大256回の`spin_loop`のみ行い、その後`std::thread::park`でblockする。callback threadは発行時に`unpark`を1回だけ呼び、起床したworkerが残りtrackがあれば次のworkerを起こす(wake chaining)。macOSのstd parkerはdispatch semaphoreで実装され、`unpark`はallocation・lockを伴わない。停止中もcallbackは走るが、workerはparkしたまま0 spinで待つ。
- **work sharing**: track claimを64bit word(32bit job tag/16bit track数/16bit next index)のCASで配る。callback threadも同じclaim counterから未claimのtrackを取り自分でrenderする。workerが遅れても未claimのtrackはcallback threadが処理するため、出力は直列とbit一致する。旧実装の「前blockを1回複製してその後無音」は、workerがtrackをclaim済みのままadoption期限を越えた場合(DSP stateを二重renderできない)だけに縮小した。
- **期限前判定**: callback開始時点ですでにadoption期限を越えている場合や準備中に越えた場合は、時刻記録もleaseも行わず`false`を返し、呼び出し側が直列renderする。
- **RT scheduling**: macOSではworkerがMach `THREAD_TIME_CONSTRAINT_POLICY`(period=callback周期、computation/constraintは周期から算出、preemptible)を要求し、live callback周期が判明した時点で再設定する。終了時に元のpolicyへ戻す。これはQoSとも、Apple Audio Workgroupへの参加とも別物である。**Audio Workgroupへの参加は未実装**。
- **worker数**: `available_parallelism()-1`を3で割り切り上げ、1〜4にclampする(M4 Max 16 CPUでは4)。callback threadもrenderするため、実際の並列度はworker+1。8 track以上で自動有効化する条件は維持した。

### release計測(paced)

benchmarkに、512 frames/48 kHzの周期(約10.67 ms)でsleepしながら282 callback(約3秒)を処理する`paced-playing`と、transport停止で同じ処理を行う`paced-stopped`を追加した。CPU%は区間前後の`/bin/ps`のprocess CPU時間差から求める。旧binary(`e263013`)と新binaryを同じfixture・別processで3回ずつ交互に実行した。計測中は別agentのbuildでload averageが10〜16あり、max値はノイズを含む。

| Audio | binary | mode | playing CPU% | stopped CPU% | paced平均 μs | paced xrun | throughput平均 μs | throughput xrun |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 8 | 旧 | serial | 3.0–3.3 | 2.7 | 328–347 | 0 | 308–332 | 0 |
| 8 | 旧 | parallel | 151–167 | 71–166 | 382–717 | 3/3/48 | 132–265 | 1280/118/1650 |
| 8 | 新 | serial | 3.0 | 2.3–2.7 | 316–323 | 0 | 304–368 | 0 |
| 8 | 新 | parallel | 3.7–4.0 | 2.3–2.7 | 154–206 | 0 | 154–202 | 0 |
| 32 | 旧 | serial | 9.0–10.0 | 7.0–8.0 | 980–1130 | 0 | 936–1058 | 0 |
| 32 | 旧 | parallel | 171–173 | 201–205 | 656–702 | 9/0 | 368–496 | 0/448 |
| 32 | 新 | serial | 9.3 | 7.3–7.7 | 967–1050 | 0 | 948–1077 | 0 |
| 32 | 新 | parallel | 9.9–11.0 | 7.0–8.3 | 331–357 | 0 | 322–457 | 0 |

旧parallel 32の3回目は起動直後にpanicし(旧binary側)、2 runのみ記録した。新parallelはidle CPUが直列と同水準になり、xrunは全run 0、平均callback時間は8 trackで約0.5倍、32 trackで約0.33倍になった。停止中の32 track parallelの平均callback時間が直列並みなのは、停止中はsource renderが走らず並列化対象がないためである。raw logは作業時のscratchに保存し、repositoryには入れていない。

### 残り

- 実device(CoreAudio IOProc thread)上での長時間再生、buffer 64/128 framesでの計測、Audio Workgroup参加は未検証・未実装。
- workerがclaim済みtrackの途中で長時間止まる場合は、DSP stateの二重renderを避けるため1 block分のfallback(前block複製)が残る。
