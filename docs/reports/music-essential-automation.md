# Musicの通常automation：MasterとBuiltIn parameter

## この変更で利用できる操作

MusicでMaster自身のfader/pan、およびAudio・MIDI・Bus・Master上の既存BuiltIn scalar parameterへautomation laneを追加し、点を編集できる。既存の`AutomationLane`、`AddAutomationPoint`、`UpdateAutomationPoint`、CommandBusと履歴を使う。schema、Command、default選択、外部plugin backendの変更はない。

UIの「AddAutomationLane」は`App.tsx`の`onAddAutomationLane`から`add_automation_point`を発行する。点のdrag確定は`Timeline.tsx`から`preview_automation_value(end: true)`を経て、expected point付きの`update_automation_point`を発行する。従来のMusic compilerはMasterのown-mix laneと、Audio Compressor makeup以外のprocessor laneを`active automation`として拒否していた。公開EngineServiceでMaster fader、Master pan、Audio preamp、Bus Compressor、Master Compressorの5ケースを個別に実行し、修正前の拒否を保存した。

## 実行時の時間と安全境界

既存のMusic serial executorは、processor入力ごとに`input_lag + chain_prefix_latency`を使ってretained TransportMapからcontent-timeを求める。`process_track_input_frame`へ入るAudio/MIDI、Bus、Masterの経路をそのまま使う。Master自身のmixは`process_serial_master_frame`で`input_lag + chain_latency`後のcontent-timeに適用する。Master automationを現在のtimeline sampleへ直接適用する別経路は追加しない。

compiler側の受入れをこの既存実行経路へ拡張した。parameter targetはinstance、stable slot、plugin IDを照合し、重複lane、catalog外のparameter、非有限値、値域外を拒否する。BuiltIn catalog内のscalar setterに限り、latencyを変えるLimiter `lookahead_ms`は拒否する。sample/media・lifecycle操作はscalar catalogに含まれず、automation commandとして受け入れない。loopも同じlatency-safe BuiltIn laneとown-mix laneを許可するが、従来のBuiltIn-only、unlooped clip等の条件は保つ。

Preampの`mode`、`input_gain_db`、`output_gain_db`には既存RT event representationの未使用codeを追加した。foreign parameter ID、queue schemaは変更しない。Serviceのcatalog/latency確認、bounded queueとcallbackの採用後再検査、Touch/TouchEnd stateを再利用する。RT側へ新しいallocation、lock、graph rebuild、Command処理は追加していない。

一般processor laneがあるgraphはworker-pool対象外にする。routeがないAudio+Master graphでも、lane追加前のpool eligibilityがtrue、追加後がfalse、実際のworker-rendered track countが0であることを検証した。Masterのown-mix laneだけを一般processor laneと混同して排除する処理ではない。

## PCMと編集・保存の検証

新しい12テストでは、低振幅stereo入力と既知の128/64/256-frame latencyを使用した。Audioの直接経路、Bus/send経路、dry経路が448-frame後に合流するPCMを、production evaluatorを呼ばない式で検証した。

- Master fader/panとBus/Master Compressor makeupの37/149 content-frameの変化。
- Audio Preamp output gainの曲線と、DSPが行う係数0.002の平滑化。
- MIDI Synth→Limiter→Compressorへのautomation。別Audio経路の192-frame latencyにより、MIDI側のinput lagと128-frame prefixを両方含む条件を検証した。音源PCMはautomationなしの独立Serviceから取得し、その後のgainだけを独立式で計算した。
- 160-frame loop（全PDCより短い）と不規則callback、0/153/39へのseek。Bus parameterとMaster faderはdelayed contentに追従し、15 msのloop de-clickだけがoutput-timeに従う。
- Master fader/panとAudio/Bus/Master parameterのTouch/TouchEnd、write stateの`0 → 1 → 0`、元のlaneへの復帰。Preampも平滑化込みの独立PCM式で復帰を確認した。
- pointのexpected-value付き更新、graph adoption、Undo/Redo、save完了状態、RT drop後のordered shutdown、再読込とreplay。保存時のdeferred/incomplete/failed instanceがないことを確認した。mediaは同じPlaybackMediaを使い、disk media再hydrationの検証とは区別する。
- 危険なlatency/lifecycle/unknown parameterを含む混合Batchのproject・revision・history・published metadataの保持。既存cycle拒否テストのMaster pan/安全processorという古い拒否対象は、Master/Audioのlatency automationへ置換し、全履歴、cursor、graph identity、live PCMとredo保持のassertionを維持した。
- 各callbackとadoption時のallocation/free違反数0。既存strict profileの拒否テストは変更しない。

途中の失敗もraw logと即時exitに残す。最初のtest fixtureコンパイル失敗、Preamp event code不足、redo後のPDC tailを含む全buffer比較、loop de-clickを含めないoracle、Master未設定fixture、track laneのtimebaseに反するUpdateAutomationPoint、Clippy指摘、古いcycle拒否条件によるsuite失敗を、最終成功とは別に保持する。後から追加したlifecycle・MIDI・loopテストは修正前REDを主張しない。

## 実行結果

| コマンド | 結果 |
| --- | --- |
| `cargo test -p float-engine --lib music_essential_ -- --test-threads=1` | 12 passed |
| `cargo test -p float-engine --lib -- --test-threads=1` | 553 passed、41 ignored |
| `cargo test -p float-engine --test playback_phase0 --test retain_effects --test basedrop_adoption_gate -- --test-threads=1` | playback 90 passed/3 ignored、retain 1 passed、adoption 2 passed/1 ignored |
| `cargo clippy -p float-engine --all-targets -- -D warnings` | exit 0 |
| `cargo fmt --all -- --check` | exit 0 |

明示されたleased targetだけを使用し、jobs=2、incremental=0、継承されたRUSTFLAGS/CARGO_ENCODED_RUSTFLAGS/DEV_DEBUG/TEST_DEBUGを削除した。helperの実在pathを確認して指定した。ignoredな実plugin検証は実行していない。証拠はcampaignの`engine/music-automation/`に保存する。

## 同じcampaignで次に解く境界

**native/vendor parameter automationは未対応である。** Musicのcompiler admissionはBuiltInのみ、`accepts_music_automation_event`もBuiltin IDに限定する。VST3/AU/CLAP processor自体の対応・bypassとは別の境界であり、本変更はその認定ではない。次の担当はnative catalogのIDとplain/normalized domain、parameterごとのlatency/lifecycle可否を照合したlane admissionを、既存hosted/staged processorのretained content-time、native event offset、採用後のTouch/Endへ接続する必要がある。catalogのないvendor parameterを推測でBuiltInとして扱わない。foreign chainを含むloopの認定も本変更には含めない。

application defaultの実起動・実GUI・実deviceでの最終確認、並行AU/CLAP/VST3変更との統合、workspace/desktop全体のgateは親Coordinatorが行う。本workerはinstalled app、設定、楽曲、Vault、別worktree、default policyを変更していない。
