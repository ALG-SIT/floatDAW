# ADR-0033: VST3のteardown順序を定める

- 状態: 採用
- 決定日: 2026-06-19

## 背景

以前の外部プラグイン sandboxは、終了時にchild processを`SIGKILL`などで直ちに強制終了していた。この方法では、VST3やC++ ブリッジ resourceの`EditController`、`IComponent`などを安全な順序で解放できない。ファイル 記述子やメモリの漏れ、hostまたはchildの終了時crashにつながるおそれがある。VST3のinterfaceには、無効化と終了の順序が定められている。

## 決定

child processを安全かつ決定的に終了するため、次のteardownを行う。

1. host終了時にshared メモリ上のhealth 状態を`IntentionallyClosed`へ設定する。
2. child processのイベント loopはhealth 状態の変更を検出し、自らloopを終了する。
3. `FloatVst3Handle`のdestructor（`float_vst3_destroy`）で、次の順にresourceを解放する。
   1. `IAudioProcessor::setProcessing(false)`でprocessingを停止する。
   2. `IComponent::setActive(false)`でactive状態を解除する。
   3. componentとcontrollerの`IConnectionPoint`を切断する。
   4. `IEditController::terminate()`でcontrollerを終了する。
   5. `IComponent::terminate()`でcomponentを終了する。
   6. 最後に`LoadedModule`を解放しプラグイン moduleをunloadする。

## 理由

正常な停止通知とSDKの終了順を使えば、childの強制終了だけに頼らず、VST3 objectとmoduleを段階的に解放できる。childが応答しない場合に限り、タイムアウト後の`SIGKILL`を代替処理にする。

## 影響

正常終了時はVST3のteardown順を守る。childがhangした場合はhost側で短時間待機した後に強制終了するため、終了にタイムアウト分の遅れが生じる場合がある。

## 検討した代替案

`SIGKILL`だけで終了する方式は実装が簡潔だが、VST3規定の順序を実行できず、メモリ debug toolで誤検出されるresource leak警告も発生するため採用しない。

## 追補: component/controller接続をUI スレッドに限定する（2026-10-02）

SDKの`pluginterfaces/vst/ivstmessage.h`では`IConnectionPoint::notify`をUI スレッドかつConnected状態で呼ぶよう定めている。connect/disconnectにもUI スレッドの契約がある。`public.sdk/source/vst/hosting/connectionproxy.cpp`は、proxyを作成したスレッド以外からの通知を`kResultFalse`で拒否する。

Floatはcomponentとcontrollerの間に、それぞれ一つずつhost proxyを置く。作成スレッドはヘッドレス modeも含めchildのmain スレッドである。UI-thread messageは呼出し順を保って同期転送し、vendorの戻り値をそのまま返す。それ以外のスレッドからの要求は、proxyがmutableな宛先状態やmessageへ触れる前に`kResultFalse`を返す。拒否処理ではメモリ確保、reference count変更、ロック、wait、logging、OS message post、vendor callを行わない。combined component/controllerは、既存の単一object lifecycleを維持する。

vendorのdisconnectを呼ぶ前に両proxyを無効化する。disconnect中の再入通知と、保持されたproxy referenceからの通知を拒否する。controller/componentの終了とmodule unloadの前に、vendor connection referenceとhost エンドポイント referenceを解放する。connect失敗時はrollbackしてinstantiate失敗を報告する。sandboxのmain-thread `Vst3EditorHost`はエディターを開いていない場合も、ワーカー join後までshared ネイティブ ownerを保持するため、最終disconnect/terminateは作成スレッドで実行する。response pipeのwrite/flush エラーもこの後処理を通し、detached ワーカーを残したままreturnしない。通常・エラー終了時にprocessing ワーカーがfinal ownerを破棄することはない。

### Messageをキューせず拒否する理由

拒否方式はreference hostに合わせ、同期vendor protocolを非同期へ変更しない。`IMessage`とそのattributeはmutableであり、referenceを保持するだけでは内容の排他的所有を保証できない。SDKの`HostMessage`はIDを割り当て、必要になった時点でattribute listを作成する。`HostAttributeList`もmap entryやstring/binary storageを確保するため、processing スレッドでmessageをcloneする処理はRT-safeではない。

既存objectを単にキューへ入れる場合、vendorとの追加のimmutability/lifetime契約に加え、上限付きmulti-producer受付とUI-threadでの解放が必要になる。connection-message キューを導入しないため、キュー overflowの計数・排出やqueued messageの解放処理は発生しない。processingからmainへ渡す既存パラメーター キューとWin32/AppKit pumpは維持する。

この方式では、processing スレッドから契約外の`notify`を必要とするプラグインの内部messageが失われる場合がある。これはSDK reference hostと同じ制約である。instantiateや状態 restoreの成功を、すべてのvendor機能が使える証拠として扱わない。回帰検証では、同期時の順序と戻り値、messageへ触れないoff-thread拒否とteardown競合、双方向disconnect抑止、reference解放、connect失敗時rollback、SDK bundle、ヘッドレスでの実プラグイン処理と状態再生成を確認する。

## 追補: scanner隔離とmacOS module entry（2026-10-04）

scannerはaudio sandboxと同じchild process終了境界を使う。vendorのC/OS stdoutはmodule 読み込み前にstderrへredirectし、専用protocol pipeにはflush済みJSON responseだけを流す。scannerが所有するmodule/factory objectを破棄した後、childはprocess-wide static destructorを実行せず終了する。実際のNI bundleでは有効なmetadataを出力した後、Qt/static teardownでcrashした。Komplete KontrolとPiaproはprotocol stdoutへvendor logも書いた。これらは別の失敗であり、不正JSONを許容してもトランスポートの問題は解決しない。

macOSでは、`bundleEntry`が成功した場合に限り、factory解放後の`bundleExit`を対にして呼ぶ。export欠落またはentry拒否時には後処理を呼ばない。従来どおりmoduleはメモリへmapしたままとし、`CFBundleUnloadExecutable`や`dlclose`を再導入しない。ネイティブ scanner fixtureはvendor log分離、`atexit` handlerの非実行、成功/拒否されたmodule entryの対を検証する。旧scannerの不具合を反映している可能性があるversion-2 失敗 blacklistは一度無効化する。現在のcrashはfingerprintを付けて引き続きblockする。

配布buildでは、cache済みCargo build-script 出力ではなく、stage済みexecutableのSDK capabilityを検証する。release checkoutはpinしたSDKをrecursive fetchする。SDKなしのpackage作成は、local開発用stubを明示的に要求した場合を除いて失敗させる。cold catalogのscanには上限付きの複数passが必要な場合がある。`floatctl scan-plugins`は既存cacheを再利用し、既存のsingleton ワーカーと各passの期限を守る。報告タイムアウトを超えたことだけを理由に別ワーカーを起動しない。
