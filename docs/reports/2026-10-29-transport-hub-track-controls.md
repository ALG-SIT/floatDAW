# 停止時のノート解放・ホーム復帰・トラック操作の検証

## 変更

- VST3 sandboxの停止epochで音声ブロックを破棄しても、未配送のNoteOffとsustain解除を失わないようイベントの配送位置を別に保持する。WindowsのMassive Xで報告と同じ持続音を再現した。state load/resetの割込み時は古い保持音の解放を新しい音より先に積む。
- Stopのepochを観測した後、PDCエラーやグラフ採用待ちでRT callbackを早期終了しても、ノート解放要求を次の描画可能なcallbackまで保持する。停止中のlive MIDI、試聴と余韻の描画は維持する。
- ホーム復帰先のwindow表示要求とWebViewのHub状態取得を確認してから、旧アプリを終了する。ready通知とcommit通知を分け、commit前はプロジェクト選択・テンプレート作成を拒否する。後継の早期終了・準備timeoutでは後継を停止・回収してsession lockを復元する。
- トラックの6点ハンドルとコンテキストメニュー起動ボタンを削除する。ヘッダーの操作部品以外をドラッグして並べ替える。右クリック、ContextMenu／Shift+F10でメニュー、Alt+上下で並べ替えを行える。

CommandBusによるトラック並べ替え・削除、破壊的操作の承認、保存schemaは変更しない。RT callbackのPDC早期return対策はRT所有のboolだけを追加する。VST3の配送位置も別に保持するが、新しいRTの割り当て・ロック・I/Oは追加しない。

## 再現と範囲

音声回帰テスト `stop_release_survives_pdc_failure_early_return` は、sustain付き長音の再生中にPDC容量エラーを注入し、その間にStop→Playを行う。note chaseを無効にして、復旧後に保持音が収束することを検査する。修正前は音が残って失敗し、修正後は成功した。

Windowsで報告された「ホームへ戻るとアプリが終了する」現象そのものは、分離した空プロジェクトでは再現していない。変更前の開発ビルドとインストール済みビルドのNullBackend条件、およびインストール済みビルドの通常音声条件で、File → Back to Project Hubから後継のWelcome画面が表示された。今回のホーム変更は、spawn成功だけで旧アプリを終了する既存の耐障害性不足への改善であり、元の報告の原因特定とは区別する。

検証はWindows、Bun 1.4.4、Rust 1.97.0で行う。個人の設定・制作プロジェクトと既存の実行プロセスは使わず、`FLOAT_CONFIG_DIR`と検証プロジェクトはignoredの`tmp/transport-hub-check/`に隔離する。製品のe2e featureは使用しない。

## 検証記録

- `bun install --frozen-lockfile`、`bun run build`、`bun run test`: 成功（Vitest 1,188件、Node 24件）。Windows上でmacOS用helperのパスを検査する既存テスト2件は、期待値をホストのpath形式へ正規化した。
- `FLOAT_UI_TEST_PORT=1436 bun run test:ui -- playwright/usability-ui.spec.ts playwright/track-selection.spec.ts playwright/theme-controls.spec.ts playwright/workspace-followup.spec.ts`: Chromium 34件成功。ドラッグ、キャンセル、選択、ダブルクリック改名、右クリックを検査。
- `cargo clippy -p float-engine --all-targets -- -D warnings`: 成功。
- `cargo clippy --workspace --all-targets -j 2 -- -D warnings`: 成功。
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`: 1件成功。
- `cargo test -p float-engine --lib stop_release_survives_pdc_failure_early_return`: 成功。修正前はFAILを確認。
- `cargo test -p float-engine --test playback_phase0 stopping_releases_timeline_notes_but_keeps_stopped_audition_available -- --exact`: 成功（停止後試聴と無割当を含む）。
- `cargo test -p float-desktop --lib hub_handoff::tests`: 6件成功。`cargo test -p float-desktop --lib hub_frontend_readiness_gates_project_selection_and_template_writes`: 1件成功。`cargo test -p float-desktop --test startup_contract`: 15件成功。
- `cargo build -p float-desktop --bin float-desktop -j 2`: 成功。更新後の実行ファイルで以下のWindows操作を確認した。

### workspaceテストの準備条件

最初の `cargo test --workspace -j 2` はengine unitで53件失敗した。self-CLAP fixtureの不足を解消すると35件、`FLOAT_PLUGIN_HOST`で同じcheckoutの補助ホストを指定するとcontext-gain 3件が成功した。残るcapture関連15件はホスト再ビルドだけでは解消せず、watchdogの証跡出力先を短い一時パスに変えると成功した。同じ実行ファイルでcapture-control 7/7、async capture 42/42を確認した。

既定の深い証跡パスでは一時blobのパスが約278文字になるため、Windowsの長いパスの影響と推定する。ただし失敗した保存処理の正確なOSエラーは未取得であり、原因を断定しない。製品の保存処理やテストの期待値は変更していない。

再実行はself-CLAP fixtureとsandbox hostをビルドしたうえで、`FLOAT_SELF_CLAP_PATH`、`FLOAT_PLUGIN_HOST`、短い`FLOAT_CAPTURE_WATCHDOG_EVIDENCE_BASE`を指定し、CIと同じ直列の `cargo test --workspace -j 2 -- --test-threads=1` を使う。コマンドは[Windowsビルド手順](../windows_build.md#ローカルのworkspaceテスト)にも追記した。

## 更新後のWindows実ウィンドウ確認

`target/debug/float-desktop.exe --project tmp/transport-hub-check/final/FinalCheck.floatproj --new-project --no-audio --automation --automation-http-port 0` を、隔離したconfigと `FLOAT_MUSIC_MAKING_ENGINE=1` で起動した。このCLI起動では互換ディレクトリ形式のプロジェクトを使用した。Bun 1.4.4のViteを1420で使い、操作はcomputer-useスキルのWindows APIから行った。

1. `floatctl --project <同上> add-track Alpha` と `add-track Beta` で、Master、Alpha、Betaの3トラック、revision 2になった。
2. 実際のAlphaヘッダーの名前部分をBetaへドラッグ。画面と `floatctl ... state` の双方でMaster、Beta、Alphaの順になり、revision 3になった。6点ハンドルとメニューボタンは表示されず、右クリックでRename／Change color／Duplicate／Deleteのメニューを表示できた。
3. `floatctl ... save_project '{}'` が3を返した。File → Back to Project Hubで後継のWelcome画面が表示され、RecentからFinalCheckを再度開くと並べ替えた順序が維持されていた。引き継ぎ用の一時ディレクトリは残らなかった。
4. 開発用Viteを停止し、同じメニューで復帰を開始した。UI準備ができない検証用の子プロセスだけを終了させると、旧アプリが残り、`Hub exited before readiness ... Session lock was restored.` のエラーダイアログを表示した。
5. Viteを再起動してエラーを閉じた後、BetaのMute操作が成功しUnsavedへ変化、Ctrl+SでSavedへ戻った。通常の閉じる操作で検証アプリと開発用の待機プロセスを終了した。保存したproject.jsonもMaster、Beta、Alphaの順、Betaのmute=true、revision 4であることを確認した。既存のインストール済みプロセスは変更していない。

UIスクリーンショットはローカル生成物 `artifacts/theme-controls/track-menu.png`。機械ログは `tmp/transport-hub-check/`。更新後のインストーラー作成・導入とmacOS実機、外部プラグイン全製品は未検証。ユーザーのインストール済みアプリと既存プロジェクトは更新していない。

## Windows VST3の持続音: 原因と実プラグイン検証

最初のPDC回帰修正とは別に、VST3 workerが停止epochを観測すると、NoteOffをcollectする前に音声ブロックをabortし、component再起動時に入力をretireしていた。親のノート台帳はqueueへの受付時点で解放済みと扱うため、この通知は再送されない。Massive Xはcomponentのdeactivate/reactivateを経ても音を保持し、この欠落によって停止後も音が持続した。VST3共通経路の修正であり、macOSで同じプラグイン形式・音色を使った比較は行っていない。

Windows上の実際のVST3 DLLを、SDK有効の `float-plugin-host.exe` で処理した。テスト用config/work/projectは `%TEMP%/float-stop-pr54/` に隔離し、`floatctl launch --project <project> --no-audio --http-port 0` で48 kHz、256 framesのNullBackendを使う。実プラグイン処理後のmaster出力をcaptureしており、WASAPI/DACの聴感確認ではない。

Massive X (`vst3:4E54535624696D486173736976652078`) にC4・velocity 110・64 quarterの長音とCC64=127を与え、自然なnote endより前に停止した。保存した `project.json` のSHA-256は修正前後とも `B59F13A52D36F69D8A9B00C0EB142AE8AE44389A3C0DD8E37AE8A31DE6CA5DDD`。旧hostと修正hostだけを入れ替え、seek 0、停止中1秒capture、play、3秒capture、stop、10秒captureの順で実行した。両方ともstop結果は `playing=false, position_sample=151040`。

| 出力のRMS（linear amplitude） | 修正前 | 修正後 |
| --- | ---: | ---: |
| 再生中3秒 | 0.0818121 | 0.0863203 |
| 停止後0–10秒全体 | 0.0947171 | 0.0177096 |
| 停止後9–10秒 | 0.107492 | 0.0000647691 |

修正前は停止後も減衰せず持続し、修正後はrelease tailを保って減衰した。修正後の続く10–13秒はRMS 0.0000196952。各captureのdropped_samplesとnon_finiteは0。プラグインの内部状態による波形差があるため、bit-exact比較ではない。初期化・切替時のplugin underrunカウンターはSDK音源10、Massive X 6であり、全期間のunderrunゼロを主張しない。

state load/reset割込みへの追加補強を含む最終版も同じ保存プロジェクトで再実行した（stop position=148992）。再生中RMS 0.0996266、停止後9–10秒0.0000936727、12–13秒0.0000127324へ減衰し、dropped_samples=0、non_finite=0。SDKのNote Expression Synth (`vst3:D15CE66E3AB8F44A80AA7929AEA6B8A0`) でも再生中RMS 0.119922、停止後3秒のpeak/RMSは0だった。全ての音源が即座に無音になることは要求せず、音色のreleaseを維持する。

手順は `floatctl ... seek 0`、`capture <prelude.wav> --seconds 1`、`play`、`capture <playing.wav> --seconds 3`、`stop`、`capture <stopped.wav> --seconds 10`。最終版は最後のcaptureを13秒とした。RMSはcaptureの全体統計と、WAVを読み取った1秒ごとのNumPy計算で確認した。生WAV、JSON、hostの比較用コピーはignoredの `tmp/transport-hub-check/` に置き、コミットしない。

回帰テストはVST3がreset後も保持音を残す条件をモデル化し、修正前の失敗と修正後の成功を確認した。input recovery 13件、vst3_epoch 5件、vst3_control_reset 2件、`cargo clippy -p float-plugin-sandbox --features vst3-child --all-targets -- -D warnings`、対象fmtが成功した。通常の停止でlive音を保つケース、ring上書き時の明示解放、load/reset割込み時の旧音解放と新音の順序を含む。

## 全体チェックと配布の境界

最初の3修正に対する `cargo test --workspace -j 2 -- --test-threads=1` は、上記fixture・環境変数を用いて成功した（154の結果行で2,449 passed、63 ignored）。追加VST3修正を含む最終版も同じコマンドで終了コード0、154の結果行で2,453 passed、63 ignored、失敗0を確認した。ignoredは成功件数に含めない。Tool APIのデモ生成・各セクションの音声検証を含む69件は1,498.71秒で成功した。最終ログは `tmp/transport-hub-check/workspace-test-final.log`。

追加VST3修正を含めた `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -j 2 -- -D warnings`、Miri `shared_cell_miri_smoke` 1件も成功した。Miriはこの既存gateの範囲であり、VST3実行全体を検査したものではない。ビルド時には既存のWindows linkerの情報出力・LNK4075がwarningとして記録されたが、Clippyの終了コードは0だった。

PR #54のDraft preflightは、GitHubアカウントの支払い失敗または利用上限のためjob開始前に停止した（run `40847476106`、VST3追加後の `40858103687` も同じ理由）。CI gateと最新headのCopilotレビューは未完了で、Draftを維持する。ローカル成功をGitHub Actions成功とは扱わない。
