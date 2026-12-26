# Float DAW Flatpak 試験配布（#259）

既存の Linux 展開版をそのまま入力にするローカル実験です。リリース CI、deb、展開版の仕様は変更しません。Flathub への提出、自動更新、署名済み配布は対象外です。

## 作成・導入・起動・削除

Linux x86_64 の一般ユーザーで実行します。必要なものは Flatpak、`flatpak-builder`、Bash、GNU coreutils と、信頼できる `float-daw-*-linux-amd64.tar.gz` です。入力の SHA-256 は配布元の `.sha256` など信頼できる記録で照合します。バンドル作成には GNOME SDK 50、実行には GNOME Platform 50 を使います。Platform の GTK 3、WebKitGTK 4.1、ALSA、D-Bus 等を使用し、ホストの共有ライブラリをコピーしません。

```bash
# 初回のみ。ここでの Flathub は GNOME ランタイムの導入元です。
flatpak remote-add --user --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak install --user flathub org.gnome.Platform//50 org.gnome.Sdk//50

# リポジトリのルート。ARCHIVE は実物、OUT はまだ存在しないパス。
ARCHIVE=/path/to/float-daw-VERSION-linux-amd64.tar.gz
OUT="$PWD/artifacts/linux-flatpak"
mkdir -p "$(dirname "$OUT")"
read -r SHA256 _ < "$ARCHIVE.sha256"
bash packaging/flatpak/build.sh "$ARCHIVE" "$SHA256" "$OUT"
(cd "$OUT" && sha256sum -c float-daw.flatpak.sha256)
flatpak install --user --bundle "$OUT/float-daw.flatpak"
flatpak info --user --show-permissions com.floatdaw.desktop//experimental
flatpak run --user com.floatdaw.desktop//experimental

# アプリのみ削除。アプリのデータは残す。
flatpak uninstall --user com.floatdaw.desktop//experimental
```

作成スクリプトは作業用コピーの SHA-256 を検証し、既存の ELF とリソース、ライセンス・第三者通知を保持して `.flatpak` とチェックサムを生成します。Rust や UI は再ビルドせず、SDK インストール後のパッケージ作成で追加ソースをダウンロードしません。SHA-256 は入力確認用で、署名による配布元認証ではありません。同じ入力・マニフェストから手順を再実行できますが、ランタイムのコミットや OSTree の時刻を固定したバイト単位の再現ビルドではありません。

## 権限と使える範囲

| 領域 | 既定の設定と制約 |
| --- | --- |
| 画面 | `wayland` と `fallback-x11`、X11/XShm 用 `ipc`、WebView 描画用 `dri`。X11 フォールバックと IPC 共有は Wayland 単独より分離が弱くなります。デスクトップにメニューとアイコンを登録しますが、`.floatproj` の MIME 関連付けやダブルクリック起動は登録しません。 |
| プロジェクト・書き出し | ホーム、Documents、ホスト全体の権限は付けません。確実に読み書きできる永続領域はアプリ専用の `~/.var/app/com.floatdaw.desktop/data/` です。ホスト側からここにプロジェクトや素材をコピーできます。ポータルで選んだファイル以外へのアクセスや、隣接ファイル、外部参照、任意のホストパスへの書き出しは保証しません。データを消す前に必要なファイルを退避してください。 |
| 音声・MIDI | Linux 音声用に `--socket=pulseaudio` を許可します（PipeWire の `pipewire-pulse` を含む）。この権限は出力専用ではなく、マイク入力、および Flatpak が公開する `/dev/snd` の ALSA・MIDI 機器にも及びます。`--device=all` は付けません。PCM デバイス選択、実機入出力、ハードウェア MIDI、低レイテンシーは未保証です。オフライン編集・書き出しにはデバイスが不要です。 |
| 外部プラグイン・音源 | ホストの VST3/CLAP ディレクトリや OS ライブラリを既定で公開しません。補助バイナリと `factory/` は同梱しますが、外部プラグインのスキャン、ロード、独自 GUI、ホスト側の音源ライブラリは検証対象外です。 |
| CLI・MCP | `flatpak run --user --command=sh com.floatdaw.desktop//experimental` で同じサンドボックスに入り、`floatctl guide` を実行できます。CLI と headless runtime を同じサンドボックスに置く Unix ソケット経路だけを自動検証します。ホストの CLI/MCP からの接続、ホストへの実行委譲、外部クラウド接続は対象外です。ネットワーク共有、広い D-Bus 権限、ホスト実行権限は付けません。 |

## 検証

```bash
# 未インストールでも実行可能。flatpak-builder があれば構文検証も実行。
python3 -B -m unittest discover -s packaging/flatpak -p 'test_*.py' -v
ruff check packaging/flatpak
ruff format --check packaging/flatpak
shellcheck packaging/flatpak/build.sh
shfmt -d -i 2 packaging/flatpak/build.sh
desktop-file-validate packaging/flatpak/com.floatdaw.desktop.desktop
appstreamcli validate --no-net packaging/flatpak/com.floatdaw.desktop.metainfo.xml

# 一般ユーザーとして実バンドルを導入後、追加権限や override なしで実行。
python3 packaging/flatpak/verify.py
```

`verify.py` は導入済みバンドルと実効 sandbox の権限、ホスト上の検証ファイルの不可視性、ネットワーク名前空間の分離、全実行ファイルの動的依存を検査し、`/dev/snd` の可視性を記録します。GNOME Platform の Python を使い、検証コードは標準入力で渡すため、SDK やホストのソースディレクトリをサンドボックスにマウントする必要はありません。GUI・音声機器・HTTP ポートを使わず、アプリ内の一時ディレクトリでディレクトリ形式の `.floatproj`（`project.json` を含む） を作成し、内蔵音源と MIDI の編集、保存、終了、再起動、非無音プレビュー、WAV の完了と PCM の実サンプルを確認します。結果は JSON を標準出力に出し、失敗は非 0 で終了します。RPC 発見情報、プロジェクト、WAV はレポートに含めません。

Debian 系ホストで `/etc/alternatives` を指す日本語フォントの別名がサンドボックス内でリンク切れになるため、アプリ専用の Fontconfig 設定でその 2 つの別名を除外します。実体のフォントは利用可能です。日本語表示にはホスト側の日本語フォントが必要です。`verify.py` は `fc-match :lang=ja` の選択先が読み取れることだけを確認します。日本語グリフの有無や描画は GUI で別途確認してください。

GUI は別途、デスクトップセッションでウィンドウが描画されること、アプリ専用ディレクトリにプロジェクトを保存できること、再起動して同じファイルを開けることを確認してください。デバイスやポータルの結果は、ヘッドレスの検証結果と区別して記録します。
