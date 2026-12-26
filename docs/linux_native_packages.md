# Linux 向け配布物（x86_64）

| 形式 | 用途 | `.floatproj` の関連付け |
| --- | --- | --- |
| deb | Debian / Ubuntu 系へのインストール | 登録する |
| RPM | Fedora 44 へのインストール | 登録する |
| AppImage | 必要な共有ライブラリのある Linux デスクトップで、アプリ自体をインストールせずに GUI を起動 | 登録しない。GUI から開くか、文書パスを起動時に渡す |
| [展開版 (tar.gz)](linux_portable.md) | GTK / WebKitGTK を入れないヘッドレス環境を含む、インストール不要の利用 | 登録しない |

ビルド環境は Ubuntu 24.04。ホストには互換性のある glibc（目安は 2.39 以上）が必要。配布元を確認し、各成果物と `.sha256` を同じディレクトリに保存して `sha256sum -c "$FILE.sha256"`（`FILE` は成果物のファイル名）を実行する。チェックサムは破損を検出するもので、署名の代わりではない。

## メインウィンドウのタイトルバー

Linux 版ではメニューとタイトルを同じ行に表示します。ウィンドウ操作ボタンの配置はデスクトップの設定に従います。外観を「システム」にするとタイトルバーに GTK のテーマを使い、「ライト」「ダーク」では本体の配色に合わせます。従来の表示に戻すには、起動時に環境変数 `GTK_CSD=0` を指定してください。メニューとショートカットの定義はどちらも同じです。

![Xfce での表示例。上が従来の表示、下が統合したタイトルバー](images/linux-header.png)

## Fedora 44: RPM

```sh
RPM='./Float.DAW-<version>-1.x86_64.rpm' # ダウンロードした実際のファイル名に置換
sha256sum -c "$RPM.sha256"
sudo dnf install "$RPM"
floatctl guide
# アプリを終了してから削除
sudo dnf remove float-daw
```

ALSA、D-Bus、GTK 3、WebKitGTK 4.1 などの依存関係は DNF が解決する。パッケージには GUI、`floatctl`、`float-headless`、プラグインホスト、VST3 スキャナ、MP3 エンコーダ、内蔵音源・デモ・ライセンスを含む。MIME 型は `application/x-floatdaw-project`。他のアプリを既定に設定済みの場合は、デスクトップの「アプリケーションで開く」から Float DAW を選ぶ。削除でユーザーのプロジェクトや設定は消去しない。

## Linux デスクトップ: AppImage

通常は実行ビットを付けて、デスクトップセッション内から起動する。通常起動は AppImage をマウントするため、利用可能な `/dev/fuse`、FUSE のユーザー空間ライブラリなどが要る（Ubuntu 24.04 は `libfuse2t64`）。コンテナや権限制限のあるホストでは通常起動ができないことがある。

```sh
IMAGE=$(realpath './Float.DAW_<version>_amd64.AppImage') # 実名に置換
sha256sum -c "$IMAGE.sha256"
chmod +x "$IMAGE"
"$IMAGE"                            # 通常起動。FUSE を使用
```

FUSE だけが利用できない場合は空のディレクトリで展開し、`AppRun` を使う。AppImage ファイルを直接起動する方式とは別で、展開実行には FUSE は不要。

```sh
mkdir float-daw-appimage
cd float-daw-appimage
"$IMAGE" --appimage-extract
./squashfs-root/AppRun               # または文書パスを引数に渡す
./squashfs-root/usr/bin/floatctl guide
```

どちらも対応する GUI セッションとホストのライブラリが必要で、FUSE なしで展開してもライブラリの不足は解消しない。特に ALSA、D-Bus、X11 / Xwayland、フォント（fontconfig / FreeType / HarfBuzz）、GL / EGL と Mesa などのグラフィックスタックは最小環境に入っていないことがある。Ubuntu 24.04 では `libasound2t64`、`libdbus-1-3`、`libstdc++6`、`libgtk-3-0t64`、`libwebkit2gtk-4.1-0`、`libxdo3`、`libgl1-mesa-dri` とデスクトップ用フォントを入れた環境を CI の起点とする。ヘッドレス専用機では [展開版](linux_portable.md) を使う。

## リリースで検証する範囲

`release.yml` は Tauri で deb / RPM / AppImage を同じビルドから生成し、deb から従来どおり tar.gz を作る。Linux の workflow artifact と draft release へのアップロード前に全形式の検証と各 SHA-256 を確認する。リリースの公開や、RPM / AppImage のアプリ内更新はこの処理の対象外。

- **RPM:** 新規 Fedora 44 コンテナに DNF で弱依存を無効にして導入し、検証専用ツールを追加する前に 6 実行ファイルの共有ライブラリを解決できることを確認する。一般ユーザーで MIME 型、既定アプリ、Desktop Entry の `%f` と GIO 登録を確認し、削除後に RPM データベース、配布ファイル、MIME 登録が残っていないことを検査する。
- **AppImage:** FUSE デバイスを渡していない Ubuntu 24.04 コンテナで、一般ユーザーが配布ファイルそのものを `--appimage-extract` で展開。Xvfb 上で抽出後の `AppRun` が文書パスを引き渡し、実際にそのプロジェクトを開くことも確認する。通常の FUSE 起動を確認したことにはならない。
- **両形式:** 配布物のヘルパー、音源・デモ・ライセンスの配置を検査する。画面・実音声機器なしで内蔵シンセ、同梱デモ、WAV / FLAC / MP3 / ALAC の書き出しと再読込、SDK の ADelay VST3 の探索とサンドボックス内処理を確認する。検証するのはその 1 プラグインであり、外部プラグイン全般やエディターの動作を保証しない。
- **手動確認:** Fedora の実デスクトップからのダブルクリック、AppImage の通常 FUSE 起動、実機の音声 / MIDI、GPU・Wayland 固有の描画、プラグインの専用 UI は CI の範囲外。必要に応じて配布対象機で別に確認する。

開発者は、同じコミットの SDK から `STEINBERG_VST3_SDK_DIR` を指定して `bash scripts/build-linux-vst3-fixture.sh "$BUILD_DIR"` を実行し、`$BUILD_DIR/VST3/Release/adelay.vst3` を用意する。`verify-linux-rpm.sh` は RPM と fixture を読み取り専用で渡した新規 Fedora 44 コンテナの root から、`verify-linux-appimage.sh` は上記ライブラリ、Python 3 と Xvfb / xauth（GUI 検証用）を備えた Linux の一般ユーザーで使う。どちらも第 1 引数に配布ファイル、第 2 引数に fixture を渡す。`--install-only`（RPM）と `--extract-only`（AppImage）はパッケージ構造確認用であり、製品の受け入れ試験全体を代替しない。
