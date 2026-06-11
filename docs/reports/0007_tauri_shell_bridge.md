# 0007 Tauri Single Webview Shell, MCP Bridge, and DOM UI

Date: 2026-06-11

## Summary

Float DAW Phase 0の常駐本体としてTauri 2 single-webview appを追加した。
Tauri Core processが既存`EngineServiceThread`と共有`ToolApi` semanticsを所有し、
React WebViewとMCP stdio bridgeの編集を同じCommandBusへ集約する。

実装した主経路:

- Tauri 2.11.2 / React 19.2.7 / TypeScript 6.0.3 / Vite 8.0.16
- single main window (`label = "main"`) / single webview
- 左ペイン: transport、track list、import、save、undo/redo
- 右常駐ペイン: pending AI proposal cards、User/AI mixed history
- deny-by-default custom-command ACLとcapability lint
- Core-owned native destructive confirmation
- Unix domain socket resident bridge + standalone fallback
- `ProposeOnly` adopt拒否とtrusted UI adoption

WebGL2 timeline、waveform、clip editing surfaceは0008へ送る。

## Process and Thread Model

```mermaid
flowchart LR
  subgraph Desktop["Tauri Core process"]
    Main["Tauri main thread\nwindow/menu/native dialog"]
    Facade["DesktopFacade\n12 fixed IPC commands"]
    Tool["float-tools::ToolApi\nshared DraftStore"]
    Service["EngineServiceThread\nfloat-audio-service"]
    Audio["AudioHost thread\nCPAL stream owner"]
    Events["UI event pump\n15 Hz transport throttle"]
    Bridge["Unix bridge accept thread\nper-request ProposeOnly ToolApi"]
    Main --> Facade
    Facade --> Service
    Facade --> Tool
    Tool --> Service
    Service --> Audio
    Events --> Service
    Bridge --> Tool
  end

  WebView["single React WebView\nDOM UI only"] -->|"Tauri invoke (untrusted)"| Facade
  Events -->|"float://event"| WebView
  MCP["float-daw --mcp-stdio"] -->|"token + JSON line\nUnix socket"| Bridge
  MCP -. "no resident discovery" .-> Standalone["standalone EngineServiceThread\n(previous mode retained)"]
```

Ownership:

- Tauri Core: `DesktopRuntime`
- project mutation: `EngineServiceThread`内の`CommandBus`のみ
- audio callback: detached `RtProcessor`のみ
- CPAL型: `AudioHost` thread内に閉じ、WebViewへ公開しない
- WebView state: immutable serializable viewのみ
- pending drafts: process-wide `DraftStore`

Shutdown orderはaudio stream、bridge、Tool API/Serviceの順である。
`EngineServiceThread::Drop`も最終Service shutdown/joinを行う。

## Startup and Load Decisions

起動時は次の順でproject directoryを得る。

1. `--project PATH`
2. 未指定時はRust側native folder dialog

`plan_project_open`を追加し、Service構築前にload decisionを分離した。

- `CreateNew`: 新規projectをatomic saveして開始
- `LoadCurrent`: current manifest/projectを開始
- `LoadBackup`: current不採用理由をnative warning dialogへ表示し、明示承認後だけ開始
- `EnterRecovery`: recovery理由をnative error dialogとUI向け文字列で表示し、Phase 0では起動を中止

backup/recoveryをsilent selectionしない。

## Thin Facade and ACL

`invoke_handler`登録は次の12 commandに固定した。

| Tauri command | ACL permission | Role |
|---|---|---|
| `apply_batch` | `allow-apply-batch` | safe User batchを既存pipelineへ渡す |
| `query_state` | `allow-query-state` | immutable UI view |
| `subscribe_events` | `allow-subscribe-events` | event名と15 Hz契約 |
| `import_media` | `allow-import-media` | Rust native WAV picker + import |
| `save_project` | `allow-save-project` | atomic save |
| `transport_control` | `allow-transport-control` | play/stop/seek |
| `list_drafts` | `allow-list-drafts` | process-wide pending drafts |
| `adopt_draft` | `allow-adopt-draft` | trusted UI adoption |
| `reject_draft` | `allow-reject-draft` | trusted UI rejection |
| `undo` | `allow-undo` | compiled snapshot undo |
| `redo` | `allow-redo` | compiled snapshot redo |
| `confirm_destructive` | `allow-confirm-destructive` | native confirmation後のdestructive batch |

Capability:

- identifier: `main-editor`
- exact window label: `["main"]`
- globなし
- custom commandごとに1 permission
- built-in event permissionはlisten/unlistenだけ
- JS側dialog plugin permissionなし

`capability_lint.rs`が次を比較する。

1. `generate_handler!`登録名
2. custom permissionの`commands.allow`
3. main capabilityの`allow-*`
4. exact window label

WebView batchは`Batch`としてdeserializeされた後、User actorの
`ApplyContext`で`EngineServiceThread::apply_batch`へ入り、
validate -> dry-run -> diff -> permission -> graph compile -> commitを再実行する。

## UI State and Events

React UIはtimelineを持たないDOM構成である。

- track name / clip count
- gain dB / pan sliders
- mute / solo
- AddTrack / DeleteTrack
- play / stop
- sample position + bar.beat.tick
- WAV import
- User/AI mixed history
- proposal label / diff bullet list / adopt / reject
- save button + Cmd/Ctrl+S

sampleからbar/beat/tickへの変換はRust側で`TempoMap::sample_to_beat`と
`TICKS_PER_QUARTER`を使う。TypeScriptは変換式を持たない。

`float://event`:

- revision change + latest diff summary
- draft list change
- transport position (約15 Hz)
- backend state/event change

UI event pumpはPhase 0のpolling実装である。push-based Service subscriptionは将来候補。

## Import Transaction

`import_media`はRust native file pickerでWAVを選択する。

1. `MediaImportService::import_wav`
2. proxy bufferをServiceへ登録
3. 次の1 Batchをcompile-before-commit
   - `AddMediaAsset`
   - `AddTrack`
   - `AddClip`
4. clip placementは`Absolute 0`
5. extent/source lengthはimported proxy frames

batch失敗時は登録したplayback mediaをrollbackする。

## Undo and Redo

`EngineService`へundo/redoを追加した。

1. Service-owned `CommandBus`をclone
2. candidate cloneでsnapshot move
3. candidate projectをgraph compile
4. 成功後だけService busを置換してpublish

これによりcompile失敗時にcommitted stateだけが先行変更されない。
`EngineSnapshot`はhistory cursorを保持し、UIへ`can_undo/can_redo`を返す。

## Core-Owned Destructive Confirmation

対象:

- direct UI `DeleteTrack` / future `DeleteClip`
- destructive proposal adoption
- destructive undo/redo

方式:

- WebViewは`confirmed: true`を送れない
- `confirm_destructive(batch)`のIPC入力はBatchだけ
- `adopt_draft(draft_id)`のIPC入力はdraft IDだけ
- Rust command handlerが`tauri-plugin-dialog`のnative warning dialogをblocking表示
- dialog結果のboolはRust stack内だけで`DesktopFacade`へ渡る
- Core policyは`ExecuteDestructiveRequiresConfirm` +
  `ApplyContext::with_confirmation`で再検証する

偽造不能性の根拠:

- capabilityでJS dialog pluginを公開していない
- IPC schemaにconfirmation fieldがない
- MCP bridgeは常に`ProposeOnly`
- MCP `adopt_draft`はdestructive/safeを問わずdefault connectionでは拒否
- native dialogを通らない`apply_batch`はdestructive batchを拒否

## Resident MCP Bridge

### Discovery

project directory:

```text
<project>/.floatdaw/bridge.json
```

内容:

```json
{
  "socket_path": "/private/.../float-daw-<launch-uuid>.sock",
  "token": "<launch-uuid>",
  "pid": 12345
}
```

Phase 0 security:

- discovery file mode `0600` (Unix)
- socket名はlaunch UUID
- bearer tokenもlaunch UUIDで毎desktop launchにrotate
- requestごとにtokenとMCP session IDを送る
- bridge server側permissionは固定`ProposeOnly`
- discovery時にsocket connect probeを行い、stale endpointならstandaloneへfallback
- normal shutdownでdiscovery fileとsocketを削除

`float-daw --mcp-stdio --project PATH`:

1. resident discovery成功 -> `BridgeClient`をMCP backendとして使用
2. discoveryなし/接続不可 -> 従来のstandalone project open

MCP adapterは`ToolApiBackend` trait上に薄く置き、local `ToolApi`と
`BridgeClient`でtool semanticsを分岐させない。

### Phase 2 Hardening

- OS peer credential検証
- connectionごとのUI grantと短命token
- tokenを平文project directoryへ置かないsecret storage
- lock ownership/PID/start-time照合
- stale discoveryのatomic cleanup
- socket directory permissionの明示
- audit logへconnect/disconnect/grant記録
- token replay防止
- Windows named pipe ACL

Windowsはcfg skeletonのみで、Phase 0 resident bridgeは起動しない。
desktop自体は動作し、stdio launcherはstandaloneへfallbackする。

## Permission Model ADR

ADR:

- `docs/adr/0004-draft-adoption-is-a-trusted-ui-action.md`

決定:

- `ProposeOnly`: propose可、adopt不可
- refusal hint: UI adoptionを待つ
- `ExecuteSafe`: own safe draft adopt可
- destructive adopt: trusted UI native confirmation経由のみ
- trusted UI adoption後のHistory actorはproposal ownerのAI sessionを保持

更新テスト:

- ProposeOnly safe adopt拒否
- ExecuteSafe safe adopt成功
- MCP stdio structured `permission_denied` + hint
- bridge propose -> façade adopt -> MCP get_historyのAI actor

## Core/Engine/Persist Changes

必要最小限の変更:

`float-engine`:

- `EngineSnapshot`へhistory cursor / can_undo / can_redo
- compile-before-switch undo/redo
- imported media + caller-built Batchのatomic Service request
- final Drop shutdown/join

`float-tools`:

- process-wide `DraftStore`
- trusted UI adopt/reject API
- local/bridge共通`ToolApiBackend`
- Unix bridge server/client/discovery
- explicit project open plan
- ProposeOnly adopt拒否

変更なし:

- `float-core` model/command semantics
- `float-persist` save/load rules
- RT processor API

unsafe:

- 追加なし
- workspace `unsafe_code = forbid`を維持

## Frontend Dependencies

Runtime:

| Package | Version |
|---|---:|
| `@tauri-apps/api` | 2.11.0 |
| `react` | 19.2.7 |
| `react-dom` | 19.2.7 |

Development:

| Package | Version |
|---|---:|
| `@tauri-apps/cli` | 2.11.2 |
| `@types/react` | 19.2.17 |
| `@types/react-dom` | 19.2.3 |
| `@vitejs/plugin-react` | 6.0.2 |
| `typescript` | 6.0.3 |
| `vite` | 8.0.16 |
| `vitest` | 4.1.8 |

`npm audit`: 0 vulnerabilities。
本格license policy/checkは設計どおりPhase 1課題。

## Tests

Rust:

- façade invalid batch leaves revision unchanged
- façade valid batch commits through Service
- destructive false confirmation leaves project unchanged
- destructive true confirmation commits
- capability registration/permission/capability exact-match lint
- bridge propose -> list_drafts -> trusted façade adopt -> bridge get_history
- import -> AddMediaAsset/AddTrack/AddClip -> mute -> undo -> transport -> save
- ProposeOnly adopt拒否
- ExecuteSafe safe adopt
- existing workspace regression

TypeScript:

- reducer draft event
- reducer transport event
- project state is not replaced by runtime-only events

Results:

```text
cargo test --workspace --locked
  70 passed, 0 failed, 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed

npm ci
  95 packages audited, 0 vulnerabilities

npm run build
  passed
  JS 199.24 kB (gzip 62.65 kB)
  CSS 3.77 kB (gzip 1.34 kB)

npm test
  1 passed

npm run tauri -- build --debug --bundles app
  passed
  target/debug/bundle/macos/Float DAW.app
```

## Manual Verification

### Procedure

```text
1. npm run tauri -- build --debug --bundles app
2. open -na target/debug/bundle/macos/Float DAW.app --args --project <PATH>
3. Import WAV
4. Play -> gain/mute -> Undo -> Save
5. Another terminal:
   target/debug/float-daw --mcp-stdio --project <PATH>
6. propose AddTrack/AddClip
7. UI proposal card Adopt
8. MCP get_history
9. UI DeleteTrack -> native confirmation reject/approve
```

### Executed Results

GUI confirmed:

- macOS app bundle起動
- `tauri://localhost` single webview
- exact `/tmp/float-daw-0007-manual.floatproj`表示
- left editor / right AI panel固定レイアウト
- transport, track area, save/import, history, proposal card controls
- audio device unavailable時に`TRANSPORT_ONLY`を明示
- separate stdio launcherが`mode=resident-desktop-bridge permission=ProposeOnly`を表示
- MCP `propose_commands(AddTrack)`後、revision 0のままpending countが0 -> 1へ変化
- proposal label、AI session、`add track` diff、Adopt/Reject buttonsが即時表示

Headless façadeで実行確認:

- WAV import -> track/clip表示相当state
- mute -> undo -> unchanged restoration
- play state
- atomic save
- trusted adopt後にAI actor history
- MCP側get_historyへ同じhistory反映
- destructive rejectで不変、internal confirmed pathで削除

この実行環境で未完のinteractive手順:

- GUI automation backendがdebug bundleへのclickを継続できず、Adopt/Deleteの実button clickは未完
- audio output deviceを開けず、実音声再生は未確認
- native dialogのapprove/reject両button操作は未確認

コード経路とheadless testsは上記3項目を検証するが、release acceptance前に
実ユーザー操作でnative dialogと実音声を再確認する必要がある。

## ADR Candidates

- UI event pumpをpollingからService push subscriptionへ移す時期
- human review decisionをCommand historyと別audit recordに残すか
- draft expiry、上限、connection disconnect後のownership
- discovery token/peer credential modelのPhase 2仕様
- Windows named pipe discovery/ACL
- backup load後の次回save generation normalization

## Unresolved Issues

- Windows resident bridge未実装
- EnterRecoveryは理由表示後に停止し、recovery editorは未実装
- backend hotplug/default-device変更の完全なevent source
- persisted history再読込
- native dialogのmacOS/Windows実操作matrix
- npm license policy automation
- E2E/WebDriverは0008以降

## Next Task Handoff: 0008 WebGL2 Timeline

- current single-webview/right-AI-pane skeletonを維持する
- timeline stateは`query_state`のimmutable track/clip viewから構築する
- sample/beat conversionをTSへ追加しない
- waveform/viewport操作もCommand batchへ変換する
- DeleteClipは既存`confirm_destructive`経路を使う
- revision/draft/transport event契約を再利用する
- WebGL canvas追加後もcustom Tauri commandを増やさない
- first E2Eでimport、clip rendering、DeleteTrack/DeleteClip native dialog、
  bridge proposal adoptionを実操作する
