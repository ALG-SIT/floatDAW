# macOSプラグインとインストール済みheadlessの検証

検証日: 2026-10-04。Apple Silicon macOS、48 kHz、paced NullBackend、実際のインストール済みAU/VST3。ユーザーの原本プロジェクトとライブラリを編集せず、config／プロジェクトを検証ごとに隔離した。認証tokenは報告へ含めない。

## 修正した振る舞い

- VST3スキャナでvendor stdoutとJSONプロトコルを分離。モジュール所有者の破棄後は既存のsandbox child exit境界で終了し、ベンダーのprocess-wide static teardownを実行しない。macOSの成功したbundleEntryにbundleExitを対応させ、失敗時は呼ばない。
- 旧スキャナ由来のブラックリストを一度だけ再検証する。新しい実クラッシュの隔離・fingerprint blacklistは維持する。
- 梱包時は実際に出荷するスキャナのSDK能力を調べる。SDK無し／検証不能の梱包は既定で失敗し、明示的な開発stubだけを例外にする。Windows ReleaseでSDKを再帰checkoutする。
- macOSではアプリ全体のresource sealを作るad-hoc署名を既定にする。linkerの実行ファイル署名だけでは `codesign --verify --deep --strict` が失敗した。さらにhardened runtimeのscannerでは同じVital bundleが読み込めず、未梱包scannerでは成功する対照を確認したため、AU検査を行う本体とscannerにも既存の外部plugin library validation例外を設定する。Developer ID指定は `APPLE_SIGNING_IDENTITY` で可能。
- インストール済みfloatctlに操作ガイドを埋め込み、describeから実Command schema／capabilityを公開。get_command_schemaはMIDIクリップを含む実schemaを返す。状態変更は従来どおりCommandBus経由で、外部MCPのProposeOnlyは変更しない。
- scan-pluginsはcold cacheで時間上限に達したスキャンを、成功したcacheを使って続ける。各passのdeadlineと単一workerを守り、報告timeoutだけでworkerを増やさない。
- オフライン描画の準備失敗／処理失敗では、制御された理由とinstance IDを返す。CLIから失敗対象を特定でき、library／activation／healthの確認や実時間captureへの切り分けを行える。
- Device ChainとBrowserのInstrument pickerを個別のopen状態にした。共有openで二つのoverlayが同時にmountし、相手のoutside/focus handlerがメニューを閉じていた。
- macOS helperは手動event pumpを使うため、native editorを表示するときだけAppKitの`finishLaunching`をmain threadから一度呼ぶ。通知中の再入をguardし、headless bootstrapやhidden parent生成は変更しない。

project schema、RT callback、音声処理アルゴリズムは変更していない。既存のsandbox OS/FFI境界を利用し、新規unsafe境界は追加していない。VST3 class IDはその環境のcatalogの正確なIDを使う。Windows用のIDをMac用としてコピーした実機test fixtureは、fixture側でplatform表現を変換した。製品のID照合を曖昧にして別classを選ぶ変更は採用していない。

## スキャナのbefore/after

変更前のfresh debug scannerではRaum／Massive X／Kontakt 7がJSON出力後にSIGSEGV、Komplete Kontrolはvendor log混入＋SIGSEGV、Piapro Studio NT2はvendor log混入でJSONとして読めなかった。変更後の直接スキャンは5製品すべてexit 0、純粋なJSONで正しいclass／instrument/effectを取得した。Qt QApplicationのstatic destructorなどを含む実crash reportを確認した。

`tmp/mac-plugin-audit-20261004/scan-*.json` と `scan-fixed-*.json` にsanitized scanner結果を保存した。vendor logを切り取ってJSONらしい断片を受理する回避は行っていない。native fixtureはstdout noise・atexit abortを含むバンドルを実スキャナへ渡し、JSONと正常終了、成功entryだけのbundleExitを確認する。

## 37種類の処理・保存復元マトリクス

`python3 scripts/verify_plugin_host.py --bin-dir target/debug --output tmp/mac-plugin-audit-20261004/matrix-<backend>-<name> --plugin-id <catalogのID> --role instrument|effect`

2秒のpreviewと2秒の実master出力capture、state blob保存、runtime終了、再起動後のpreview／capture／healthを検証した。effectには内蔵synthのMIDIを入力。30/37は非有限値なし・非無音・dropなし、状態保存／復元が通過した。各レポートにはdesktop／host／scannerのSHA256、peak/rms、drop／xrun／health、revision、残留child、対応するcrash reportを記録した。後述のADSR有効sample state検証はこの37条件とは別であり、30/37の集計は変更しない。これは全製品の全機能・native editorの保証ではない。

| Backend | 製品 | 結果 |
| --- | --- | --- |
| au | Apple: DLSMusicDevice | 発音・RT・保存復元 PASS |
| au | Native Instruments: Kontakt 8 | 下記の条件／原因を参照 |
| au | Native Instruments: Massive | 発音・RT・保存復元 PASS |
| au | Native Instruments: Raum | 発音・RT・保存復元 PASS |
| au | OpenAudioLabs: MixIt | 発音・RT・保存復元 PASS |
| au | UJAM: USYNTH | 下記の条件／原因を参照 |
| au | Universal Audio (UADx): UADx Pultec EQP-1A EQ | 発音・RT・保存復元 PASS |
| au | Vital Audio: Vital | 発音・RT・保存復元 PASS |
| au | iZotope: Ozone 11 Equalizer | 発音・RT・保存復元 PASS |
| vst3 | ADSR Sample Manager | 下記の条件／原因を参照 |
| vst3 | Attracktive | 発音・RT・保存復元 PASS |
| vst3 | CLA-76 Stereo | 発音・RT・保存復元 PASS |
| vst3 | CUBE | 発音・RT・保存復元 PASS |
| vst3 | Flow Motion Stereo | 発音・RT・保存復元 PASS |
| vst3 | H-Comp Mono | 発音・RT・保存復元 PASS |
| vst3 | Kontakt 7 | 下記の条件／原因を参照 |
| vst3 | Kontakt 8 | 下記の条件／原因を参照 |
| vst3 | MVibratoMB | 発音・RT・保存復元 PASS |
| vst3 | Massive X | 発音・RT・保存復元 PASS |
| vst3 | MixIt | 発音・RT・保存復元 PASS |
| vst3 | Nectar 4 Elements | 発音・RT・保存復元 PASS |
| vst3 | Ozone 11 | 発音・RT・保存復元 PASS |
| vst3 | Ozone 11 Equalizer | 発音・RT・保存復元 PASS |
| vst3 | RC 48 | 発音・RT・保存復元 PASS |
| vst3 | REV-X Hall | 発音・RT・保存復元 PASS |
| vst3 | Raum | 発音・RT・保存復元 PASS |
| vst3 | Replika XT | 発音・RT・保存復元 PASS |
| vst3 | Saturation Knob | 発音・RT・保存復元 PASS |
| vst3 | Solid Bus Comp | 発音・RT・保存復元 PASS |
| vst3 | UADx PolyMAX Synth | 発音・RT・保存復元 PASS |
| vst3 | UADx Pultec EQP-1A EQ | 発音・RT・保存復元 PASS |
| vst3 | USYNTH | 下記の条件／原因を参照 |
| vst3 | Vinyl | 発音・RT・保存復元 PASS |
| vst3 | Vital | 発音・RT・保存復元 PASS |
| vst3 | VoiSona Song Editor | 下記の条件／原因を参照 |
| vst3 | Wider | 発音・RT・保存復元 PASS |
| vst3 | Yamaha Compressor | 発音・RT・保存復元 PASS |

## 無音とロード失敗を区別した結果

- Kontakt 7/8（VST3）とKontakt 8（AU）はdefault empty programのままでは無音だったが、instantiate・health・state保存／復元は成功。保存済みKontakt 8 AUピアノを複製してCommandBusでMIDIを追加した別検証では、preview peak 0.212385118、RMS 0.036258680、RT peak 0.212385118、drop/non-finite 0。保存・再起動後のpreviewも同値だった。sample libraryとvendor stateが必要であり、Availableだけを発音成功としない。
- USYNTH（AU/VST3）はhealth available、保存／復元するが無音。今回のvendorログにinstalled but not activated（trial expired or not started）という状態が記録された。ライセンスの有効化をDAW側の処理修正で代替しない。
- VoiSona Song Editorはinstantiate・state保存／復元・health availableを確認したが、generic MIDI入力だけでは無音。[公式の起動手順](https://manual.voisona.com/en/song/pc/2b6e9bc7efb180d688dfe5bf1b5933a4)はvoice libraryの選択を必要とし、[楽譜編集手順](https://manual.voisona.com/en/song/pc/2b6e9bc7efb18077b49cce445844cd95)は内部の音符／歌詞を扱う。今回voice／song stateを用意していないため、歌声制作の完了判定は未確認。
- ADSR Sample Managerはsample未割当での無音と、初回MIDI処理の停止／クラッシュを区別した。停止したoffline childのPIDを普通のRT childと突き合わせ、初回MIDI sequence 1876が `TimeStretchSampler::noteOn` → RubberBand内に留まることを確認した。診断用5秒でも処理は完了せず、RT側では同じvendor関数内のEXC_BAD_ACCESS（address 0x18c）を確認。別のempty-state／逐次note条件では無音で返るため、全条件でクラッシュするとは断定しない。診断コードは除去し通常500msを維持した。AppKit表示修正を統合後、既存libraryのsampleをnative editorから選び、保存済みvendor stateで発音する対照を作成した。最終canonical appのheadless検証ではscan後にこのstateをロードし、preview／capture／save／shutdown・再起動後の再preview／captureが通過した（詳細とcold-cache失敗条件は後述）。sample未割当時の停止／クラッシュは残り、vendor DSPの修正や任意のsample／libraryでの互換性は証明していない。保存stateはこのMacの既存libraryを参照するため、portableなfixtureとは扱わない。
- 後の最終配布物試験で、保存済みKontakt 8 AUの同じstateがsample fileを開くところで待機した。該当childのstackは `checkMissingSamples` → `ValidDiskFileAvailable` → `BFile::OpenPosix` → `__open`、親はstate load待機だった。現在のdebugと、他のKontakt試験を停止した単独の署名済み実行でも再現したため、署名だけの問題とは言えない。先の発音成功を最終配布物での成功へ読み替えない。対象ファイル名、file lock／libraryアクセス等の根本原因は未確定で、ライブラリ／stateを含む追加調査が必要。ユーザーのlibraryやライセンス、OSの広いアクセス権限は変更していない。

## AUとVST3を組み合わせたheadless制作

`tmp/mac-plugin-audit-20261004/headless-production/` の隔離プロジェクトで、保存済みKontakt 8 AUピアノにCommandBusからMIDIを加え、VST3 Vitalの別MIDI trackとVST3 Raumを挿入した。2 tracks、revision 9。save後のunsaved／capture-incompleteはともにfalse、3 instancesのstateが復元された。

| 判定 | 数値／結果 |
| --- | --- |
| cold catalog | 2 bounded passes、480 entries: AU 316 available、VST3 148 available、built-in 11、missing SDK example links 5 |
| mix preview before | peak 0.842944086、RMS 0.163821046、finite |
| mix RT capture | peak 0.731414855、RMS 0.161848083、dropped/non-finite 0 |
| save/restart preview | peak 0.842944086、RMS 0.163821046、health available |
| WAV export | 48 kHz stereo PCM24、240000 frames（5秒、1秒tail含む）、1,440,068 bytes |
| export analysis | peak 0.842944、RMS 0.154271338、non-finite/discontinuities 0、-13.4523 LUFS、-1.28639 dBTP |

export-progressはdone=true／error=nullで完了。previewとexportには、各vendorが非同期resourceのreadyを証明するAPIを持たないことによる既存の `plugin_load_readiness_unverified` warningが残る。このwarningを消して完全fidelityと偽る変更はしていない。発音・state・出力ファイルの数値を別に確認した。

使った操作は `scan-plugins`、`apply_batch`（add_track／insert_effect／add_clip）、`render_preview`、`play`／`capture`／`stop`、`save_project`、`events`＋`export_audio`、`shutdown`／`launch`。最終WAVは `float-audio-lab analyze --wav …/mix.wav --report-json …/export-analysis.json` でも検査した。FFmpegの `ebur128=peak=true` でも約−13.5 LUFS、true peak約−1.3 dBFSを確認した。個別の制作物・音声とmechanical logはignoredの生成物であり、開発commitへ含めない。

## ソースなしの配布物受け入れ

`python3 scripts/verify_installed_headless.py --install-root 'target/release/bundle/macos/Float DAW.app' --output tmp/mac-plugin-audit-20261004/installed-builtin`

初回の梱包済み.appの4バイナリだけで、無関係なcwdからguide、SDK capability、describe／schema、MIDI作成、preview、RT capture、保存、再起動、同じtrack／instanceの復元が成功した。環境変数のruntime／helper overrideを除き、ソースへのfallbackを根拠にしない。

最終署名済み.appを `/Applications/Float DAW.app` へ更新した。旧appは復元用に残した。最終appとDMGをmountしたappの `codesign --verify --deep --strict` は成功、scannerとhelperの外部library validation例外も確認した。インストール先を `--install-root` とした `installed-complete-builtin`／`installed-complete-vital` はともにPASS。PowerShell UTF-8 BOM付きscriptもこのappで通過した。Vitalのcold catalogは2 passes、480 entries（5つの欠損SDK example linkはavailable=false）。

同梱guideのWindows登録先取得・cold-cache復旧説明まで含む最終bundleを再生成してインストールし、`final-installed-builtin/report.json`、`final-installed-vital/report.json`、`final-installed-assigned-adsr/report.json` をすべてPASSと確認した（保存先は `tmp/mac-plugin-audit-20261004/`）。最終ADSR previewは前後ともpeak 0.690952241／RMS 0.084683245、RT peak 0.725685775、RMSは保存前0.089440897／再起動後0.089523181、drop／non-finite 0、health available／underruns 0。最終DMG内のappのstrict署名と新guideの埋め込みも再検証した（`final-guide-dmg-report.json`）。

AppKit修正後のcanonical installed appでも `tmp/mac-plugin-audit-20261004/appkit-installed-builtin/report.json` と `appkit-installed-vital/report.json` の受け入れはPASS。builtinはfull fidelityで、Vitalは非無音出力／state復元を確認したが `plugin_load_readiness_unverified` warningが残り、fidelityはdegradedとして報告した。

cold-cacheのままADSR stateを開いた最初の試験 `tmp/mac-plugin-audit-20261004/installed-assigned-adsr/report.json` は不合格とした。catalog scan前にはVST3 IDを解決できず、builtin fallbackの出力だけでは実pluginの成功にならず、plugin healthもunavailableだった。この結果は成功に数えない。scan後の再試験 `tmp/mac-plugin-audit-20261004/installed-assigned-adsr-scanned/report.json` はPASS。480 entriesを発見し、5候補のinspection failureはあったが対象pluginはcatalogから利用可能になった。保存済みvendor stateで48 kHz／paced NullBackendのpreviewは48,000 frames、peak 0.690952／RMS 0.084683、finiteだった。ただしoffline fidelityは`plugin_load_readiness_unverified` warningによりdegraded。captureはdrop／non-finite 0、peak 0.725686／RMS 0.083534。state保存、shutdown／再起動後のpreviewは同値、再captureはdrop／non-finite 0、peak 0.725686／RMS 0.086379、healthはavailable／underruns 0で通過し、revision 12→13だった。既存Mac libraryを参照するstateであり、別環境での再生可能性は主張しない。

HEAD `7bb815c` のインストール済みappのCLI／runtime／helperだけで、新規projectへAU Massive＋VST3 Vital＋VST3 RaumをCommandBusから挿入しMIDIを作成した。`tmp/mac-plugin-audit-20261004/installed-massive-production/report.json` が証拠。2 tracks、revision 3、3 instances。preview peak 0.767832875／RMS 0.168865495、RT peak 0.837992430／RMS 0.210883573、drop／non-finite 0。save後のunsaved／capture-incompleteはfalse。最初の再起動は終了途中のsession lockで拒否され、lock解放後の再試行は成功。復元後は3 instancesがavailable、preview peak 0.868218541／RMS 0.196476833。外部音源の出力は同値を要求せず、復元と非無音を確認した。

export終端eventはdone=true／error=null、WAVは48 kHz stereo PCM24、240,000 frames、1,440,068 bytes。別のaudio-lab検査でpeak 0.8318639、RMS 0.155456185、non-finite／discontinuities 0、−13.4504 LUFS／−1.4165 dBTP。FFmpegも−13.5 LUFS／−1.4 dBFS true peakを確認した。上記のKontakt保存stateの再現待機を、このMassiveを用いた成功に含めない。

WindowsのMSIに4exeが含まれることは既存File tableで確認済み。Release run [37186802578](https://github.com/ALG-SIT/floatAIDAW/actions/runs/37186802578)ではSDK／NSIS／MSI／PE検査は成功したが、インストール後の受け入れは固定のD: rootに`floatctl`が見つからず失敗した。公式`MultiUser.nsh`がinstall時に`$INSTDIR`を再設定した可能性を原因候補としているが、失敗した実際のinstall rootは採取できておらず未確定。修正後の [Release run 37191321464](https://github.com/ALG-SIT/floatAIDAW/actions/runs/37191321464)（HEAD `423c4ec`、publish=false）は全ジョブ成功。`/S /CurrentUser /NS`で実NSISインストールし、HKCU登録値が示した `%LOCALAPPDATA%\Programs\Float DAW` の4exeを使用した。ソースへのoverrideを除いた別cwdから、guide／SDK能力／Command schema 12／PowerShell BOM付きscript／CommandBusによるMIDI制作／preview／RT capture／保存・再起動が通過した。previewの前後はpeak 0.266232044／RMS 0.084112676で一致し、captureは48,128 frames、peak 0.266232044／RMS 0.084438033、drop／non-finite 0、revision 1。証跡は `tmp/mac-plugin-audit-20261004/windows-installed-final/` のreport.jsonとstage manifest。これは内蔵Float Synthによる受け入れとVST3 SDK bridge能力の検証であり、Windows上の実vendor pluginや実音声機器の確認を意味しない。GitHub Releaseへの公開は行っていない。

## UI

Vitestで二つのsurfaceを同時mountし、Device Chain側だけがopen、時間経過後もdialogが残り、instrument選択で閉じる回帰を検証した。実React UI（floatui／Chromium）を実headless backendへ接続し、空のMIDI device chainでAdd Instrumentを開き、3秒後にも残ること、Float Synthの挿入後にUI／backend revision 3が一致することを確認。unhandled console error 0、pending command 0。

スクリーンショット: `tmp/mac-plugin-audit-20261004/menu-ui.png`。UI画像は生成物なのでcommit対象にしない。

追加のnative editor対照では、同じGUIのMach-O UUID（`BE249EBA-3D1E-32C3-903C-4F92ED65C6CB`）を持つコピーと同じprojectでhelperだけを入れ替えた。修正前はopen／show応答が成功しても実画面にADSR windowがなく、`finishLaunching`を実表示時だけに追加するとCUAのstandard window／AX treeとpixelの双方で表示を確認できた。native editor UIで既存libraryのsampleを選択し、isolated projectへstateを保存した。private画面のcaptureはrepositoryから除外し、sample名、path、画面はreportに含めない。署名時にファイルhashは変わるためGUIファイルがbyte-identicalとは主張しない。画面と選択stateは最終canonical installed-headlessのscan／save／restart検証にもつながるが、sample未割当時の停止／クラッシュが解消した意味ではない。

native subprocess回帰では、実main thread上でbootstrapのwindow／launch通知0、hidden生成のlaunch通知0、AU型の即時表示とVST3型のhidden→show、別スレッドのshow拒否、`NSApplicationWillFinishLaunchingNotification`中の再入、再表示で通知が1回だけ、Accessory policyを検査した。修正前のbridgeで失敗、修正後の `cargo test -p float-plugin-sandbox --test mac_appkit_lifecycle` は通過した。

## 最終検証

`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace -- --test-threads=1` は通過した。最後のworkspace実行ではdoctestもすべて通過。`npm ci`後の `npm test` は56ファイル・561ケースとsidecar 11ケースが通過した。Python trainingは11 passed／1 skipped。実機依存のVST3 connection testsはKontakt 8／Massive X／Yamaha Compressorで通過し、Ozone用fixtureは未設定だった。

`agent_accept.sh` とplugin degrade 15組合せも通過した。共有済み4コミットのworkspace全実行（`tests-workspace-source-final.log`）と、macOS署名設定後のworkspace Clippy（`clippy-final-config.log`）／fmtも通過した。HEAD `7bb815c` の [GitHub Actions](https://github.com/ALG-SIT/floatAIDAW/actions/runs/37186798711) は全ジョブ成功（Linux全テスト、macOS／Windows build、Miri、agent acceptance）。AppKit修正後のworkspace tests（`tmp/mac-plugin-audit-20261004/appkit-workspace-tests.log`）とworkspace Clippy（`tmp/mac-plugin-audit-20261004/appkit-workspace-clippy.log`）もPASS。最後の再確認でも `appkit-final-workspace-tests.log`（doctest含む）、`guide-final-clippy.log`、fmt、floatctlの9テストが通過した。最終releaseのagent acceptanceはpeak 0.5／49,152 frames／discontinuities 0、plugin degrade 15組合せもPASS。空のinstall rootを渡す診断試験は、4exeすべての不在と制御された失敗をreportへ記録した。Windows PowerShellはWindows runnerで実行し、登録値を使う受け入れも上記のRelease runで成功した。HEAD `423c4ec` の [CI run 37191306447](https://github.com/ALG-SIT/floatAIDAW/actions/runs/37191306447) も全ジョブ成功。続くレビュー修正は、同梱されないstage manifestの代わりに、配布物内scannerの`--capabilities`を利用者へ案内する文書変更だけであり、実行ファイル・同梱guide・梱包設定は変更していない。

## 検証の限界

macOSのVST3／AUを対象とする。旧VST2 .vst、x86-onlyプラグインのarm64ホスト上でのbridge、各vendor固有のpreset／歌詞／サンプルUIの完全なheadless編集は追加していない。全480前後のcatalogの全機能をaudio matrix成功と混同しない。ad-hoc署名でありDeveloper ID／notarization／Gatekeeperの一般配布確認は未実施。Opus独立レビューは呼び出したがAntigravityのquotaで中断し、完了レビュー扱いにしない。
