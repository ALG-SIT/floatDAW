# UI操作と履歴の共通基盤

## 操作の定義と履歴

`float-core`がAction ID、source、risk、scope、discoverability、preconditionとregistryを
所有する。registryは公開済みの全`CommandKind`を一対一で覆い、既存Command JSONを
Actionのパラメータの正式なschemaとして維持する。

commit結果とhistoryは、次を追加で公開する。

- transaction IDと安定したAction ID
- source (`ui`, `keyboard`, `midi`, `ai`, `mcp`, `macro`)
- 変更前と変更後のproject revision
- 変更した対象のID
- Undoのラベルと警告

## 編集候補の状態

draftはbase revisionに固定される。別commitが入ると未採用draftを`outdated`にし、
そのままの採用を拒否する。step選択、strength変更、retryは新しい検証済みdraftを作り、
元draftのcommandsをin-placeで改変しない。cancelはcommitを発生させない。

execution statusは `queued`, `preparing`, `processing`, `preview_available`, `applying`,
`applied`, `failed`, `cancelled`, `outdated` を公開する。現在の提案生成は同期処理のため、
UIが通常観測する開始状態は`preview_available`であるが、非同期化してもwire modelを
変更せずに中間状態を通知できる。

## デスクトップの操作API

- `list_action_registry`
- `propose_ai_batch`
- `edit_draft_plan`
- `retry_draft`
- `cancel_draft`
- `list_loop_library`
- `add_loop_folder`
- `remove_loop_folder`

各commandはTauri handler、permission定義、production capabilityを同じdeny-by-default
テストで照合する。UIの通常commitは`ui`、shortcutは`keyboard`、録音MIDIは`midi`、
in-process AIは`ai`、外部bridge／HTTPは`mcp`を既定sourceとする。

## 互換性

- `Batch`／`Command` serialization: 変更なし
- 既存draft status: 維持し、terminal statusを加算
- app settings: serde defaultで旧設定を読める
- project schema: 変更なし
- realtime audio graph publish path: 変更なし
