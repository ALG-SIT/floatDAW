# 0076 `.floatproj` Document Package 実装報告

## 結論

project 内部の安全な directory 構造は維持し、macOS では `.floatproj` を1つの「Float DAW Project」書類として表示する Document Package 方式を採用した。ZIP 等への毎回の圧縮・展開は行わない。

## 実装

- production bundle を有効化し、`floatproj` file association を追加した。
- custom UTI は `com.floatdaw.project`、role は Editor、rank は Owner。
- exported type は `com.apple.package` と `public.composite-content` に準拠する。
- 引数なし起動は New Project / Open Project / Cancel の native choice を表示する。
- New Project は save dialog で `.floatproj` 名を選び、拡張子を自動補完する。既存 target は上書きしない。
- Open Project は `.floatproj` package picker を使う。標準導線から任意 folder picker を除去した。
- CLI `--project` は legacy directory 互換を維持し、`--new-project` の一時 path は `.floatproj` suffix にした。
- cold Finder open を `RunEvent::Opened` から startup worker へ Mutex + Condvar で一回だけ handoff する。CLI を優先し、worker は最大 800 ms だけ待つ。
- 既存 runtime の project hot swap は行わない。

## Bundle 実値

生成した `Info.plist` で次を確認した。

- `CFBundleDocumentTypes`: extension `floatproj`, role `Editor`, rank `Owner`
- `LSItemContentTypes`: `com.floatdaw.project`
- `UTExportedTypeDeclarations`: identifier `com.floatdaw.project`
- `UTTypeConformsTo`: `com.apple.package`, `public.composite-content`

LaunchServices 登録後の `mdls` 実値:

- content type: `com.floatdaw.project`
- type tree: `com.apple.package`, `public.composite-content`, `public.directory`
- kind: `Float DAW Project`

## 実機確認

- Finder の list view で package 内部ではなく `Project.floatproj` 1項目だけが表示され、種類が `Float DAW Project` になることを確認。
- Finder の「開く」から cold start し、対象 `.floatproj` が追加 picker なしで開くことを確認。
- 開いた project path と既存 MIDI track が一致し、Saved 状態で復元されることを確認。
- package 内には従来どおり `project.json`, `manifests/`, `history.jsonl`, `recovery/`, `.floatdaw/` が保持されることを確認。

## 制約と次フェーズ

- Windows / Linux の file manager では macOS package と同じ単一書類表示を保証できない。portable single-file が必要なら、編集形式とは別の Import/Export archive として設計する。
- 起動済み app で別 project を開く multi-document / hot swap は未実装。安全な「新しいウィンドウで開く」か再起動 handoff を別タスクで設計する。
- native startup choice の文言も app locale と連動させる。
