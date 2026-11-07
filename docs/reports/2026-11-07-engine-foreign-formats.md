# MusicのAUとretained CLAP直列処理

## 受付するcapability

Musicは、AUの実子プロセスがREADYで返す役割・MIDI入力・bus構成と、prepared latencyに基づいて直列processorを構築する。effectはstereo main input/outputのelement 0、instrumentはMIDI track上でMIDIを受け付け、inputなしまたはstereo main inputを持つものを受け付ける。AUのstereo auxiliary outputは未接続として扱う。Apple DLSはmainとauxiliaryを各一本公開するため、この区別が必要になる。明示port routing、sidechain input、mono/surround main、複数mainは拒否する。

CLAPは、既存retained adapterが実際にロードできるself-EQとself-compの全CLAP直列chainを受け付ける。ロードしたchainのlatencyが0で、persisted instanceとcompiled memberが順序まで一致することを必要とする。parameter値は各native wrapperと共通のDSP metadataの範囲に限る。一般CLAP、CLAP instrument、BuiltIn/AU/VST3との同一track内混在は引き続き具体的なerrorで拒否する。別trackのBuiltIn/AU等とは共存できる。

これは任意のAU/CLAP、foreign cycle、foreign bypass、一般automationの認定ではない。既存project全体をMusic既定で受け付けるには、後述の不足を同じcampaignで埋める必要がある。

## VST3との差が生じていた箇所

`crates/float-engine/src/graph.rs`のprofile validatorはMusicのforeignをVST3に限定していた。その後の`compile_semantic_bundle`もVST3だけを実bus/role検証に通していた。AUには既に`preload_foreign_processors`、`new_au_with_options`、state restore、`SandboxGain`、staged rendererへの経路があった。

CLAPの事情は異なる。同compilerは`HostedProcessorKind`でself-EQ/self-compだけを識別し、`clap_only`のtrackを`RetainedClapChain`へ置き換える。一般CLAPをscanした結果から任意のbinary、bus、role、parameterを供給する実装はない。SelfClap profileにあるself-EQの成功を、そのままMusicや一般CLAPの成功として扱うことはできなかった。

本変更はAUの新規・adopted・semantic preparedの各経路で同じcapability検証を行う。CLAPはMusicにもexact retained chainの検証とpool adoptionを接続し、検証済みstate captureのdescriptor bindingをEQ/compに適用する。編集時に同じnative chainのDSP履歴を維持し、offline renderは独立instanceを使う。

## hostと時刻の契約

| 項目 | 契約と実装 |
| --- | --- |
| AU child | `SandboxGainChain::spawn_au_with_options`が`au:audio-component-effect` tenant、sample rate、max block、IPC v2 handshakeを渡し、READYを検証する。native実装は`run_au_child`と`run_au_processor_worker`を使う |
| main/aux output | AU workerは各active outputを`process_buses`で処理し、mainだけをlegacy stereo planeへ書く。Musicのcapsはこのmain projectionを表す。auxへの明示routeはprofileが拒否する |
| latency | child自身がnative latencyを適用する。parentはREADYのraw latencyを共有PDC情報へclampせず書き込む。graphはraw＋実staged blockの一段pipelineを計上し、semantic容量を超えるcandidateを拒否する |
| 動的latency | AU workerはstate loadのACK前とprocess後にnative propertyを共有情報へ反映する。MusicはREADYから変わったcandidateを`AU dynamic latency`で拒否し、稼働中は既存prepared sealで不一致を拒否する。実際にlatencyを変更するnative AU fixtureは今回使っていない |
| MIDI clock | semantic IRはinstrumentをMixの前に置く。production staged chainも同instrumentを処理するため、MIDI source/input clockはInstrumentの入力到着時刻を使う。Mixの到着時刻を使う旧処理はinstrument latencyを二重に加算していた |
| event/context | timeline MIDIは`queue_external_midi_events_at`からoffset付きで同じsandbox intervalへ送る。transport/context admission、FIFO、bounded event capacity、state lease、child recoveryは既存sandbox契約を維持する |
| block | native helperのprepare最大値と実graph blockは別の値である。今回のMusic試験は48 kHz、graph block 128 frames。helperの最大prepareは1024 frames。実callbackを128 framesで処理した。cycleのvariable-subspan qualificationは別途必要になる |
| CLAP | `RetainedClapProcessor::load`はmin 1 frameでactivateし、audio/event storageを事前確保する。actual self-EQ callbackは37-frame単位と末尾で処理した。state/controlは非RT、RT accessは既存atomic gateで拒否し、待機しない |

AU READYのraw latencyは従来共有領域へ反映されず、protocol fixtureの4113 samplesもhealth/PDC上は0になっていた。AU parentへ既存の非clamp READY admissionを接続したことで、4113＋128＝4241 frameでdry/wet impulseが一致する。

MIDI clock修正はAU固有ではなく、同じsemantic mappingを使う非ゼロlatencyのVST3 instrumentにも適用される。native Apple DLSのnote onsetは、修正前にMusic 12262 / Legacy 12134 frame、修正後に両者12134 frameとなった。MIDI noteの指定位置は12000 frameである。

## 試験と証拠

追加した公開Service試験は`src/service/music_foreign_formats_tests.rs`と`tests/music_foreign_formats.rs`にある。

- 公開Music constructorでself-EQ、公開InsertEffect Batchでnative Apple low-pass AUを拒否するREDを保存した。両者とも`foreign processor`で失敗した。
- self-EQのoffline PCMとactual callbackを独立したThreeBandEqと比較した。EQ→compの直列PCMは独立したEQ→Compressorと比較した。callbackは`assert_no_alloc`内で実行する。
- CLAPのrename、Undo/Redoでnative instance identityを保持した。unsupported pluginを含むBatchはproject/revision/live graphを保持した。Saveはcapture deferred/incomplete/failedが全て解消したことを調べ、diskからprojectとblobを読み、shutdown後にreopenしてPCMを比較した。mediaはowned fixtureのPlaybackMediaを再使用する。
- AU low-passはnative `aufx:lpas:appl`を隔離childでロードした。actual callbackの非ゼロPCM、renameとUndo/Redoでのchild adoption、actual child kill後のCrashed healthと有限出力、callback allocation gateを調べた。
- Apple DLS `aumu:dls :appl`はOS同梱のdefault GM bankだけを使った。追加bankやuser configは変更しない。note-on前の無音、note-on後の非ゼロPCM、held-note controlとの差、Legacyとのonset、state Saveとdisk reopenを調べた。native DLSの波形はinstance間で一致しないため、bit-exact認定はowned protocol/self-CLAPの範囲に限る。
- AU tenant grammarを使うowned isolated protocol childでraw 4113 samplesのPDCを全sample比較した。raw 70000 samplesは全Batchを拒否し、project/revision/history/live PCMを保持する。Musicはsemantic latency容量のerrorを返す。

最終gateはRust 1.97で全てexit 0となった。nativeを含む追加試験5件、engine lib 521件（43 ignored）、playback 90件（3 ignored）、activation stress 1件、state lease 13件、CLAP adapter 7件（1 ignored）、plugin 36件、sandbox 225件（2 ignored）、AU protocol 2件を実行した。件数は各実行単位の値であり、重複を含む合計として足し合わせない。対象4crateのall-targets Clippyは`-D warnings`付きで通り、workspace fmtとincludeファイルの独立fmt checkも通った。

機械ログ、各commandの即時exit、source freezeはcampaignの`engine/foreign-formats/`に保存する。Rust 1.98がlogin shellから選ばれた初期Clippyには、既存箇所と追加試験の`chunks_exact_to_as_chunks`が出た。追加試験を修正し、campaignのRust 1.97をlogin後に明示して最終gateを実行した。既存箇所への一括lint修正やallowは追加しない。

## Music既定の検証に残る作業

1. 一般CLAP用のbinary resolver、native bus/role/parameter capabilities、instrument、異種processorを同一chainに置くexecutor/state leaseを接続する。現在のHostedProcessorKind限定を外すだけでは実装にならない。
2. foreign音源/FXを含むcycleでvariable-frame/context、MIDI chase/reset、PDC、wrap/seek/stopを確認する。native AUの通常128-frame試験をcycleの証拠へ転用しない。
3. foreign bypassと一般parameter automationを、それぞれlatency-safe dry path、sample-offset/context、state/Undo/Redo付きで認定する。VST3 bypassは別担当の変更を統合する。
4. AUでlatencyを実際に変更するnative fixture、遅延したAU childのadoption/state capture、unsupported bus layoutのpublic refusalを追加する。現行のstate lease/context回帰試験とactual crash結果は、この組合せの代わりにならない。
5. 実アプリの通常catalogからの選択、録音・編集・Save/reopen、通常device deadlineでの運転を統合先で確認する。今回のheadless Service/Null経路はGUIや実deviceの認定と分ける。
