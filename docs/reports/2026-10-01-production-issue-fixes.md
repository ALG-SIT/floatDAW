# 楽曲制作で発見した問題の修正・検証（2026-10-01）

## 対象と作業方法

`plugin-song-production-issues`、`acoustic-vendor-production-issues`、
`shikisoukan-plugin-production-issues`、`shikisoukan-lifecycle-audit`を読み、
現在の実コードで残っていた問題を修正した。元の楽曲・制作レポートは保持。
作業開始時は `codex/acoustic-plugin-production` / `48030fe`、ソース変更なし。
生成物・コピーした検証project・CLIの全ログはgitignore対象の
`tmp/production-fixes/`、`target/`へ保存した。上記検証はcommit/push前に実施した。PR化時はソースと本レポートのみを追加し、元の未追跡制作レポートと生成物は含めない。

解析器は専任Worker、Luna Workerは終了処理とCPAL計測を担当。Antigravity `agy` の
`gemini-3.8-flash-high` はbundle生成とpackagingテストを担当。
Claude Code `claude-opus-5-5` はRT/ABI判断、入力イベント回収の設計・実装、
独立レビューを担当。最終の読み取りレビューでは未解決P0/P1なし。計測と実機結論にもOpusの追加レビューを実施。
発見されたhelper探索のP2も修正し、条件付きで実行されない探索テストを
再現可能な一時ディレクトリfixtureへ置換した。

## 修正した振る舞い

- **ステレオ解析**: 波形を先に平均する処理を廃止。各channelをK加重し、
  エネルギーを合算する。400ms/3秒windowは完全なwindowだけを評価する。
  true peakは各channelの4倍補間、silent/clippedはframe単位で判定。
  audio-labの隣接差分も同じchannel内だけを比較する。
- **短い遅延から長い音切れへの増幅**: 累積underrunだけでpersistent bypass
  にする処理を廃止。heartbeat/process failureで異常を判定し、deadline miss
  の件数は別に保持する。
- **遅れたnative workerのnote-off欠落**: 世代付き入力slotから最大6block分を
  順序どおり回収する。古い/上書きされたslotを読まず、回収不能なら実際に
  送ったnote/sustainをreleaseする。256 MIDI eventの上限でもreleaseを
  捨てず次block先頭へ持ち越す。parameterは最後の値へcoalesceする。
- **終了処理**: event/autosave workerを停止してjoinし、audio backend、Service、
  RT/offline graph、preview cacheを解放する。並行shutdownも直列化する。
  正常終了時だけsession guardを閉じ、失敗を成功として再報告しない。
  RPC応答は終了要求のacknowledgementであり、完了はprocess/child終了で測る。
- **macOS helper identity**: 独立した `FloatPluginHost.app` を
  `Contents/Helpers`へ配置。独自bundle ID、LSUIElement、vendor library用
  entitlementを持たせ、helper署名後にouter appを署名する。
  開発時は同じCargo profile、配布時はbundle内helperを探索する。
- **packaging/CI**: 生成物への参照を共通Tauri設定からbundle専用configへ移し、
  新規checkoutの通常Cargo buildを生成済sidecarから独立させる。
  Windows installer/Actionsも `npm run bundle` に揃える。AU callbackの
  macOS専用storageに正しいcfgを付け、非macOSのdead_code warningを解消する。
- **診断履歴**: 古いeventを捨てて最新20件を保持し、起動後のstream errorも残す。
- **parameter表示**: VST3の交換値は0–1 normalizedと表示し、Hz/ms/dBを
  normalized値へ誤って付けない。AUはnativeのphysical domain/unitを維持する。

解析器の変更を既存MLへ混入させないため、`mix-restore-v2` は従来の
特徴量式をprivate legacy実装で固定。学習済モデルの入力契約は維持した。
詳細はADR-0093とADR-0094を更新した。

## 独立した解析器照合

同じ48kHz stereo WAVを修正した `float-audio-lab analyze` と
FFmpeg `ebur128=peak=true` で測定した。

| fixture | Float LUFS-I | FFmpeg LUFS-I | Float dBTP | FFmpeg dBTP |
|---|---:|---:|---:|---:|
| dual mono sine | -19.9932 | -20.0 | -19.9995 | -20.0 |
| inverse-phase sine | -19.9932 | -20.0 | -19.9995 | -20.0 |
| 以前のfinal-float | -15.9877 | -16.0 | -1.2992 | -1.3 |
| 以前のmix1-float | -13.3240 | -13.3 | -1.2980 | -1.3 |

逆相でも無音扱いにならず、stereo loudnessの約3–4LU差を解消した。
quarter-rate sineのinter-sample peakはFloat +0.1034dBTP / FFmpeg +0.6dBTP。
補間器間に約0.50dB差があり、全入力に対するITU適合認証とは扱わない。
channel layout未指定の3ch以上も、BS.1770 multichannel適合とは扱わない。
証拠: `tmp/production-fixes/analysis/`。

## 品質ゲート

| 実行 | 結果/証拠 |
|---|---|
| npm ci / npm run build / npm test | PASS、Vitest 435件 + sidecar Node 6件（frontend-tests-final.log） |
| cargo fmt --all -- --check | PASS、fmt-verified.log |
| cargo clippy --workspace --all-targets -- -D warnings | PASS、workspace-clippy-verified.log |
| cargo test --workspace（training_venv導入、serial） | PASS、725件成功 / 失敗0 / ignored9、workspace-tests-verified.log |
| Miri shared_cell_miri_smoke | PASS、miri.log |
| RT allocation gate | PASS、plugin_bus_buffers_gate 3件 |
| scripts/agent_accept.sh --bin-dir target/debug | PASS、discontinuities 0 |
| scripts/plugin_degrade_matrix.sh --bin-dir target/debug | PASS、全組合せ |
| npm run e2e:build && npm run e2e | PASS、実WKWebView 2 spec / 6 test |
| release build / APPLE_SIGNING_IDENTITY=- npm run bundle | PASS、app + dmg生成 |
| codesign --verify --deep --strict | PASS、outer/helper両方（codesign-verified.log） |
| spctl --assess --type execute | FAIL、ad-hoc・未公証（gatekeeper-verified.log） |

E2E終了後に対象desktop/hostの残留なしを確認した。製品releaseにe2e feature
は指定していない。E2E終了時のmock-store cleanup warningはログに保持した。
GitHubの既存HEAD `48030fe` のActionsはFAILを確認済。本レポートの実機検証時点では、
修正後のLinux/Windows/remote Actions成功は未確認。PRの最新チェック結果を参照する。

## 実プラグインによる検証

### 初回: native 48kHz / buffer512 / 246秒

配布bundle内のmain executableを `--headless --project P` で起動し、
`floatctl transport_control/capture_start/state/runtime_metrics/save_project/
capture_stop/shutdown` を実行。projectはprivate copy。
`python3 tmp/production-fixes/validate_production.py --desktop-binary
"target/release/bundle/macos/Float DAW.app/Contents/MacOS/float-desktop"`。

20 tracks / 22 vendor hosts全てAvailable。sample peak 0.859996、non-finite 0、
clipped samples 0、capture dropped 0。−55dBFS/0.3秒の低音量区間は
239.3秒以降の終端だけで、曲途中にはなし。途中saveは37.4ms、22台を維持。
shutdown requestから本体exitまで5.776秒、元の22 childの残留0。

ただしsandbox underrun差分1813、wall246.004秒に対しposition245.477秒。
**deadline/transport gate FAIL**。序盤にspctl/CUA/NSWorkspace検査を含む。
保存の後にmissが集中したが、保存経路からRT/childを同期停止する実装は
見つからず、原因を保存と断定しない。波形の持続無音なしだけでdeadline
成功とも判断しない。証拠: live-report.json、live-continuity.json、live-512.wav。

この試験から別の計測不具合を発見: callback timingのretained sample_count
が4096で固定になると、CPAL summaryの通知が止まる。単調増加したtotal数で
通知するよう修正し、callback_timing_kindでarrival spacingと処理時間を
識別できるようにした。最初の試験のxrun値は、更新停止の可能性を含むため
改善判定の根拠にはしない。

NSWorkspaceでは22 host全て name=Float Plugin Host、
bundle=com.floatdaw.plugin-host、activationPolicy=Accessory(1)。
helper entitlementがouter署名後もdisable-library-validationを保持し、
実Kontakt/Vital/Raum/Ozone/Solid経路で音声が出た。
identity証拠: live-app-identity.json、helper-entitlements.log。

### 計測修正後の再試験

UR22C Streaming/Music、actual96kHz / buffer512、project48kHz。
`validate_production.py --label repeat512 --buffer 512 --desktop-binary ...`。
22台Available、sandbox underrun **0**、xrun **1**、capture dropped **0**。
途中の持続無音/clip/non-finiteなし、peak0.859996。save40.7ms。
180秒まではtransport差10ms以内だったが、220秒時点以降は約0.56秒遅れ。
終了5.702秒、子プロセス残留0。
**plug-in deadline gate PASS / device+transport gate FAIL**。
証拠: repeat512/live-report.json、live-continuity.json、live-512.wav。

システムログで、19:20:04.755にYamaha/Steinberg driverの
`HandlePlugIn_RequestConfigChange`、`PauseIO`、IO timeline再anchor、
`StopIO`、19:20:05.395に`StartIO succeeded`を確認。
再試験のPID29053と対応するcontext12611。graph_swapsはこの間増えていない。
約0.56秒の遅れはこのdevice IO再起動と一致する。ログは要求元をprivateに
しており、誰がconfiguration resetを要求したかは特定していない。
DAWの保存が要求元だったとは断定しない。
証拠: coreaudio-system.log（37–99行）。

### 別デバイスによる切り分け

内蔵スピーカーのCPAL streamを指定し、OSのdefault device設定を変えずに
同じ22台/全246秒を再試験。actual96kHz / buffer512、project48kHz。
22台Available、sandbox underrun **64**、xrun **0**、capture dropped **0**。
transportの最大壁時計差約27ms、途中save約40ms、終了5.540秒、child残留0。
途中の持続無音/clip/non-finiteなし、peak0.859996。
**device/transport gate PASS / plug-in deadline gate FAIL**。
証拠: builtin512/live-report.json、live-continuity.json、live-512.wav。

host workerのidle backoffは512回yieldの後に200µs sleep。native processor
workerに明示的QoSはなく、起床遅延/処理時間は未分離。睡眠時間・閾値・優先度を
根拠なく変更せず、1block pipelineのdeadline限界を残課題として扱う。

同じ内蔵デバイス・楽曲・途中保存でbuffer1024の全246秒を測定。
22台Available、sandbox underrun **0**、xrun **0**、capture dropped **0**。
transport最大壁時計差20.4ms、90秒地点save40.6ms、終了5.522秒、child残留0。
sample peak0.859996、clip/non-finite0、239.3秒以降の終端以外に持続的無音なし。
**この条件のdeadline/device/transport/cleanup gate PASS**。
証拠: builtin1024/live-report.json、live-continuity.json、live-1024.wav。

4 runはdevice、sample rate、buffer、検証操作の条件が異なるため、
単一のbefore/after速度比や全環境での成功率には換算しない。
内蔵1024の実測はこのMac/楽曲/22台に対する条件付きPASSで、512 bufferや
UR22CのIO resetも解決したという意味ではない。

Opusの追加レビューでは、診断event履歴がpush後のtruncate(20)により
起動直後の先頭20件だけを保持していたP2も発見。古いeventを捨てて最新20件を
保持するよう修正し、25件目のcallback errorが残る回帰テストを追加した。
最終bundleを再ビルドし、同じ22台/内蔵1024で60秒のruntime試験を実施。
underrun/xrun/dropped0、transport60.0107秒、終了5.472秒、child残留0。
before/afterのevent履歴はいずれも20件で内容は更新され、最後のsummaryは
sample_count4096 / total_measurement_count6168。リング容量超過後も通知が
更新されることを実ランタイムで確認した。証拠: final-smoke/live-report.json。
全曲4 runはこの診断履歴修正の前で、音声処理経路は同一である。

`callback_worst_ns`は直近4096測定の窓の最大であり、全区間最大ではない。
長時間gateには累積xrun/underrunとwall/position、録音波形を併用する。
CoreAudioログにはPowerAssertionのon behalf of PID29053が明記されており、
context12611との対応はその同時刻のStartIO/StopIO記録で照合した。

## 残る条件・限界

- ad-hoc bundleを直接実行する試験と、Gatekeeperが許可する配布は別である。
  Developer ID署名/公証とTCC consentの継続性は今回未確認。
- CUAでDock取得がtimeoutしたため、Dockの見た目をPASSにはしない。
  NSWorkspaceのidentity/policyは別の証拠として記録する。
- helper/parentは同じbuildを配布する。古いhelperは新しい入力イベント回収を
  行わず、新childは旧短い共有メモリを拒否する。
- 512 bufferのプラグインdeadline missとUR22Cのconfiguration resetは未解決。
- 高負荷/長い遅延で回収窓を超えた場合は、noteをreleaseする側へ倒す。
  全てのプラグイン/デバイスでdeadlineを満たす保証ではない。
- AUが返さない単位やVST3のphysical display文字列を推測しない。
  vendor固有のHz/ms/dB編集UIは別の変換契約が必要。
- handoffのclose-session→spawn/rollback経路は従来のまま。
- vendorのinstall_state/Objective-C警告は、DAW障害と断定して変更しない。
  主観的聴取、native editorの音色操作、別Mac/Windows/Linux実機、長時間soakは未確認。


## 検証資料の参照

解析器の式は[ITU-R BS.1770](https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1770-3-201208-S%21%21PDF-E.pdf)、
[libebur128](https://github.com/jiixyj/libebur128/blob/master/libebur128/ebur128.c)、
[FFmpeg ebur128](https://github.com/FFmpeg/FFmpeg/blob/master/libavfilter/ebur128.c)を参照。
macOS bundle構造・signing処理はTauri CLI 2.11.2のbundlerを確認し、
生成物のcodesignとhelper entitlementを別途実測した。


## PRでのCI互換性修正

PR #16の初回Linux CIで、Rust 1.98のClippyがtrue-peak補間器の
添字ループを指摘した。補間phase/tapの加算順序を保ったiterator形式へ変更。
DSP回帰テスト、既存toolchainのClippy、Rust 1.98のworkspace全target
Clippyは成功。新しいwarningをallowや閾値変更で隠していない。
GitHubの最終結果はPRの最新checksを参照する。

Linux専用分岐で指摘された未使用のAppKit policy no-opと不要なreturnも
修正。macOSのみのpolicy維持処理と非macOSのNone応答は維持している。

### PR CIで追加確認したUI問題

- 既存のブラウザーfixtureに`get_plugin_bus_layouts`の配列応答を追加し、英語タブのアクセシブル名にlocatorを一致させた。長い複合テストは操作別に分割し、assertionと30秒deadlineを維持した。
- StrictModeの実React UIで、AI providerを1回変更すると`set_app_settings`が2回呼ばれることを回帰テストで再現。state updater内の保存副作用を除き、イベントハンドラーから1回だけ保存する。修正後は1回の呼び出しを確認。
- Linux/SwiftShaderのCIでは書き出しと狭幅設定の操作・描画待機で時間切れが残った。Opus読み取りレビューの負荷仮説を検証するため、WebGLタイムライン全体にかかるモーダル背景のblurと、設定footerの二重blurを除去。scrimは維持し、footerは不透明なsurfaceへ変更した。ローカルChromium26件、build、Vitest435件は成功。Linuxの最終結果はPRの最新checksを正とし、Mac成功だけをCI成功扱いしない。
- 次回の失敗を追跡できるよう、CIの既存artifact保存へPlaywrightのtrace/video/screenshot/reportを追加した。
- Linux CI run `36862952627`でブラウザー26件が全成功（2.5分）。変更前run `36860212553`では書き出し・狭幅設定が30秒deadlineで3回とも失敗した。同じLinux/Chromium/SwiftShaderの後続ログでは各検査が約6.9秒・約3.7秒で完了（次のtest開始との差、teardown含む）。native WKWebViewの性能比較は実施していない。
- 続くレイアウト検査は初期dockをMixerと仮定していたが、現行コードの初期dockはClip。検査がMixerを明示的に開き、channel-strip表示を待ってから従来のoverflow測定を行うよう修正。実backend＋Chromiumの`ui_layout_check.sh`はMixer/Device Chainともviolations 0で成功し、終了を確認した。
- Opus最終レビューで、モデル一覧の非同期取得完了時に古いcallbackが一般/Audio設定を巻き戻す回帰リスクを検出。取得中に用語モードを変更する実Reactテストで修正前の巻き戻りを再現し、最新の設定refにAI変更を合成して保存するよう修正。二重保存防止と取得中の設定保持を両方検証し、Chromium27件、build、Vitest435件は成功。
