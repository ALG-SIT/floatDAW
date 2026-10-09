# 0076 `.floatproj` Document Package 実装報告

## 結論

プロジェクトの内部の安全なディレクトリ構造は維持し、macOS では `.floatproj` を 1 つの「Float DAW Project」書類として表示する Document Package 方式を採用した。ZIP 等への毎回の圧縮・展開は行わない。

## 実装

- production bundle を有効化し、`floatproj` のファイル関連付けを追加した。
- カスタム UTI は `com.floatdaw.project`、role は Editor、rank は Owner。
- エクスポートする型は `com.apple.package` と `public.composite-content` に準拠する。
- 引数なしで起動すると、New Project / Open Project / Cancel のネイティブの選択肢を表示する。
- New Project は save dialog で `.floatproj` の名前を選び、拡張子を自動補完する。既存の対象は上書きしない。
- Open Project は `.floatproj` の package picker を使う。標準の導線から任意のフォルダ picker を除去した。
- CLI の `--project` は旧来のディレクトリ形式との互換を維持し、`--new-project` の一時パスは `.floatproj` の拡張子を付ける。
- コールドの Finder 起動は、`RunEvent::Opened` から startup worker へ Mutex + Condvar で 1 回だけ引き渡す。CLI を優先し、worker は最大 800 ms だけ待つ。
- 既存の runtime でプロジェクトをホットスワップしない。

## Bundle の実値

生成した `Info.plist` で次を確認した。

- `CFBundleDocumentTypes`：extension `floatproj`、role `Editor`、rank `Owner`
- `LSItemContentTypes`：`com.floatdaw.project`
- `UTExportedTypeDeclarations`：identifier `com.floatdaw.project`
- `UTTypeConformsTo`：`com.apple.package`、`public.composite-content`

LaunchServices 登録後の `mdls` の実値：

- content type：`com.floatdaw.project`
- type tree：`com.apple.package`、`public.composite-content`、`public.directory`
- kind：`Float DAW Project`

## 実機確認

- Finder のリスト表示で、package の内部ではなく `Project.floatproj` の 1 項目だけが表示され、種類が `Float DAW Project` になることを確認した。
- Finder の「開く」からコールドスタートし、対象の `.floatproj` が追加の picker なしで開くことを確認した。
- 開いたプロジェクトのパスと既存の MIDI トラックが一致し、Saved 状態で復元されることを確認した。
- package 内には従来どおり `project.json`、`manifests/`、`history.jsonl`、`recovery/`、`.floatdaw/` が保持されることを確認した。

## 制約と次フェーズ

- Windows / Linux のファイルマネージャでは、macOS の package と同じ単一書類の表示は保証できない。単一ファイルの可搬形式が必要なら、編集形式とは別の Import / Export のアーカイブとして設計する。
- 起動済みのアプリで別のプロジェクトを開く、複数書類とホットスワップは未実装である。安全な「新しいウィンドウで開く」か、再起動による引き渡しを別タスクで設計する。
- ネイティブの起動時の選択肢の文言も、アプリのロケールと連動させる。
