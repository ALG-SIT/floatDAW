# 0006 Tool API + MCP stdio Server (Float DAW Phase 0)

Date: 2026-06-11

## Summary

Phase 0のAI操作入口として、`float-tools`に単一のTool API実装と公式Rust MCP
SDKによるstdio adapterを追加した。

- `float-daw --mcp-stdio --project PATH`
- MCP接続単位のAI `session_id`
- 既定権限 `ProposeOnly`
- 起動引数 `--permission execute-safe`
- Available/ProposeOnly Commandだけを公開するJSON Schema
- proposal / safe adopt / reject / execute-safe
- EngineServiceThread経由のcompile-before-commit
- project overview / track detail / mixed User+AI history
- runtime-only play / stop / seek
- commit後のatomic project save
- structured error envelope

Phase 0 stdio serverはEngineServiceThreadを内包するスタンドアロン構成である。
常駐Tauri本体へのbridgeへ分離するのは次タスク以降とする。

## Module Layout

### float-core

- `command.rs`
  - `Batch`, `Command`, command payload全型、`StructuredDiff`のserde実装
  - `Command`の隣接タグJSON envelope
  - `Command`の公開用`JsonSchema`実装
  - Planned CommandをSchemaの`oneOf`から除外
- `clip.rs`, `project.rs`, `time.rs`, `history.rs`
  - Command/Diffに現れる値型の`JsonSchema`
  - `Track`等のstructured diff値に必要なserde
  - `Actor::AI`のJSON名を`ai`へ固定
- `command_bus.rs`
  - `PermissionLevel`のserde/Schema

### float-engine / float-media

- `float-engine/src/service.rs`
  - `EngineSnapshot`
  - Service thread上のsnapshot/history照会
  - compile済みproposal生成
  - expected revision付きapply
- `float-media/src/lib.rs`
  - 保存済みproject proxyを再生メモリへ読む`load_wav_buffer`

CoreのCommandBus所有権はEngineService threadに残した。Tool APIがProjectやCommandBusの
別コピーをmutable stateとして所有することはない。

### float-tools

- `api.rs`: Tool APIの唯一の意味論、権限、draft store、structured error
- `schema.rs`: 公開Command SchemaとCommand種別Schema
- `mcp.rs`: 12 MCP toolsへの薄いadapter
- `project.rs`: LoadDecisionを尊重するstandalone project open/create
- `bin/float-daw.rs`: stdio CLI、CPAL試行、transport-only fallback

## Published Tools

ツール数は固定12。Phase 0では追加ツールを公開しない。

| Tool | Input | Output summary |
|---|---|---|
| `get_project_overview` | `{}` | revision, SR, tempo segments, meter, track summaries, length, recent history |
| `get_track_detail` | `track_id` | track name/data, clips, placement, extent, content, fades, gain, mix |
| `get_history` | `n` | newest-first User/AI entries, label, diff summary, full diff |
| `propose_commands` | `batch` | `draft_id`, base revision, structured diff |
| `execute_commands` | `batch` | revision, history entry ID, structured diff |
| `adopt_draft` | `draft_id` | committed revision/history/diff |
| `reject_draft` | `draft_id` | rejected draft ID |
| `transport_play` | `{}` | playing, position sample |
| `transport_stop` | `{}` | playing, position sample |
| `transport_seek` | `sample` | playing, position sample |
| `get_capabilities` | `{}` | Tool/Command/Project/MCP versions, permission, kinds, availability |
| `get_command_schema` | `kind` | one tagged Command kind's JSON Schema |

全MCP responseは次のstructured envelopeを使う。

```json
{
  "ok": false,
  "result": null,
  "error": {
    "code": "stale_draft",
    "message": "The draft was based on an older project revision.",
    "details": {
      "base_revision": 1,
      "current_revision": 2
    },
    "hint": "Generate a new proposal against the current project revision."
  }
}
```

`NotAvailable`, validation, not-found, permission, confirmation-required,
stale-draft, compile, persistence, internalを区別する。

## MCP SDK Selection

Selected:

- `rmcp 1.7.0`
- `schemars 1.2.1`
- `tokio 1.52.3`

`rmcp`はModel Context Protocolの公式Rust SDKであり、MCP 2025-11-25、server-side
stdio、tool router、structured output、schemars入力Schemaを同じcrateで扱える。
Phase 0のstdioだけをfeature有効化し、HTTP dependency/実装は追加していない。

References:

- <https://github.com/modelcontextprotocol/rust-sdk>
- <https://docs.rs/rmcp/1.7.0/rmcp/>

## Command JSON Envelope

`Command`は隣接タグ形式を採用した。

```json
{
  "label": "Create MIDI clip",
  "commands": [
    {
      "kind": "add_track",
      "payload": {
        "id": "10000000-0000-4000-8000-000000000001",
        "kind": "midi",
        "name": "MIDI Data"
      }
    },
    {
      "kind": "add_clip",
      "payload": {
        "track": "10000000-0000-4000-8000-000000000001",
        "clip": "10000000-0000-4000-8000-000000000002",
        "placement": {
          "type": "musical",
          "start": 0
        },
        "extent": {
          "type": "musical",
          "len": 960000
        },
        "content": {
          "type": "midi",
          "value": {
            "notes": [],
            "local_start": 0,
            "local_len": 960000
          }
        }
      }
    }
  ]
}
```

Command種別は`kind`、payloadは`payload`で明示する。`ClipPlacement`,
`ClipExtent`, `ClipContent`, `DurationValue`等は既存persist Schemaと同じ`type`
tagを維持した。UUIDはpersistと同じ文字列表現、Db/Pan/time wrapperは既存serde
表現を再利用する。

デシリアライザはtyped Planned Commandも受け付けるが、Coreが
`CommandError::NotAvailable { kind, planned_phase }`を返す。Schemaには次の12種だけが
現れる。

```text
add_media_asset
add_track
delete_track
set_track_param
add_clip
move_clip
split_clip
trim_clip
set_fade
set_clip_gain
set_clip_timebase
delete_clip
```

`set_tempo`, MIDI note edit, effect, plugin preset/chain, automationはPlannedとして
Schemaから隠れる。

## Permission and Draft Semantics

- MCP既定: `ProposeOnly`
- opt-in: `--permission execute-safe`
- `propose_commands`: ProposeOnly/ExecuteSafeで利用可能
- `execute_commands`: ExecuteSafeのsafe editだけ利用可能
- `adopt_draft`: ヘッドレス完結要件のためsafe draftはProposeOnly接続でもcommit可能
- AI commit actor: `{"type":"ai","session_id":"..."}`
- actor/session/timestamp/policyはTool APIが生成し、request自然言語から取得しない

全commitは`EngineServiceThread::apply_batch`またはrevision条件付き同一apply経路を通り、
proposalもEngine Service上でdry-runとgraph compileを通す。

### Destructive Phase 0 Rule

`DeleteTrack` / `DeleteClip`はproposalまでは可能だが、次を常に拒否する。

- ExecuteSafeからの`execute_commands`
- `adopt_draft`

`adopt_draft`は`confirmation_required`と
`Use the future trusted Float DAW UI confirmation flow.`を返す。LLMがrequest内で承認済みと
主張しても昇格しない。この暫定措置は`api.rs`のdoc commentにも記載した。

## Prompt Injection Boundary

- track name、history label等のproject由来文字列は専用JSON fieldのdataとしてのみ返す
- tool description、controlled message、hintへproject文字列を連結しない
- permissionはCore `CommandPolicy` / diff impactで判定
- request自然言語はPolicy入力にしない
- AI actorは接続単位session IDで監査可能

Tool resultの`message`と`hint`は実装側固定文であり、untrusted project fieldとは分離した。

## Standalone Project and Audio Behavior

`--project PATH`で以下を行う。

1. project markerがなければ48 kHz / 120 BPM / 4/4の空projectを作成してatomic save
2. 既存projectは`float_persist::load_project`
3. `UseCurrent` / `UseProjectBak`だけを利用
4. `EnterRecovery`はstartup error。silent new projectへ倒さない
5. poolのproject proxyを再読込して初期graphをcompile
6. Tool commit後にatomic save

既定ではCPAL出力を試行する。現在のmacOS確認環境ではdeviceが48 kHz / 2ch固定構成を
受け付けなかったため、stderrへ理由を出しtransport-onlyでstdio servingを継続した。
`--no-audio`はCI/MCP Inspector向けの明示モードである。

## Tests

Added:

- Tool API 10 tests
  - 全12ツールの正常経路
  - Planned `NotAvailable`
  - empty batch validation
  - ProposeOnly direct execute拒否
  - ExecuteSafe safe commit
  - stale draft
  - missing track/draft
  - destructive execute/adopt拒否
  - User/AI mixed history + session ID
  - Command/StructuredDiff serde roundtrip
  - all published schemas + all Planned hidden
- MCP stdio process integration
  - initialize
  - notifications/initialized
  - tools/list (12 tools)
  - get_capabilities
  - propose
  - adopt
  - persisted project verification
- standalone project create then `UseCurrent` load

Workspace result:

```text
cargo test --workspace --locked
  64 passed, 0 failed, 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed

cargo fmt --all -- --check
  passed
```

## Claude Code Manual Procedure

Build:

```bash
cargo build -p float-tools --bin float-daw --locked
```

Register a project-scoped stdio server:

```bash
claude mcp add --scope project float-daw -- \
  /absolute/path/to/floatAIDAW/target/debug/float-daw \
  --mcp-stdio \
  --project /absolute/path/to/MySong.floatproj
```

ExecuteSafeを明示する場合だけ次を追加する。

```text
--permission execute-safe
```

Claudeへ次を依頼する。

```text
Use Float DAW tools only.
1. Call get_capabilities.
2. Call get_project_overview.
3. Propose one batch containing AddTrack and AddClip.
4. Adopt the returned draft.
5. Call get_history and verify the newest actor is ai with session_id.
6. Call transport_play.
```

空projectでAddClipまで確認する場合は、上記JSON sampleのように空MIDI clipを使える。
audio clipはproject poolに既存media/proxyが必要である。

Remove:

```bash
claude mcp remove --scope project float-daw
```

## Manual Result

Claude Code `2.1.170`へ一時`--mcp-config`を渡し、恒久設定を変更せず実施した。
client側に見えたツール一覧:

```text
get_project_overview
get_track_detail
get_history
propose_commands
execute_commands
adopt_draft
reject_draft
transport_play
transport_stop
transport_seek
get_capabilities
get_command_schema
```

Claude Codeが実際に呼んだ6ツール:

```text
get_capabilities
get_project_overview
propose_commands
adopt_draft
get_history
transport_play
```

最終要約:

```json
{
  "tools_used": 6,
  "allowed_command_count": 12,
  "adopted_revision": 1,
  "history_actor_type": "ai",
  "history_has_session_id": true,
  "transport_playing": true
}
```

CPAL smokeでは以下も確認した。

```json
{
  "protocol": "2025-11-25",
  "playing": true,
  "audio_fallback": true
}
```

## Phase 0 Temporary Measures

- stdio serverがEngineServiceThreadを内包。Tauri常駐本体へのbridgeではない
- draftは接続メモリ内。再起動後には残らない
- persisted history.jsonlを再読込しないため、再起動後のTool historyは空
- destructive adopt/executeはtrusted UI不在のため常時拒否
- safe `adopt_draft`はヘッドレス完結のためProposeOnly接続でも実行可能
- CPAL device/project SR negotiationは未実装。失敗時transport-only
- Streamable HTTP、auth token、Origin checkはPhase 2
- tools/list_changedは固定tool setのため未送信
- file import toolは追加していない。audio AddClipは既存project mediaを使う

## ADR Candidates

1. Command JSONは`kind` + `payload`の隣接タグ、domain enumはpersistの`type` tagを維持
2. Schema用Command型を分離し、runtime decoderはPlannedをtyped errorとして受ける
3. Official `rmcp`をMCP transport/modelの唯一のSDKとする
4. MCP tool errorはJSON-RPC errorでなくstructured `ok/result/error` envelopeで返す
5. Tool APIはEngineServiceThread snapshot/propose/revision-checked applyだけを使う
6. safe adoptはProposeOnlyから許可し、destructiveはtrusted UI tokenなしでは拒否する
7. standalone serverはcommit後save failureを`commit_applied=true`で明示する

## Unresolved Issues

- `UseProjectBak`選択後の次回save時にcurrent/bak世代をどう正規化するか
- persisted historyの再読込とrevision以下entryの採用
- MCP経由のmedia importを増やさずに既存asset選択をどう提供するか
- project SRとdevice SRが一致しない場合のresampling/device negotiation
- audio backend eventのMCP/Tauri通知
- draft expiry、上限、接続切断時監査
- future destructive UI confirmationのunforgeable confirmation token/API

## Next Task Handoff: Tauri Single Webview

- Tauri Core processで既存`EngineServiceThread`を所有する
- `ToolApi`を同じServiceに接続し、内部AI panelとMCPで意味論を共有する
- UIのsafe proposal採用は`adopt_draft`と同じrevision-check/apply経路を使う
- destructive採用はUIが発行するtrusted confirmationをCoreが検証する新経路にする
- webviewへCPAL/RtProcessor型を公開しない
- one webview、deny-by-default Tauri permissionsを維持する
- project stringsはUI/LLM双方でuntrusted structured dataとして扱う
- standalone stdioを常駐Tauri本体へのbridgeへ再構成する

## Commands and Output Summary

```text
cargo info rmcp@1.7.0
  official Rust MCP SDK, server stdio support

cargo info schemars@1.2.1
  JSON Schema derive, uuid1 support

cargo test -p float-tools --all-targets --locked
  12 passed, 0 failed

cargo test --workspace --locked
  64 passed, 0 failed, 1 ignored

cargo clippy --workspace --all-targets --locked -- -D warnings
  passed

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  passed

cargo fmt --all -- --check
  passed

Claude Code 2.1.170 temporary MCP config
  6 requested tool calls completed
  revision 1
  actor ai + session_id observed
  transport playing true
```
