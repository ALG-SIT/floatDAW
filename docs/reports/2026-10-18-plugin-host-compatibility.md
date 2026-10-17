# プラグインホスト互換性検証（2026-10-18）

## 検証範囲

この検証では、現行カタログのVST3楽器14製品を、実在するbundle pathと明示的なclass IDを指定してmacOSの署名済み FloatPluginHost helperで起動した。各製品でinstantiate、editor open、画面表示、close、reopen、health、shutdownを確認した。製品は10社の製品群にまたがる。これはGUIとホストライフサイクルの確認であり、MIDI演奏による発音、全パッチの音声品質、stateの完全なroundtripを保証しない。

カタログは `/private/tmp/float-plugin-audit-20261018-matrix/catalog.json`（194件、VST3 instrument 14件）。UI probeのJSONLは `/private/tmp/float-plugin-audit-20261018-ui/final-native/logs/`、保存した画面は `/private/tmp/float-plugin-audit-20261018-ui/final-native/screenshots/` にある。画面を取得できなかったStudioVerseはCUAの画面上で表示を確認し、lifecycle JSONLを保存した。

## VST3楽器のUI・ライフサイクル結果

「正常」は画面に製品UIが描画され、healthがAvailableだったことを示す。「確認表示」は認証や更新案内が出たため、通常状態のUI全体までは確認できなかった製品を示す。graceful shutdownはhelperからの終了要求に対して正常終了した結果で、強制終了は期限内に終了せずprobeがcleanupした結果である。強制終了は、その製品の起動・画面表示失敗を意味しない。

| 製品（会社） | 明示class ID | 表示結果 | Shutdown |
| --- | --- | --- | --- |
| ADSR Sample Manager（ADSR） | `56535441786867616473722073616D70` | 画面描画正常。サンプルブラウザー表示 | 強制終了 |
| CUBE（Lunacy Audio） | `56535443756265637562650000000000` | 画面描画正常。初回表示とreopen後を確認 | graceful |
| Flow Motion Stereo（Waves） | `565354464D4C42666C6F77206D6F7469` | 画面描画正常。Objective-C duplicate class警告あり | graceful |
| Massive X（Native Instruments） | `5653544E6924486D6173736976652078` | 画面描画正常 | 強制終了 |
| Kontakt 7（Native Instruments） | `5653544E694B376B6F6E74616B742037` | 画面描画正常。ライブラリ・プリセットブラウザー表示 | 強制終了 |
| Kontakt 8（Native Instruments） | `5653544E694B386B6F6E74616B742038` | 画面描画正常。QML TypeError等の警告あり | 強制終了 |
| Komplete Kontrol（Native Instruments） | `5653544E694B4B6B6F6D706C65746520` | 画面描画正常。空のinstrument rackは初期状態 | 強制終了 |
| Vital（Vital Audio） | `56535456697461766974616C00000000` | 画面描画正常 | graceful |
| StudioVerse Instruments Stereo（Waves） | `5653545752484973747564696F766572` | chain UI描画正常。オンラインライブラリのwelcome/login案内あり | graceful |
| Piapro Studio NT2（Crypton Future Media） | `ABCDEF019182FAEB43525054506E7432` | 「NT歌声ライブラリ認証」画面。サインインは未実施 | 強制終了 |
| Attracktive（UJAM / Tracktion） | `ABCDEF019182FAEB5453435054534174` | 楽器UI描画。Tracktion account/login案内が前面表示 | graceful |
| VoiSona Song Editor（Techno-Speech） | `ABCDEF019182FAEB5465737056535369` | 新版案内ダイアログが前面表示。更新操作は未実施 | graceful |
| UADx PolyMAX Synth（Universal Audio） | `ABCDEF019182FAEB5541447855493036` | helper entitlement修正後、画面描画正常 | graceful |
| USYNTH（UJAM） | `ABCDEF019182FAEB554A414D5553594E` | helper entitlement修正後、楽器UI描画。UJAM DRIVE account/trial案内あり | graceful |

結果は14/14でeditor openとreopenに到達し、全件Availableだった。認証・更新案内が確認できたのはPiapro Studio NT2、Attracktive、VoiSona、StudioVerse、USYNTH。これらの案内は外部アカウントや更新を実行せず、そのまま記録した。Kontakt 8のQML警告、Kontakt各製品のinstall-state JSON parse警告、Wavesのduplicate class警告はログに残るが、この試験では画面表示とhealthの異常には至らなかった。ADSR、Massive X、Kontakt 7/8、Komplete Kontrol、Piaproはgraceful shutdownしなかったためprobe cleanupで終了した。個別JSONLで理由と終了状態を確認できる。

## ホスト側の修正と根拠

### hardened helperのPolyMAX / USYNTH起動失敗

初期の署名済みhelperではPolyMAXとUSYNTHがREADY前にSIGKILLされた。DiagnosticReportsは `SIGKILL (Code Signature Invalid)`、termination namespace `CODESIGNING`、indicator `Invalid Page` を記録した。同じclass IDでraw helperは起動し、`allow-jit` のみを追加した一時署名helperでは再現が続いた。既存のlibrary-validation entitlementに `com.apple.security.cs.allow-unsigned-executable-memory` を加えた一時helperでは両製品が起動・表示・reopenまで成功した。この比較を根拠に、同entitlementをplugin child helperだけに付与し、main appには付与しない。テストでhelper署名設定への適用と既存entitlementの維持を検査する。

Appleの説明では `allow-jit` はMAP_JITで割り当てたJITコード実行を許可する一方、`allow-unsigned-executable-memory` はMAP_JIT制約を経ないunsigned executable memoryも許可する。したがって後者はより広い実行メモリ例外であり、外部プラグインを隔離するhelperだけに範囲を絞る。

- [Apple: Allow JIT-compiled Code Entitlement](https://developer.apple.com/documentation/BundleResources/Entitlements/com.apple.security.cs.allow-jit)
- [Apple: Allow Unsigned Executable Memory Entitlement](https://developer.apple.com/documentation/BundleResources/Entitlements/com.apple.security.cs.allow-unsigned-executable-memory)
- DiagnosticReports: `~/Library/Logs/DiagnosticReports/float-plugin-host-2026-10-18-034106.ips`, `float-plugin-host-2026-10-18-034112.ips`, `float-plugin-host-2026-10-18-034235.ips`

Tauri本体は`main-app.entitlements.plist`、nested helperは`plugin-host.entitlements.plist`で署名する。本体には従来の`disable-library-validation`だけを維持し、実行メモリ例外を付けない。`tauri.conf.json`が本体用plistを参照することも回帰テストで検査する。

既知のfrozen binaryを専用targetへ明示的にstageし、`tauri bundle --debug --bundles app`で実際のbundleを生成した。`codesign --verify --deep --strict`が成功し、`codesign --display --entitlements :-`で本体は`disable-library-validation`のみ、nested helperは同keyと`allow-unsigned-executable-memory`を持つことを確認した。bundleは `/private/tmp/float-host-entitlement-bundle-20261018/Float DAW.app` に保存した。

### JUCE editorが黒くなる描画不具合

CUBEはAX要素が存在し操作可能なのに画面が全面黒だった。CUBE自身のstandalone版とSteinberg SDK `editorhost`では正常描画し、Float helperでhidden-first、layer-backedの順序を変えても黒表示が続いた。表示中のAppKit pumpを期限なしの即時pollから、bounded 10 ms `nextEventMatchingMask` waitに変えたところCUBEの描画が回復し、初回とreopenで確認した。非表示/headless editorは従来どおり待たない。これはJUCE/AppKit描画イベントがmanual pumpで進まない問題の修正である。

最終frozen helper hash `e88bb78fc870b39d30266d7ae4e16c86c4f71b3855797909daf6d73068261c8e`でもCUBEの初回表示とreopen後に全UIの描画を確認した。画像は `/private/tmp/float-plugin-audit-20261018-ui/cube-v3-first.png` と `/private/tmp/float-plugin-audit-20261018-ui/cube-v3-reopen.png` に保存した。両方の画面でプラグインhealthはAvailable、終了はgracefulだった。

## Kontakt 8 UI-only state restoreと発音

Kontakt 8 VST3のUIからインストール済み音源 `40 Soft Keys`（`40s Very Own - Keys`）を読み込み、opaque stateを343,928 bytes保存した。別プロセスでstateを復元すると同じライブラリ音色が表示された。復元したstateにC4、velocity 100のMIDI noteを送り、health Availableのまま発音とrenderを確認した。出力peakは0.066783823、RMSは0.004992925、ready blocksは47/48、underrunsは0だった。state SHA-256は `1b3a685c8ff417778f7bed69e40b9c96fab0ac5d86ea0f41e7d7783bd8d1955f` である。状態ファイルは `/private/tmp/float-plugin-audit-20261018-ui/kontakt8-factory-state.bin`、復元後の画面は `/private/tmp/float-plugin-audit-20261018-ui/kontakt8-40-soft-keys-restored.jpg`、MIDI renderログは `/private/tmp/float-plugin-audit-20261018-ui/kontakt8-restore-midi-visible.jsonl` に保存した。Kontakt childはgraceful shutdownしなかったためprobeの強制cleanupで終了した。音声renderは成功しており、forced cleanupはshutdown結果に限られる。

## 音声matrixの条件

### AUの列挙

このMacでは`/usr/bin/auval -al`がApple製のcomponentだけを返す。Kontakt 8のbundleはディスク上にあるが、`/usr/bin/auval -v aumu NiK8 -NI-`も`FATAL ERROR: didn't find the component`で終了する。FloatのAUカタログとmacOS標準ツールが同じ登録状態を参照しているため、第三者製AUを列挙できない原因はOSのcomponent登録にある。VST3版のKontakt 7/8は列挙・起動・画面表示まで成功している。

ユーザーのAudioComponentRegistrarを終了して再列挙しても登録は回復しなかった。`launchctl kickstart`はSIPにより拒否された。SIPの解除、AUキャッシュの削除、CoreAudio全体の再起動は行っていない。VST2のホストは本製品の対応範囲に含まれない。

初期の音声matrixはhelper binary hashが混在した状態で取得したため暫定結果とする。特にPolyMAX / USYNTHの署名entitlement修正前後をまたいでいる。各製品のinstrument instantiate/process/state結果は `/private/tmp/float-plugin-audit-20261018-matrix/` のログで追跡できる。

### frozen v3音声matrix

frozen v3 desktop/helper/scanner（SHA-256はそれぞれ `81fb1aa85ff526ffc25a20ebb88d08ccde27ae6ed28cde8e5796269dae2bbac4`、`e88bb78fc870b39d30266d7ae4e16c86c4f71b3855797909daf6d73068261c8e`、`13a770bb263f025c188a53d12fff84893f9f51c6c49d575e32b7b0545d401305`）で、24楽器をNullBackend・48 kHz・256 frame条件で1回ずつ試験した。9件は音声・RT・healthのstrict gateを通過し、15件は失敗した。strict passはApple AUMIDISynth、AUSampler、DLSMusicDevice、CUBE、Note Expression Synth、Note Expression Synth With UI、UADx PolyMAX Synth、Vital、VST3 Host Checker。失敗15件のうちAttracktive、Flow Motion Stereo、Massive Xは、音声・healthは成立したがその2秒RT計測中にplugin underrunが増えた性能のみの失敗だった。その他の失敗には無音音源とoffline render失敗を含む。個別判定、状態、音声計測値は `/private/tmp/float-plugin-audit-20261018-final-matrix/matrix.json` と同ディレクトリの各 `report.json` にある。

このscanは196件を返し、商用楽器14製品も含む一方、SDKの候補`again-simple.vst3`を検査できずphaseは`failed`だった。matrix全体の成功にはphase `ready`も要求し、部分的なcatalogの試験成功だけを全体成功にしない。

以下に初期状態で失敗した15ケースを示す。MIDIノートだけでは音を生成しないgeneratorや空のrackを、ホストの故障と同一視しない。

| 対象 | 観測した失敗 | 条件・切り分け |
| --- | --- | --- |
| AUAudioFilePlayer、AUNetReceive、AUScheduledSoundPlayer | 無音 | ファイル、ネットワーク、scheduled入力を用意していないaugn |
| AUSpeechSynthesis | offline renderエラー | 読み上げテキストを用意していないaugn |
| ADSR Sample Manager | offline renderエラー | 初期状態。サンプル未割り当て |
| Komplete Kontrol、Kontakt 7、Kontakt 8 | 無音 | 初期rackが空。Kontakt 8はUIで音源を読み込んだ状態の復元・発音に別試験で成功 |
| Piapro Studio NT2 | 無音 | UIに歌声ライブラリ認証画面 |
| StudioVerse Instruments Stereo | 無音 | 初期chainとライブラリwelcome/login画面 |
| USYNTH | 無音 | UIにaccount/trial案内。既存NKSの読み込みも別試験でstate restore失敗 |
| VoiSona Song Editor | 無音 | 初期状態で歌唱データなし。UIに更新案内 |
| Attracktive、Flow Motion Stereo、Massive X | plugin underrun増加 | 音声はfiniteかつ非無音、health Available。再試行結果は以下に記載 |

USYNTHのNKS「A Damn Driver」（preset ID `3440b761c9ba17be`）では読み込みCommandがcommitされた後、runtime healthが`plugin_state_load_failed`になった。結果は `/private/tmp/float-usynth-preset-20261018-final/report.json` にある。初期状態の認証案内だけから、このstate restore失敗の原因をライセンスと断定しない。

この3製品を同じfrozen v3 binaryと専用configのコピーで、他のworkspace testが動作中に各1回再試験すると、3/3がstrict passだった。before/after RTのplugin underrun deltaとengine xrun deltaは全て0、healthはAvailable、音声はfiniteかつnonzeroだった。実行ログは `/private/tmp/float-plugin-audit-20261018-current-load-rerun/` に保存した。

release helperでも同じ3製品を各1回測定した。`cargo build --release -p float-plugin-sandbox --bin float-plugin-host --offline` で現在のソースからrelease helperを作り、frozen v3 bin directoryのコピー内でhelperだけを置き換えた。desktopはdebug v3（SHA-256 `81fb1aa85ff526ffc25a20ebb88d08ccde27ae6ed28cde8e5796269dae2bbac4`）、release helperはSHA-256 `4f70e97b418d2d11311cd1add6714502c8bedde630b82df99a5d76610ffd4a66`、scannerはfrozen v3（SHA-256 `13a770bb263f025c188a53d12fff84893f9f51c6c49d575e32b7b0545d401305`）。frozen matrixのscan cacheとcatalogを専用configへコピーして使用した。3/3 strict passで、before/after captureのplugin underrun deltaとengine xrun deltaは全て0、healthはAvailable、音声はfiniteかつnonzeroだった。RT callback p99はAttracktive 140/65 µs、Flow Motion 55/67 µs、Massive X 73/74 µs。Massive Xのcallback worstはbefore 479 µs、after 1.04 msだったがxrun・plugin underrunは増えなかった。個別reportは `/private/tmp/float-plugin-audit-20261018-release-helper/results/` にある。

debug helperでの測定は同じ3製品でも試行ごとに異なるため、この一回ずつのrelease helper再試験だけでdebug/release間の因果や出荷版性能は断定しない。desktopはdebugのまま、plugin backend crateの最適化条件も独立に切り替えていない。差が出た場合は実行バイナリと最適化境界を分けた追加測定が必要である。

workspaceの重いテストが停止した後にも各1回の対照を行った。Attracktiveはstrict pass、Flow Motion StereoとMassive Xは各々before RT captureでplugin underrun delta 3、xrun delta 0となりstrict failした。3件ともafter RT captureのdeltaは0、healthはAvailableだった。コールバックp99はbefore RTで約369–474 µs、worstは約0.96–1.56 msだった。対照ではworkspace testだけを止め、他のアプリは起動していた。対照結果は `/private/tmp/float-plugin-audit-20261018-quiet-rerun/` に保存した。試行ごとに結果が変わり、再読み込み後に限った失敗でもない。3製品では短時間のsandbox出力待ちが残り、ホスト、OSのスケジューリング、ベンダーのDSP処理のどこで期限を越えたかは未特定である。負荷中の再試行が成功し、対照で一部が失敗したため、負荷量だけを原因にはしない。

underrun counterはplugin chainの共有メモリ寿命内で累積するAtomicU64で、health pollingによるresetはない。save/relaunchでは別のchainが作られるため、matrixの `health_before` と `health_after` は同じcounter epochではなく、値が12から4のように下がる場合がある。`verify_plugin_host.py`のRT判定は各captureの直前・直後を同じruntime内で取得して差分を計算するため、reloadをまたぐcounter差分は使っていない。今回の3製品の再試験は同一capture内のdeltaがすべて0だった。

このGUI matrixの試行条件、画像、JSONLログは一時ディレクトリに保存した。リポジトリには再現可能なホスト修正と回帰テストを残し、機械ログや画面キャプチャは生成物として含めない。
