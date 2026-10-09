# 0007 Tauri シングルウェブビューのシェル、MCP ブリッジ、DOM UI

日付: 2026-06-11

## 概要

Float DAW Phase 0 の常駐本体として、Tauri 2 のシングルウェブビューのアプリを追加した。Tauri の Core プロセスが、既存の `EngineServiceThread` と共有の `ToolApi` の意味論を所有する。React のウェブビューと MCP stdio ブリッジによる編集は、同じ CommandBus に集約する。

実装した主な経路:

- Tauri 2.11.2 / React 19.2.7 / TypeScript 6.0.3 / Vite 8.0.16
- 単一のメインウィンドウ（`label = "main"`）と単一のウェブビュー
- 左ペイン: トランスポート、トラック一覧、取り込み、保存、undo/redo
- 右の常駐ペイン: 保留中の AI 提案カード、User と AI が混在する履歴
- 既定で拒否するカスタムコマンドの ACL と、capability の lint
- Core が所有する、ネイティブの破壊的操作の確認
- Unix ドメインソケットの常駐ブリッジと、スタンドアロンへのフォールバック
- `ProposeOnly` の採用の拒否と、信頼された UI からの採用

WebGL2 のタイムライン、波形、クリップ編集の画面は 0008 に送る。

## プロセスとスレッドのモデル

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

所有の範囲:

- Tauri Core: `DesktopRuntime`
- プロジェクトの変更: `EngineServiceThread` 内の `CommandBus` だけ
- オーディオのコールバック: 切り離された `RtProcessor` だけ
- CPAL の型: `AudioHost` のスレッド内に閉じ、ウェブビューに公開しない
- ウェブビューの状態: シリアライズ可能な不変のビューだけ
- 保留中の下書き: プロセス全体で共有する `DraftStore`

シャットダウンの順序は、オーディオのストリーム、ブリッジ、Tool API と Service の順である。`EngineServiceThread::Drop` も、最後の Service のシャットダウンと join を行う。

## 起動時と読み込みの判断

起動時は次の順序でプロジェクトのディレクトリを得る。

1. `--project PATH`
2. 指定がない場合は、Rust 側のネイティブのフォルダ選択ダイアログ

Service を構築する前に読み込みの判断を分けるため、`plan_project_open` を追加した。

- `CreateNew`: 新しいプロジェクトをアトミックに保存して開始する。
- `LoadCurrent`: current のマニフェストとプロジェクトを開始する。
- `LoadBackup`: current を採用しなかった理由を、ネイティブの警告ダイアログで表示する。明示的に承認された場合だけ開始する。
- `EnterRecovery`: 復旧の理由を、ネイティブのエラーダイアログと UI 向けの文字列で表示する。Phase 0 では起動を中止する。

バックアップと復旧は、黙って選ばない。

## 薄いファサードと ACL

`invoke_handler` への登録は、次の12コマンドに固定する。

| Tauri コマンド | ACL の権限 | 役割 |
|---|---|---|
| `apply_batch` | `allow-apply-batch` | 安全な User のバッチを、既存のパイプラインに渡す |
| `query_state` | `allow-query-state` | 不変の UI のビュー |
| `subscribe_events` | `allow-subscribe-events` | イベント名と 15 Hz の契約 |
| `import_media` | `allow-import-media` | Rust のネイティブ WAV 選択ダイアログと取り込み |
| `save_project` | `allow-save-project` | アトミックな保存 |
| `transport_control` | `allow-transport-control` | 再生、停止、シーク |
| `list_drafts` | `allow-list-drafts` | プロセス全体の保留中の下書き |
| `adopt_draft` | `allow-adopt-draft` | 信頼された UI からの採用 |
| `reject_draft` | `allow-reject-draft` | 信頼された UI からの却下 |
| `undo` | `allow-undo` | コンパイル済みのスナップショットの undo |
| `redo` | `allow-redo` | コンパイル済みのスナップショットの redo |
| `confirm_destructive` | `allow-confirm-destructive` | ネイティブの確認の後の、破壊的なバッチ |

Capability:

- 識別子: `main-editor`
- ウィンドウのラベルは完全一致で `["main"]`
- glob は使わない
- カスタムコマンドごとに1つの権限
- 組み込みのイベントの権限は listen と unlisten だけ
- JS 側に dialog プラグインの権限はない

`capability_lint.rs` は、次の4つを比較する。

1. `generate_handler!` に登録された名前
2. カスタム権限の `commands.allow`
3. main の capability の `allow-*`
4. ウィンドウのラベルの完全一致

ウェブビューのバッチは、`Batch` としてデシリアライズされた後、User の actor の `ApplyContext` で `EngineServiceThread::apply_batch` に入る。そこで validate、dry-run、差分、権限、グラフのコンパイル、コミットを再実行する。

## UI の状態とイベント

React の UI は、タイムラインを持たない DOM の構成である。

- トラック名とクリップ数
- ゲイン（dB）とパンのスライダー
- ミュートとソロ
- AddTrack と DeleteTrack
- 再生と停止
- サンプル位置と bar.beat.tick
- WAV の取り込み
- User と AI が混在する履歴
- 提案のラベル、差分の箇条書き、採用と却下
- 保存ボタンと Cmd/Ctrl+S

サンプルから bar/beat/tick への変換は、Rust 側で `TempoMap::sample_to_beat` と `TICKS_PER_QUARTER` を使って行う。TypeScript は変換の式を持たない。

`float://event` で通知するもの:

- リビジョンの変更と、最新の差分の要約
- 下書きの一覧の変更
- トランスポートの位置（約 15 Hz）
- バックエンドの状態とイベントの変更

UI のイベントのポンプは、Phase 0 ではポーリングで実装する。Service からのプッシュ型の購読は、将来の候補である。

## 取り込みのトランザクション

`import_media` は、Rust のネイティブのファイル選択ダイアログで WAV を選ぶ。

1. `MediaImportService::import_wav` を実行する。
2. プロキシのバッファを Service に登録する。
3. 次の1つのバッチを、コンパイルしてからコミットする。
   - `AddMediaAsset`
   - `AddTrack`
   - `AddClip`
4. クリップの配置は `Absolute 0` とする。
5. 長さとソースの長さは、取り込んだプロキシのフレーム数とする。

バッチが失敗した場合は、登録した再生用のメディアを巻き戻す。

## undo と redo

`EngineService` に undo と redo を追加した。

1. Service が所有する `CommandBus` を複製する。
2. 複製した候補に対して、スナップショットを移動する。
3. 候補のプロジェクトをグラフにコンパイルする。
4. 成功したときだけ、Service のバスを置き換えて公開する。

これにより、コンパイルに失敗したときにコミット済みの状態だけが先に変わることはない。`EngineSnapshot` は履歴のカーソルを保持し、UI に `can_undo` と `can_redo` を返す。

## Core が所有する破壊的操作の確認

対象:

- ウェブビューからの直接の `DeleteTrack`、将来の `DeleteClip`
- 破壊的な提案の採用
- 破壊的な undo と redo

方式:

- ウェブビューは `confirmed: true` を送れない。
- `confirm_destructive(batch)` の IPC の入力は Batch だけである。
- `adopt_draft(draft_id)` の IPC の入力は、下書き ID だけである。
- Rust のコマンドハンドラが、`tauri-plugin-dialog` のネイティブの警告ダイアログをブロッキングで表示する。
- ダイアログの結果の bool は、Rust のスタック内だけで `DesktopFacade` に渡す。
- Core のポリシーは、`ExecuteDestructiveRequiresConfirm` と `ApplyContext::with_confirmation` で再検証する。

偽造できないことの根拠:

- capability で JS 側の dialog プラグインを公開していない。
- IPC のスキーマに確認のフィールドがない。
- MCP ブリッジは常に `ProposeOnly` である。
- MCP の `adopt_draft` は、破壊的かどうかに関係なく、既定の接続では拒否する。
- ネイティブのダイアログを通らない `apply_batch` は、破壊的なバッチを拒否する。

## 常駐の MCP ブリッジ

### 発見

プロジェクトのディレクトリ:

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

Phase 0 のセキュリティ:

- 発見用のファイルのモードは `0600`（Unix）。
- ソケットの名前は launch UUID。
- ベアラートークンも launch UUID とし、デスクトップを起動するたびに入れ替える。
- リクエストごとに、トークンと MCP のセッション ID を送る。
- ブリッジのサーバ側の権限は `ProposeOnly` に固定する。
- 発見の際にソケットへの接続確認を行い、古いエンドポイントならスタンドアロンにフォールバックする。
- 正常終了時に、発見用のファイルとソケットを削除する。

`float-daw --mcp-stdio --project PATH` の動作:

1. 常駐の発見に成功 -> `BridgeClient` を MCP のバックエンドとして使う。
2. 発見がない、または接続できない -> 従来のスタンドアロンのプロジェクトを開く。

MCP のアダプタは `ToolApiBackend` トレイトの上に薄く置く。ローカルの `ToolApi` と `BridgeClient` で、ツールの意味論を分岐させない。

### Phase 2 の強化項目

- OS のピア認証情報の検証
- 接続ごとの UI の許可と、短命のトークン
- トークンを平文のプロジェクトのディレクトリに置かない、秘密情報の保管
- ロックの所有権、PID、開始時刻の照合
- 古い発見情報のアトミックなクリーンアップ
- ソケットのディレクトリの権限の明示
- 監査ログへの接続、切断、許可の記録
- トークンの再利用の防止
- Windows の名前付きパイプの ACL

Windows は cfg のスケルトンだけで、Phase 0 の常駐ブリッジは起動しない。デスクトップ自体は動作し、stdio のランチャーはスタンドアロンにフォールバックする。

## 権限モデルの ADR

ADR:

- `docs/adr/0004-draft-adoption-is-a-trusted-ui-action.md`

決定:

- `ProposeOnly`: 提案はできるが、採用はできない。
- 拒否のヒント: UI での採用を待つ。
- `ExecuteSafe`: 自分の安全な下書きを採用できる。
- 破壊的な採用: 信頼された UI のネイティブの確認を経由する場合だけ。
- 信頼された UI で採用した後も、履歴の actor は提案の所有者である AI のセッションを保持する。

更新したテスト:

- ProposeOnly で安全な採用を拒否する。
- ExecuteSafe で安全な採用が成功する。
- MCP stdio が、構造化された `permission_denied` とヒントを返す。
- ブリッジで提案し、ファサードで採用し、MCP の get_history で AI の actor を確認する。

## Core、Engine、Persist の変更

必要最小限の変更。

`float-engine`:

- `EngineSnapshot` に、履歴のカーソル、`can_undo`、`can_redo` を追加する。
- コンパイルしてから切り替える undo と redo。
- 取り込んだメディアと、呼び出し側が作るバッチを、1つの原子的な Service のリクエストにする。
- 最後の Drop でのシャットダウンと join。

`float-tools`:

- プロセス全体で共有する `DraftStore`
- 信頼された UI からの採用と却下の API
- ローカルとブリッジで共通の `ToolApiBackend`
- Unix のブリッジのサーバ、クライアント、発見
- 明示的なプロジェクトを開く計画
- ProposeOnly の採用の拒否

変更なし:

- `float-core` のモデルとコマンドの意味論
- `float-persist` の保存と読み込みの規則
- RT プロセッサの API

unsafe:

- 追加なし。
- ワークスペースの `unsafe_code = forbid` を維持する。

## フロントエンドの依存関係

実行時:

| パッケージ | バージョン |
|---|---:|
| `@tauri-apps/api` | 2.11.0 |
| `react` | 19.2.7 |
| `react-dom` | 19.2.7 |

開発時:

| パッケージ | バージョン |
|---|---:|
| `@tauri-apps/cli` | 2.11.2 |
| `@types/react` | 19.2.17 |
| `@types/react-dom` | 19.2.3 |
| `@vitejs/plugin-react` | 6.0.2 |
| `typescript` | 6.0.3 |
| `vite` | 8.0.16 |
| `vitest` | 4.1.8 |

`npm audit`: 脆弱性は0件。
ライセンスの方針と確認の本格的な自動化は、設計どおり Phase 1 の課題である。

## テスト

Rust:

- ファサードに不正なバッチを渡しても、リビジョンは変わらない。
- ファサードに正しいバッチを渡すと、Service を通してコミットされる。
- 破壊的な操作で確認が偽（false）なら、プロジェクトは変わらない。
- 破壊的な操作で確認が真（true）なら、コミットされる。
- capability の登録、権限、capability の完全一致の lint。
- ブリッジで提案 -> list_drafts -> 信頼されたファサードでの採用 -> ブリッジの get_history。
- 取り込み -> AddMediaAsset/AddTrack/AddClip -> ミュート -> undo -> トランスポート -> 保存。
- ProposeOnly で安全な採用を拒否する。
- ExecuteSafe で安全な採用をする。
- 既存のワークスペースの回帰テスト。

TypeScript:

- reducer が下書きのイベントを処理する。
- reducer がトランスポートのイベントを処理する。
- 実行時だけのイベントでは、プロジェクトの状態は置き換わらない。

結果:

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

## 手動での検証

### 手順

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

### 実行した結果

GUI で確認したこと:

- macOS のアプリのバンドルが起動する。
- `tauri://localhost` のシングルウェブビュー。
- `/tmp/float-daw-0007-manual.floatproj` が正しく表示される。
- 左のエディタと右の AI パネルの固定レイアウト。
- トランスポート、トラックの領域、保存と取り込み、履歴、提案カードの操作部。
- オーディオデバイスが使えないとき、`TRANSPORT_ONLY` を明示する。
- 別の stdio のランチャーが `mode=resident-desktop-bridge permission=ProposeOnly` を表示する。
- MCP の `propose_commands(AddTrack)` の後、リビジョンは 0 のまま、保留件数が 0 -> 1 に変わる。
- 提案のラベル、AI のセッション、`add track` の差分、Adopt と Reject のボタンが即座に表示される。

ヘッドレスのファサードで確認したこと:

- WAV の取り込み -> トラックとクリップの表示に相当する状態。
- ミュート -> undo -> 変更前の状態への復元。
- 再生の状態。
- アトミックな保存。
- 信頼された採用の後の AI の actor の履歴。
- MCP 側の get_history に同じ履歴が反映される。
- 破壊的操作の拒否では不変のまま。内部の確認経路では削除される。

この実行環境で完了していない対話的な手順:

- GUI の自動操作のバックエンドが、debug のバンドルへのクリックを継続できず、Adopt と Delete の実際のボタンのクリックは完了していない。
- オーディオの出力デバイスを開けず、実際の音声の再生は確認していない。
- ネイティブのダイアログで、承認と却下の両方のボタンの操作は確認していない。

コードの経路とヘッドレスのテストは上記の3項目を検証する。ただし、リリースの受け入れの前に、実際のユーザー操作でネイティブのダイアログと実際の音声を再確認する必要がある。

## ADR 候補

- UI のイベントのポーリングを、Service のプッシュ型の購読に移す時期。
- 人によるレビューの判断を、コマンドの履歴とは別の監査記録に残すか。
- 下書きの有効期限、上限、接続が切れた後の所有権。
- 発見用のトークンとピア認証情報のモデルの Phase 2 の仕様。
- Windows の名前付きパイプの発見と ACL。
- バックアップから読み込んだ後の、次回の保存の世代の正規化。

## 未解決の課題

- Windows の常駐ブリッジは未実装。
- EnterRecovery は理由を表示した後に停止する。復旧のエディタは未実装。
- バックエンドのホットプラグと既定デバイスの変更について、イベントのソースが完全ではない。
- 永続化された履歴の再読込。
- ネイティブのダイアログの macOS と Windows での実操作の一覧。
- npm のライセンス方針の自動化。
- E2E と WebDriver は 0008 以降。

## 次のタスクへの引き継ぎ: 0008 WebGL2 タイムライン

- 現在のシングルウェブビューと右の AI パネルの骨格を維持する。
- タイムラインの状態は、`query_state` の不変のトラックとクリップのビューから構築する。
- サンプルと拍の変換を TypeScript に追加しない。
- 波形とビューポートの操作も、コマンドのバッチに変換する。
- DeleteClip は既存の `confirm_destructive` の経路を使う。
- リビジョン、下書き、トランスポートのイベントの契約を再利用する。
- WebGL の canvas を追加した後も、カスタムの Tauri コマンドを増やさない。
- 最初の E2E では、取り込み、クリップの描画、DeleteTrack と DeleteClip のネイティブのダイアログ、ブリッジの提案の採用を、実際に操作して確認する。
