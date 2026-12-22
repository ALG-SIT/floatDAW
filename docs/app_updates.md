# アプリ内更新

設定の「アップデート」で、更新の確認、ダウンロード、保存と再起動を順に実行する。アプリはボタンを押したときだけ GitHub Releases に接続し、ログイン情報は使わない。

`bun run bundle` で作った配布物は、更新の確認先（`apps/desktop/src-tauri/src/app_update.rs` の `ENDPOINT`）と公開鍵（`apps/desktop/src-tauri/updater.pub`）を必ず含む。`cargo build` や開発版では更新を無効と表示する。0.5.0 以前の配布版には公開鍵がないため、更新対応版への最初の入れ替えだけは手動で行う。

## 対象と入れ替え方

| 導入方法 | `latest.json` のキー | 入れ替え方 |
| --- | --- | --- |
| macOS の `.app`（Apple シリコン） | `darwin-aarch64` | 隣に展開した新版と `.app` を 1 回の操作で交換する |
| Windows の `setup.exe`（x64） | `windows-x86_64` | 新版の `setup.exe` を起動し、アプリの終了を待って上書きする。すべてのユーザー向けの導入では管理者の確認が出る |
| Linux の deb（amd64） | `linux-x86_64-deb` | `pkexec` で root が配布物のハッシュを確かめてから、`apt-get install` で導入する。システムの認証画面が出る |
| Linux の展開版（amd64） | `linux-x86_64-portable` | 隣に展開した新版とディレクトリを交換する。利用者が直下に置いたファイルとフォルダは残す。ディレクトリ名は変わらない |

次の導入方法は対象外で、設定に更新できないと表示する。

- `.dmg` 上、または macOS が一時領域へ移した `.app`
- Windows の MSI
- `pkexec` または `apt-get` がない環境の deb
- Linux の rpm

## 安全のための確認

- `latest.json` は候補を選ぶためだけに使う。ダウンロードした内容は、アプリに埋め込んだ公開鍵で検証する。
- 署名が保護するコメントには、署名時のファイル名が入る。ファイル名は版と対象 OS を含むため、署名済みの古い版や別の OS の配布物を新版として渡されても拒否する。配布物の名前を変えたら署名し直す。
- macOS では `.app` のバンドル ID・版・CPU・コード署名、deb ではパッケージ名・版・CPU も確認する。
- 同じユーザーの Float DAW がほかに起動していれば、入れ替えずに知らせる。ほかのウィンドウの編集を守るためで、ヘッドレスと MCP のプロセスも数える。
- プロジェクトを開いているときは、編集とインポートを止めて保存してから入れ替える。検証・保存・入れ替えのどれかに失敗した場合は、旧版のまま編集を続けられる。Windows では、インストーラーの起動後に失敗すると旧版が起動し直さないことがある。その場合は `setup.exe` を手動で実行する。

この署名は更新ファイルの検証に使うもので、Apple の Developer ID や Windows のコード署名とは別である。

## リリース手順

秘密鍵はリポジトリと GitHub Actions に置かず、署名を担当するマシンだけで使う。鍵を失うと、配布済みのアプリへアプリ内更新を届けられなくなる。鍵を替えた版へは手動で入れ替える必要がある。

1. 各 OS で `bun run bundle` を実行し、次の 4 つを空のディレクトリに集める。Linux の展開版は `scripts/release-linux.sh` で作る。

   | ファイル | 場所 |
   | --- | --- |
   | `Float.DAW_<版>_aarch64.app.tar.gz` | macOS の `target/release/bundle/updater/` |
   | `Float DAW_<版>_x64-setup.exe` | Windows の `target/release/bundle/nsis/` |
   | `Float DAW_<版>_amd64.deb` | Linux の `target/release/bundle/deb/` |
   | `float-daw-<版>-linux-amd64.tar.gz` | `release-linux.sh` の出力先 |

2. `apps/desktop` で署名する。4 つがそろわない場合、または署名が `updater.pub` と合わない場合は失敗する。ファイル名の空白は、GitHub での表示に合わせて `.` に変わる。

   ```sh
   export TAURI_SIGNING_PRIVATE_KEY_PATH=<秘密鍵のパス>
   export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=<パスワード>
   node scripts/release_update.mjs sign <ディレクトリ> [変更内容.md]
   ```

3. Draft Release `v<版>` に、`latest.json` を最初に置き、続けて 4 つの配布物と手動導入用の `.dmg` を置く。同名の配布物は上書きする。Release workflow は、`latest.json` がある Release と公開済みの Release を変更しない。すべてそろってから公開する。Pre-release は更新の候補にならない。
4. 公開後に `node scripts/release_update.mjs check-published` を実行する。アプリと同じくログインせずに最新版を取得し、4 つすべての URL と署名を確認する。

## 更新の受け入れ試験

試験用のビルドは `FLOAT_UPDATE_TEST_FEED=1` と `FLOAT_UPDATE_TEST_VERSION=90.x.y` を付けて作る。このビルドだけが `http://127.0.0.1` の配布先と実行時に渡した鍵を使い、起動後に設定画面と同じ確認・ダウンロード・適用の処理を 1 回実行する。90.x は試験専用の版で、`sign` は拒否する。

1. `FLOAT_UPDATE_TEST_VERSION` を変えて新旧 2 つの版を作り、`<feed>/v90.0.1/` と `<feed>/v90.0.2/` に分けて置く。
2. 使い捨ての鍵を `tauri signer generate` で作り、`apps/desktop` で両方の版を署名する。

   ```sh
   node scripts/release_update.mjs sign-test <feed>/v90.0.1 90.0.1 <公開鍵> http://127.0.0.1:47811/ALG-SIT/floatDAW
   node scripts/release_update.mjs sign-test <feed>/v90.0.2 90.0.2 <公開鍵> http://127.0.0.1:47811/ALG-SIT/floatDAW
   ```

3. 対象の OS で、Float DAW を導入していないユーザーから実行する。

   ```sh
   python3 scripts/verify_app_update.py --target darwin-aarch64 --feed <feed> \
     --old 90.0.1 --new 90.0.2 --public-key <公開鍵> --port 47811
   ```

このスクリプトは旧版を導入し、保存していない編集がある状態で更新する。改ざんした配布物、別の鍵の署名、新版として渡された古い署名済みの版では、旧版と編集が残ることを確かめる。ほかの Float DAW が起動しているときも、旧版と編集が残ることを確かめる。正しい更新では、編集が保存され、新版が同じプロジェクトを開くことを確かめる。
