# Musicのforeign cycle（VST3/AUを含むproject loop）

## 受付範囲

Musicは、VST3/AUを含むprojectの公開`SetLoopRegion`を受け付ける。native processorは、loop wrapを含むhost callbackでも1 callbackにつき1 packetを受け取る。

| projectの構成 | 公開SetLoopRegion |
| --- | --- |
| BuiltIn Audio/MIDI、own-fader/pan、安全なBuiltIn automation | 受付（従来どおり） |
| VST3/AUのAudio＋FX | 受付 |
| VST3/AUのMIDI instrument | 受付 |
| retained CLAP（self-CLAPを含む） | `UnsupportedProfile { feature: "loop" }` |
| native parameter automation、looped audio clip | `UnsupportedProfile { feature: "loop" }` |

拒否はBatch単位で原子的である。Legacyへの自動切替はない。

## 固定量packetが必要な理由

AUのmaximum frames per sliceとVST3の`maxSamplesPerBlock`は上限であり、小さいblockの処理は両規格の範囲内である。child workerも、packetの`frames`をそのままAU/VST3へ渡している。したがって、規格上の制約は固定量packetの理由にならない。

制約はsandbox ringのdeadlineにある。`SANDBOX_TRANSPORT_LATENCY_BLOCKS`は1で、submission Sは直前のS−1のreceiptをその場で読む。cross-process childには、通常1 callback周期の処理時間がある。loop wrapごとにsubmissionを分けると、同じcallbackの2回目以降のsubmissionは、childが処理を終える前にreceiptを読む。

実Apple low-pass AUで、128-frame callbackと460–537のloopを測定した。loop OFFでは、毎callback 1 submission、0 underrunだった。loop ONの旧方式では、callbackごとに(2,1)または(3,2)になった。k回のsubmissionのうちk−1回がunderrunになり、dry fallbackに置き換わった。

## 実装

loop wrapは、content区間を分けるだけにした。native packetはhost callback単位で作る。

1. Runtimeは、segmentのcallback内offsetとcallback長を`render_callback_segment`へ渡す。
2. callback全体を1回のchunkで描画できる場合は、従来のsubmissionを使う。loopなしの再生では処理経路が変わらない。
3. loop wrapでcallbackが複数区間に分かれた場合、`Arc<ForeignStage>`の`open_frames`までに入力busを蓄積する。sandboxの`event_offset_base`がMIDIとparameterのeventを同じ量だけずらす。
4. 最初の区間は`consume_bus_buffers_rt_receipt`を呼び、前packetのreceiptをFIFOへ入れる。これは、単一区間のcallbackがsubmitする時点と同じである。各区間は自分のframe数だけFIFOから取り出す。
5. callbackの最終区間は、`publish_bus_buffers_rt_block`でcallback全体を1 packetとしてpublishする。sequence、render/delivery座標、identity検査は通常のRT submissionと同じである。
6. FIFOの占有はD−Q≥0のままで、latencyはD（graph block）のまま変わらない。PDCはloop ON/OFFで同じである。

packetのcontextは、最初のinput sampleのcontent時刻（6a920f1の物理transport history）を使う。packet内のwrapは、`kCycleActive`に相当するflagとcycle start/endで伝える。native packet epochは`transport_epoch`のままである。wrapはDSP resetを起こさず、seek/stopだけが新しいepochを作る。

lease fallbackで最終区間を描画できなかった場合は、次callbackの先頭でsource描画の前に、蓄積済みframeをpublishする。packet数とreceipt数は一致し続ける。bypass、recovery、またはcontextを拒否した区間では、未publishのquantumを破棄する。callback中の割当、lock、待機、graph rebuildはない。Legacyと、strict-subspanに対応したhelperの経路は変更していない。

## 検証

Rust 1.97、jobs 2、incremental 0、既存の専用targetを使用した。

- 実Apple low-pass AUを2段置き、公開`SetLoopRegion`で77-frame loopを鳴らした。callback長は128/100/37/77/91を混ぜた。全callbackで、stageごとに1 packetかつ0 underrunだった。各stageの最初の入力sampleのcontent時刻は、二段目のprefix 128と負のprerollを含めて一致した。cycling flag、cycle境界、wrapをまたぐepochも一致した。seek、stop/restart、Undo/Redo、save/reopenも確認した。
- 再生中にloop endを537から600へ公開編集した。live native instanceはそのまま保持され、新しいcycleのcontextが一致した。
- 実Apple DLS AUで、packetごとのnote on/offのoffsetを完全一致で照合した。対象は、loop先頭のmid-note chase、loop内のnote-off、wrapを跨ぐ音のrelease、外部live held noteである。live held noteはwrapでreleaseされなかった。
- 所有protocol child（cross-process、raw latency 37）で、dry PDCとwet出力が全physical frameでbit一致した。旧方式の負対照では、frame 640で不一致になった。dry fallbackが128 frameだけ揃うためである。
- 既存のVST3 bypass（8件）、engine lib、playback、state lease、sandbox lib、strict Clippy、fmtも確認した。

## 残り

- native parameter automationを含むloopは、別担当のnative event seamと統合する。
- AU effect bypass、retained CLAPのloop、Legacyのloop deadline（loopで複数submissionになる）は対象外とした。
- 実GUIと実deviceでの確認は、統合側で行う。
