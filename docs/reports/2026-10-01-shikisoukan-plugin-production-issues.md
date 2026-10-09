# AU/VST3 22インスタンス構成の連携検証（2026-10-01）

## 検証条件

20トラック、7,317 MIDIノート、2,347オートメーション点のプロジェクトで検証した。128 BPM / 4⁄4、譜面240秒＋テール6秒。Kontakt AU/VST3 15台、Vital VST3 3台、Raum AU、Solid Bus Comp AU、Ozone 11 Equalizer VST3、Ozone 10 Maximizer AUの計22インスタンス。既存プロジェクトの音源stateとMixチェーンを継承し、MIDI・tempo/meter・markersは作業用コピー内でCommandBusを介して置換した。

## オフライン出力の検証

`python3 tmp/shikisou0101/native_export.py` で通常の `export_audio` を実行した。configは48,000 Hz / 24 bit / all / テール6秒。完了eventは `done=true, degraded=false, error=null, warnings=[]`。WAVは70,848,068 bytes、11,808,000フレーム、246.0秒。MP3はこのWAVから320 kbpsへ変換した。音量の後加工はしていない。

FFmpeg `ebur128=peak=true` は **-14.0 LUFS-I、LRA 6.2 LU、True Peak -1.3 dBTP相当**。左右のサンプルピーク 0.859996 / 0.859996、非有限値0、絶対値1以上のサンプル0。−55 dBFS未満が0.3秒以上続く区間は、239.3秒以降のフェード/残響のみ。曲の途中に、同じ基準の持続的な低音量区間はない。

証拠: `artifacts/shikisou0101/master-analysis.json` と隣接するFFmpegログ、`tmp/shikisou0101/native-export-completion.json`。音声の主観的な聴取評価は未実施。隣接サンプル差分は打楽器の過渡音も含むため、この数値からクリックなしとは判定していない。

## 実プラグイン経路と再ロード

`audition.py` で60〜64秒を各パートsoloにして実レンダーした。guitar、piano、drums、violin、Vital pluck/lead/subの7パートが非無音・有限で、`fidelity=full`。休符で低音量になるパートは譜面と一致した。証拠: `voice-audition-report.json`、各voice WAV。残りの音源は個別にsoloにしていない。

`verify_mix.py` で60〜68秒の同じ譜面を、vendor mixのon/bypassで比較した。on: −13.0 LUFS / −1.3 dBTP、bypass: −26.3 LUFS / −9.5 dBTP。4つの外部Mixプラグインの組み合わせが音声へ反映されることを確認した。個々の4台について、今回は別々のA/Bはしていない。Mixはチェーン全体で判断する。

revision 190の保存→shutdown→GUI再ロードでは、runtimeのhealthを除く全tracks、markers、tempo/meter、sendsが完全一致し、22台が利用可能だった。`reload-comparison.json` 参照。その後の停止中のsaveでは、vendor state blobのhashが再生成されたが、譜面・Mixの値に差はない。state hashの不一致だけで、音色の変化や破損とは判断しない。

GUIの `open_plugin_editor` / `close_plugin_editor` は、Kontakt AUとVital VST3でnativeの応答を返した。ただしAPIの応答のみであり、native windowの表示、キー操作、音色の変更・復元は視覚的に検証していない。`editor-open-close.json` 参照。

## 問題点

### High: GPTアイコンのDock増殖とホストのアプリ識別

16:09のスクリーンショットで、Dockに多数のChatGPTアイコンが並んでいると報告があった。NSWorkspaceで調べると、raw executableで起動したDAW本体と22台のhostが、すべて `name=ChatGPT / bundle=com.openai.codex` として登録されていた。22台のhostのactivationPolicyは既にAccessory(1)だったため、policy値だけでは今回の表示問題を防げていなかった。

作業用の独自 `.app` wrapper（既存バイナリのコピー、独自のCFBundleIdentifier、hostのLSUIElement=true）へ切り替えると、本体は `local.floatdaw.production`、22台のhostは `local.floatdaw.production.pluginhost` として登録された。これは今回のランタイム用の回避策であり、製品の恒久修正ではない。Dockの再撮影はCUAのtimeoutのため、タイルの消失の最終的な視認は未確認。証拠 `dock-apps-before.json`、`dock-apps-wrapped.json`。

恒久対策は、helperを独立したagent app bundleとして配置し、その経路を選ぶこと。bundle identity、LSUIElement、実Dockの検証を追加すること。現行の `apps/desktop/scripts/prepare-sidecars.mjs` はraw sidecarをコピーし、`discover_host_binary` はraw binaryを探索する。[詳細監査](2026-10-01-shikisoukan-lifecycle-audit.md)参照。

### High: stereo loudness測定の誤差

今回の同一の `mix-on-float.wav` に対し、Floatの統合ラウドネスは -17.082 LUFS、FFmpegは -13.0 LUFS。約4.08 LUの差を再現した。Floatの `analyze_interleaved` は、波形を先にチャンネル平均しており、ステレオのK加重エネルギーを正しく合算しない。マスタリングの判断に影響するため、納品の音量判定には独立した測定を使用した。

関連して、トゥルーピークもダウンミックス後で測り、`float-audio-lab` の隣接差分もL/Rの境界をまたぐ。これらは[以前の制作検証](2026-10-01-acoustic-vendor-production-issues.md)で、逆相のテスト用素材などにより再現済みである。ソースは今回も未変更。本曲のFFmpegのピークが一致したことだけで、解析器一般の正しさは判定しない。

### Medium: 終了遅延

最初のheadless runtimeのshutdown後、1.059秒の時点で14 hostがPPID 1のまま残った。約88秒後の確認では、全て消失していた。個々の終了時刻は計測していないため、88秒かかったとは断定しない。`first-shutdown.json` と詳細監査を参照。2回目のGUI終了では、2秒後に残留はなかった。バッチ終了のRPC応答と、全hostの終了を区別する必要がある。

### Medium: parameterの単位・表示値

RaumやSolid Bus Compなどは、normalizedの0〜1の値と空の単位を返す。Vital VST3もnormalized値を返し、音色設計では実IDを照合する必要があった。ms/Hz/dBの物理値を推測で表示してはいけない。Ozone Maximizer AUはphysical domainのため、−6 dBなどを直接設定できた。automationとmixの再現性のため、format/backendごとの正規化と表示値の扱いを整理する必要がある。

### 調査継続候補: vendor起動ログ

Kontaktは、Expansions Selectionの invalid install_state と PresetSlotManager slot not found を、Ozoneは重複したObjective-Cクラスの警告を出した。今回は22台が利用可能で、主要7音源と全曲のexportは正常だった。警告だけでDAWの不具合、ライセンス障害、音源の欠損とは断定しない。`gui-reload.log` / `wrapped-reload.log`。

## リアルタイム検証

1024の実行は曲の先頭から全246秒、512の実行は曲の55秒から75秒を検証した。長さと範囲が異なるため、バッファの優劣を比べる同条件の試験ではない。1024の実行中には、floatuiの接続やスクリーンショットなどを行っており、その負荷を含む。underrunの原因は未特定。

### cpal-1024-246

requested buffer 1024、project 48 kHz、device 96000 Hz、actual buffer 1024、resamplingあり。sandbox underrun差分 **29**、engine xrun差分 **0**。capture dropped 0、非有限値0。

| 目標経過秒 | 壁時計秒 | 曲位置秒 |
|---:|---:|---:|
| 20 | 20.002 | 20.000 |
| 60 | 60.005 | 60.000 |
| 90 | 90.000 | 89.995 |
| 130 | 130.002 | 130.005 |
| 180 | 180.001 | 180.000 |
| 220 | 220.005 | 220.000 |
| 246.0 | 246.000 | 246.005 |

−55dBFS/0.3秒の低音量区間（capture開始からの秒）: `[{"start_s": 239.3, "end_s": 246.4}]`。offlineと休符/終端を照合して判定する。

**deadline gate FAIL**。Availableとdevice xrun 0だけでは、プラグイン出力が間に合った証拠にならない。

### cpal-512-75

requested buffer 512、project 48 kHz、device 96000 Hz、actual buffer 512、resamplingあり。sandbox underrun差分 **1**、engine xrun差分 **0**。capture dropped 0、非有限値0。

| 目標経過秒 | 壁時計秒 | 曲位置秒 |
|---:|---:|---:|
| 20 | 20.003 | 75.005 |
| 75.0 | 75.003 | 130.008 |

−55dBFS/0.3秒の低音量区間（capture開始からの秒）: `[]`（検出なし）。offlineと休符/終端を照合して判定する。

**deadline gate FAIL**。Availableとdevice xrun 0だけでは、プラグイン出力が間に合った証拠にならない。

## 検証の限界

制作・export・CPAL・save/reloadの実行結果を記録した。ソースコードは変更していないため、workspaceのbuild/test/Clippy/Miri/Actionsは今回未実行。SDKの有無のmatrix、別デバイス、別Mac、全外部エフェクトの個別A/B、長時間soak、native editor操作、インストール済みの配布bundleのGatekeeper確認は未実行。作業用wrapperの起動は、インストール済みappの検証ではない。

生成物はgitignore対象の `tmp/` と `artifacts/` に保存した。

## 最終終了と保存データの確認

停止中のsave後の納品プロジェクトはrevision 193。ノート、mix値、automationはrevision 190と同じ。実際のReact UIは20トラック / revision 192、errors=[]、未処理のエラーなし。作業用のnative shellのスクリーンショットは白い内容領域だったため、ネイティブのReact UI表示はPASSにしない。作業用wrapperは製品の配布bundle一式ではなく、今回の音声とruntimeのidentity確認用である。

最終shutdownの結果は `tmp/shikisou0101/final-shutdown.json`。生成物はローカルにのみ保存した。主観的な聴取、Dockの再撮影、製品の恒久的なbundle修正は未完了。

最終shutdown RPCは0.0107秒、2秒後のpsで本体とhostの残留は0。NSWorkspaceのFloat app inventoryも0。コピー先は全ファイル数・サイズが元と一致し、project.jsonのbyte一致を確認した。`delivery-integrity.json` 参照。

## Dock表示の残りへの追加対応（16:36の報告）

終了後も、報告された画像には多数のChatGPTタイルが残っていた。再確認では、Float本体とhostは0、NSWorkspaceのcom.openai.codexは本来の2プロセスのみ、Dockのpersistent-apps登録はChatGPTが1件、recent-appsは空だった。プロセスの終了だけで表示が解消したとは判断できない。DockへSIGTERMを送り、macOSの自動再起動で表示を更新した。固定アイコンと並び順の設定は編集していない。再起動後も、Float残留0、固定のChatGPTが1件。DockのCUA取得はタイムアウトしたため、見た目の解消は未確認。証拠: dock-ghost-before.json、dock-refresh.json。
