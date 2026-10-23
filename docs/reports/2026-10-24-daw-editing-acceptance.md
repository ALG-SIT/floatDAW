# DAW編集統合の受入結果（2026-10-24）

## 判定

統合sourceを変更せず、実headless backendと実React UIで受入を実行した。最終runは **26 PASS / 6 RED / 4 UNVERIFIED**、runner exit 1である。既存Playwrightはtrack 4件、SEND 6件がすべて成功した。mockの結果は実backend受入と分けて集計している。

実backendで、複数選択、一括mute/solo/FX挿入、focused MIDI trackだけへの楽器挿入、SEND作成・gain・pre/post・on/off・既存bus追加、Undo/Redo、保存・再起動が成功した。REDは、複製のHTTP引数契約、破壊的操作のHTTP承認、既知の残存FX状態リセットの3種類である。

## 環境と隔離

- worktree: `/Volumes/FastSSD02/dev/floatAIDAW-worktrees/daw-editing-integration-20261024`
- 最終run: `tmp/daw-integration/acceptance/real-runs/2026-10-23T18-58-43.695Z-ef595b43`。以下では`<run>`と表記する。
- 設定: `FLOAT_CONFIG_DIR=<run>/config`、project: `<run>/project`。実プロジェクト・個人設定は使用していない。
- 同worktreeの`target/debug/floatctl`、`float-desktop`、plugin helperを使用した。別target/別worktree binaryの流用0回、Workerからのcargo起動0回。
- 実行は通常SSHの`zsh -lic`。Codex `workspace-write`は検証ハーネス作成に使用した。
- UI port1467はbindで空きを確認し、floatuiが起動したViteにheadless Chromiumから接続した。GUI windowは表示していない。
- `AGENTS.md`と`docs/ai/agent_verification_guide.md`を適用した。製品コード・Git index・Vaultへの書込み、commit/pushは行っていない。
- Null backend: 48,000 Hz、256 frames。実デバイス音声とnative WKWebViewは別項目である。

## 実行コマンドとstatus

worktree rootから実行した。個別RPC/floatuiの引数、exit、signal、timeout、所要時間は`<run>/command-*.json`に保存した。認証tokenはログへ出力する前に除去している。

```sh
node tmp/daw-integration/acceptance/run-real.mjs
# exit 1: 26 PASS / 6 RED / 4 UNVERIFIED

node apps/desktop/node_modules/@playwright/test/cli.js test \
  --config tmp/daw-integration/acceptance/track.config.ts
# exit 0: 4 passed (10.4s)
node apps/desktop/node_modules/@playwright/test/cli.js test \
  --config tmp/daw-integration/acceptance/sends.config.ts
# exit 0: 6 passed (22.8s)
```

実backend runnerは次を専用環境で実行し、実UIにmock/IPC置換を設定していない。

```sh
FLOAT_CONFIG_DIR=<run>/config FLOAT_DESKTOP_BIN=<root>/target/debug/float-desktop \
  target/debug/floatctl launch --project <run>/project --new-project --no-audio --http-port 0
node apps/desktop/scripts/floatui.mjs --project <run>/project --port 1467 open
node apps/desktop/scripts/floatui.mjs --project <run>/project --port 1467 snapshot
node apps/desktop/scripts/floatui.mjs --project <run>/project --port 1467 console
# 各編集: floatctl query_state / apply_batch / duplicate_tracks / undo / redo / save_project
# 終了: floatui close / floatctl shutdown
```

SEND mock原本は指定されたSEND worktreeから読み取り専用でコピーし、import・cwd・port・画像出力先をintegrationへ変更した。元Workerのファイルは変更していない。

## 実測内容

- Commands fixture: MIDI/audio/bus tracks、`builtin:float.synth`、`builtin:float.chorus`、MIDI clip/notes、track/plugin automation、send。
- 元Synth cutoff=2345、Chorus mix=0.37。複製のparams/state_ref/enabledを比較した。builtinのstate_refはnullであり、外部pluginのopaque blob保存とは分ける。
- backend複製: revision 12→13、tracks 5→7。MIDI sourceとbusを同時複製し、sendの両端を新trackへ再接続した。
- 新しいtrack/instance/stable-slot/clip/automation-lane IDと、元IDとの非重複を検査した。実Note schemaはUUIDを持たないため、noteは内容一致と独立編集で検証した。
- 複製先だけのFX param・名前・note編集で元trackは不変。編集Undo後、複製をさらにUndo 1回で戻し、Redoで同内容を復元した。
- SEND busなしの作成はbusとsendを一つのrevisionで追加し、Undo 1回で両方を除去、Redoで復元した。
- actual UIでSEND gain 0→-0.5、POST→PRE→POST、On→Off→Onを操作した。Undo/Redoと複数選択維持を確認した。既存bus追加、重複route拒否も成功した。
- SEND UI削除はRED。明示承認したbackend削除は単一revision・Undo/Redoが成功した。
- builtin parameter/mixはplay中も変更できた。actual UIのtrack gainノブもplay中に-0.5 dB変更できた。
- 保存・停止・終了・同project再起動後はrevision=57、tracks=44、sends=11、has_unsaved_changes=false。保存前後のtrack/send内容とproject.json全体が一致した。再起動後floatui snapshotも同revision/IDsと一致した。
- actual UI snapshotとbackend stateのrevision、project path、track IDs、表示名、mute/soloを照合した。
- runtime_metrics: callback median=278292 ns、p99=1326583 ns、worst=7108041 ns、xrun_count=5、capture dropped_samples=0。captureは無効・captured_samples=0である。実音声peak/rms・実デバイス性能の判定は行っていない。

## REDの原因

### 1. duplicateのHTTP引数契約

`App.tsx:2559`は`{trackIds, baseRevision}`をinvokeへ渡す。`remoteBackend.ts`の`convertTopLevelArgs`は全キーをsnake_caseへ変換し、実wireは`{track_ids, base_revision}`となる。一方、`automation.rs:775-776`はcamelCaseを必須とし、実backendはHTTP 200内の構造化errorで`missing param "trackIds"`を返した。

menu/shortcutともtracksは5本のまま（期待7本）である。`duplicate-ui-menu-wire.json`、`duplicate-ui-shortcut-wire.json`に証拠を保存した。同backendへの正しいcamelCase floatctl RPCは成功した。native Tauri IPCの失敗とは断定しない。

### 2. 破壊的操作のHTTP承認

actual UIのSEND削除/FX削除は`confirm_destructive`へbatch/source/base_revisionを送るがapproveを送らない。automation dispatcherはfail-closedとしてapproveを必須とし、`missing param "approve"`を返した。UIに失敗が表示され、操作は適用されなかった。実wireは`actual-ui-wire.json`に保存した。

専用fixtureで`approve:true`を明示したSEND削除は成功し、Undo/Redoも成功した。承認を暗黙にtrueへする製品変更は行っていない。native確認ダイアログとHTTP automationの明示承認を接続する必要がある。

### 3. 残存FXの状態リセット（親の既知blocking）

browser内で実`App.tsx`のexported helperから楽器置換/FX削除Commandを生成し、専用projectへ明示承認して適用した。UI gestureによる成功とは分けて集計した。

`makeInsertOrReplaceInstrumentCommand` / `makeReplaceEffectChainCommand`は`replace_plugin_chain`を発行する。実backendで、残すChorusのidが変わり、paramsは`{"mix":0.37}`から`{}`へ消えた。FXを一つ削除するだけでも、残すSynth/Chorusのidが変わりparamsが空になった。証拠は`retained-fx-replacement.json`、`retained-fx-remove-direct.json`である。親の別worktree修正へ委ね、本Workerは製品修正を行っていない。

## 画像とUI確認

- `<run>/actual-ui-1280x800.png`
- `<run>/actual-ui-1920x1200.png`

両画像を開いて確認した。SEND dialogは幅520 px、1280ではx=380、1920ではx=700である。gain/POST/On/deleteが内幅に配置され、viewport外への切れや重なりは見られなかった。各controlの中心hit-test、dialog境界、Tab focus循環、Escape後triggerへのfocus復帰もassertした。

短いbus名の実fixtureであり、長大なplugin port名の実UI検証とは分ける。英語/日本語の長いラベルとsidechain fixtureは別のmock 6件に含む。actual UI consoleのerror/pageerrorは最終runで0件。HTTP responseには`ui_health_enabled`のunknown-method応答も存在し、描画操作の失敗としては表面化しなかった。通信ログに保存した。

## cleanupとソース凍結

最終run終了後、runtime PID24486、floatui daemon PID24574、Vite PID24541は全てalive=false、専用discoveryも撤去した。`owned-runtime-cleanup`はPASSである。終了対象は専用project/session由来のPIDに限定した。

`<run>/source-comparison.json`はequal=true、changed=[]である。製品sourceは受入前後で一致し、開始時に記録した製品726ファイルも変更なし。作成したファイルは検証用`tmp/daw-integration/acceptance/`と本報告書に限定する。

## 初回試行と未実施

Codex sandbox内の初回Vite/mockはlisten EPERM、起動前probeはbinary未生成で停止した。通常SSHで同じmockを再実行して10件成功し、統合binary生成後に実backendを起動した。初回環境エラーを製品の最終障害として扱っていない。

最初の実backend runにはhidden compact SEND controlを狙うselector、rename中にstrongが消えるselector、WebGL起動flags不足、再起動直後snapshot待機不足があった。ハーネスのみ修正して再実行し、最終runにはこれらの失敗を残していない。履歴ログは保存した。

未実施4項目はCLAP実個体の構造編集play/stop境界、native WKWebView、実機試聴、実multibus plugin portである。親のRust/CLAP opt-in gate結果は別報告で管理し、本Chromium受入の成功件数へ加えていない。CLAP検証用plugin IDの`REAL_CLAP_PLUGIN_ID`オプションは用意したが、本runでは設定していない。

## 成果物

- 再実行: `tmp/daw-integration/acceptance/run-real.mjs`
- 最終run pointer: `tmp/daw-integration/acceptance/latest-real.json`
- 最終machine summary/results: `<run>/summary.json`、`<run>/results.json`
- actual UI wire/console、各state/snapshot、保存project.json、cleanup/hash: 同run配下
- mock: `track-results.json`、`sends-results.json`、`track-host.log`、`sends-host.log`、`host-mock-status.json`

## ケース別結果

| ケース | 結果 |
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
| `duplicate-ui-menu-real-bridge` | RED |
| `duplicate-ui-shortcut-real-bridge` | RED |
| `duplicate-backend-copy-identities-independence-undo-redo` | PASS |
| `instrument-insert-focused-only` | PASS |
| `instrument-replacement-real-helper-retains-fx-state` | RED |
| `fx-removal-real-helper-retains-fx-state` | RED |
| `fx-removal-retains-other-instance-state` | RED |
| `send-gain-selection-history` | PASS |
| `send-pre-post-selection-history` | PASS |
| `send-on-off-selection-history` | PASS |
| `send-delete-selection-history` | RED |
| `send-add-existing-bus-selection-history` | PASS |
| `send-duplicate-reject-selection-history` | PASS |
| `send-delete-explicit-backend-undo-redo` | PASS |
| `send-layout-expanded-1280` | PASS |
| `send-layout-expanded-1920` | PASS |
| `playback-builtin-parameter-and-mix` | PASS |
| `actual-ui-mix-while-playing` | PASS |
| `clap-structural-edit-stop-policy` | UNVERIFIED |
| `actual-ui-history-keyboard-and-save` | PASS |
| `save-shutdown-reload-content-identities` | PASS |
| `console-errors` | PASS |
| `native-WKWebView` | UNVERIFIED |
| `physical-audio-listening` | UNVERIFIED |
| `multibus-sidechain-ports-real-plugin` | UNVERIFIED |
| `owned-runtime-cleanup` | PASS |
| `product-source-unchanged` | PASS |
