# 芝浦祭ライブ作曲デモのWindows検証

## 対象と条件

- Windows、debugの`target/debug/float-desktop.exe`と`float-plugin-host.exe`、Node.js 24.18.0、Bun 1.4.4。
- 実際のReact UIをChromium（1920×1080）からAutomationバックエンドへ接続。ネイティブ音声出力は48 kHz、実効buffer 480 frames、resamplingなし。
- Float DAW内蔵`ExternalPartnerPanel`がCodex ACPを接続し、広告されたGPT-6 Luna、Fast modeの選択結果を検査。独自のCodex CLI作曲ループは使わない。
- Groove Agent SE、HALion Sonic、Massive XのVST3音源と保存済み音色を使用。ベースの補助音源にはFloat Synthを許容。
- 新規8小節・4パート。各回で別の空プロジェクトを作成し、既存曲を消去して再利用しない。

## 実行

```powershell
cd apps/desktop
npx --yes bun@1.4.4 install --frozen-lockfile
npx --yes bun@1.4.4 run build
npx --yes bun@1.4.4 run test
node scripts/exhibition.mjs --cloud-consent --port 1436 --no-open
# 別ターミナル
node scripts/exhibition-accept.mjs http://127.0.0.1:1436 ../../tmp/exhibition-verified-accept
```

- build成功。Vitest 110ファイル、1,196 tests成功。Node tests 32件成功（展示用8件を含む）。
- Live acceptanceは終了コード0。`pageerror`と`Maximum update depth`などの重大なReact console errorは0件。
- 異なるOriginまたはOrigin欠落の開始POSTは403。実行中の重複開始は拒否する。
- 左インスペクター非表示、AIパートナー表示、Codex選択を実DOMで検査。下ドックと空タイムラインの案内も展示時に隠す。ライト／ダークは本体の共通テーマを読み込む。

## 2回の実測

| 項目 | 1回目 | 2回目 |
| --- | ---: | ---: |
| 開始から作曲・測定・再生停止まで | 158.154秒 | 146.995秒 |
| 測定revision | 16 | 18 |
| トラック数 | 4 | 4 |
| 発音を確認した外部VSTトラック数 | 3 | 3 |
| RT capture frames | 773,280 | 771,552 |
| RT capture peak（linear） | 0.205739 | 0.231405 |
| RT capture RMS | 0.023964 | 0.034742 |
| dropped samples / nonfinite | 0 / 0 | 0 / 0 |
| 録音WAVのtrue peak | -13.697 dBTP | -12.686 dBTP |
| 録音WAVの検出clipping / discontinuity | 0 / 0 | 0 / 0 |

プロジェクトIDは1回目`e04001f6-3d3b-405e-9dfd-70bbf89bce26`、2回目`01ef7d77-28e8-4c00-980c-c334fdab6f2e`。両方でDrums、Chords、Leadの外部VSTトラックのmeterが非無音となり、再生中もplugin healthを検査した。2回目の開始時にトラック数・revisionが0に戻り、異なるプロジェクトIDになることを確認した。

録音WAVは次でも独立に解析した。

```powershell
target/debug/float-audio-lab.exe analyze --wav <各回のplayback.wav> --kind full --report-json <解析JSON>
```

停止後の`save_project`も2回目のruntimeへ追加実行して確認した。保存後revisionは20、`has_unsaved_changes=false`、`plugin_state_capture_deferred=false`、`plugin_state_capture_incomplete=false`、`playing=false`。測定revision 18とは区別する。展示進行役にも停止後の再保存と保存revisionの記録を追加し、Node回帰テスト8件を再実行して成功した。

## 描画の回帰修正

曲全体が表示範囲に収まっている場合、追従が曲末の90%を越えると、clamp後の開始位置が同じでも新しいviewオブジェクトを作り続けていた。実再生のconsole stackから`Timeline.tsx`の追従effectを特定した。

曲全体表示と最終scroll位置の2ケースで、同じstate参照を保持する回帰テストを追加。修正前は2件失敗し、同じ位置なら元のstateを返す修正後は成功。通常の追従移動も検査した。上記2回のlive acceptanceでは、この描画警告は再発しなかった。

## 証拠と境界

- `tmp/exhibition-verified-accept/report.json`
- `tmp/exhibition-verified-accept/idle-light.png`、`idle-dark.png`
- `tmp/exhibition-verified-accept/cycle-1-complete.png`、`cycle-2-complete.png`
- `tmp/exhibition-verified-accept/cycle-1-audio-analysis.json`、`cycle-2-audio-analysis.json`
- `%LOCALAPPDATA%\FloatDAW\exhibition\<プロジェクトID>\verification.json`、`playback.wav`

外部VSTのoffline renderは`plugin_load_readiness_unverified`でdegradedとなった。この警告は保持し、full fidelityと報告しない。展示の完了判定は独立した実時間のトラックmeter・health・マスターcaptureも要求する。ロード中にcallback deadline missedイベントは観測した。captureのdropped=0を、デバイスXRUNが常に0である証明とは扱わない。人による試聴、物理スピーカー音量、macOS/WebView固有挙動、GitHub Actionsはこの検証の対象外。

生成した曲のデータ、WAV、一時ログはGitへ含めない。この文書は展示機能の仕様・検証条件と不具合の記録であり、個別楽曲の制作メモは含めない。

## 追加の画面配置変更

上記の連続作曲検証後の依頼に合わせ、左の展示説明欄を削除し、説明・モデル・開始／停止ボタンを上部に集約した。ミキサーは空プロジェクトから表示し、展示専用の初期高さを180〜280pxとした。左インスペクターは非表示を維持する。

変更後のbuild、Vitest 1,196件、Node tests 32件は成功。実行中だったデモの完了後に展示サーバーを更新した。新配置の実画面確認は、Windows Computer UseがブラウザーURLを確実に判定できず停止したため未実施。更新後のページを再読み込みして使用する。

## 完成曲の再生と来場者の希望入力

完成後の「もう一度再生」は、既存プロジェクトを先頭へseekして再生し、曲末で止める。作曲や新規プロジェクト作成は行わない。再生中に停止した後も、同じ曲を再度再生できる。更新時に完成曲を保持できるよう、ホスト起動引数`--resume-completed`も用意した。

保存済み完成曲`e05adf4e-fa0e-4cd1-ab5e-fd93a9afa3c6`を再起動後に読み込み、実APIで再生・曲末停止・再生中停止を検査した。project IDを維持し、再生中の重複再生／新規開始は409。停止後は`canReplay=true`、transport停止を確認。再生音のcaptureはpeak 0.131237、RMS 0.022103、dropped 0だった。証拠は`tmp/exhibition-replay-verification.json`と、同プロジェクト配下の`replay-verification.wav`。

開始前には「おまかせで作曲」と「リクエストを入力」を選べる。入力は最大500文字。空欄の既定値、文字列以外／過大入力の拒否、開始中の希望変更拒否、3つのACPターンへ音楽の希望データとして渡すことを回帰テストで確認した。希望データを権限や工程の変更指示には使わない。

更新後のbuild、Vitest 1,198件、Node tests 36件は成功。`exhibition-controls.spec.ts`のChromiumテスト1件で選択肢・入力・空欄時の開始無効化・開始payload・上部配置を検査した。このブラウザーテストの開始APIはfixtureである。別途、実サーバーAPIでも既定／入力した希望がsession contextへ渡ることと不正入力の400拒否を確認した。この入力配線検証ではCodexへ接続しておらず、指定ジャンルの新規作曲・試聴までの検証とは区別する。

## 全画面の入口と画面遷移

入口 → 選択 → （リクエスト時だけ入力）→ 制作という4画面へ変更。初期画面にはDAWを読み込まず、再作曲ボタンも表示しない。おまかせ／入力内容を確定した時点で新しい曲を開始する。完成後の「新しい曲をつくる」は選択画面へ戻る。「もう一度再生」は同じ完成曲を再生する。

本体のテーマ変数で全画面を構成し、音符と波形のゆるやかな動き、カードのhover、画面遷移を追加。動きを減らすOS設定に対応。画面移動時のfocus、リクエストの文字数、例文の選択、狭い画面での折り返しも実装した。制作画面は上部へ説明と操作をまとめ、タイムライン・ミキサー・内蔵Partnerを表示する。

開始したタブだけがACPを取得できるよう、開始応答のチケットを親画面のメモリーで保持する。statusにはチケットを含めず、再開始時に更新する。別タブから既存曲を見る場合は読み取り専用。実APIでチケットなしのcontext取得が403、正しいチケットで既定／入力した希望が渡ることを確認した。

検証: `bun run build`成功、Vitest 1,198件、Node 36件成功。`FLOAT_UI_TEST_PORT=1441 bun x playwright test exhibition-controls.spec.ts`のChromium 4件成功。両方の選択経路、入力前後の開始制御、戻るだけでは生成しないこと、390px幅での横あふれなし、完成曲があっても初期画面ではDAWを読み込まないことを検査した。開始・状態APIはfixtureであり、実作曲の証拠とは分ける。スクリーンショットは`apps/desktop/test-results/exhibition-controls-*/`。

実バックエンドでの追加検証: `node scripts/exhibition-accept.mjs http://127.0.0.1:1437 ../../tmp/exhibition-flow-accept`が終了コード0。新しい全画面入口から開始し、完成後に選択画面へ戻って次の曲を開始する2サイクルを確認。各回で空プロジェクトのタイムライン、ミキサー、内蔵Codex Partnerの表示を検査した。両方4パート・外部VST音源3パートで、約249秒／159秒で測定・再生・保存まで完了。実時間captureはpeak 0.188768／0.187579、RMS 0.032165／0.033218、dropped 0／0。別runtime ID、canReplay=true、重大consoleエラー0を確認した。証拠は`tmp/exhibition-flow-accept/report.json`と同ディレクトリの画面画像。offline readinessと人の試聴の境界は前述のとおり。GitHub Actionsは未実行。

展示用1436ポートは実行中の作曲がないことを確認して更新。入口から利用するにはページを再読み込みする。検証専用1437ポートは検証完了後に停止した。

## ホームへの戻り・編集操作・完成済みデモ

完了後の操作は「ホームへ戻る」に変更し、プロジェクトを閉じて初期全画面へ戻す。iframe全体のpointer無効化を解除。インスペクターを初期表示し、ミキサー・ピアノロール等は通常どおり編集できる。Partnerはdisabled fieldsetで会話の閲覧を残して操作を制限し、backend選択とアプリ設定も無効。設定・ライブラリー・プロジェクト切替などホストの変更はプロキシでも拒否する。

入口へ「完成済みデモを開く」を追加。指定のClaudeVoc.floatprojを毎回別UUIDのproject.floatprojへコピーして開く。Claude Opus 5.5による制作と表示する。展示中の編集はコピーの作業状態に限定し、保存のUI経路とAPIを無効化。ホームへ戻って再度開くと元ファイルから復元する。

`node scripts/exhibition-showcase-accept.mjs`の実バックエンド検証は終了コード0。11トラック・media_issuesなし。実際のミキサーでゲイン変更、トラック名の編集、ピアノロールで音程を+1し、backend反映を確認。ホーム後に別runtimeで開き直し、名前・ゲイン・音符が元に戻ることを検査。元ファイルの検証前後のSHA-256は`2b7cbc54db5351b62ad0230e6207272bf433aebd6b4c9bb2ffe47298447470cc`で一致。設定保存・プラグイン設定・プロジェクト保存・ACP取得は403。実再生captureは48kHz stereo、123360 frames、peak 0.265742、RMS 0.056113、dropped_samples 0、non_finite 0。pageerror 0。証拠は`tmp/exhibition-showcase-accept/report.json`、`showcase-open.png`、`showcase-midi-edited.png`とplayback.wav。人による全曲試聴とは区別する。

build成功。Vitest 1,199件、Node 38件、Chromiumの展示フロー5件が成功。コピーの復元と元ファイル保持、欠如ファイルのdegrade、ホスト設定拒否、Partner入力の無効化にも回帰テストを追加した。Rust変更なし。GitHub Actionsは未実行。検証専用1437ポートは終了し、1436は作曲中でないことを確認して更新した。
## 独立アプリ・言語選択・匿名表示の追加検証

`float-desktop --exhibition`は専用のTao/Wryウィンドウを開き、ローカル展示ホストと使い捨てのネイティブDAW workerを所有する。workerのメイン画面は生成せず、外部VSTと汎用エディターは通常のアプリハンドルから開く。ネイティブエディターの前面制御には展示アプリのPIDを渡す。アプリを閉じた際はstdin EOFでホストとworkerを終了する。現時点ではNode.jsと既存のフロントエンド資産が必要であり、単体配布インストーラーではない。

入口で日本語・英語を切り替え、画面遷移、DAW表示、AIへの説明言語に反映する。保存済みの主催者設定は変更しない。完成済みデモの画面には曲名・プロジェクト名を出さず、制作者を表示する。言語を切り替えても既存の日本語設定がDAWを上書きしないことを回帰テストで確認した。

`tmp/exhibition-window-accept/report.json`はsuccess=true。実際のミキサーからMassive Xのネイティブ画面、インスペクターからFloat EQの汎用画面を開き、Windows Computer Useで両方の描画を確認した。`tmp/exhibition-native-lifecycle-before.json`と`tmp/exhibition-native-lifecycle-after.json`では、エディターを開いた状態で展示ウィンドウを閉じ、既知のホスト・worker・プラグインプロセスが終了したことを確認した。コピー元のSHA-256も変更なし。

Rust fmt、workspace Clippyは成功。desktop単体テストは620成功、実機等の前提を持つ3件はignored。全体テストの最初の実行はfloat-engineで443成功・18失敗・38 ignoredとなった。内訳にはFLOAT_PLUGIN_HOST未設定によるcontext-gain helperのplugin_unavailable 3件と、capture関連の子テスト失敗15件があり、全体成功とは扱わない。AI作曲のネイティブ初回検証も300秒で停止した。以前のheadless経路の成功とネイティブ経路の確認は区別する。

全体テスト終了後、`node scripts/exhibition-accept.mjs http://127.0.0.1:49844 ../../tmp/exhibition-native-compose-quiet 1 en`で再検証し、151.654秒で作曲・測定・再生の完了を確認した。4トラック、revision 16、モデル`6 Luna · Fast`、外部VSTの実発音を確認した3トラック、capture peak 0.155327、RMS 0.023788、dropped 0、pageerror 0、canReplay=true。測定のfidelityはdegradedであり、オフラインのプラグイン復元保証とは扱わない。証拠は同ディレクトリーの`report.json`と画面画像。検証後はHome APIで204を確認して初期画面へ戻した。

最終フロントエンド検証は`npx --yes bun@1.4.4 run build`成功、`npx --yes bun@1.4.4 run test`がVitest 111ファイル・1,204件成功、Node 39件成功。ログは`tmp/exhibition-ui-build-final.log`と`tmp/exhibition-ui-tests-final.log`。Chromiumの展示画面テストは6件成功。最終時点でも元ファイルのSHA-256は上記と一致した。GitHub Actionsと人による試聴は未実施。

`FLOAT_PLUGIN_HOST`へ同checkoutの`target/debug/float-plugin-host.exe`を指定して`cargo test -p float-engine --lib -- --test-threads=1`を再実行した結果、context-gain 3件は成功したが、capture関連16件は失敗した（全体445成功・16失敗・38 ignored）。ログは`tmp/exhibition-engine-env-tests.log`。失敗には保存結果の`plugin_state_capture_incomplete`に関するassertionが含まれる。今回の展示変更との因果は未確定であり、品質ゲートの未解決事項として残す。フロントエンド、nativeウィンドウ、ライブ作曲の成功からworkspaceテスト成功を推定しない。
