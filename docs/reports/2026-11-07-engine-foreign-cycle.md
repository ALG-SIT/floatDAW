# Musicのforeign cycleに必要な時刻処理

## 受付範囲

この変更は、Musicのnative processorへ渡す入力時刻と、loop wrap時のepochを修正する。VST3/AUを含むproject loopの公開受付は、固定量のhost submissionとMIDIをまとめる処理の実装に残す。

| projectの構成 | 公開SetLoopRegion |
| --- | --- |
| 既存のBuiltIn Audio/MIDI、own-fader/pan | 従来どおり受付 |
| VST3/AUのAudio＋FX | `UnsupportedProfile { feature: "loop" }` |
| VST3/AUのMIDI instrument | `UnsupportedProfile { feature: "loop" }` |
| retained self-CLAP | 従来どおりloopを拒否 |

公開ServiceのApple low-pass AUとApple DLS AUの各試験は、native childのロード成功を確認してからSetLoopRegionを要求する。両試験の失敗を独立して記録した。受付だけを広げる変更や、Legacyへの自動切替は加えていない。

## 入力時刻とepochの修正

Musicは、staged processorの入力時刻をtransport historyから求める。callback先頭のcontent位置からlatencyを単純に引くと、loop startより前の架空の位置になる。入力lagとprocessor prefix latencyを物理sample数として履歴へ照会し、その位置のcontent sample、beat、tempo、拍子、transport flagsをnative contextへ渡す。

従来この処理を使っていたのはstrict-subspan資格のあるhelperだけだった。native VST3/AUの経路も、Musicでは同じ履歴から先頭の入力時刻を求める。Legacyのcontextは変更しない。Apple low-passを二段置いた実callbackでは、seek位置500に対する二段目の時刻が500から372へ変わった。seek 0のsigned prerollとseek 1337も確認した。各callbackでallocation violationは0だった。

Musicのnative packet epochには`TransportRenderContext::transport_epoch`を使う。`timeline_epoch`はcontentのwrapでも進むため、これをnative packetへ渡すと、AU/VST3 workerの`observe_timeline_epoch`がDSP resetとinput retirementを要求する。seek/stopの不連続と、通常のloop wrapを分けた。Apple low-passの実submissionを8周観測し、wrapの前後でpacket epochを維持する試験がREDからGREENになった。

`staged_transport_info`は既存のqualified経路とも共有する。packetの配送座標とcontent座標は分けたままとし、先頭contextの修正をnativeのvariable-subspan資格へ読み替えない。37-frame cycle、128-frame input lag、12周の内部clock試験では、各物理offsetに対応する遅延content sampleとseek後のprerollを照合した。

## 固定量submissionの境界

native Apple low-passを使った独立したexecutor試験は、128-frame callbackでloop 460–537を実行する。callback index 4では、一つのcallbackから3回のsandbox submissionが発生した。これはPCMの誤差ではなく、固定量submissionという要求のREDである。

現在の処理は次の順序である。

1. `RtProcessor::process_untapped`がcallbackをloop endで分割する。
2. `render_staged_source_sample`がその区間のlocal `frame_offset`でtimeline MIDIをqueueする。
3. `run_stages`が同じ区間の`frames`を`process_bus_buffers_rt_block_with_transport`へ渡す。
4. `SandboxGainChain::process_buses_rt_impl`がsubmissionごとにsequenceを進め、当該`frames`からdelivery位置を計算する。
5. `SandboxBusBlock::output_frames`のreceiptを`ForeignStage::fifos`へ入れ、現在区間のframe数だけ取り出す。

したがって、host quantumを固定する実装は、audioだけを連結しても成立しない。MIDI offset、複数のcontent context、epoch、receiptの配送座標を同じprepared streamへ蓄積し、区間ごとの出力消費と固定量のinput publicationを分ける必要がある。seek/stopでは未送信区間と古いreceiptを処理し、late childとadoptionでも同じ所有権を維持する。

この境界は、別担当の`e96a0240df7ea96ad8711484d9670af59f84ef96`が保持する`Arc<ForeignStage>`、exact DSP/index/quantum、既存state lease、quiesce後の最終READY receiptと共有する。同commitの差分を確認した。この変更では、競合するstage所有権や別のFIFO所有権を追加していない。同commitはこのbranchへcherry-pickしていない。

## PCMの確認範囲

owned protocol childのlatency 0/pass-throughを使い、Music executorで77-frame loopを実行した。公開projectのloopはOFFのまま、transport handleからexecutorだけを運転する。dry PDCとwet outputは全frameで一致した。この試験は既存のvariable-chunk処理が成立する条件の確認であり、固定量submission試験のREDとは区別する。

Apple low-passとDLSの既存ordinary playback、state、Save/reopen、note-on/off試験も実行した。DLSは既存のonsetとheld-note対照を使う。独立した二つのnative instanceの全波形一致を新しい合格条件には加えていない。VST3 SDKのnoise、velocity、block rampに関する別担当の診断も、foreign cycleの新しい製品不具合として扱わない。

## 実行結果

Rust 1.97、jobs 2、incremental 0、既存の専用targetを使用した。最終の実行単位ごとの結果は次のとおりである。

- nativeを含むforeign focused：7 passed。
- engine lib（`test-activation-publisher`）：545 passed、48 ignored。
- playback：90 passed、3 ignored。
- async foreign activation stress：1 passed。state lease：13 passed。
- owned protocol：3 passed。raw 4113のPDCとraw 70000のatomic refusalを含む。
- engine all-targets Clippy：`-D warnings`でexit 0。workspaceとincludeファイルのfmt check：exit 0。
- 公開AU Audio＋FX、公開AU MIDI、固定量native submissionのacceptance RED：3 failed、exit 101。通常のtest runでは、未実装要件とnative prerequisiteを明記したignored試験として保持する。

raw log、即時exit、source hashはcampaignの`engine/foreign-cycle/`へ保存する。長い一括runnerはtoolの420秒制限でClippy中に中断した。完了済みの個別exitを保持し、Clippyとfmtを独立したcommandで再実行してexit 0を得た。

## 同campaignに残る実装

- 既存のretained stage primitive上で固定量inputと区間出力を接続し、MIDI/contextを同じclockへ蓄積する。
- native/owned protocolのAudio＋FXとMIDIで、loop startのmid-note chase、loop内note-off、wrapを跨ぐnote、external held notesを個別に照合する。
- 非整列callback、quantumより短いloop、seek/stop/restart、late child、deadline miss、adoption、Save/reopen、Undo/Redoを公開Serviceのloop受付まで通す。
- foreign parameter automationは別担当の実装と統合する。VST3 effect bypassは上記commitを統合し、AU effect bypassの受付は別途実装する。instrument bypass、unsupported routing、capacityを超えるlatencyのatomic denialは各既存境界を維持する。
