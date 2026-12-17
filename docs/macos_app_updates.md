# macOS版のアプリ内更新

設定の「アップデート」で、現在のバージョンを確認し、更新確認、ダウンロード、保存と再起動を順に実行する。アプリはボタンを押したときだけ GitHub Releases に接続する。開発版、署名・配布設定のない通常ビルド、Windows 版では更新を無効と表示する。通常ビルドから更新対応版に切り替える初回は、配布された `.dmg` から手動で入れ替える。

## 配布先

更新対象は書き込み可能なローカルフォルダにインストールした macOS の `.app` である。`.dmg` 上や macOS が一時領域に移したアプリは対象外とする。

現状のソースリポジトリは非公開である。アプリは GitHub のログイン情報を使わないため、運用開始には `latest.json` と署名済みアーカイブをアプリから認証なしで取れる、承認済みの GitHub Releases 配布先が要る。ソースリポジトリの公開設定やアクセス権は変えず、トークンをアプリに含めない。配布先を承認するまでは通常ビルドを使う。

## 署名済みアーカイブの作成

リリース担当者が出力先を分けたクリーンな環境で `apps/desktop` から `node scripts/bundle-app-update.mjs` を実行する。このスクリプトは macOS のビルドと署名だけを行う。通常の `bun run bundle` や GitHub Actions の既存リリース設定は変更しない。

| 環境変数 | 設定値 |
| --- | --- |
| `FLOAT_UPDATE_ENDPOINT` | `https://github.com/<owner>/<repo>/releases/latest/download/latest.json` |
| `FLOAT_UPDATE_PUBLIC_KEY` | Tauri アップデータ用 `.pub` の内容。アプリに埋め込む |
| `TAURI_SIGNING_PRIVATE_KEY` | 承認済み公開鍵と対になる Tauri 秘密鍵。署名環境の秘密管理から渡す |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | 鍵が暗号化されている場合に、同じ秘密管理から渡すパスワード |

秘密鍵とパスワードは梱包時の署名処理だけに渡す。Tauri の署名はダウンロードしたアーカイブを検証するためのものであり、Apple Developer Program への加入を要しない。macOS のアドホック署名と、Developer ID 署名・公証による Gatekeeper の判定は別に扱う。アドホック署名の配布物は対象 Mac で起動確認を済ませてから配布を判断する。

## `latest.json` の作成

署名付きビルドが成功したら `bundle/macos/` の `.app.tar.gz` と `.app.tar.gz.sig` を確認する。アーカイブを再圧縮せず、配布先で使う名前を CPU ごとに区別する。`signature` には対応する `.sig` の内容を入れる。対象 CPU の成果物だけを `platforms` に記載し、Apple Silicon は `darwin-aarch64`、Intel は `darwin-x86_64` とする。

以下のリポジトリ名、バージョン、署名は記入例である。実際の更新ではアーカイブ内の `CFBundleShortVersionString` と `version` が一致し、GitHub Releases のタグがそのバージョンの先頭に `v` を付けた値になる。配布ページ上の実際のアセット URL を使う。

```json
{
  "version": "0.5.0",
  "notes": "変更内容",
  "platforms": {
    "darwin-aarch64": {
      "url": "https://github.com/owner/releases-repo/releases/download/v0.5.0/Float-DAW-aarch64.app.tar.gz",
      "signature": "<対応する .sig の内容>"
    }
  }
}
```

配布の承認後に限り、対象アーカイブをそろえてから同じ Release に `latest.json` を置く。利用者と同じ認証なしの条件で、最新版の URL と各 CPU のアセットを取得できることを確認する。署名の公開鍵が既存の配布版に埋め込んだ鍵と異なる場合は、その版からのアプリ内更新を提供できない。鍵変更後の最初の版は手動配布とする。

## 更新前の確認

- 更新情報は候補を選ぶために使う。ダウンロード時に Tauri 署名を検証し、適用時は署名済みアーカイブ内のバンドル ID・版・実行ファイル名、CPU と macOS のコード署名を確認する。
- プロジェクトを開いているときは、編集とインポートを止めて保存してから更新を適用する。起動画面でプロジェクトをまだ開いていなければ、保存せずに更新できる。保存または検証に失敗した場合は旧バンドルを残す。バンドルの入れ替えに必要な書き込み権限は現在のユーザー権限で満たす。
- 運用開始前の隔離試験では、未設定ビルド、署名が不正な更新、保存に失敗する更新、正常に保存して新版が起動する更新を区別して確かめる。最後の項目では保存したプロジェクトを新版で開き直す。アプリの再起動では、通常起動時と同じように起動画面からプロジェクトを開く場合がある。
