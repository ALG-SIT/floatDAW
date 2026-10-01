# AU/VST3 22インスタンス構成の連携検証（2026-10-01）

## 検証条件

20トラック、7,317 MIDIノート、2,347オートメーション点のプロジェクトで検証した。128 BPM / 4⁄4、譜面240秒＋tail6秒。Kontakt AU/VST3 15台、Vital VST3 3台、Raum AU、Solid Bus Comp AU、Ozone 11 Equalizer VST3、Ozone 10 Maximizer AUの計22インスタンス。既存プロジェクトの音源stateとMixチェーンを継承し、MIDI・tempo/meter・markersは作業用コピー内でCommandBusを介して置換した。

## オフライン出力の検証

`python3 tmp/shikisou0101/native_export.py` で通常の `export_audio` を実行。configは48,000 Hz / 24 bit / all / tail 6秒。完了eventは `done=true, degraded=false, error=null, warnings=[]`。WAVは70,848,068 bytes、11,808,000 frames、246.0秒。MP3はこのWAVから320 kbpsへ変換。音量の後加工はしていない。

FFmpeg `ebur128=peak=true` は **-14.0 LUFS-I、LRA 6.2 LU、True Peak -1.3 dBTP相当**。左右sample peak 0.859996/0.859996、non-finite 0、絶対値1以上のサンプル 0。−55 dBFS未満が0.3秒以上続く区間は239.3秒以降のフェード/残響のみ。曲途中に同基準の持続的低音量区間なし。

証拠: `artifacts/shikisou0101/master-analysis.json` と隣接FFmpegログ、`tmp/shikisou0101/native-export-completion.json`。音声の主観的な聴取評価は未実施。隣接サンプル差分は打楽器の過渡音も含むため、この数値からクリックなしとは判定していない。

## 実プラグイン経路と再ロード

`audition.py`で60–64秒を各パートsoloにして実レンダー。guitar、piano、drums、violin、Vital pluck/lead/subの7パートが非無音・有限で、`fidelity=full`。休符で低音量になるパートは譜面と一致。証拠: `voice-audition-report.json`、各voice WAV。残りの音源を個別soloにはしていない。

`verify_mix.py`で60–68秒の同じ譜面をvendor mix on/bypass比較。on: −13.0 LUFS / −1.3 dBTP、bypass: −26.3 LUFS / −9.5 dBTP。4外部Mixプラグインの組合せが音声へ反映されることを確認。個々の4台について今回別々のA/Bはしていない。Mixはチェーン全体で判断する。

revision190の保存→shutdown→GUI再ロードではruntime healthを除く全tracks、markers、tempo/meter、sendsが完全一致し、22台Available。`reload-comparison.json`参照。その後の停止中saveではvendor state blob hashが再生成されたが、譜面・Mixの値に差はない。state hashの不一致だけで音色変化や破損とは判断しない。

GUIの `open_plugin_editor` / `close_plugin_editor` はKontakt AUとVital VST3でnative応答を返した。ただしAPI応答のみであり、native windowの表示、キー操作、音色変更・復元を視覚検証したことにはしない。`editor-open-close.json`参照。

## 問題点

### High: GPTアイコンのDock増殖とホストのアプリ識別

ユーザーが16:09のスクリーンショットでDockにChatGPTアイコンが多数並ぶことを報告。NSWorkspaceで調べると、raw executable起動のDAW本体と22 host全てが `name=ChatGPT / bundle=com.openai.codex` と登録されていた。22 hostのactivationPolicyは既にAccessory(1)だったため、policy値だけでは今回の表示問題を防げていない。

作業用の独自`.app` wrapper（既存バイナリコピー、独自CFBundleIdentifier、host LSUIElement=true）へ切り替えると本体は `local.floatdaw.production`、22 hostは `local.floatdaw.production.pluginhost` と登録された。これは今回のランタイム用の回避策で、製品の恒久修正ではない。Dock再撮影はCUAタイムアウトのため、タイル消失の最終視認は未確認。証拠 `dock-apps-before.json`、`dock-apps-wrapped.json`。

恒久対策はhelperを独立agent app bundleとして配置し、その経路を選ぶこと、bundle identity/LSUIElement/実Dockの検証を追加すること。現行 `apps/desktop/scripts/prepare-sidecars.mjs` はraw sidecarをコピーし、`discover_host_binary` はraw binaryを探索する。[詳細監査](2026-10-01-shikisoukan-lifecycle-audit.md)参照。

### High: stereo loudness測定の誤差

今回の同一 `mix-on-float.wav` に対しFloat integrated loudnessは -17.082 LUFS、FFmpegは−13.0 LUFS。約4.08 LUの差を再現した。Floatの `analyze_interleaved` は波形を先にチャンネル平均しており、stereoのK加重エネルギーを正しく合算しない。マスタリング判断に影響するため、納品の音量判定は独立測定を使用。

関連してtrue peakもdownmix後を測り、`float-audio-lab` の隣接差分もL/R境界を跨ぐ。これらは[以前の制作検証](2026-10-01-acoustic-vendor-production-issues.md)で逆相fixtureなどを再現済み、ソースは今回も未変更。本曲のFFmpeg peak一致だけで解析器一般の正しさを判定しない。

### Medium: 終了遅延

最初のheadless runtime shutdown後、1.059秒時点で14 hostがPPID1で残った。約88秒後の確認では全て消失。個々の終了時刻は計測していないため、88秒かかったとは断定しない。`first-shutdown.json` と詳細監査参照。2回目のGUI終了では2秒後に残留なし。バッチ終了のRPC応答と全host終了を区別する必要がある。

### Medium: parameterの単位・表示値

RaumとSolid Bus Compなどはnormalized 0–1値と空unitを返す。Vital VST3もnormalized値を返し、音色設計では実IDを照合する必要があった。ms/Hz/dBの物理値を推測で表示してはいけない。Ozone Maximizer AUはphysical domainなので−6 dBなどを直接設定できた。automation/mixの再現性のため、format/backendごとの正規化と表示値の扱いを整理する必要がある。

### 調査継続候補: vendor起動ログ

KontaktはExpansions Selectionのinvalid install_stateやPresetSlotManager slot not foundを、Ozoneは重複Objective-C class警告を出した。今回は22台Available、主要7音源と全曲exportは正常だった。警告だけでDAWの不具合、ライセンス障害、音源欠損とは断定しない。`gui-reload.log` / `wrapped-reload.log`。

## リアルタイム検証

1024 runは曲の先頭から全246秒、512 runは曲55秒から75秒を検証。長さと範囲が異なるため、bufferの優劣を比較する同条件試験ではない。1024 run中にfloatui接続・スクリーンショットなどを実施しており、その負荷を含む。underrunの原因は未特定。

### cpal-1024-246

requested buffer 1024、project 48 kHz、device 96000 Hz、actual buffer 1024、resamplingあり。sandbox underrun差分 **29**、engine xrun差分 **0**。capture dropped 0、non-finite 0。

| 目標経過秒 | 壁時計秒 | 曲位置秒 |
|---:|---:|---:|
| 20 | 20.002 | 20.000 |
| 60 | 60.005 | 60.000 |
| 90 | 90.000 | 89.995 |
| 130 | 130.002 | 130.005 |
| 180 | 180.001 | 180.000 |
| 220 | 220.005 | 220.000 |
| 246.0 | 246.000 | 246.005 |

−55dBFS/0.3秒の低音量区間（capture開始からの秒）: [{"start_s": 239.3, "end_s": 246.4}]。offlineと休符/終端を照合して判定する。

**deadline gate FAIL**。Availableとdevice xrun0だけではプラグイン出力が間に合った証拠にならない。

### cpal-512-75

requested buffer 512、project 48 kHz、device 96000 Hz、actual buffer 512、resamplingあり。sandbox underrun差分 **1**、engine xrun差分 **0**。capture dropped 0、non-finite 0。

| 目標経過秒 | 壁時計秒 | 曲位置秒 |
|---:|---:|---:|
| 20 | 20.003 | 75.005 |
| 75.0 | 75.003 | 130.008 |

−55dBFS/0.3秒の低音量区間（capture開始からの秒）: []。offlineと休符/終端を照合して判定する。

**deadline gate FAIL**。Availableとdevice xrun0だけではプラグイン出力が間に合った証拠にならない。

## 検証の限界とGit状態

制作・export・CPAL・save/reloadの実行結果を記録した。ソースコードは変更していないためworkspace build/test/Clippy/Miri/Actionsは今回未実行。SDK有無matrix、別デバイス、別Mac、全外部エフェクト個別A/B、長時間soak、native editor操作、installed配布bundleのGatekeeper確認は未実行。task-local wrapperの起動はinstalled appの検証ではない。

元の検証では生成物をgitignore対象のtmp/artifactsに保存し、commit/pushは行っていない。

## 最終終了と保存データの確認

停止中save後の納品projectはrevision193。ノート、mix値、automationはrevision190と同じ。実React UIは20 tracks / revision192、errors=[]、未処理エラーなし。task-local native shellのスクリーンショットは白い内容領域だったため、ネイティブReact UI表示はPASSにしない。作業用wrapperは製品配布bundle一式ではなく、今回の音声/runtime identity確認用である。

最終shutdown結果は `tmp/shikisou0101/final-shutdown.json`。生成物はローカルにのみ保存。主観聴取、Dockの再撮影、製品の恒久的なbundle修正は未完了。

最終shutdown RPCは0.0107秒、2秒後のpsで本体/host残留0。NSWorkspaceのFloat app inventoryも0。copy先は全ファイル数/サイズが元と一致し、project.jsonのbyte一致を確認した。`delivery-integrity.json`参照。

## Dock表示残りへの追加対応（16:36のユーザー報告）

終了後もユーザー画像に多数のChatGPTタイルが残った。再確認ではFloat本体/hostは0、NSWorkspaceのcom.openai.codexは本来の2プロセスのみ、Dockのpersistent-apps登録はChatGPT1件、recent-appsは空。プロセス終了だけで表示解消とは判断できない。DockへSIGTERMを送りmacOSの自動再起動で表示を更新した。固定アイコン・並び順の設定は編集していない。再起動後もFloat残留0/固定ChatGPT1件。DockのCUA取得はタイムアウトしたため、見た目の解消は未確認。証拠: dock-ghost-before.json、dock-refresh.json。
