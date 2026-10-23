# DAW編集機能の実React＋実backend受入（generation 2）

前回の6 REDは、同じcase名のまますべてPASSになった。最終実行は **35 PASS / 0 RED / 3 UNVERIFIED（全38項目）** である。

## 実行条件

- worktree: `/Volumes/FastSSD02/dev/floatAIDAW-worktrees/daw-editing-integration-20261024`
- `AGENTS.md` と `docs/ai/agent_verification_guide.md` に従い、専用project/configを使用した。
- 同worktreeで `cargo build -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins` を実行した。親ゲートのCargo lockを待ち、exit 0を確認した。ログ: `tmp/daw-integration/acceptance/rebuild-generation2.log`。
- 実UIはChromium上のReactを認証付きHTTP bridgeで実headless backendへ接続した。mockとnative WKWebViewを区別する。音声条件は `--no-audio`。
- 主runner: `/Volumes/FastSSD02/dev/floatAIDAW-worktrees/daw-editing-integration-20261024/tmp/daw-integration/acceptance/run-generation2-verified.mjs`。実UIポート1467、承認追加試験1483、mock再実行1468。
- 最終実行コマンド: `REAL_CLAP_PLUGIN_ID=clap:dev.floatdaw.self-eq REAL_CLAP_SCAN_PATH="$PWD/target/debug/libfloat_self_clap.dylib" FLOAT_SELF_CLAP_PATH="$PWD/target/debug/libfloat_self_clap.dylib" node tmp/daw-integration/acceptance/run-generation2-verified.mjs`。
- 主summary: `/Volumes/FastSSD02/dev/floatAIDAW-worktrees/daw-editing-integration-20261024/tmp/daw-integration/acceptance/real-runs/2026-10-23T19-46-01.141Z-7b39cef0/summary.json`
- 主runnerのexitは1。UNVERIFIEDが残るとexit 1を返す設計であり、REDは0である。

## 前回6 REDとの対応

| case | 前回 | 今回 |
| --- | --- | --- |
| `duplicate-ui-menu-real-bridge` | RED | PASS |
| `duplicate-ui-shortcut-real-bridge` | RED | PASS |
| `instrument-replacement-real-helper-retains-fx-state` | RED | PASS |
| `fx-removal-real-helper-retains-fx-state` | RED | PASS |
| `fx-removal-retains-other-instance-state` | RED | PASS |
| `send-delete-selection-history` | RED | PASS |

旧report `docs/reports/2026-10-24-daw-editing-acceptance.md` と旧summaryは履歴として保持した。中間再実行（35 PASS / 0 RED / 3 UNVERIFIED）の後、選択保持・FX automation保持・SEND履歴の実キーボード操作・CLAP vendor blob検証を追加して最終実行した。中間実行も `real-runs/2026-10-23T19-39-53.735Z-39e5014b/summary.json` に保持した。

## 確認した動作

- 複製: menuとprimary shortcutの実React操作、canonical snake_case wire、camelCase alias、同値併記、値の衝突・古いrevision・文字列revisionの拒否、source選択保持。コピーのtrack/clip/instance/stable-slot/automation IDとSENDの再配線、元との独立性、Undo/Redoを確認した。
- FX削除: 実ボタンからdismissとacceptを分け、取消時の送信ゼロと状態不変を確認した。残存FXのUUID・params・state_ref・stable_slot_id、automation、clips、SENDを保持し、1回のUndo/Redoで編集前後を往復した。
- 楽器置換: 設定の実plugin catalogからFloat Drumsを選択した。dismiss時は送信ゼロ、accept時はremove_effect＋insert_effectの1 batchで適用した。残存FX、automation、clips、SEND、非対象track、複数選択を保持し、1回のUndo/Redoで往復した。exported helper経由の旧caseも個別に再実行した。
- SEND削除: 実dialogのdismiss/accept、revisionの1増分、複数選択保持、backend Undo/Redoに加え、実キーボードUndo/Redoも確認した。このSEND履歴のRedoはdestructive_effects=0としてapprove:falseで成功し、追加dialogは表示しなかった。
- 保存・再起動: 保存完了後に自runtimeを終了し、新PIDで再起動した。全tracks/SENDと保存済project JSON、ID、React投影の一致を確認した。
- 再生中: builtin parameter、mixのbackend編集と実UI gain操作を確認した。
- CLAP: 同worktreeの実self-CLAP `dev.floatdaw.self-eq` で、再生中の構造複製拒否と状態/revision不変、停止後の複製成功をfloatctlで確認した。保存したvendor blobをBLAKE3でstate_refと照合し、SHA-256とEQパラメータも記録した。`plugin_health` が空でも合格になる判定に依存せず、実blobを検査した。スキャンのCLAP表示はlegacy `float.eq`/`float.comp` であり、実fixture IDのcatalog発見とは区別する。

## 承認lifecycleの追加実試験

`/Volumes/FastSSD02/dev/floatAIDAW-worktrees/daw-editing-integration-20261024/tmp/daw-integration/acceptance/approval-runs/2026-10-23T19-39-58.854Z/summary.json`: 8項目、{'PASS': 8}、exit 0。別worktreeのrunnerを読み取りコピーし、rootとbinary参照をこのintegration worktreeに変更した。別worktreeのtargetや実行ファイルは使用していない。

明示的なpage dialog decisionを各操作に登録し、batch内容とtarget revisionを検査した。常設の自動acceptは使用していない。
- PASS: React menu duplicate uses canonical RPC args
- PASS: dismiss means zero destructive network writes
- PASS: accept sends original batch despite caller mutation during confirmation
- PASS: undo restores deleted track without approval, redo requires an explicit bounded decision
- PASS: unavailable browser confirmation means zero network writes
- PASS: destructive undo requires a bounded browser decision
- PASS: stale accepted deletion is rejected without replacing its target
- PASS: stale accepted undo is rejected without retry or a new revision

## mock回帰

実backend判定とは別集計とした。既存specと期待値を維持し、generation2専用出力先へ再実行した。
- track-selection: 4項目、{'expected': 4}。
- sends: 6項目、{'expected': 6}。
- コマンド: `apps/desktop/node_modules/.bin/playwright test -c tmp/daw-integration/acceptance/track-generation2.config.ts` と `sends-generation2.config.ts`。

## 画像とレイアウト

1280×800と1920×1200で、SEND dialogのviewport内配置、各controlの非ゼロ寸法と中央hit target、Tab循環、Escape後のtriggerへのfocus復帰を確認した。画像でもdialog内のgain、POST、On、削除、bus作成、追加select、閉じるbuttonに重なりや欠けがないことを確認した。
- `/Volumes/FastSSD02/dev/floatAIDAW-worktrees/daw-editing-integration-20261024/tmp/daw-integration/acceptance/real-runs/2026-10-23T19-46-01.141Z-7b39cef0/actual-ui-1280x800.png`
- `/Volumes/FastSSD02/dev/floatAIDAW-worktrees/daw-editing-integration-20261024/tmp/daw-integration/acceptance/real-runs/2026-10-23T19-46-01.141Z-7b39cef0/actual-ui-1920x1200.png`
- 幾何・hit targetの数値は同runの `layout-1280.json` / `layout-1920.json` に保存した。

## 製品sourceと終了確認

- product対象741ファイルの前後hash: `e63e05f26be8e8defab73671ccc06980fb6b672dc88950c7c3ac833f0e4c7aa2` = `e63e05f26be8e8defab73671ccc06980fb6b672dc88950c7c3ac833f0e4c7aa2`。
- report/tmp等を除く広いsource manifestは1057ファイル、前後hash: `6329727082f71ac3620d82d40d055ffaaf8248af2589271face98caf2f62cb8a` = `6329727082f71ac3620d82d40d055ffaaf8248af2589271face98caf2f62cb8a`。
- 算出方法: path→各file SHA-256の辞書をkey順・compact JSONにし、UTF-8 bytesのSHA-256を取った。対象一覧と比較は `source-before.json` / `source-after.json` / `source-fingerprint-summary.json`。
- 自runtime/floatui daemon/ViteのPIDはすべて終了し、専用projectのautomation discovery撤去を確認した。製品source編集、commit、pushは行っていない。

## 未確認の実機範囲

- native WKWebViewとCLAP native editor window。
- 実audio deviceと実機試聴。
- 実multibus pluginのsidechain portルーティング。mock sidechain成功は実plugin成功へ換算しない。
- CLAPの構造編集policyは実backendのfloatctlで確認した。CLAPに対する実Reactの個別gestureは追加対象外。
- workspace full gatesとCLAP Undo 23 testsは親ゲートで管理し、この受入の件数へ加算しない。

## 全case結果

| case | status |
| --- | --- |
| `backend-launch` | PASS |
| `actual-ui-open` | PASS |
| `send-no-bus-single-undo-redo` | PASS |
| `commands-fixture` | PASS |
| `selection-range-toggle-focus-text` | PASS |
| `bulk-mute-atomic-undo` | PASS |
| `bulk-solo-atomic-undo` | PASS |
| `bulk-effect-selected-role-atomic` | PASS |
| `atomic-rejection-stale-and-invalid` | PASS |
| `duplicate-ui-menu-real-bridge` | PASS |
| `duplicate-ui-shortcut-real-bridge` | PASS |
| `duplicate-backend-copy-identities-independence-undo-redo` | PASS |
| `duplicate-rpc-canonical-aliases-conflicts-stale` | PASS |
| `instrument-insert-focused-only` | PASS |
| `instrument-replacement-real-helper-retains-fx-state` | PASS |
| `fx-removal-real-helper-retains-fx-state` | PASS |
| `fx-removal-retains-other-instance-state` | PASS |
| `instrument-replacement-actual-ui-retention-one-undo` | PASS |
| `send-gain-selection-history` | PASS |
| `send-pre-post-selection-history` | PASS |
| `send-on-off-selection-history` | PASS |
| `send-delete-selection-history` | PASS |
| `send-add-existing-bus-selection-history` | PASS |
| `send-duplicate-reject-selection-history` | PASS |
| `send-delete-explicit-backend-undo-redo` | PASS |
| `send-layout-expanded-1280` | PASS |
| `send-layout-expanded-1920` | PASS |
| `playback-builtin-parameter-and-mix` | PASS |
| `actual-ui-mix-while-playing` | PASS |
| `clap-structural-edit-stop-policy` | PASS |
| `actual-ui-history-keyboard-and-save` | PASS |
| `save-shutdown-reload-content-identities` | PASS |
| `console-errors` | PASS |
| `native-WKWebView` | UNVERIFIED |
| `physical-audio-listening` | UNVERIFIED |
| `multibus-sidechain-ports-real-plugin` | UNVERIFIED |
| `owned-runtime-cleanup` | PASS |
| `product-source-unchanged` | PASS |

## 追加プローブの履歴

追加assertionを導入した `real-runs/2026-10-23T19-42-40.855Z-cb52bff3/summary.json` は33 PASS / 2 RED / 3 UNVERIFIEDとして保持した。2 REDの根拠は以下のとおりである。製品sourceを変更せず、runnerの追加assertionだけを実契約へ合わせて最終再実行した。

- SEND Redoに追加confirmが出るというrunnerの仮定: 実wireはapprove:falseの1回で成功し、diff_summary.destructive_effects=0だった。最終runnerでは実キーボード往復と無承認RPCの内容を検査する。初回SEND削除のdismiss/accept期待値は維持した。
- CLAP state_refをSHA-256と同一視したrunnerの仮定: `crates/float-persist/src/lib.rs` のstore/loadはBLAKE3を使用する。最終runnerでは既存Python blake3で照合し、SHA-256は別欄へ記録する。

## 最終pointer

- `tmp/daw-integration/acceptance/latest-real.json`
- `tmp/daw-integration/acceptance/latest-approval.json`
- `tmp/daw-integration/acceptance/latest-generation2.json`
- `tmp/daw-integration/acceptance/generation2-metrics.json`
