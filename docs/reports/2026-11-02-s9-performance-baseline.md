# S9 検証結果と優先度

## Round 5: VST3 capture rebase 実装（部分検証）

VST3 control dispatcherから同workerへrebaseを転送。workerはepoch barrierで旧publicationを止め、実際に送ったvoice/sustainの明示releaseを無音入力のprocessで適用してから旧Readyをretireし、producer rebaseを許可する。VST3のCC120/123はMIDI mappingなしでは無視されるため、CC送信だけを無音化の根拠にしない。失敗時は認可せずreleaseを再試行可能な状態に戻す。processor resetや共有メモリprotocol変更はない。親の新epoch・fresh receipt・capture tokenの既存フェンスは維持。

SDK有効、同worktree debug helper明示。実Ozone 11 Equalizer: gap後rearmのREDは `error unsupported_command`、修正後GREEN。実Kontakt 8でもnote-on後gap/rearm GREEN。実Ozone parameter入力→処理完了→capture→別helperへload→再captureはblob byte一致（変更前blobとは不一致）。これはhelper単位のstate roundtripで、project save/reloadや実際の音色・parameter値の独立読み出しを証明しない。最初editor_restoreの実験はvendor拒否で失敗し、通常parameter入力で再検証した。7既存engine capture tests PASS（既存blob/override保持を含むがdirty全体の証明ではない）。`cargo fmt --all -- --check`、`cargo clippy -p float-plugin-sandbox --all-targets -- -D warnings`、sandbox lib 218 PASS / 2 ignored（環境未設定の実pluginテストはskip）。real plugin個別実行ログ `rebase-verification.log`, `rebase-state-2.log`、RED `rebase-red.log`、gates `rebase-final-gates.log` は fixtures/logs/s9-verify-perf。

未完了: projectでvendor state変更直後のsave→終了→reload後の最新値確認、およびrebase失敗時の実project blobとdirtyの同時確認。note releaseの実際の音声無音確認も未実施。新コードのsample player／multi-busに対する音声確認、全workspace/フロントエンドゲートも未実施。個人原本未変更。

## Round 4: 保存capture切り分け（未修正）

SDK有効release・reference clone・NullBackendでcapture失敗を再現。`FLOAT_SANDBOX_DIAGNOSTICS=1`時、非RTでinstance・track・pluginと取得拒否段階を記録する診断を追加。`/tmp/s9/floatctl-runtime-1793634113662.log` では7 KontaktとOzone EQの計8件が `rearm_reason=unsupported_command`、tokenを取得できずcapture失敗。保存直後はincomplete=true、dirty=true。既存blob保持の実測はRound 3参照。

コード上、input gap検出後、親は `silence_and_authorize_rebase` を送るがVST3のcontrol dispatcherには同コマンドがなく `error unsupported_command` を返す。VST3 worker側もrebaseをunsupportedとしており、単に失敗を無視してtokenを付与する修正は安全でない。これは観測された失敗経路の原因であり、input gap発生自体の原因は未特定。新規build helper指定では3回成功したが、未発生条件を示すだけで修正の証明ではない。ログにはtrack名とplugin pathが含まれるため共有時は注意。

`cargo fmt --all -- --check`、`cargo clippy -p float-engine --all-targets -- -D warnings` PASS。`cargo test -p float-engine capture_control_acceptance_tests -- --test-threads=1` は最初helper未指定で7件失敗（fixture開始前）。同一worktreeのhelperをbuildし `FLOAT_PLUGIN_HOST` に指定して再実行、7件PASS。既存テストでありVST3 gap修正・vendor state変更→save→reloadを証明しない。安全なVST3 rebase実装、失敗時既存blobとdirtyを含む実sandbox回帰、最新vendor変更の再起動後検証は未実施。

## P1候補: AI制作操作が不完全な保存を成功扱いする
`apps/desktop/src-tauri/src/agent_music_operations/mod.rs:341` は `save_project_result().is_ok()` だけで `outcome: committed` を返す。`EngineSaveResult` はプラグイン状態の incomplete/deferred を別途返すため、不完全な保存を正常完了と区別できない。実プロジェクトでは `save_project` が revision 103 を返した一方、直後の `query_state` は `plugin_state_capture_incomplete=true`、`has_unsaved_changes=true`（2回）。未利用プラグイン8、利用可能11。AI制作操作自体を通した再現は未実施で、コードから到達可能性を確認した候補。保存結果の不完全・延期を操作結果に伝え、回帰テストを追加する必要がある。通常UIには不完全状態を示す表示がある。

## P1候補: NullBackendで受け入れ録音の長さ不足
`scripts/agent_accept.sh --bin-dir target/release ...` は2回とも失敗し、1秒のcaptureは35328、32000 frames（必要40000以上）。最初はdegrade matrixと並走、2回目は並走なし。ただし同一ホスト上の他ワークツリーの負荷を排除できない。peakやdroppedの生値は `accept*/capture.json` に記録。原因未特定、実デバイスでは未確認。閾値を緩和せず、CPU負荷とcallback timingを隔離して再測定する。

## P2: 直後の再起動でsession lockが解放前
referenceのshutdown応答直後の再起動は `acquire session lock ... operation would block` で失敗。8秒待つと再起動できた。shutdownは非同期応答であり、現時点では仕様か不具合か未判定。ログは `reference.log`。

## 負荷実測（baseline、release、NullBackend、48 kHz / 256 frames）
`measure_host_load.py`、合成MIDIと内蔵音源、5秒、各3回。別ビルドやreference起動が並走したため性能比較用の安定した基準ではない。xrunは測定区間の差分、dropはcapture結果。

| tracks | CPU平均 %（3回） | RSS最大 KiB（3回） | xrun差分 | dropped |
|---|---|---|---|---|
| 8 | 6.8 / 7.8 / 8.2 | 61072 / 60592 / 59216 | 0 / 0 / 13 | 0 / 0 / 0 |
| 32 | 30.8 / 29.7 / 30.4 | 109632 / 104064 / 96336 | 43 / 1 / 0 | 0 / 0 / 0 |

原本APFS clone（2.1 GB、17 tracks）open: 8.48 / 4.53 / 30.92秒、save: 0.27 / 0.55 / 0.60秒。プラグイン状態取得不完全のため完全保存の時間ではない。開始時 history.jsonl 138343 bytes、project.json 1720850 bytes。明示的な編集による増加量は未測定。

## ゲートと残り
- release build PASS、frontend build PASS、Vitest 109 files / 1188 tests PASS。
- `plugin_degrade_matrix.sh` 15条件 PASS。
- `agent_accept.sh` FAIL 2回。上記参照。
- `verify_installed_headless.py` はrelease binariesに配布版のLAMEリソースがないため検査開始前に停止。インストール版の結果ではない。
- 実プラグインの正常復元、first-audio latency、64 tracks、音声付き合成プロジェクト、操作別遅延、autosave増幅、WAV/FLAC/MP3書き出しと実時間比、機器使用時のxrun、修正前後比較は未実施。

## Round 2 追補（未完了）

- P1 / S9: 音楽制作APIは保存が `Ok` でもプラグインcaptureが不完全・延期なら `committed_save_failed` を返すよう修正。編集は既に確定しているため再実行ではなく停止後の保存再試行を案内し、失敗instance IDを返す。実runtimeで存在しないVST3を挿入し、`set_track_mix` による再現を確認。RED: 従来 `committed`、GREEN: 1 test PASS。音色preset API等の別経路は未修正。ADR-0095上、失敗instanceは最後のblobを保持し、最新vendor変更は保存保証されない。reference cloneの個別失敗instanceおよびreloadの実測は未実施で、データ保全を保証できない。
- P1 / S9: `agent_accept.sh` は `capture --seconds 1` でwall clock sleep後に停止する。追加試行はload average 26.65で38656 frames、drop 0、FAIL。NullBackendの実時間追従不能を示唆するが、低負荷比較およびmain比較は未実施のため原因確定不可。閾値は変更しない。
- P1 / S9: 64 MIDI tracks、内蔵音源、release、NullBackend、48 kHz/256、5秒、3回。開始時load 28.50 / 30.37 / 34.62、CPU中央値 66.1 / 18.7 / 56.1%、RSS最大 164656 / 179904 / 179984 KiB、xrun差 11 / 151 / 207、capture drop 0、frames 247296 / 71936 / 166144。いずれもtiming gate FAIL、capture signal gate PASS。並列負荷が大きく安定基準とは見なせない。各report.jsonとruntime.logは `_fixtures/logs/s9-verify-perf/load-64-{1,2,3}/`。
- 検証: `cargo fmt --all -- --check` PASS、個別回帰1件 PASS、`cargo clippy -p float-desktop --all-targets -- -D warnings` PASS。runtime 2件一括は長いTMPDIRのUnix socket長制限で2件FAIL、別の回では個別テストPASS。解消再実行未完。Round 1 frontend 109 files / 1188 PASS、build PASS（今回のRust差分前）。
- 未実施: 低負荷/main比較、実referenceの失敗instance・再起動確認、WAV/FLAC/MP3各3回、編集遅延・autosave/history増幅、測定に基づく高速化とbefore/after。担当S9、継続必要。

## Round 3 実測と保全調査（未完了）

release 6cd5616、NullBackend 48kHz/256、`TMPDIR=/tmp/s9`。原本は不変、作業用APFS cloneのみ使用。
保存→終了→再起動→再保存で同じ8 instanceが失敗。全て `plugin_instantiate_failed`、実行ログに `VST3 SDK unavailable: float-vst3 was built without STEINBERG_VST3_SDK_DIR`。getState timeout/size超過ではなく、このビルドのVST3 bridge欠如による起動不能。各状態参照と実blobを原本と再起動後cloneで比較（SHA-256、byte単位）。既存blobは全て保持されたが、pluginはロードできずvendorへの実復元・最新未保存stateは確認不能。

| instance ID | track | plugin | 原本blob SHA-256 | bytes | 再起動後blob |
|---|---|---|---|---:|---|
| 875b3cfc-c333-49e1-8e25-922432e10f0a | Drums | Kontakt 8 VST3 | 084e20731d20fde0d213b10e78e0166b97edf5d8cf332c4793a48f718876becf | 987936 | 一致 |
| 00ee5bde-3f30-45f6-9f43-9068c92e44aa | Piano | Kontakt 8 VST3 | 542aed4831493c91cd8b9ab30d7fbf19c15e31cbc19fa178b0b52997161231c6 | 258669 | 一致 |
| d7e39b28-39c1-4280-a24c-700a3abd3c81 | Nylon Guitar | Kontakt 8 VST3 | 392354f549be394f8e4fc0be902bcc4b4933b2133ad42b2403cd85a7ee20b955 | 44739 | 一致 |
| 7140b514-0a05-44ed-954c-2107b0b34979 | Celesta / Glock | Kontakt 8 VST3 | b9f427027cec996a449f7f20cb31f4b6b328d1c209072666b077f6fb2ef7dabc | 76717 | 一致 |
| 225bbbac-6631-4d08-9a67-232d6550d0ad | Strings | Kontakt 8 VST3 | c0fe92bf3315a2d9403cfd0a1e7afa2ffd905412665d3c28c504e186b2338a1b | 4049800 | 一致 |
| 183b5914-4bcc-4cd2-a11c-b74749af6617 | Solo Violin | Kontakt 8 VST3 | 9562971c55db3c92b1cc7e49ddf3cd93915cbb0f6687876737f8bbc06f121433 | 1893459 | 一致 |
| a0c2bd26-bdc6-4111-bfd6-f4d4fe5dfb42 | Trumpet | Kontakt 8 VST3 | d5b87e7a327d9b37745c7ae7f37ae8841974b497f4669574e42e9f5a7fa718e9 | 268005 | 一致 |
| efbe56f5-232c-4a24-b9d0-5f1ef7b4fb38 | Master | Ozone 11 Equalizer VST3 | 6686e3a7e9fbf3c9319b482adef526ab42500fd3fcfc69eae26ec71afac318b1 | 3639 | 一致 |

- 実測 `agent_call(set_track_mix)` は `committed_save_failed` と8件を返す（revision 105、再起動後106）。初回は旧binaryで誤って`committed`となったため、6cd5616をrelease rebuildして再試行。raw `ref-round3-save-new.json` / `ref-round3-save-reload.json`。
- 32 tracks、17秒のMIDI/synth、release旧binary（本計測に無関係なAPI修正前）、WAV 5.258/4.934/4.824秒（3.23/3.45/3.52x）、FLAC 5.006/4.955/5.331秒（3.40/3.43/3.19x）、MP3 5.354/5.865/5.096秒（3.18/2.90/3.34x）。完了eventとartifact確認。保存 0.070/0.089/0.095秒。project.json 262742 bytes。開始load 13.79、ビルド並走あり（厳密な高速化比較には使えない）。raw `round3-bench32.log`。MP3はrelease sidecarで成功、配布物のLAME検証ではない。
- reference 10秒loop、WAV/FLAC/MP3各3回は全て `export_plugins_unavailable`、0 frames/成果物なし。数値を成功レンダ時間にしない。save 0.131/0.211/0.366秒はcapture不完全。開始load 31.79、main build並走。raw `round3-bench-ref.log`。
- 編集（floatctlのプロセス起動含むwall time、各3回、ms）: 32-track notes100 87.0/22.8/46.5、move 58.5/65.4/31.6、param 40.9/61.9/94.6、undo 22.3/12.2/13.6、redo 21.1/19.4/24.4。reference notes100 314.2/243.9/276.6、move 214.1/281.5/275.5、param 70.0/25.3/21.3、undo 274.0/278.8/240.5、redo 263.4/223.5/189.8。履歴追加は32-track notes/move/param 144/143/151 bytes、reference 145/144/152 bytes、undo/redoは0（各操作150ms待機後の観測、非同期書込みの厳密な確定保証なし）。reference project.json 1720850 bytes。raw `round3-edits32.log`, `round3-edits-ref.log`。autosave時間未測定。
- `agent_accept.sh` 再実行、開始load 8.66、32512 framesでFAIL、閾値40000は変更なし。main 375c606と本branchで同スクリプト・floatctl・NullBackend・runtimeの該当コード差分なし（比較のみ、main runtime実行とは別）。NullBackendは4ブロック以上遅延するとbacklogを捨ててresync、captureはwall時間sleep。負荷やスケジュール遅延が影響し得るが当該runのxrun未計測のため原因確定不可。
- 測定根拠のある高速化・before/afterは未実施。referenceをSDK有効ビルドで再現してvendor復元検証、autosave計測、速度改善とゲートが残る。

- main 375c606を内部ディスクの一時worktreeに独立release buildし`agent_accept.sh`を2回実行。1回目PASS（48128 frames、peak 0.5、drop 0、開始load記録なし）、2回目開始load 13.16でFAIL（39936 frames）。mainにも再現する不安定なタイミング問題で、本branch固有とは言えない。測定中SDK build並走。`main-build.log`, `main-accept*.log`。
- SDKはcanonical checkoutの`external/vst3sdk`で発見（read-only参照）。初期のS9実行binaryはSDK未設定stub。SDK有効release rebuild PASS（scanner capabilities `vst3_sdk_bridge=true`）。

### SDK有効ビルド追試（重要）
- SDK有効時の1回目は5件（Drums/Piano/Celesta/Solo Violin/Master）、再起動後は8件全てがcapture失敗。全件healthは`available`で、stubのinstantiate failureとは別問題。前段の失敗は途中の保存で直ったり変動するため、timeout・サイズ・getState errorのどれかは特定できていない。失敗結果は理由を持たず、実装上はguard/pending/worker/getState/保存処理等の複数経路があり、断定不可。`ref-sdk-save*.json`、runtime log `/tmp/s9/floatctl-runtime-1793632356597.log`。
- 診断有効の別起動では全capture成功（revision 110）、19件の`save_state`完了は全てresult=ok、該当の生ログ `/tmp/s9/floatctl-runtime-1793632574298.log`。7 Kontaktの旧blob hashは新blob hashに変化（長さの変化は数bytes）、Ozoneは同一。再起動後の次の保存は再びincomplete、その後の8 VST3 state_refは直前の成功保存と一致。既存blob保持の証拠であり、vendorの実際の音色復元やhash変化が無損失かを意味しない。最新vendor変更の喪失リスクは未解決、実機preset/音声またはvendor state semanticsで確認必要。
- SDK有効reference、10秒loop、48kHz/24bit、3回（初回load 11.86、VST/AU混在、初回cold、null backend）: WAV 29.289/19.147/8.720秒 = 0.34/0.52/1.15x、FLAC 7.320/7.384/7.177秒 = 1.37/1.35/1.39x、MP3 7.039/6.852/7.042秒 = 1.42/1.46/1.42x。全9回terminal eventはdurable artifactあり、degraded false、warnings空。WAV各runのhashは異なりbit-exactとは主張できない。`round3-bench-ref-sdk.log`。

- SDK有効S9 releaseのagent_acceptも開始load 11.59、36608 framesでFAIL（`agent-accept-sdk.log`）。mainのPASS/FAILと併記し、原因確定とはしない。
