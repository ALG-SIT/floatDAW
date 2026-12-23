# ADR-0094: 楽曲制作中に読み込み済みプラグインのインスタンスを保持する

- 状態: 採用
- 日付: 2026-10-01

## 背景

Kontakt AU/VST3を15台使う楽曲で、保存と実行時処理に共通する問題が見つかった。Autosaveがtransportを停止し、音源ごとの状態を取得した後、通常のpreset load経路でそのblobを適用していたため、全音源が再構築されていた。CPALで90秒captureしてもproject時間は73.488秒までしか進まず、xrunは0のままだった。Sandbox childは一時的に15から30へ倍増した。退役済みgraphの回収にも、別の制御操作を明示的に呼ぶ必要があった。

## 決定

### 保存とプラグインstate

稼働中状態のcaptureは引き続きCommandBus経由でcommitする。ただし内部保存経路では、取得した同じ状態を稼働中graphへ再読込しない。通常のpreset loadはcommit前にvalidation／compileを続ける。

再生中のバックグラウンド保存では、最後に保存したplugin blobを保持して高コストなstate captureを延期する。MIDI、編曲、ミキサーの編集は引き続き保存する。Vendor editor内の編集をcaptureするには、停止中に再度保存する。利用不能なinstrument一台の保存に失敗しても最後に保存したblobを保持し、project全体を停止させない。

Retryではinstance IDを任意指定でき、正常なinstanceを保持する。Serviceはaudio callback外で退役済みgraphを定期回収し、新しいcommandがない場合も回収する。親processが終了した場合はchild processも終了する。Vendor初期化前にAppKit activation policyをAccessoryへ設定し、childの寿命中そのまま維持する。ただしAccessoryだけでは、raw helper起動時にCodex identityを引き継ぐ問題を防げなかった。後述のとおり、配布helperはchildが所有するnative windowを維持しつつ、独自のagent app bundleを持つ必要がある。

### オフラインrender

オフラインrenderはRT playbackとprocessorを共有せず、独立した直列化済みgraphを所有する。読み込み済み外部インスタンスは次のrenderでも保持できる。各passではgraph固有のstaging／FIFOを再構築しつつ外部processorを保持する。新しいrangeをrenderする前にrender固有のDSP／MIDI状態をresetする。

Unhealthyな起動は上限時間付きで待ち、失敗を明示する。新しいheartbeatだけでは、proprietary libraryがsample loadを完了した証拠にならない。インストール済みinstrumentのaudio確認は別の受け入れ条件とする。

2026-10-03付の[ADR-0098追補](0098-offline-foreign-plugin-preparation.md)は、cold foreign processorへ上限付きwall-time準備を追加し、load中の不確実性をwarningとして表示する。VST3はcomponent activation/stateを保ったままrenderごとにprocessingだけをresetする。実際のcomponent restart requestは従来のlifecycle経路を使う。

### MIDIとtransport

Noteとcontroller eventはzero-based MIDI channelを持ち、既存fileではchannel 0を既定値とする。Schema 10でProgram Change（0〜127）とeventごとのchannelを追加した。Schema 9以前の対応fileはchannel 0へmigrationする。Hostのmusical timeはcanonical TempoMap/MeterMapから計算してblockごとに公開し、停止時にはplayingをclearする。

VST3の初期化では、`setActive(true)` の成功後、`setProcessing(true)` の前に、制御スレッドでイベント入力バス0の `IMidiMapping` をチャンネルごとに取得する。SDKの指定は `UI-thread & Connected` である。Vitalではコンポーネントとコントローラーの接続前は異なるCCへの問い合わせが同じID 0で成功し、接続直後から個別のIDが返る。Program Change（130）は `kCountCtrlNumber` と同じ値で、隣のチャンネルのCC0を返す音源がある。`kIsProgramChange` を持つパラメーターがある場合だけ130を問い合わせ、成功した割り当て先がそのいずれかと一致する場合だけ採用する。処理中は保存した対応表から `IParameterChanges` に変換し、割り当てのないCCは無視する。

AU host callbackとsandbox ring payloadは、processing pathでlockやallocationを行わず、上限付きatomic snapshotを使う。

## 影響と制約

- 外部instanceはADR-0015に従い、引き続きinstanceごとのprocessで隔離する。
- 初回instrument loadには処理時間がかかる。Startup concurrencyに上限を設ける。
- 保存済みprojectはSchema 10へ更新される。旧applicationがProgram Changeを誤読しないよう、新Schemaを拒否する必要がある。Upgrade前に元projectをcopyする。ChannelなしのSchema 9 fileは現versionで読み込める。
- 現在のsandbox transport ABIはcycle stateを伝えるがcycle boundsは持たない。Plugin cycle-range callbackは既知の制限である。
- macOSのaccess consentはapp code identityに依存する。Ad-hoc signatureはbuildごとのcdhash requirementを使うため、rebuild後に再同意が必要になる場合がある。完全に署名したappとsidecarをまとめて配布する。署名済みapp内のbinaryを置換するとresource sealが無効になる。
- Startupが遅い場合のmessageは、drive consentやsample loadingを原因候補として挙げる。TCC denialを検出したとは説明しない。

## 検証

証拠と未確認事項は内部の検証記録に残した。Native windowの動作、インストール済みKontaktのaudio、child cleanup、wall-clockとtransportの一致は、compileやunit testとは別に確認する。

## Output ringの有効性を検証する

Global output sequenceの完了だけでは、それ以前の全ring slotが生成済みとは限らない。Native workerは遅れた場合、中間input sequenceを飛ばすことがある。各output slotはpayload書き込み完了後に正確なgenerationを公開し、再利用前にtagを無効化する。Readerはcopyの前後でbounded atomic orderingによりgenerationを確認し、古いdataや混在dataを破棄する。

Tagにはtransport slotの未使用byteを使うため、parentとsidecarを同時に更新する。古いbuildのhelperはtagを公開しない。出力を有効と誤認せず拒否する。

Sandbox underrun数はdevice xrunとは別に表示する。Healthyなprocessやdevice xrunが0であることだけでは、plugin outputがdeadline内に届いた証拠にならない。Song deliveryは生成済みoutputを待つoffline pathを使い、RT captureではoutput continuityを別途確認する。

## Skipped blockの入力eventを回復する

Native worker（VST3、AU）は最新公開input blockだけを処理する。以前は飛ばしたblockのparameter/MIDI eventが失われ、note-offを一つ失うとvoiceが鳴り続ける場合があった。Generation検証せずに飛ばしたslotを読む方法はさらに危険である。slotは既にempty、次周回用に書き換え途中、または後のgenerationを保持し、それを二重配送する場合がある。

- 各input event slotはgenerationを持つ（shared layoutのtransport-info slot後方）。Sequence `s`を公開するとき、親のlocal sequenceを進める前に、次に使うslot `s + 1`を無効化する（generationを0にし、その後countをemptyにする）。Payload書き込み後にslot `s`へtagを付ける。Childはoutput ringと同様、copyの前後でgenerationを検証し、古い/混在dataを破棄する。
- Childは最新blockから最大6 block後方まで、まだ有効なskipped blockのeventを順にoffset 0で再生し、その後latest blockのeventを指定offsetで再生する。Skipped parameter changeはIDごとの最後の値へまとめる。遅れたchildがさらに遅れないよう、skipped audioは処理しない。
- Skipped blockを一つでも回復できない場合、childは自分が配送したnoteとsustainを追跡し、全てに明示的note-offとsustain-offを送る。VST3ではCCはcontroller mapping経由でのみ届くため、CC 120/123だけでは不十分である。入力CC 120/123も同channelの明示note-offへ変換する。正当に保持中のnoteをreleaseすることは、voiceをstuckさせるより安全として許容する。
- 一blockあたりbridgeが保持するMIDI eventは最大256件（VST3 event list上限）である。Release eventはdropしない。現在blockに収まらないeventは次blockへ繰り越し、先に送る。Skipped block由来のrelease以外のeventはlatest block用の余地を作り、残りはdropして件数を記録する。
- 回復、喪失、drop数は`SandboxGainChain::input_event_diagnostics`で公開する。

Layoutが拡大するため、parentとsidecarは同じbuildから作る。Childはshared-memory fileが自身のlayoutより短い場合にfaultせず拒否する。Deterministic tenant `builtin-test:dev.floatdaw.sandbox-midi-probe`は同じcollector経由でeventを受け取り、鳴っているvoiceをoutputとして報告する。実際のprocess境界と停止childを含めてevent回復をtestする。

## Deadline health、所有権付きshutdown、配布helper（2026-10-02）

累積underrunはdeadline missの診断値であり、processが進行しなくなった証拠ではない。Heartbeatが新しいlive processは、一度のunderrun後もavailableを維持する。Process終了またはheartbeat timeoutだけがunhealthy bypassを固定する。これにより短いmissを拡大していた監視period分の無音を取り除く。ただし全native pluginがすべてのRT deadlineを守ると保証せず、累積underrunは表示し続ける。

明示的runtime shutdownは複数caller間で直列化する。Importと所有するperiodic workerを停止し、audio backendを停止/dropし、その後Serviceをjoinする。これによりRT graph、独立offline graph/poolとchildはshutdown完了前に解放される。Automation RPCはshutdown要求を受領したことを応答し、process終了とchild一覧は別途確認する。Session guardはshutdown成功時だけ閉じる。Dropもresourceを解放するが、unclean session recoveryの意味を維持するためclean markerを付けない。Service shutdown失敗は後続attemptでもfailureとして扱う。既存handoff rollback経路はreplacement起動前にsessionを閉じる。Handoffのquiesce/restartをtransaction化する作業は別である。

macOS配布では、`Contents/Helpers`内に独立署名した`FloatPluginHost.app`を置き、`com.floatdaw.plugin-host`と`LSUIElement=true`を設定する。Helperにはインストール済みvendor pluginをloadする独自library-validation entitlementを付ける。Tauri outer appのsignatureは署名済みhelperをsealする。Bundled main executableはこのhelperを自動選択する。明示的な環境変数overrideも維持する。開発executableは対応するCargo profileのhelperを選び、debug testで古いrelease helperを起動しない。

生成した外部binaryとhelperは、`npm run bundle`が使う生成bundle設定からだけ参照する。通常のCargo/CI buildはfresh checkoutに生成済みpackage入力を要求しない。Ad-hoc packagingだけではnotarization、Gatekeeper受け入れ、TCC consentの継続性を確認できない。

Callback timing reportは`ArrivalInterval`と`ProcessingDuration`を区別する。前者はbackendからcallbackが届く間隔であり、callback CPU costではない。Backend summaryは保持ringの長さではなくlifetime measurement sequenceを使うため、4096 sampleを超えても監視する。総xrun metricはbackend、processing、worker、mediaの関連failure counterを組み合わせ、hardwareだけの診断とはしない。

`runtime_metrics` と終了時の集計では、RTプロセッサがレンダー開始から出力タップまで測った `ProcessingDuration` を優先する。処理時間の標本がまだない場合に限り、バックエンドの値をその種別のまま返す。DSPバーは再生中の処理時間P99を実バッファの時間で割り、到着間隔しかない場合は負荷を表示しない。

## GUI Service waitとeditor polling（2026-10-01）

Tauri async commandは、serialized Serviceを同期的に待つ間にyieldする必要がある。Save、retry、edit、Undo/Redo、instance editor callはFacade操作をblocking workerへdispatchする。Authorizationはdispatch前に行い、CommandBus/revision fenceはtransaction内に保つ。これでasync executorは空くがService自体は空かない。Vendor state captureが長い間、後続Service requestは直列待ちになる。

Editor lifetime/meter確認では、全foreign metadataをcopyしたりchild healthを頻繁にpollingしたりせず、instance存在/revision queryを使う。Project revisionとpublished graph generationが両方一致すればeditor stateを省略できる。Project revisionが同じでもretry後のcacheを無効化するためgraph generationを使う。これはruntime dataでありschema変更ではない。

Proposal validationでadoptするforeign processorは変更のないものだけとする。Mutable built-in processorは除外し、却下draftがlive DSPを変えないようにする。Service regression testはprocessor identityが保たれ、project commitがないことを確認する。

macOS開発GUI起動にも独立したmain/helper bundleが必要である。Local launcherは`custom-protocol`でfrontend assetを埋め込み、対応sidecarをbuildし、outer appより先にhelperへ署名する。Profile helper discoveryは現在のraw helperと署名前sourceのSHA-256 stampを照合する。Codesignによるbyte差分だけではstale buildと判断しない。Stampのない古いcopyには完全binary一致をfallbackとして使う。Ad-hoc local packagingでもnotarizationやTCC consent継続性は確認できない。

Scanの報告deadlineはAU/CLAP discoveryをcancelしない。単一scan workerを維持し、timeout時は待機または再開の方法を説明する。Scan IDだけを変えてslotを回収すると無制限のabandoned threadが生じるため行わない。

Validation: 内部の検証による。

## Commit済みforeign processorの再利用（2026-10-02）

Pure proposal compileでは変更のないforeign processorだけを再利用し、mutable parameterを適用しない。Commit済みedit、Undo、Redoでは、plugin ID、stable slot、state blob、latency、media、sample rate、block size、parameter key setが同じforeign instanceも再利用できる。Parameter値はpublication後に適用し、enabled stateは新graphの値を使う。Foreign automationがactiveであるだけでは変更のないinstanceを無効化しない。Mutable built-in processorにはより厳しいadoption規則を適用する。

Foreign parameter queueがcommit済み更新を拒否した場合、失敗したinstanceだけをpoolから外し、commit済みstateから再構築する。古いchainへ新project metadataを付け替えず、影響のないinstance identityは維持する。Regression testはqueueを256 slot全て埋め、fallbackと他processor identityの維持を確認する。Commit済み値が黙って失われることを避け、sandbox failure境界を維持する。

## VST3 editor windowをclose後も保持する（2026-10-02）

macOSでは各VST3 sandbox childが、初回open後にeditor viewとwindowを最大一つ保持する。利用者、titlebar、Cmd-Wによるcloseは論理closeとする。Titlebar requestをchild loopへ送り、windowをorder outし、editorをhiddenとして、通常の同期`WindowClosed` gesture境界を公開する。再open時は同じattached viewを表示する。Childはshutdown時だけ`IPlugView::removed()`を呼び、その後windowとviewを解放する。

この方針は、host側のview/window解放順を修正しても、インストール済みVitalでclose時のvendor GPU renderer teardownがhangした再現問題を避ける。

VST3 host lifecycleは次の順序とする。`IPlugView`を生成し、child-owned window-backed content viewを作ってinstallし、`IPlugFrame`を設定してから`attached`を呼ぶ。最終teardownでは親windowが有効な間に`removed()`を呼び、host resize callback contextを無効化し、`setFrame(nullptr)`を呼んでhost frameを解放してからnative window/viewをdropする。Attach/show失敗時もwindow解放前にviewをremoveしてframeをclearする。Frame callbackは元viewを確認し、無効寸法をrejectする。これによりplugin lifecycle callback中のcallback contextと親windowを有効に保つ。

Sandbox healthの`IntentionallyClosed`はshutdown中の終端状態とする。並行worker/main loop failureは`Available`を`Crashed`に変えてよいが、意図的なcloseを上書きしない。

### 計測と制約

Windowを保持することで再現したclose時teardown経路を避けるが、hidden時もvendor editorのmemoryを保持する。Installed Vitalのresource sampleでは、hidden状態のhelper RSSは407,344 KiB、open前は201,632 KiBであり、差は205,712 KiB（約201 MiB、10進で211 MB）だった。別々の10秒idle sampleではhelper CPU timeはhidden 0.49 s、未open 0.40 s、visible時2.95 sだった。これはCPU timeとRSSの測定であり、GPU計測ではなく、他pluginのmemory影響も示さない。

DelayなしでInstalled Vitalをopen/closeするstress testは30 cycleを2回通過した。Fresh childを使った即時close/shutdownも3回正常終了した。成功runのraw consoleと`ps` logは保存されていない。計測値は内部の検証記録によるもので、このADRで独立に再現した結果として扱わない。約490 msに集中する周期的close latencyは原因不明のままである。新しいbundled GUIでの検証が必要である。

参考: Steinbergの[`IPlugView::removed()`契約](https://github.com/steinbergmedia/vst3_pluginterfaces/blob/master/gui/iplugview.h#L1016-L1020)と、JUCEの[`setFrame`/`removed`/`setFrame(nullptr)`順序](https://github.com/juce-framework/JUCE/blob/master/modules/juce_audio_processors/format_types/juce_VST3PluginFormat.cpp#L1856-L1918)。

## Preview renderのscheduleとdevice buffer（2026-10-02）

Preview renderはService側でimmutableなproject/media/compiler snapshotを取得し、単一の上限付きoffline workerで処理する。Queueは一件だけ許可し、それ以上は構造化busy responseを返す。Draft validationはService側に残す。Workerはsnapshotを所有し、既存の独立offline graph/cacheを使う。RT processorを借用しない。受理済みjobはService teardown前にdrainし、worker failureは明示応答する。Vendor live-state captureは引き続きServiceを直列化する。

Output callbackとsandbox block storageを作る前に、CPAL adapterがstream作成時と同じdevice/rate/channel/sample formatを選び、報告された範囲へ要求frame数を制限する。Desktop statusは調整後のnominal sizeを表示し、user preferenceには他deviceでも使える要求値を保持する。Input configurationも選択範囲に従う。Host callbackの実際のframe数は異なる場合があるため、既存の事前確保conversion/chunking guardを維持する。

## AU document state契約の追補（2026-10-02）

AUの`state`/`set_state`はproject snapshotの保存・復元に使う。そのため`kAudioUnitProperty_ClassInfoFromDocument`（50）を先に試し、未実装またはerror時に従来の`ClassInfo`（0）へfallbackする。取得成功時だけ返されたCFPropertyListのownershipを扱う。設定時には一つのparse済みproperty listを両試行で使い、最後に一度releaseする。

Document state取得が成功してもnullを返した場合はlegacyへfallbackする。Legacyのempty state扱いは維持する。将来、明示的な`.aupreset`読み込みを追加する場合、project復元とは区別し、preset-scoped `ClassInfo`を使う。現状のsandbox loadはproject state blobを復元する。Blob形式/schemaは変更せず、既存blobも読み込む。この追補はRaum停止の原因を確定したり解決したと宣言したりするものではない。

根拠: [Apple ClassInfoFromDocument](https://developer.apple.com/documentation/audiotoolbox/kaudiounitproperty_classinfofromdocument)。

## GUI監査時に確認したPrimary API reference

- Appleは[ClassInfoFromDocument](https://developer.apple.com/documentation/audiotoolbox/kaudiounitproperty_classinfofromdocument)を優先document restore propertyとして説明し、非対応/error時にClassInfoへfallbackする。[fullStateForDocument](https://developer.apple.com/documentation/audiotoolbox/auaudiounit/fullstatefordocument)は対応するdocument snapshotとAUv2 bridgeを説明する。これはdocument stateを優先する根拠であり、vendor state-save hangの原因を特定する根拠ではない。
- CPALの[BufferSize契約](https://docs.rs/cpal/latest/cpal/enum.BufferSize.html)ではFixedは要求値であり、host/device callback sizeが変わる場合がある。この監査ではcallback実frame数を測り、既存adapter経由で公開する。要求値から実際のcallback sizeを推定しない。

## AU render clockと保持MIDI ownership（2026-10-02）

AU render timestampとproject transport positionは別々の寿命を持つ。Project positionは停止や逆方向seekがある一方、AU render clockはstopped tail/auditionを含む各callbackの処理frame数だけ進む。同じrender cycle内の全output busは同じtimestampを受け取り、その後clockを一度だけ進める。Vendor transport callbackには実際のproject positionとplaying stateを渡す。

停止中のtransport positionへrender timestampを戻すと、22 instanceのfresh production projectでStop後に512-frame bufferが完全一致して繰り返された。Clockを分けると同じnative projectはexact silenceまでdecayした。比較音声と測定条件はGUI audit reportに記録する。

Timeline note/sustain ownershipもcompiled graph generationではなく、保持したforeign processorに結び付ける。Compiler poolはprocessorと共に固定長atomic MIDI ledgerをadoptする。そうしないとheld noteを削除した際、新graphでkeyが失われvoiceをreleaseできない。Stopとdiscontinuityでは明示的channel/key NoteOffとsustain-offを送る。Queueが拒否した場合はownershipを保持してretryする。Discontinuity releaseが残っている間は外部timeline dispatchを止め、解放後に現在timelineを一度chaseする。Live auditionはtimeline所有ledgerへ追加しない。

VST3 native frameがexportするC ABIは両側で`(view, context, callback)`順を使う。Boundary contract testはexport関数からframeを作りview identityとcallback contextを検証するため、C++ constructorだけのtestでpointer順の逆転を見逃さない。

## AU callback ABIと明示的transport relocation（2026-10-02）

HostCallbackInfoのfield順とtransport v1/v2 signatureは、インストール済みApple SDKに合わせる。Objective-C++のoffsetof/sizeof testと実SDK callback呼び出しprobeで検証する。Version 1にはrecording outputがない。Callback readerは上限付きatomic snapshotを読む。Writerと競合した場合は`CannotDoInCurrentContext`（-10863）を返し、tempo/positionを捏造したり、pending transport changeを消費したりしない。

Shared transport blockにはquarter-note beat単位のcycle start/endとengine所有のtimeline epochを含める。Engineは明示seek、stop edge（callback間にStop→Playが完了した場合も含む）、loop wrapごとにepochを増やす。Childがstale audio blockをskipしただけでは増やさない。AUのtransport changed判定は、sample blockの欠落から推測せず、このepochとplayback/record/cycle stateを比較する。AU render timestampは停止中のproject timelineとは独立して進める。

Internal shared-memory layoutは64 byteから88 byteへ拡張される。Parentと全plugin helperを同時にrebuild/deployする。GUI launcherの4 binary source fingerprint checkはdevelopment起動でbuild一致を確認する。Native acceptanceは古いapp helperを使わず、この一致buildで行う。

### Snapshot競合とEditor state capture

Bounded seqlock read中にwriterと競合した場合、shared transport snapshotはoptionalである。AU/VST3 child workerはそのblockのpublicationをskipし、捏造したtempo、beat、loop bound、timeline epochをvendorへ送らない。既存のparent underrun経路へ渡す。通常時のsnapshot処理はallocation-freeかつ上限付きである。

停止graphからinline captureする場合も、asynchronous capture workerと同じeditor boundaryを守る。Vendor state取得前にsettled-editor tokenを得て、取得後にtokenが有効か確認する。Editorがsettleしていないか途中で変わった場合、古いblobを維持しcapture未完了を報告する。Save dispatchとcaptureの間にPlay→Stopが起きても、この確認を迂回しない。

## 再生中の保存とエディタ確定待ち（2026-12-18）

再生・録音中の保存では、外部プラグインの完全状態を取得しない。エンジンは取得を延期し、既存のstate blobを保持して譜面・ミキサーなど確定済みのプロジェクトだけを`project.json`へ書く。結果は`plugin_state_capture_deferred`で返る。

保存前のネイティブエディタ確定待ち（未確定入力のInputGap復旧、gesture flushのタイムアウト）が再生・録音中に失敗しても、確定済みのプロジェクトの保存は止めない。延期されるのは外部プラグイン状態の取得だけである。確定待ちが失敗した時点で停止中なら、未確定入力を含めた状態を取得しないよう、従来どおり保存をエラーにする（ADR-0095）。

UIは保存結果を「曲は保存済み（時刻）」と「プラグイン設定は停止後に保存」に分けて示す。停止後に保存し直すと外部プラグイン状態も保存される。終了時の未保存警告は`plugin_state_capture_deferred`を未保存として扱い続ける。

## リターンバスのSoloと送り成分（2026-12-18）

リターン（グループに属さない`Bus`）をSoloにしたとき、送り元の処理とPre/Postセンドは維持し、マスターへの直接出力だけを選択バスに限る。判定は`graph.rs`の`SoloPlan`に集約し、初回コンパイル、再生中のパラメータ更新、オフライン書き出しの到達判定が同じ規則を使う。優先順位は次のとおり。

1. マスターのMuteはすべてを止める。
2. 明示Muteは、Soloより優先してそのトラックのフェーダー後の信号（直接出力・Postセンド）を止める。Preセンドは従来どおりMuteを越える。
3. Soloは和集合で、直接Solo（Audio/MIDI/グループバス）とリターンSoloを併用できる。リターンSoloの間、Soloでない送り元の直接出力とグループバスは止まり、Soloしたメンバーのグループだけが鳴る。
4. リターンSoloがないときの挙動は従来のまま。
