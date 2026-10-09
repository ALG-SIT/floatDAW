# 0006 Tool API と MCP stdio サーバ（Float DAW Phase 0）

日付: 2026-06-11

## 概要

Phase 0 の AI 操作の入口として、`float-tools` に次を追加した。単一の Tool API の実装と、公式 Rust MCP SDK による stdio のアダプタである。

- 起動コマンド: `float-daw --mcp-stdio --project PATH`
- MCP 接続単位の AI `session_id`
- 既定の権限: `ProposeOnly`
- 起動引数 `--permission execute-safe` による権限の引き上げ
- 利用可能（Available）と ProposeOnly のコマンドだけを公開する JSON Schema
- 提案、安全な採用、却下、execute-safe
- EngineServiceThread を経由する、コンパイル済みの状態でのコミット
- プロジェクトの概要、トラックの詳細、User と AI が混在する履歴
- 実行時だけの再生、停止、シーク
- コミット後のアトミックなプロジェクトの保存
- 構造化されたエラーのエンベロープ

Phase 0 の stdio サーバは、EngineServiceThread を内包するスタンドアロンの構成である。常駐の Tauri 本体へのブリッジに分離するのは、次以降のタスクとする。

## モジュールの構成

### float-core

- `command.rs`
  - `Batch`、`Command`、コマンドのペイロードの全型、`StructuredDiff` の serde 実装
  - `Command` の隣接タグ方式の JSON エンベロープ
  - `Command` の公開用の `JsonSchema` 実装
  - Planned のコマンドは Schema の `oneOf` から除外する
- `clip.rs`、`project.rs`、`time.rs`、`history.rs`
  - コマンドと差分に現れる値型の `JsonSchema`
  - `Track` などの構造化された差分の値に必要な serde
  - `Actor::AI` の JSON 上の名前を `ai` に固定する
- `command_bus.rs`
  - `PermissionLevel` の serde と Schema

### float-engine / float-media

- `float-engine/src/service.rs`
  - `EngineSnapshot`
  - Service スレッド上でのスナップショットと履歴の照会
  - コンパイル済みの提案の生成
  - 期待するリビジョンを付けた適用
- `float-media/src/lib.rs`
  - 保存済みのプロジェクトのプロキシを、再生用のメモリへ読み込む `load_wav_buffer`

Core の CommandBus の所有権は EngineService のスレッドに残す。Tool API が、プロジェクトや CommandBus の別のコピーを可変の状態として所有することはない。

### float-tools

- `api.rs`: Tool API の意味論、権限、下書きのストア、構造化されたエラーを唯一の場所で定める。
- `schema.rs`: 公開するコマンドの Schema と、コマンド種別ごとの Schema。
- `mcp.rs`: 12 個の MCP ツールへの薄いアダプタ。
- `project.rs`: `LoadDecision` を尊重する、スタンドアロンのプロジェクトの開く・作成。
- `bin/float-daw.rs`: stdio の CLI。CPAL の試行と、転送のみのフォールバック。

## 公開するツール

ツール数は12で固定する。Phase 0 では追加のツールを公開しない。

| ツール | 入力 | 出力の要約 |
|---|---|---|
| `get_project_overview` | `{}` | リビジョン、サンプルレート、テンポのセグメント、拍子、トラックの要約、長さ、最近の履歴 |
| `get_track_detail` | `track_id` | トラックの名前とデータ、クリップ、配置、長さ、内容、フェード、ゲイン、ミックス |
| `get_history` | `n` | 新しい順の User と AI のエントリ、ラベル、差分の要約、差分の全体 |
| `propose_commands` | `batch` | `draft_id`、基準のリビジョン、構造化された差分 |
| `execute_commands` | `batch` | リビジョン、履歴のエントリ ID、構造化された差分 |
| `adopt_draft` | `draft_id` | コミット後のリビジョン、履歴、差分 |
| `reject_draft` | `draft_id` | 却下した `draft_id` |
| `transport_play` | `{}` | 再生中か、位置のサンプル |
| `transport_stop` | `{}` | 再生中か、位置のサンプル |
| `transport_seek` | `sample` | 再生中か、位置のサンプル |
| `get_capabilities` | `{}` | Tool／Command／Project／MCP のバージョン、権限、種別、利用可否 |
| `get_command_schema` | `kind` | 1つのタグ付きコマンド種別の JSON Schema |

すべての MCP のレスポンスは、次の構造化されたエンベロープを使う。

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

エラーは次のように区別する。`NotAvailable`、検証、見つからない、権限、確認が必要、下書きが古い（stale-draft）、コンパイル、永続化、内部。

## MCP SDK の選定

採用するもの:

- `rmcp 1.7.0`
- `schemars 1.2.1`
- `tokio 1.52.3`

`rmcp` は Model Context Protocol の公式 Rust SDK である。MCP 2025-11-25、サーバ側の stdio、ツールのルーター、構造化された出力、schemars による入力 Schema を、同じ crate で扱える。Phase 0 では stdio の機能だけを有効にし、HTTP の依存関係と実装は追加していない。

参考:

- <https://github.com/modelcontextprotocol/rust-sdk>
- <https://docs.rs/rmcp/1.7.0/rmcp/>

## コマンドの JSON エンベロープ

`Command` は隣接タグ形式を採用する。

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

コマンド種別は `kind`、ペイロードは `payload` で明示する。`ClipPlacement`、`ClipExtent`、`ClipContent`、`DurationValue` などは、既存の persist スキーマと同じ `type` タグを維持する。UUID は persist と同じ文字列の表現を使う。Db、Pan、時間のラッパーは既存の serde の表現を再利用する。

デシリアライザは型付きの Planned コマンドも受け付ける。ただし、Core は `CommandError::NotAvailable { kind, planned_phase }` を返す。Schema に現れるのは、次の12種類だけである。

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

`set_tempo`、MIDI ノートの編集、エフェクト、プラグインのプリセットとチェーン、オートメーションは、Planned として Schema から隠す。

## 権限と下書きの意味

- MCP の既定: `ProposeOnly`
- 明示的に有効にする場合: `--permission execute-safe`
- `propose_commands`: ProposeOnly と ExecuteSafe で利用できる。
- `execute_commands`: ExecuteSafe で、安全な編集だけ利用できる。
- `adopt_draft`: ヘッドレスで完結させる要件のため、安全な下書きは ProposeOnly の接続でもコミットできる。
- AI のコミットの actor: `{"type":"ai","session_id":"..."}`
- actor、session、タイムスタンプ、ポリシーは Tool API が生成する。リクエストの自然言語からは取得しない。

すべてのコミットは `EngineServiceThread::apply_batch`、または、リビジョンの条件付きの同じ適用の経路を通る。提案も、Engine Service 上で dry-run とグラフのコンパイルを通す。

### Destructive に関する Phase 0 の規則

`DeleteTrack` と `DeleteClip` は、提案まではできる。ただし、次の場合は常に拒否する。

- ExecuteSafe からの `execute_commands`
- `adopt_draft`

`adopt_draft` は `confirmation_required` と、`Use the future trusted Float DAW UI confirmation flow.` を返す。LLM がリクエストの中で承認済みだと主張しても、権限を引き上げない。この暫定措置は `api.rs` の doc コメントにも記載している。

## プロンプトインジェクションの境界

- トラック名、履歴のラベルなど、プロジェクト由来の文字列は、専用の JSON フィールドのデータとしてのみ返す。
- ツールの説明、固定のメッセージ、ヒントに、プロジェクトの文字列を連結しない。
- 権限は Core の `CommandPolicy` と差分の影響で判定する。
- リクエストの自然言語は、ポリシーの入力にしない。
- AI の actor は、接続単位の session ID で監査できる。

ツールの結果の `message` と `hint` は、実装側で固定した文字列である。信頼できないプロジェクトのフィールドとは分離している。

## スタンドアロンのプロジェクトと音声の動作

`--project PATH` では、次を行う。

1. プロジェクトのマーカーがなければ、48 kHz、120 BPM、4/4 の空のプロジェクトを作成し、アトミックに保存する。
2. 既存のプロジェクトは `float_persist::load_project` で開く。
3. `UseCurrent` と `UseProjectBak` だけを使う。
4. `EnterRecovery` は起動時のエラーとする。黙って新しいプロジェクトへ倒さない。
5. プールのプロジェクトのプロキシを読み直し、初期のグラフをコンパイルする。
6. ツールのコミットの後に、アトミックに保存する。

既定では CPAL の出力を試行する。現在の macOS の確認環境では、デバイスが 48 kHz／2ch の固定構成を受け付けなかった。そのため、理由を stderr に出し、転送のみ（transport-only）のまま stdio の応答を続けた。`--no-audio` は、CI と MCP Inspector 向けの明示的なモードである。

## テスト

追加したもの:

- Tool API のテスト10件
  - 全12ツールの正常系
  - Planned の `NotAvailable`
  - 空のバッチの検証
  - ProposeOnly での直接の execute の拒否
  - ExecuteSafe での安全なコミット
  - 古い下書き（stale draft）
  - トラックや下書きが見つからない場合
  - destructive な execute と adopt の拒否
  - User と AI が混在する履歴と session ID
  - Command と StructuredDiff の serde のラウンドトリップ
  - 公開するすべての Schema と、すべての Planned の非表示
- MCP stdio のプロセスの integration
  - initialize
  - notifications/initialized
  - tools/list（12ツール）
  - get_capabilities
  - propose
  - adopt
  - 保存されたプロジェクトの検証
- スタンドアロンでプロジェクトを作成し、その後 `UseCurrent` で読み込む

ワークスペースの結果:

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

## Claude Code の手動の手順

ビルド:

```bash
cargo build -p float-tools --bin float-daw --locked
```

プロジェクト単位の stdio サーバを登録する:

```bash
claude mcp add --scope project float-daw -- \
  /absolute/path/to/floatAIDAW/target/debug/float-daw \
  --mcp-stdio \
  --project /absolute/path/to/MySong.floatproj
```

ExecuteSafe を明示する場合だけ、次を追加する。

```text
--permission execute-safe
```

Claude に次を依頼する。

```text
Use Float DAW tools only.
1. Call get_capabilities.
2. Call get_project_overview.
3. Propose one batch containing AddTrack and AddClip.
4. Adopt the returned draft.
5. Call get_history and verify the newest actor is ai with session_id.
6. Call transport_play.
```

空のプロジェクトで AddClip まで確認する場合は、上記の JSON の例のように、空の MIDI クリップを使える。オーディオのクリップには、プロジェクトのプールに既存の media/proxy が必要である。

削除する:

```bash
claude mcp remove --scope project float-daw
```

## 手動の結果

Claude Code `2.1.170` に、一時的な `--mcp-config` を渡して実施した。恒久的な設定は変更していない。クライアント側に見えたツールの一覧:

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

Claude Code が実際に呼んだ6ツール:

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

CPAL のスモークテストでは、次も確認した。

```json
{
  "protocol": "2025-11-25",
  "playing": true,
  "audio_fallback": true
}
```

## Phase 0 の暫定措置

- stdio サーバが EngineServiceThread を内包する。常駐する Tauri 本体へのブリッジではない。
- 下書きは接続のメモリ内にだけ存在する。再起動後には残らない。
- 永続化された `history.jsonl` を再読込しないため、再起動後はツールの履歴が空になる。
- destructive な adopt と execute は、信頼された UI が存在しないため、常に拒否する。
- 安全な `adopt_draft` は、ヘッドレスで完結させるため、ProposeOnly の接続でも実行できる。
- CPAL のデバイスとプロジェクトのサンプルレートの調整は未実装。失敗した場合は転送のみで動く。
- Streamable HTTP、認証トークン、Origin の確認は Phase 2 で扱う。
- `tools/list_changed` は、ツールの一覧が固定のため送らない。
- ファイルの取り込みツールは追加していない。オーディオの `AddClip` は、既存のプロジェクトのメディアを使う。

## ADR 候補

1. Command の JSON は `kind` と `payload` の隣接タグ方式にする。ドメインの列挙型は、persist の `type` タグを維持する。
2. Schema 用の Command 型を分け、実行時のデコーダは Planned を型付きのエラーとして受け付ける。
3. 公式の `rmcp` を、MCP のトランスポートとモデルの唯一の SDK とする。
4. MCP のツールのエラーは、JSON-RPC のエラーではなく、構造化された `ok/result/error` のエンベロープで返す。
5. Tool API は、EngineServiceThread のスナップショット、提案、リビジョンを確認した適用だけを使う。
6. 安全な adopt は ProposeOnly から許可する。destructive は、信頼された UI のトークンがなければ拒否する。
7. スタンドアロンのサーバは、コミット後の保存の失敗を `commit_applied=true` で明示する。

## 未解決の課題

- `UseProjectBak` を選んだ後の次回の保存で、current と bak の世代をどう正規化するか。
- 永続化された履歴の再読込と、リビジョン以下のエントリの採用。
- MCP 経由のメディアの取り込みを増やさずに、既存のアセットを選ぶ方法をどう提供するか。
- プロジェクトのサンプルレートとデバイスのサンプルレートが一致しない場合のリサンプルとデバイスの調整。
- オーディオのバックエンドのイベントを、MCP と Tauri に通知する方法。
- 下書きの有効期限、上限、接続が切れたときの監査。
- 将来の destructive の UI の確認のための、偽造できない確認トークンと API。

## 次のタスクへの引き継ぎ: Tauri のシングルウェブビュー

- Tauri の Core プロセスで、既存の `EngineServiceThread` を所有する。
- `ToolApi` を同じ Service に接続し、内部の AI パネルと MCP で意味論を共有する。
- UI で安全な提案を採用するのは、`adopt_draft` と同じリビジョンの確認と適用の経路を使う。
- destructive の採用は、UI が発行する信頼された確認を Core が検証する、新しい経路にする。
- ウェブビューに CPAL や `RtProcessor` の型を公開しない。
- ウェブビューは1つにし、Tauri の権限は既定で拒否する形を維持する。
- プロジェクトの文字列は、UI と LLM の双方で、信頼されていない構造化データとして扱う。
- スタンドアロンの stdio を、常駐する Tauri 本体へのブリッジとして組み直す。

## 実行したコマンドと出力の要約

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
