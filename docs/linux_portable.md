# Float DAW Linux 展開版

アプリのインストールは不要。OS の共有ライブラリは同梱しない。Debian 13 / Ubuntu 26.04 の amd64 では GTK 3、WebKitGTK 4.1、ALSA、D-Bus、libstdc++ が必要。Debian 13 でビルドした版には glibc 2.38 以上が必要。`--no-audio` でも起動時にこれらを読み込む。`ldd ./float-desktop` で不足を確認する。

配布元を確認し、同じディレクトリで `sha256sum -c <アーカイブ名>.sha256` を実行してから、実行可能な場所に `tar -xzf <アーカイブ名>` で展開する。展開先のファイルは別々に移動しない。コマンドの一覧と操作の手順は `floatctl guide` でも読める。

## VST3（実験的）

`~/.vst3`、`/usr/local/lib/vst3`、`/usr/lib/vst3` または `FLOAT_VST3_SEARCH_PATHS` で追加した場所にバンドルごと置く。スキャナと音声処理の子プロセスは `Name.vst3/Contents/<arch>-linux/Name.so` を開く。`<arch>` は Float の実行ファイルに対応する `x86_64` または `aarch64` など。単体ファイルの `.vst3` も引き続き読み込める。`./float-vst3-scanner --capabilities` が `vst3_sdk_bridge: false` を返す開発ビルドでは読み込めない。専用画面はこの検証の対象外（#129）。

スキャンで見つかった VST3 を挿入しても原音のままで、`float-plugin-host` が `sandbox shared memory failed: Cannot allocate memory` と出力した場合は、Bash で `ulimit -Sl`（現在の上限）と `ulimit -Hl`（引き上げ可能な上限）を確認する。単位は KiB。8192（8 MiB）ではホストが共有メモリをロックできない。

配布版の検証では 262144（256 MiB）に設定している。これは必要最小値ではない。現在の上限が低く、262144 まで引き上げられる場合は、`ulimit -Sl 262144` を実行して同じシェルから Float を起動する。引き上げられない場合は管理者に `memlock` の設定変更を依頼し、再ログインして上限を確認する。

開発時は [ADR-0029](adr/0029-vst3-sdk-cmake-example-build.md) の SDK とサブモジュール、CMake、C++ コンパイラ、Python 3 を用意し、リポジトリのルートで次を実行する。検証スクリプトは一時ディレクトリに ADelay をビルドし、画面・音声機器なしでスキャン、Agent API による挿入と遅延時間の変更、Undo、保存・再読込、WAV 出力を確かめる。

```sh
export STEINBERG_VST3_SDK_DIR="$PWD/external/vst3sdk"
cargo build --locked --bin float-desktop --bin floatctl --bin float-vst3-scanner --bin float-plugin-host
bash scripts/verify-linux-vst3.sh "${CARGO_TARGET_DIR:-target}/debug"
```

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

Unix ではソケットの `bind` が権限エラー（`EPERM` / `EACCES`）のときだけ、本体が `127.0.0.1` の HTTP だけで待ち受ける。`floatctl` は `automation.json` を見て接続先を選ぶので、使い方は変わらない。`automation.json` の `socket_path` が空で `http_url` があれば HTTP のみ。両方あれば Unix ソケットを使う。モード `0600` のソケットと異なり、HTTP には同じマシンの他ユーザーも接続できるが、起動ごとのトークンがなければ操作もイベント購読もできない。常駐 MCP ブリッジのソケットも権限で拒否された場合、ヘッドレス起動は常駐ブリッジなしで続行する。`floatctl` からの操作は影響を受けない。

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

## `.floatproj` のダブルクリック（deb）

deb は Desktop Entry（`Exec=float-desktop %f`）と、`*.floatproj` を `application/x-floatdaw-project` に結ぶ MIME 定義（`/usr/share/mime/packages/float-daw-project.xml`）を入れる。導入時に dpkg の trigger が MIME データベースと `mimeinfo.cache` を更新するため、ファイルマネージャーのダブルクリックは `float-desktop <path>.floatproj` で起動する。ファイルを複数選ぶと、ファイルごとに別プロセスが起動する（起動中のウィンドウへの切り替えは未対応）。展開版（tar.gz）は関連付けを登録しない。

テンプレートは `apps/desktop/src-tauri/linux/` にあり、`tauri.conf.json` の `bundle.linux.deb` と `bundle.linux.rpm` が `desktopTemplate` と `files` で参照する。rpm も同じ設定だが、受け入れ試験は未整備。

導入した Ubuntu で関連付けを確かめる（`sudo` 権限か root、xdg-utils・desktop-file-utils・shared-mime-info・libglib2.0-bin が要る）。

```sh
bash scripts/verify-linux-file-association.sh --install-deb "$DEB"   # 導入して検査
bash scripts/verify-linux-file-association.sh --system               # 導入済みを検査
bash scripts/verify-linux-file-association.sh --root "$EXTRACTED"    # 展開した木を使い捨ての XDG 領域で検査（root 不要）
xvfb-run -a bash scripts/verify-document-launch.sh --bin-dir /usr/bin --gui
```

最初の3つは MIME 型、既定アプリ、`Exec` のファイル引数、`desktop-file-validate` を検査する。最後は文書パスだけを渡した起動（headless）と、`gio open` による Desktop Entry 経由の GUI 起動で、同じプロジェクトが開くことを `floatctl state` で確かめる。Release workflow の `linux-portable` job が同じスクリプトを実行する。
