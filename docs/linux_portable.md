# Float DAW Linux 展開版

Fedora 向け RPM と GUI 向け AppImage は [Linux のインストールとネイティブ配布物](https://github.com/ALG-SIT/floatDAW/blob/main/docs/linux_native_packages.md) を参照。

展開版（tar.gz）はインストール不要。OS の共有ライブラリは同梱しない。配布する版は Ubuntu 24.04 でビルドするので、glibc 2.39 以上の環境を前提にする（実際の下限は Release workflow の「Record glibc floor of shipped binaries」に実行ファイルごとに記録される）。Debian 13 と Ubuntu 26.04 では使い方に合わせて次を用意する。

- **GTK なしで編集・書き出し**：展開先の `floatctl launch` は、`--no-audio` の有無によらず隣の `float-headless` を使う。`--no-audio` を付ければ音声機器も不要だが、ALSA と D-Bus の共有ライブラリは起動時に必要。最小環境では `apt-get install --no-install-recommends libasound2t64 libdbus-1-3 libstdc++6` を実行し、`ldd ./float-headless` で不足を確認する。GUI に依存する外部プラグインの動作は別途確認が必要。
- **GUI**：`float-desktop` には上記に加え GTK 3 と WebKitGTK 4.1 が必要。`ldd ./float-desktop` で確認する。deb は GUI 用のパッケージなので、ヘッドレス操作だけに使う場合も GTK の依存関係をインストールする。GTK を導入できない環境では展開版を使う。

展開版には `floatctl`、`float-headless`、`float-desktop`、`float-plugin-host`、`float-vst3-scanner`、`float-mp3-encoder` と `factory/`、`third-party/`、ライセンス等が入る。`float-headless` のない旧い展開版では `float-desktop --headless` を使うため、ヘッドレスでも GTK が必要。

配布元を確認し、同じディレクトリで `sha256sum -c <アーカイブ名>.sha256` を実行してから、実行可能な場所に `tar -xzf <アーカイブ名>` で展開する。展開先のファイルは別々に移動しない。コマンドの一覧と操作の手順は `floatctl guide` でも読める。

## VST3（実験的）

`~/.vst3`、`/usr/local/lib/vst3`、`/usr/lib/vst3` または `FLOAT_VST3_SEARCH_PATHS` で追加した場所にバンドルごと置く。スキャナと音声処理の子プロセスは `Name.vst3/Contents/<arch>-linux/Name.so` を開く。`<arch>` は Float の実行ファイルに対応する `x86_64` または `aarch64` など。単体ファイルの `.vst3` も引き続き読み込める。`./float-vst3-scanner --capabilities` が `vst3_sdk_bridge: false` を返す開発ビルドでは読み込めない。専用画面はこの検証の対象外（#129）。

Linux では共有メモリの固定上限が 8 MiB でも 0 でも、設定を変えずに VST3 を使える。Float はサンドボックスの起動時に `RLIMIT_MEMLOCK` のソフト上限をハード上限まで引き上げ、固定できない場合も処理を続ける。`plugin_health` の `transport_locked` が `false` なら、親または子で固定できなかったことを示す。

固定なしでは、メモリが逼迫するとページの読み込みで音が途切れることがある。上限は Bash の `ulimit -Sl`（現在値）と `ulimit -Hl`（ハード上限）で確認できる（単位は KiB）。共有メモリは `/dev/shm` に確保し、作成や容量の確保に失敗した場合は一時ディレクトリを使う。

開発時は [ADR-0029](adr/0029-vst3-sdk-cmake-example-build.md) の SDK とサブモジュール、CMake、C++ コンパイラ、Python 3 を用意し、リポジトリのルートで次を実行する。検証スクリプトは一時ディレクトリに ADelay をビルドし、画面・音声機器なしでスキャン、Agent API による挿入と遅延時間の変更、Undo、保存・再読込、WAV 出力を確かめる。

```sh
export STEINBERG_VST3_SDK_DIR="$PWD/external/vst3sdk"
cargo build --locked --bin float-desktop --bin float-headless --bin floatctl --bin float-vst3-scanner --bin float-plugin-host
bash scripts/verify-linux-vst3.sh "${CARGO_TARGET_DIR:-target}/debug"
```

## 起動

画面（`DISPLAY` / `WAYLAND_DISPLAY`）と音声機器、外部通信がなくても起動できる。

```sh
# 展開したディレクトリ内から実行。新規のプロジェクト名を使う。
CTL="$PWD/floatctl"
P="$HOME/example.floatproj"
"$CTL" guide
"$CTL" launch --project "$P" --new-project --no-audio --http-port 0 >/dev/null
# 発見情報のうち PID だけを使い、起動した実行ファイルを確認する（Python 3）。
pid=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["pid"])' "$P/.floatdaw/automation.json")
readlink "/proc/$pid/exe"  # 展開先の float-headless
"$CTL" --project "$P" state
```

`launch` はRPCの確立を待って戻る。プロジェクトの`.floatdaw/`には起動ごとのtokenを含む`automation.json`が作られるため、レポートやGitへコピーしない。再起動するときは`launch --project "$P" --no-audio`とし、`--new-project`を付けない。

Unix ではソケットの `bind` が権限エラー（`EPERM` / `EACCES`）のときだけ、本体が `127.0.0.1` の HTTP だけで待ち受ける。`floatctl` は `automation.json` を見て接続先を選ぶので、使い方は変わらない。`automation.json` の `socket_path` が空で `http_url` があれば HTTP のみ。両方あれば Unix ソケットを使う。モード `0600` のソケットと異なり、HTTP には同じマシンの他ユーザーも接続できるが、起動ごとのトークンがなければ操作もイベント購読もできない。常駐 MCP ブリッジのソケットも権限で拒否された場合、ヘッドレス起動は常駐ブリッジなしで続行する。`floatctl` からの操作は影響を受けない。

読み取り専用の `HOME` では、プロジェクトを別の書き込み可能な場所に置き、短い絶対パスの専用ディレクトリ（0700）を `FLOAT_WORK_DIR` に指定して、起動・操作・再読込・判定で共有する。`FLOAT_CONFIG_DIR` だけでは単一ファイル `.floatproj` の展開先は変わらない。一時領域が再接続で消える環境では、入力アーカイブと回収した成果物を永続領域に別途保存する。

HTTP の自動フォールバックを検証する際は `--http-port` を指定しない。平文のループバック接続でも、ビルドによっては HTTP クライアントの初期化に有効なシステム CA 束が必要で、不足すると `describe: builder error` になる。既定の束が使えないときは、承認済みの読み取り専用 CA 束を `SSL_CERT_FILE` で指定する。利用できる束がない、または `ldd` で必要な共有ライブラリが不足している場合は停止し、依存関係や検証を迂回しない。

## 編集

`describe` と `get_command_schema` で利用可能なコマンドと引数を取得する。長いJSONはJSON-linesのファイルにして `script` で実行する。一括反映は1つの `apply_batch` にまとめる。

```sh
"$CTL" --project "$P" describe
"$CTL" --project "$P" get_command_schema '{"kind":"add_track"}'
```

## 書き出し

`export_audio` はファイルへレンダリングし、`render_preview` はファイルを書き出さずメモリ上の `PreviewResult` JSON（PCM 音声配列 `audio` と解析値 `analysis`）を返す。`export_audio` は既定ではジョブの開始のみを返し、完了と失敗はautomationストリームの `float://export-progress` 終端イベントで判別する。引数に `"wait": true`（必要なら `"timeout_ms"` も指定）を渡すと完了イベントを待ってから応答する。`"timeout_ms"` を超過してタイムアウト応答になってもバックグラウンドの書き出しジョブは自動キャンセルされず継続するため、停止するには `cancel_export` を呼ぶ。出力ファイルは完了を待ってから検査する。書き出しの完了を待たずに終了すると、exit 0でもWAVが残らないことがある。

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

出荷する tar.gz を空のディレクトリに展開し、補助プログラムや音源を含むディレクトリ全体を読み取り専用で Docker に渡す。`--portable` なしは開発用の 2 本だけの検証になる。

```sh
PORTABLE=$(mktemp -d)
tar -xzf "$ARCHIVE" -C "$PORTABLE" --strip-components=1
scripts/verify-linux-headless.sh --portable "$PORTABLE" "$REPORT_DIR" debian:13-slim ubuntu:26.04
```

各環境の `cache.txt`、`ldd.txt`、`sha256.txt` と `report.json` で、GUI ライブラリの不在、実行ファイル、再起動前後の編集結果と WAV を確認する。

GitHub では `.github/workflows/release.yml` の `linux-portable` job が同じ手順を `v*` タグのpushか手動実行で行う。deb と展開版に加え、RPM と AppImage を作る。4 形式すべての受け入れ試験と個別の SHA-256 検査を通ってから workflow artifact へ置く。`publish` 入力またはタグでのみ draft release へアップロードし、公開はこの自動化の範囲外で個別に判断する。

### 音声・ミキサー検証（画面・音声機器不要）

導入済みの展開版または `.deb`（`/usr/bin`）に対し、画面（`DISPLAY` / `WAYLAND_DISPLAY`）と音声機器なしで音声レンダリング・ミキサー・WAV 書き出しを検証するには、Python 標準ライブラリと導入済み `floatctl` のみを使う `scripts/verify_linux_audio.py` を実行する。`export_audio` の `"wait": true` を用いて、`fidelity=full` と `degraded=false`、反復一致（`render_preview` と 48 kHz WAV）、-6 dB ゲイン比、左右パン、ミュート、solo、Undo 復元（音声と `query_state` の状態・revision）、44.1 / 48 / 96 kHz WAV の実フレーム数・非有限値・peak/RMS を判定し、JSON 結果を出力する。`--output` には未使用のディレクトリパスを渡し（既存ディレクトリは拒否する）、`report.json` のみを書き出す。`--report` でレポートのパスを個別に指定でき、`--bits-per-sample`（16/24/32、既定 24）で WAV のビット深度を変える。プロジェクトや `automation.json` を含む作業領域は一時ディレクトリに隔離し、`TMPDIR` と `FLOAT_WORK_DIR` もその配下へ向けるため、`floatctl` のログなどが共有の `/tmp` に残らない。異常時・タイムアウト・中断時も `cancel_export`・`shutdown` と作業領域の後始末を行う（異常時は非 0 で終了）。`launch` がタイムアウトして `automation.json` ができる前に `float-headless` または `float-desktop` が残った場合は、実行ユーザー自身の、この検証プロジェクトのパスを引数に持つこれらのランタイムだけを終了する（他のプロセスには触れない）。

時間の指定は次のとおり。

- `--timeout`（既定 120 秒）: `floatctl` の 1 コマンドあたりの上限。
- `--export-timeout`（既定 180 秒）: 1 回の書き出しの完了待ちの上限。
- `--total-timeout`（既定 600 秒）: 検証本体の上限で、後始末は含まない。後始末（`cancel_export` 最大 10 秒、`shutdown` 最大 20 秒、`automation.json` の削除待ち最大 20 秒、プロセス終了待ち最大 10 秒、強制終了の猶予最大 10 秒）が最悪で約 70 秒かかるため、全体では最大で約 670 秒になる。外側のタイムアウトはこれを見込んで設定する。
- `--keep-artifacts`: 作業領域（プロジェクト、書き出した WAV、`TMPDIR`）を残し、`report.json` の `work_dir` にパスを記す。`automation.json`（token を含む）は常に削除する。

失敗時は `report.json` の `error` に例外の種類とメッセージを入れる。

```sh
python3 scripts/verify_linux_audio.py --install-root "$EXTRACTED_OR_USR_BIN" --output "$REPORT_DIR"
```

既存の `golden_render_0082`（`cargo test -p float-engine --test engine_integration golden_render_0082::`）は、開発ツリー内の `float-engine` に対して参照 WAV とのサンプル単位の差分で内蔵 DSP やグラフ処理の回帰を検出する単体・統合回帰テストである。一方、`scripts/verify_linux_audio.py` は導入済みの Linux 配布物そのものを `floatctl` 経由で外側から駆動し、同梱バイナリとランタイム構成のもとでミキサー操作・Undo 復元・多サンプルレート WAV 書き出しの整合性と反復一致を確かめる配布物受け入れ検証を担う。

## `.floatproj` のダブルクリック（deb）

deb は Desktop Entry（`Exec=float-desktop %f`）と、`*.floatproj` を `application/x-floatdaw-project` に結ぶ MIME 定義（`/usr/share/mime/packages/float-daw-project.xml`）を入れる。導入時に dpkg の trigger が MIME データベースと `mimeinfo.cache` を更新するため、ファイルマネージャーのダブルクリックは `float-desktop <path>.floatproj` で起動する。ファイルを複数選ぶと、ファイルごとに別プロセスが起動する（起動中のウィンドウへの切り替えは未対応）。展開版（tar.gz）は関連付けを登録しない。

テンプレートは `apps/desktop/src-tauri/linux/` にあり、`tauri.conf.json` の `bundle.linux.deb` と `bundle.linux.rpm` が `desktopTemplate` と `files` で参照する。RPM は Fedora 44 で導入後と削除後の登録状態を検査する。

導入した Ubuntu で関連付けを確かめる（`sudo` 権限か root、xdg-utils・desktop-file-utils・shared-mime-info・libglib2.0-bin が要る）。

```sh
bash scripts/verify-linux-file-association.sh --install-deb "$DEB"   # 導入して検査
bash scripts/verify-linux-file-association.sh --system               # 導入済みを検査
bash scripts/verify-linux-file-association.sh --root "$EXTRACTED"    # 展開した木を使い捨ての XDG 領域で検査（root 不要）
xvfb-run -a bash scripts/verify-document-launch.sh --bin-dir /usr/bin --gui
```

最初の3つは MIME 型、既定アプリ、`Exec` のファイル引数、`desktop-file-validate` を検査する。最後は文書パスだけを渡した起動（headless）と、`gio open` による Desktop Entry 経由の GUI 起動で、同じプロジェクトが開くことを `floatctl state` で確かめる。Release workflow の `linux-portable` job が同じスクリプトを実行する。
