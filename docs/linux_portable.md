# Float DAW Linux 展開版

アプリのインストールは不要。OS の共有ライブラリは同梱しない。Debian 13 / Ubuntu 26.04 の amd64 では GTK 3、WebKitGTK 4.1、ALSA、D-Bus、libstdc++ が必要。Debian 13 でビルドした版には glibc 2.38 以上が必要。`--no-audio` でも起動時にこれらを読み込む。`ldd ./float-desktop` で不足を確認する。

配布元を確認し、同じディレクトリで `sha256sum -c <アーカイブ名>.sha256` を実行してから、実行可能な場所に `tar -xzf <アーカイブ名>` で展開する。展開先のファイルは別々に移動しない。

```sh
# 展開したディレクトリ内から実行。新規のプロジェクト名を使う。
CTL="$PWD/floatctl"
P="$HOME/example.floatproj"
"$CTL" guide
"$CTL" launch --project "$P" --new-project --no-audio --http-port 0
"$CTL" --project "$P" state
"$CTL" --project "$P" shutdown
```

編集した場合は終了前に `save_project` を実行する。`export_audio` は開始時に応答する。書き出しが完了するまで終了しない。

## 配布物の作成と検証（開発者向け）

同じソースから生成した信頼できる deb を使う。一般ユーザーで次の順に実行する。検証には Python 3.12 以降を使い、出力先には未使用の絶対パスを渡す。

```sh
bash scripts/package-linux.sh "$DEB" "$OUT"
bash scripts/test-linux-portable.sh "$ARCHIVE" "$REPORT_DIR"
```
