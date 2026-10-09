# macOSプラグインとインストール済みheadlessの検証

検証日は2026-10-04である。環境はApple Silicon macOS、48 kHz、paced NullBackend、インストール済みの実際のAU/VST3である。ユーザーの原本プロジェクトとライブラリは編集せず、設定とプロジェクトは検証ごとに隔離した。

## 修正した振る舞い

- VST3スキャナでは、vendorの標準出力とJSONプロトコルを分離した。モジュール所有者の破棄後は、既存のsandbox child exit境界で終了し、ベンダーのprocess-wide static teardownは実行しない。macOSでbundleEntryが成功した場合にbundleExitを対応させる。失敗時は呼ばない。
- 旧スキャナ由来のブラックリストは、一度だけ再検証する。新しい実クラッシュの隔離とfingerprintによるブラックリストは維持する。
- 梱包時に、実際に出荷するスキャナのSDK能力を確認する。SDKがない場合や検証できない場合の梱包は、既定で失敗させる。明示的な開発用stubだけを例外にする。Windows ReleaseではSDKを再帰的にcheckoutする。
- macOSでは、アプリ全体のresource sealを作るad-hoc署名を既定にする。linkerによる実行ファイルの署名だけでは、`codesign --verify --deep --strict` が失敗した。hardened runtimeのscannerでは、同じVital bundleが読み込めなかった。未梱包のscannerでは成功する。そのため、AU検査を行う本体とscannerに、既存の外部plugin library validation例外を設定した。Developer IDの指定は `APPLE_SIGNING_IDENTITY` で行う。
- インストール済みのfloatctlに操作ガイドを埋め込み、describeから実際のCommand schemaとcapabilityを公開する。get_command_schemaは、MIDIクリップを含む実際のschemaを返す。状態変更は従来どおりCommandBus経由で行う。外部MCPのProposeOnlyは変更しない。
- scan-pluginsは、cold cacheで時間上限に達したスキャンを、成功したcacheを使って続ける。各passのdeadlineと単一workerを守る。報告時のtimeoutだけを理由にworkerを増やさない。
- オフライン描画の準備失敗・処理失敗では、制御された理由とinstance IDを返す。CLIから失敗対象を特定でき、library・activation・healthの確認や、実時間captureとの切り分けができる。
- Device ChainとBrowserのInstrument pickerは、それぞれ個別のopen状態を持つようにした。共有のopen状態では、二つのoverlayが同時にmountされ、相手のoutside/focus handlerがメニューを閉じていた。
- macOS helperは手動のevent pumpを使う。そのため、native editorを表示するときだけ、AppKitの`finishLaunching`をmain threadから一度呼ぶ。通知中の再入はguardする。headless bootstrapとhidden parentの生成は変更していない。

project schema、RT callback、音声処理アルゴリズムは変更していない。既存のsandbox OS/FFI境界を使い、新しいunsafe境界は追加していない。VST3のclass IDは、その環境のcatalogにある正確なIDを使う。Windows用のIDをMac用にコピーした実機テストfixtureでは、fixture側でplatform表現を変換した。製品のID照合を曖昧にして別classを選ぶ変更はしていない。

## スキャナの修正前後

修正前のfresh debug scannerでは、次の結果だった。Raum、Massive X、Kontakt 7はJSON出力後にSIGSEGVで終了した。Komplete Kontrolはvendor logが混入し、さらにSIGSEGVで終了した。Piapro Studio NT2はvendor logが混入し、JSONとして読めなかった。

修正後の直接スキャンでは、5製品すべてがexit 0で終了した。純粋なJSONから、正しいclassとinstrument/effectを取得した。Qt QApplicationのstatic destructorなどを含む実際のcrash reportも確認した。

sanitized scanner結果は `tmp/mac-plugin-audit-20261004/scan-*.json` と `scan-fixed-*.json` に保存した。vendor logを切り取り、JSONらしい断片を受理する回避はしていない。native fixtureでは、stdout noiseとatexit abortを含むバンドルを実スキャナに渡した。JSONと正常終了、成功entryだけのbundleExitを確認した。

## 37種類の処理・保存復元マトリクス

実行コマンドは次のとおりである。

```
python3 scripts/verify_plugin_host.py --bin-dir target/debug --output tmp/mac-plugin-audit-20261004/matrix-<backend>-<name> --plugin-id <catalogのID> --role instrument|effect
```

各プラグインについて、2秒のpreview、2秒の実master出力capture、state blobの保存、runtime終了、再起動後のpreview・capture・healthを検証した。effectには内蔵synthのMIDIを入力した。

37件中30件は、非有限値なし・非無音・dropなしで、状態の保存と復元も通過した。以下の表で「成功」は、発音・RT・保存復元がすべて通過したことを指す。各レポートには、desktop・host・scannerのSHA256、peak/RMS、drop・xrun・health、revision、残留child、対応するcrash reportを記録した。

後述のADSR有効sample state検証は、この37条件とは別の検証である。30/37の集計には含めない。このマトリクスは、全製品の全機能やnative editorの動作を保証するものではない。

| Backend | 製品 | 結果 |
| --- | --- | --- |
| au | Apple: DLSMusicDevice | 成功 |
| au | Native Instruments: Kontakt 8 | 下記の条件／原因を参照 |
| au | Native Instruments: Massive | 成功 |
| au | Native Instruments: Raum | 成功 |
| au | OpenAudioLabs: MixIt | 成功 |
| au | UJAM: USYNTH | 下記の条件／原因を参照 |
| au | Universal Audio (UADx): UADx Pultec EQP-1A EQ | 成功 |
| au | Vital Audio: Vital | 成功 |
| au | iZotope: Ozone 11 Equalizer | 成功 |
| vst3 | ADSR Sample Manager | 下記の条件／原因を参照 |
| vst3 | Attracktive | 成功 |
| vst3 | CLA-76 Stereo | 成功 |
| vst3 | CUBE | 成功 |
| vst3 | Flow Motion Stereo | 成功 |
| vst3 | H-Comp Mono | 成功 |
| vst3 | Kontakt 7 | 下記の条件／原因を参照 |
| vst3 | Kontakt 8 | 下記の条件／原因を参照 |
| vst3 | MVibratoMB | 成功 |
| vst3 | Massive X | 成功 |
| vst3 | MixIt | 成功 |
| vst3 | Nectar 4 Elements | 成功 |
| vst3 | Ozone 11 | 成功 |
| vst3 | Ozone 11 Equalizer | 成功 |
| vst3 | RC 48 | 成功 |
| vst3 | REV-X Hall | 成功 |
| vst3 | Raum | 成功 |
| vst3 | Replika XT | 成功 |
| vst3 | Saturation Knob | 成功 |
| vst3 | Solid Bus Comp | 成功 |
| vst3 | UADx PolyMAX Synth | 成功 |
| vst3 | UADx Pultec EQP-1A EQ | 成功 |
| vst3 | USYNTH | 下記の条件／原因を参照 |
| vst3 | Vinyl | 成功 |
| vst3 | Vital | 成功 |
| vst3 | VoiSona Song Editor | 下記の条件／原因を参照 |
| vst3 | Wider | 成功 |
| vst3 | Yamaha Compressor | 成功 |

## 無音とロード失敗を区別した結果

- Kontakt 7/8（VST3）とKontakt 8（AU）は、default empty programのままでは無音だった。instantiate・health・state保存/復元は成功した。保存済みのKontakt 8 AUピアノを複製し、CommandBusでMIDIを追加した別の検証では、次の値だった。preview peakは0.212385118、RMSは0.036258680、RT peakは0.212385118、drop/non-finiteは0だった。保存・再起動後のpreviewも同じ値だった。sample libraryとvendor stateが必要である。Availableだけでは発音成功としない。
- USYNTH（AU/VST3）は、healthがavailableで、状態の保存・復元もできるが、無音である。今回のvendorログには、installed but not activated（trial expired or not started）という状態が記録された。ライセンスの有効化を、DAW側の処理修正で代替しない。
- VoiSona Song Editorは、instantiate・state保存/復元・health availableを確認した。ただし、一般のMIDI入力だけでは無音だった。[公式の起動手順](https://manual.voisona.com/en/song/pc/2b6e9bc7efb180d688dfe5bf1b5933a4)は、voice libraryの選択を必要とする。[楽譜編集手順](https://manual.voisona.com/en/song/pc/2b6e9bc7efb18077b49cce445844cd95)は、内部の音符・歌詞を扱う。今回はvoice・song stateを用意していないため、歌声制作としての完了判定は確認していない。
- ADSR Sample Managerでは、sample未割当での無音と、初回MIDI処理での停止・クラッシュを区別した。停止したoffline childのPIDを、通常のRT childと突き合わせた。初回MIDI sequence 1876は、`TimeStretchSampler::noteOn` からRubberBand内に留まることを確認した。診断用の5秒でも処理は完了しなかった。RT側では、同じvendor関数内でEXC_BAD_ACCESS（address 0x18c）を確認した。別のempty-state・逐次note条件では無音で返るため、全条件でクラッシュするとは断定しない。診断コードは除去し、通常の500msを維持した。
  AppKit表示の修正を統合した後、既存libraryのsampleをnative editorから選び、保存済みvendor stateで発音する対照を作成した。最終canonical appのheadless検証では、scan後にこのstateをロードした。preview・capture・save・shutdown・再起動後の再preview・再captureが通過した（詳細とcold-cache失敗条件は後述）。
  sample未割当時の停止・クラッシュは残っている。vendor DSPの修正や、任意のsample・libraryでの互換性は証明していない。保存stateはこのMacの既存libraryを参照するため、portableなfixtureとは扱わない。
- 最終配布物での試験では、保存済みKontakt 8 AUの同じstateが、sample fileを開く箇所で待機した。該当childのstackは `checkMissingSamples` → `ValidDiskFileAvailable` → `BFile::OpenPosix` → `__open` だった。親はstate load待機だった。現在のdebugビルドと、他のKontakt試験を停止した単独の署名済み実行でも再現した。そのため、署名だけの問題とは言えない。上の発音成功を、最終配布物での成功とはみなさない。対象ファイル名、file lock、libraryアクセスなどの根本原因は未確定である。libraryやstateを含む追加調査が必要である。ユーザーのlibrary、ライセンス、OSの広いアクセス権限は変更していない。

## AUとVST3を組み合わせたheadless制作

`tmp/mac-plugin-audit-20261004/headless-production/` の隔離プロジェクトで、次の操作をした。保存済みのKontakt 8 AUピアノに、CommandBusからMIDIを加えた。VST3 Vitalを別のMIDI trackに置き、VST3 Raumを挿入した。結果は2 tracks、revision 9である。save後のunsaved・capture-incompleteはどちらもfalseだった。3 instancesのstateは復元された。

| 判定 | 数値／結果 |
| --- | --- |
| cold catalog | 2 bounded passes、480 entries: AU 316 available、VST3 148 available、built-in 11、missing SDK example links 5 |
| mix preview before | peak 0.842944086、RMS 0.163821046、finite |
| mix RT capture | peak 0.731414855、RMS 0.161848083、dropped/non-finite 0 |
| save/restart preview | peak 0.842944086、RMS 0.163821046、health available |
| WAV export | 48 kHz stereo PCM24、240000 frames（5秒、1秒のtailを含む）、1,440,068 bytes |
| export analysis | peak 0.842944、RMS 0.154271338、non-finite/discontinuities 0、-13.4523 LUFS、-1.28639 dBTP |

export-progressはdone=true、error=nullで完了した。previewとexportには、`plugin_load_readiness_unverified` warningが残る。このwarningは、各vendorが非同期resourceのreadyを証明するAPIを持たないことによる。このwarningは消していない。発音、state、出力ファイルの数値は、別に確認した。

使った操作は、`scan-plugins`、`apply_batch`（add_track・insert_effect・add_clip）、`render_preview`、`play`・`capture`・`stop`、`save_project`、`events`と`export_audio`、`shutdown`・`launch`である。最終WAVは、`float-audio-lab analyze --wav …/mix.wav --report-json …/export-analysis.json` でも検査した。FFmpegの`ebur128=peak=true`でも、約−13.5 LUFS、true peak約−1.3 dBFSを確認した。個別の制作物・音声・mechanical logは、ignoredの生成物である。開発のcommitには含めない。

## ソースなしの配布物受け入れ

実行コマンドは次のとおりである。

```
python3 scripts/verify_installed_headless.py --install-root 'target/release/bundle/macos/Float DAW.app' --output tmp/mac-plugin-audit-20261004/installed-builtin
```

梱包済みの.appの4バイナリだけで、無関係なcwdから、guide、SDK capability、describe/schema、MIDI作成、preview、RT capture、保存、再起動、同じtrack/instanceの復元まで通過した。環境変数によるruntime/helperの上書きを除き、ソースへのfallbackには依存していない。

最終署名済みの.appを `/Applications/Float DAW.app` へ更新した。旧appは復元用に残した。最終appとDMGをmountしたappで、`codesign --verify --deep --strict` は成功した。scannerとhelperの外部library validation例外も確認した。`--install-root` にインストール先を指定した `installed-complete-builtin` と `installed-complete-vital` は、どちらも成功した。PowerShellのUTF-8 BOM付きscriptも、このappで通過した。Vitalのcold catalogは2 passes、480 entriesだった。5つの欠損SDK example linkはavailable=falseである。

同梱guideのWindows登録先取得とcold-cache復旧の説明を含む最終bundleを再生成してインストールした。`final-installed-builtin/report.json`、`final-installed-vital/report.json`、`final-installed-assigned-adsr/report.json` は、いずれも成功した（保存先は `tmp/mac-plugin-audit-20261004/`）。最終ADSRのpreviewは、保存前後ともpeak 0.690952241、RMS 0.084683245だった。RT peakは0.725685775である。RMSは保存前0.089440897、再起動後0.089523181だった。dropとnon-finiteは0。healthはavailable、underrunsは0だった。最終DMG内のappのstrict署名と、新しいguideの埋め込みも再検証した（`final-guide-dmg-report.json`）。

AppKit修正後のcanonical installed appでも、`tmp/mac-plugin-audit-20261004/appkit-installed-builtin/report.json` と `appkit-installed-vital/report.json` は成功した。builtinはfull fidelityだった。Vitalは非無音の出力とstate復元を確認した。ただし、`plugin_load_readiness_unverified` warningが残るため、fidelityはdegradedとして報告した。

cold-cacheのままADSR stateを開いた最初の試験 `tmp/mac-plugin-audit-20261004/installed-assigned-adsr/report.json` は不合格である。catalog scanの前にはVST3 IDを解決できなかった。builtin fallbackの出力だけでは、実pluginの成功にはならない。plugin healthもunavailableだった。この結果は成功に数えない。

scan後に再試験した `tmp/mac-plugin-audit-20261004/installed-assigned-adsr-scanned/report.json` は成功した。480 entriesを発見した。5候補でinspection failureがあったが、対象pluginはcatalogから利用可能になった。保存済みのvendor stateを使い、48 kHz / paced NullBackendでpreviewすると、48,000フレーム、peak 0.690952、RMS 0.084683、finiteだった。ただし、offline fidelityは`plugin_load_readiness_unverified` warningによりdegradedである。captureはdrop/non-finite 0、peak 0.725686、RMS 0.083534だった。state保存、shutdown・再起動後のpreviewは同じ値だった。再captureはdrop/non-finite 0、peak 0.725686、RMS 0.086379だった。healthはavailable、underrunsは0で、revisionは12から13に進んだ。このstateは既存のMac libraryを参照する。そのため、別環境での再生可能性は主張しない。

HEAD `7bb815c` のインストール済みappのCLI、runtime、helperだけで、新規projectにAU Massive、VST3 Vital、VST3 Raumを、CommandBusから挿入してMIDIを作成した。証拠は `tmp/mac-plugin-audit-20261004/installed-massive-production/report.json` である。結果は2 tracks、revision 3、3 instancesだった。previewはpeak 0.767832875、RMS 0.168865495だった。RT peakは0.837992430、RMSは0.210883573である。dropとnon-finiteは0。save後のunsaved・capture-incompleteはfalseだった。
最初の再起動は、終了途中のsession lockで拒否された。lockの解放後に再試行すると成功した。復元後は3 instancesがavailableだった。previewはpeak 0.868218541、RMS 0.196476833だった。外部音源の出力は同じ値を要求しない。ここでは、復元と非無音だけを確認した。

export終端のeventはdone=true、error=nullだった。WAVは48 kHz stereo PCM24、240,000フレーム、1,440,068 bytesである。別のaudio-lab検査では、peak 0.8318639、RMS 0.155456185、non-finite/discontinuities 0、−13.4504 LUFS、−1.4165 dBTPだった。FFmpegでも−13.5 LUFS、true peak −1.4 dBFSを確認した。上記のKontakt保存stateの再現待機を、このMassiveを使った成功に含めない。

WindowsのMSIに4exeが含まれることは、既存のFile tableで確認した。Release run [37186802578](https://github.com/ALG-SIT/floatAIDAW/actions/runs/37186802578)では、SDK・NSIS・MSI・PE検査は成功した。しかし、インストール後の受け入れは失敗した。固定のD: rootに`floatctl`が見つからなかった。公式の`MultiUser.nsh`が、install時に`$INSTDIR`を再設定した可能性を原因候補としている。ただし、失敗したインストールrootは採取できていない。原因は未確定である。
修正後の [Release run 37191321464](https://github.com/ALG-SIT/floatAIDAW/actions/runs/37191321464)（HEAD `423c4ec`、publish=false）は、全ジョブが成功した。`/S /CurrentUser /NS` で実際のNSISインストールを行った。HKCUに登録された値が示す `%LOCALAPPDATA%\Programs\Float DAW` の4exeを使った。ソースの上書きを除き、別のcwdから、guide、SDK能力、Command schema 12、PowerShell BOM付きscript、CommandBusによるMIDI制作、preview、RT capture、保存・再起動まで通過した。previewの前後はpeak 0.266232044、RMS 0.084112676で一致した。captureは48,128フレーム、peak 0.266232044、RMS 0.084438033、drop/non-finite 0、revision 1だった。証跡は `tmp/mac-plugin-audit-20261004/windows-installed-final/` のreport.jsonとstage manifestである。
これは内蔵のFloat Synthによる受け入れと、VST3 SDK bridgeの能力の検証である。Windows上の実際のvendor pluginや、実音声機器の確認ではない。GitHub Releaseへの公開は行っていない。

## UI

Vitestで2つのsurfaceを同時にmountして検証した。Device Chain側だけがopenになる。時間が経過してもdialogは残る。instrumentを選択すると閉じる。この回帰を検証した。
実際のReact UI（floatui / Chromium）を、実headless backendに接続して検証した。空のMIDI device chainでAdd Instrumentを開くと、3秒後も残った。Float Synthを挿入すると、UIとbackendのrevision 3が一致した。unhandled console errorは0、pending commandは0だった。
スクリーンショットは `tmp/mac-plugin-audit-20261004/menu-ui.png` である。UI画像は生成物であり、commitの対象にしない。

native editorの対照検証では、同じGUIのMach-O UUID（`BE249EBA-3D1E-32C3-903C-4F92ED65C6CB`）を持つコピーと、同じprojectを使った。helperだけを入れ替えた。修正前は、open/show応答が成功していても、実画面にADSRのwindowがなかった。`finishLaunching` を実際の表示時だけに追加すると、CUAのstandard window・AX treeとpixelの両方で表示を確認できた。
native editorのUIで既存libraryのsampleを選択し、isolated projectへstateを保存した。private画面のcaptureはrepositoryから除外した。sample名・path・画面はreportに含めていない。署名時にファイルhashは変わるため、GUIファイルがbyte-identicalだとは主張しない。
この画面と選択stateは、最終canonical installed-headlessのscan・save・restart検証にもつながる。ただし、sample未割当時の停止・クラッシュが解消したことを意味しない。

native subprocessの回帰では、次を検査した。実main thread上で、bootstrapのwindow・launch通知は0件だった。hidden生成のlaunch通知も0件だった。AU型は即時表示し、VST3型はhiddenからshowする。別スレッドからのshowは拒否する。`NSApplicationWillFinishLaunchingNotification` 中の再入も検査した。再表示での通知は1回だけである。Accessory policyも検査した。修正前のbridgeでは失敗し、修正後の`cargo test -p float-plugin-sandbox --test mac_appkit_lifecycle` は成功した。

## 最終検証

- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`PATH="$PWD/training_venv/bin:$PATH" cargo test --workspace -- --test-threads=1` は成功した。最後のworkspace実行では、doctestもすべて成功した。
- `npm ci` 後の`npm test` は、56ファイル・561ケースと、sidecar 11ケースが成功した。
- Python trainingは、11 passed / 1 skippedだった。
- 実機依存のVST3 connection testsは、Kontakt 8・Massive X・Yamaha Compressorで成功した。Ozone用fixtureは未設定だった。
- `agent_accept.sh` と、plugin degrade 15組み合わせも成功した。
- 共有済みの4コミットによるworkspace全実行（`tests-workspace-source-final.log`）、macOS署名設定後のworkspace Clippy（`clippy-final-config.log`）、fmtも成功した。
- HEAD `7bb815c` の [GitHub Actions](https://github.com/ALG-SIT/floatAIDAW/actions/runs/37186798711) は全ジョブが成功した（Linux全テスト、macOS/Windows build、Miri、agent acceptance）。
- AppKit修正後のworkspace tests（`tmp/mac-plugin-audit-20261004/appkit-workspace-tests.log`）と、workspace Clippy（`appkit-workspace-clippy.log`）も成功した。最後の再確認では、`appkit-final-workspace-tests.log`（doctest含む）、`guide-final-clippy.log`、fmt、floatctlの9テストが成功した。
- 最終releaseのagent acceptanceは、peak 0.5、49,152フレーム、discontinuities 0だった。plugin degrade 15組み合わせも成功した。
- 空のinstall rootを渡す診断試験では、4exeすべての不在と、制御された失敗をreportに記録した。
- Windows PowerShellはWindows runnerで実行した。登録値を使う受け入れは、上記のRelease runで成功した。
- HEAD `423c4ec` の [CI run 37191306447](https://github.com/ALG-SIT/floatAIDAW/actions/runs/37191306447) も全ジョブが成功した。
- その後の文書修正は、配布物内scannerの`--capabilities`を利用者へ案内する内容だけである。同梱されないstage manifestの代わりに案内する。実行ファイル・同梱guide・梱包設定は変更していない。

## 検証の限界

- 対象はmacOSのVST3 / AUである。旧VST2 .vst、x86-onlyプラグインのarm64ホスト上でのbridge、各vendor固有のpreset・歌詞・サンプルUIの完全なheadless編集は、今回の検証に含まれていない。
- 約480件のcatalog全体の全機能を、audio matrixの成功と同一視しない。
- 署名はad-hocである。Developer ID・notarization・Gatekeeperによる一般配布の確認は行っていない。
