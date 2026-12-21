# Float DAW Linux 展開版

アプリのインストールは不要。OS の共有ライブラリは同梱しない。Debian 13 / Ubuntu 26.04 の amd64 では GTK 3、WebKitGTK 4.1、ALSA、D-Bus、libstdc++ が必要。Debian 13 でビルドした版には glibc 2.38 以上が必要。`--no-audio` でも起動時にこれらを読み込む。`ldd ./float-desktop` で不足を確認する。

配布元を確認し、同じディレクトリで `sha256sum -c <アーカイブ名>.sha256` を実行してから、実行可能な場所に `tar -xzf <アーカイブ名>` で展開する。展開先のファイルは別々に移動しない。コマンドの一覧と操作の手順は `floatctl guide` でも読める。

## 起動

画面（`DISPLAY` / `WAYLAND_DISPLAY`）と音声機器、外部通信がなくても起動できる。

```sh
# 展開したディレクトリ内から実行。新規のプロジェクト名を使う。
CTL="$PWD/floatctl"
P="$HOME/example.floatproj"
"$CTL" guide
"$CTL" launch --project "$P" --new-project --no-audio --http-port 0
"$CTL" --project "$P" state
```

`launch` はRPCの確立を待って戻る。プロジェクトの`.floatdaw/`には起動ごとのtokenを含む`automation.json`が作られるため、レポートやGitへコピーしない。再起動するときは`launch --project "$P" --no-audio`とし、`--new-project`を付けない。

## 編集

`describe` と `get_command_schema` で利用可能なコマンドと引数を取得する。長いJSONはJSON-linesのファイルにして `script` で実行する。一括反映は1つの `apply_batch` にまとめる。

```sh
"$CTL" --project "$P" describe
"$CTL" --project "$P" get_command_schema '{"kind":"add_track"}'
```

## 書き出し

`export_audio` と `render_preview` はファイルへレンダリングする。`export_audio` への応答はジョブの開始を意味し、完了と失敗はautomationストリームの `float://export-progress` 終端イベントで判別する。出力ファイルは完了イベントを待ってから検査する。書き出しの完了を待たずに終了すると、exit 0でもWAVが残らないことがある。

## 終了

`shutdown` は保存しない。編集した場合は先に `save_project` を実行し、`state` の `has_unsaved_changes=false` を確認する。書き出しが完了するまで終了しない。プロセスの終了とsession lockの解放を待つ。

```sh
"$CTL" --project "$P" save_project '{}'
"$CTL" --project "$P" state
"$CTL" --project "$P" shutdown
```

強制中断しても保存済みの内容は残り、次回の `launch` が回復する。

## 配布物の作成と検証（開発者向け）

同じソースから生成した信頼できる deb を使う。一般ユーザーで次の順に実行する。検証には Python 3.12 以降を使い、出力先には未使用の絶対パスを渡す。

```sh
bash scripts/package-linux.sh "$DEB" "$OUT"
bash scripts/test-linux-portable.sh "$ARCHIVE" "$REPORT_DIR"
```

deb と展開版のチェックサム、`sha256sum -c` による検証、受け入れ試験を1コマンドで行うには `scripts/release-linux.sh` を使う。`$OUT` には空のディレクトリを渡す。ランタイムライブラリと Python 3.12 が入った環境で一般ユーザーとして実行する。

```sh
bash scripts/release-linux.sh "$DEB" "$OUT"
```

GitHub では `.github/workflows/release.yml` の `linux-portable` job が同じ手順を `v*` タグのpushか手動実行で行う。deb をビルドし、展開版とチェックサムを作り、受け入れ試験を通した成果物をworkflow artifactへ置く。`publish` 入力またはタグでのみ draft release へアップロードし、公開はこの自動化の範囲外で個別に判断する。
