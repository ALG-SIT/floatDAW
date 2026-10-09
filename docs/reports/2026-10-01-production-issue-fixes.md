# 楽曲制作で発見した問題の修正・検証（2026-10-01）

## 対象と作業方法

`plugin-song-production-issues`、`acoustic-vendor-production-issues`、`shikisoukan-plugin-production-issues`、`shikisoukan-lifecycle-audit` を読み、現在の実コードで残っていた問題を修正した。元の楽曲・制作レポートは保持した。

生成物、コピーした検証プロジェクト、CLIの全ログは、gitignore対象の `tmp/production-fixes/`、`target/` へ保存した。

独立レビューの時点で、未解決のP0/P1はなかった。計測と実機の結論についても、追加のレビューを行った。発見されたhelper探索のP2も修正し、条件付きでしか実行されなかった探索テストを、再現可能な一時ディレクトリのfixtureに置き換えた。

## 修正した振る舞い

- **ステレオ解析**: 波形を先に平均する処理を廃止した。各チャンネルをK加重し、エネルギーを合算する。400ms/3秒の窓は、完全な窓だけを評価する。トゥルーピークは各チャンネルの4倍補間で算出し、無音とクリップはフレーム単位で判定する。audio-labの隣接差分も、同じチャンネル内だけを比較する。
- **短い遅延から長い音切れへの増幅**: 累積underrunだけでpersistent bypassにする処理を廃止した。heartbeatとprocess failureで異常を判定し、deadline missの件数は別に保持する。
- **遅れたnative workerのnote-off欠落**: 世代付きの入力slotから、最大6 block分を順序どおりに回収する。古い、または上書きされたslotは読まない。回収できない場合は、実際に送ったnote/sustainをreleaseする。256 MIDIイベントの上限でもreleaseを捨てず、次blockの先頭へ持ち越す。parameterは最後の値に統合する。
- **終了処理**: event/autosave workerを停止してjoinし、audio backend、Service、RT/offline graph、preview cacheを解放する。並行shutdownも直列化する。正常終了時だけsession guardを閉じ、失敗を成功として再報告しない。RPC応答は終了要求のacknowledgementであり、完了はprocess/child終了で測る。
- **macOS helper identity**: 独立した `FloatPluginHost.app` を `Contents/Helpers` へ配置する。独自のbundle ID、LSUIElement、vendor library用のentitlementを持たせ、helperの署名後にouter appを署名する。開発時は同じCargo profile、配布時はbundle内のhelperを探索する。
- **packaging/CI**: 生成物への参照を、共通のTauri設定からbundle専用configへ移した。新規checkoutの通常のCargo buildは、生成済みsidecarから独立させた。Windows installerとActionsも `npm run bundle` に揃えた。AU callbackのmacOS専用storageには正しいcfgを付け、非macOSのdead_code warningを解消した。
- **診断履歴**: 古いeventを捨てて最新20件を保持し、起動後のstream errorも残す。
- **parameter表示**: VST3の交換値は0〜1のnormalizedとして表示し、Hz/ms/dBを正規化値へ誤って付けない。AUはnativeのphysical domain/unitを維持する。

解析器の変更が既存の機械学習（ML）へ混入しないよう、`mix-restore-v2` は従来の特徴量式をprivateのlegacy実装で固定した。学習済みモデルの入力契約は維持した。詳細はADR-0093とADR-0094を更新した。

## 独立した解析器照合

同じ48 kHzステレオWAVを、修正後の `float-audio-lab analyze` と FFmpeg `ebur128=peak=true` で測定した。

| テスト用素材 | Float LUFS-I | FFmpeg LUFS-I | Float dBTP | FFmpeg dBTP |
|---|---:|---:|---:|---:|
| デュアルモノのサイン波 | -19.9932 | -20.0 | -19.9995 | -20.0 |
| 逆相のサイン波 | -19.9932 | -20.0 | -19.9995 | -20.0 |
| 以前のfinal-float | -15.9877 | -16.0 | -1.2992 | -1.3 |
| 以前のmix1-float | -13.3240 | -13.3 | -1.2980 | -1.3 |

逆相でも無音扱いにならず、ステレオのラウドネスの約3〜4 LU差を解消した。fs/4（12 kHz）のサイン波のインターサンプルピークは、Float +0.1034 dBTP、FFmpeg +0.6 dBTP だった。補間器の間に約0.50 dBの差があるため、全入力に対するITU適合認証とは扱わない。チャンネル配置が未指定の3ch以上も、BS.1770のマルチチャンネル適合とは扱わない。証拠: `tmp/production-fixes/analysis/`。

## 品質ゲート

| 実行 | 結果 / 証拠 |
|---|---|
| npm ci / npm run build / npm test | 成功。Vitest 435件 + sidecarのNode 6件（frontend-tests-final.log） |
| cargo fmt --all -- --check | 成功（fmt-verified.log） |
| cargo clippy --workspace --all-targets -- -D warnings | 成功（workspace-clippy-verified.log） |
| cargo test --workspace（training_venv導入、直列） | 成功。725件成功 / 失敗0 / ignored 9（workspace-tests-verified.log） |
| Miri shared_cell_miri_smoke | 成功（miri.log） |
| RTアロケーションのゲート | 成功。plugin_bus_buffers_gate 3件 |
| scripts/agent_accept.sh --bin-dir target/debug | 成功。discontinuities 0 |
| scripts/plugin_degrade_matrix.sh --bin-dir target/debug | 成功。全組み合わせ |
| npm run e2e:build && npm run e2e | 成功。実WKWebView 2 spec / 6テスト |
| release build / APPLE_SIGNING_IDENTITY=- npm run bundle | 成功。app + dmg生成 |
| codesign --verify --deep --strict | 成功。outer/helperの両方（codesign-verified.log） |
| spctl --assess --type execute | FAIL。ad-hoc・未公証（gatekeeper-verified.log） |

E2E終了後に、対象のdesktop/hostの残留がないことを確認した。製品releaseにはe2e featureを指定していない。E2E終了時のmock-storeのcleanup warningはログに保持した。GitHubの既存HEAD `48030fe` のActionsはFAILを確認済みである。本レポートの実機検証の時点では、修正後のLinux/Windows/リモートのActionsの成功は未確認である。PRの最新のチェック結果を参照する。

## 実プラグインによる検証

### 初回: native 48 kHz / バッファ512 / 246秒

配布bundle内のmain executableを `--headless --project P` で起動し、`floatctl transport_control/capture_start/state/runtime_metrics/save_project/capture_stop/shutdown` を実行した。プロジェクトはprivateなコピーを使った。検証は `python3 tmp/production-fixes/validate_production.py --desktop-binary "target/release/bundle/macos/Float DAW.app/Contents/MacOS/float-desktop"` で行った。

20トラック、外部ホスト22台がすべて利用可能。sample peak 0.859996、非有限値0、クリップされたサンプル0、capture dropped 0。−55 dBFS・0.3秒の低音量区間は239.3秒以降の終端だけで、曲の途中にはなし。途中のsaveは37.4 ms、22台を維持。shutdown要求から本体の終了まで5.776秒、元の22子プロセスの残留は0。

ただし、サンドボックスのunderrun差分は1813、wall 246.004秒に対してpositionは245.477秒。**deadline/transport gate FAIL**。序盤にはspctl/CUA/NSWorkspaceの検査が含まれる。保存の後にmissが集中したが、保存の経路からRT/子を同期停止する実装は見つからなかった。そのため、原因を保存と断定しない。波形に持続的な無音がないことだけでは、deadlineの成功とは判断しない。証拠: live-report.json、live-continuity.json、live-512.wav。

この試験から、別の計測不具合を発見した。callback timingの保持sample_countが4096で固定になると、CPAL summaryの通知が止まる。単調増加する総数で通知するよう修正し、callback_timing_kindでarrival spacingと処理時間を区別できるようにした。最初の試験のxrun値は、更新が止まっていた可能性を含むため、改善判定の根拠にはしない。

NSWorkspaceでは、22台のhostすべてで name=Float Plugin Host、bundle=com.floatdaw.plugin-host、activationPolicy=Accessory(1)。helperのentitlementは、outer署名の後もdisable-library-validationを保持し、実際のKontakt/Vital/Raum/Ozone/Solidの経路で音声が出た。identity証拠: live-app-identity.json、helper-entitlements.log。

### 計測修正後の再試験

UR22C Streaming/Music、実際の96 kHz / バッファ512、プロジェクト48 kHz。`validate_production.py --label repeat512 --buffer 512 --desktop-binary ...` で実行した。

22台が利用可能、サンドボックスのunderrunは**0**、xrunは**1**、キャプチャの欠落は**0**。途中の持続的な無音、クリップ、非有限値はなし。ピーク 0.859996。saveは40.7 ms。180秒まではtransportの差が10 ms以内だったが、220秒時点以降は約0.56秒遅れた。終了は5.702秒、子プロセスの残留は0。

**plug-in deadline gate PASS / device+transport gate FAIL**。証拠: repeat512/live-report.json、live-continuity.json、live-512.wav。

システムログでは、19:20:04.755に、Yamaha/Steinberg driverの `HandlePlugIn_RequestConfigChange`、`PauseIO`、IO timelineの再anchor、`StopIO` を確認した。19:20:05.395に `StartIO succeeded` を確認した。再試験のPID 29053と、対応するcontext 12611。この間にgraph_swapsは増えていない。約0.56秒の遅れは、このdevice IOの再起動と一致する。ログでは要求元がprivateとして記録されており、誰がconfiguration resetを要求したかは特定していない。DAWの保存が要求元だったとは断定しない。証拠: coreaudio-system.log（37〜99行）。

### 別デバイスによる切り分け

内蔵スピーカーのCPAL streamを指定し、OSのdefault device設定を変えずに、同じ22台・全246秒を再試験した。実際の96 kHz / バッファ512、プロジェクト48 kHz。

22台が利用可能、サンドボックスのunderrunは**64**、xrunは**0**、キャプチャの欠落は**0**。transportの最大の壁時計差は約27 ms、途中のsaveは約40 ms、終了5.540秒、子の残留0。途中の持続的な無音、クリップ、非有限値はなし。ピーク 0.859996。

**device/transport gate PASS / plug-in deadline gate FAIL**。証拠: builtin512/live-report.json、live-continuity.json、live-512.wav。

host workerのidle backoffは、512回のyieldの後に200 µsのsleepとなる。native processor workerに明示的なQoSはなく、起床の遅延と処理時間は分離できていない。睡眠時間・閾値・優先度を根拠なく変更せず、1 block pipelineのdeadlineの限界を残課題として扱う。

同じ内蔵デバイス・楽曲・途中保存で、バッファ1024の全246秒を測定した。22台が利用可能、サンドボックスのunderrunは**0**、xrunは**0**、キャプチャの欠落は**0**。transportの最大の壁時計差は20.4 ms、90秒地点のsaveは40.6 ms、終了5.522秒、子の残留0。サンプルピーク 0.859996、クリップと非有限値は0。239.3秒以降の終端以外に、持続的な無音はない。

**この条件のdeadline/device/transport/cleanupのゲートはPASS**。証拠: builtin1024/live-report.json、live-continuity.json、live-1024.wav。

4回の実行は、デバイス、サンプルレート、バッファ、検証操作の条件が異なるため、単一のbefore/after速度比や、全環境での成功率には換算しない。内蔵1024の実測は、このMac・この楽曲・22台に対する条件付きのPASSである。512バッファやUR22CのIOリセットも解決したという意味ではない。

独立した追加レビューでは、診断event履歴が、push後のtruncate(20)により起動直後の先頭20件だけを保持していたP2も発見された。古いeventを捨てて最新20件を保持するよう修正し、25件目のcallback errorが残る回帰テストを追加した。最終bundleを再ビルドし、同じ22台・内蔵1024で60秒のruntime試験を実施した。underrun/xrun/dropped 0、transport 60.0107秒、終了5.472秒、子の残留0。before/afterのevent履歴はいずれも20件で、内容は更新されている。最後のsummaryは sample_count 4096 / total_measurement_count 6168。リングの容量を超えた後も通知が更新されることを、実ランタイムで確認した。証拠: final-smoke/live-report.json。

全曲の4回の実行は、この診断履歴の修正の前に行われたものである。音声処理の経路は同一である。

`callback_worst_ns` は直近4096測定の窓の最大であり、全区間の最大ではない。長時間のゲートには、累積のxrun/underrunとwall/position、録音波形を併用する。CoreAudioログには、PowerAssertionのon behalf of PID 29053が明記されている。context 12611との対応は、その同時刻のStartIO/StopIOの記録で照合した。

## 残る条件・限界

- ad-hoc bundleを直接実行する試験と、Gatekeeperが許可する配布は別である。Developer ID署名、公証、TCC同意の継続性は今回未確認。
- CUAでDockの取得がtimeoutしたため、Dockの見た目はPASSにしない。NSWorkspaceのidentity/policyは別の証拠として記録する。
- helperとparentは同じbuildを配布する。古いhelperは新しい入力イベントの回収を行わず、新しい子は旧い短い共有メモリを拒否する。
- 512バッファのプラグインdeadline missとUR22Cのconfiguration resetは未解決。
- 高負荷や長い遅延で回収窓を超えた場合は、noteをreleaseする側へ倒す。全てのプラグイン・デバイスでdeadlineを満たす保証ではない。
- AUが返さない単位や、VST3のphysical表示文字列を推測しない。ベンダー固有のHz/ms/dB編集UIは、別の変換契約が必要。
- handoffのclose-session → spawn/rollback経路は従来のまま。
- ベンダーのinstall_state/Objective-C警告は、DAWの障害と断定して変更しない。主観的聴取、native editorの音色操作、別のMac/Windows/Linux実機、長時間soakは未確認。

## 検証資料の参照

解析器の式は、[ITU-R BS.1770](https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1770-3-201208-S%21%21PDF-E.pdf)、[libebur128](https://github.com/jiixyj/libebur128/blob/master/libebur128/ebur128.c)、[FFmpeg ebur128](https://github.com/FFmpeg/FFmpeg/blob/master/libavfilter/ebur128.c) を参照した。macOSのbundle構造と署名処理はTauri CLI 2.11.2のbundlerを確認し、生成物のcodesignとhelperのentitlementは別途実測した。

## PRでのCI互換性修正

PR #16の初回Linux CIで、Rust 1.98のClippyが、true-peak補間器の添字ループを指摘した。補間のphase/tapの加算順序を保ったiterator形式へ変更した。DSPの回帰テスト、既存toolchainのClippy、Rust 1.98でのworkspace全targetのClippyは成功した。新しいwarningをallowや閾値変更で隠していない。GitHubの最終結果は、PRの最新checksを参照する。

Linux専用分岐で指摘された、未使用のAppKit policy no-opと不要なreturnも修正した。macOSのみのpolicy維持処理と、非macOSのNone応答は維持している。

### PR CIで追加確認したUI問題

- 既存のブラウザーfixtureに `get_plugin_bus_layouts` の配列応答を追加し、英語タブのアクセシブル名にlocatorを一致させた。長い複合テストは操作別に分割し、assertionと30秒のdeadlineは維持した。
- StrictModeの実React UIで、AI providerを1回変更すると `set_app_settings` が2回呼ばれることを回帰テストで再現した。state updater内の保存の副作用を除き、イベントハンドラーから1回だけ保存するよう修正した。修正後は1回の呼び出しを確認した。
- Linux/SwiftShaderのCIでは、書き出しと狭幅設定の操作・描画待機で時間切れが残った。独立レビューで出た負荷の仮説を検証するため、WebGLタイムライン全体にかかるモーダル背景のblurと、設定footerの二重blurを除去した。scrimは維持し、footerは不透明なsurfaceへ変更した。ローカルのChromium 26件、build、Vitest 435件は成功。Linuxの最終結果はPRの最新checksを正とし、Macでの成功だけをCI成功扱いしない。
- 次回の失敗を追跡できるよう、CIの既存のartifact保存に、Playwrightのtrace/video/screenshot/reportを追加した。
- Linux CI run `36862952627` では、ブラウザーのテスト26件が全て成功（2.5分）。変更前のrun `36860212553` では、書き出しと狭幅設定が30秒のdeadlineで3回とも失敗していた。同じLinux/Chromium/SwiftShaderの後続ログでは、各検査が約6.9秒・約3.7秒で完了した（次のtest開始との差、teardownを含む）。native WKWebViewの性能比較は実施していない。
- 続くレイアウト検査は、初期dockをMixerと仮定していたが、現行コードの初期dockはClipである。検査がMixerを明示的に開き、channel-stripの表示を待ってから従来のoverflow測定を行うよう修正した。実backendとChromiumの `ui_layout_check.sh` は、MixerとDevice Chainの両方でviolations 0で成功し、終了を確認した。
- 独立した最終レビューで、モデル一覧の非同期取得の完了時に、古いcallbackが一般/Audio設定を巻き戻す回帰リスクを検出した。取得中に用語モードを変える実Reactテストで、修正前の巻き戻りを再現した。最新の設定refにAIの変更を合成して保存するよう修正した。二重保存の防止と取得中の設定保持を両方検証し、Chromium 27件、build、Vitest 435件は成功した。
