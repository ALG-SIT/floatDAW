# ADR-0144: 表示に依存しない実行基盤を分ける

## 背景

Linux の動的ローダーは `main` に入る前に GTK と WebKitGTK を解決する。
`float-desktop --headless` が窓を作らなくても、共有ライブラリのない環境では引数を読む前に起動が失敗する。

## 決定（案 1）

`float-desktop` から `float-runtime` への一方向の依存にする。新しい `float-headless` は後者の実行ファイルとし、
起動引数の解析、VST3 キャッシュ移行、非対話起動、保存と終了を従来の入口と共有する。`--mcp-stdio` はデスクトップだけが扱う。
GUI の `--automation` も同じ RPC とセッションを使う。編集経路、権限、revision 検査、保存形式は変えない。

Tauri のコマンド、ダイアログ、窓、ハブの引き継ぎはデスクトップ側に残す。既存の公開パスは再公開で維持し、
内部状態を渡す代わりに必要な操作を公開する。GUI の試験からだけ使う観測と fixture は開発依存の `test-support` に限定する。
WebDriver 用の `e2e` とは独立させ、どちらも製品では有効にしない。

## 依存の境界

`float-runtime` の通常依存とビルド依存に、Tauri（`tauri*`、`tao`）と GTK（`gtk*`、`gdk*`、`webkit2gtk*`、`javascriptcore*`、`soup*`）を入れない。
Linux 向けの依存グラフには `wry` も入れない。`crates/float-runtime/tests/dependency_boundary.rs` が、どの OS で流しても Linux 向け（x86_64 と aarch64）のグラフとホストのグラフを検査する。

macOS と Windows のグラフには、`float-plugin-sandbox` を通る `wry` が残る。VST3 と AU の子プロセスがプラグインの編集画面を載せるための依存で、このクレートより前からある。
この ADR の目的は Linux で GTK なしに起動することなので、子プロセス側の依存の切り分けは対象にしない。同じ検査で、`wry` に直接依存するのが `float-plugin-sandbox` だけであることを確かめる。
macOS の `float-headless` は WebKit.framework をリンクする。macOS と Windows には `float-headless` を配布しない。

## 却下した案 2：同じパッケージの `gui` feature で切り替える

`--bin` ではパッケージの依存やビルドスクリプトを切り替えられない。feature で分けても、GUI と同時にビルドすると
Cargo が feature を統合するため、共通部に GUI 依存が戻ったことを見落としやすい。独立したパッケージなら依存木と単独ビルドで確認できる。

## ランタイムの選択と Linux の検証

`floatctl launch` は全 OS で `FLOAT_DESKTOP_BIN` を最優先する。指定がなければ、隣、`.app` の
`Contents/MacOS`、Windows のインストール先の順に探し、各ディレクトリ内で `float-headless` を
`float-desktop` より先に選ぶ。別の版を混ぜないため、隣に旧入口だけがあればそれを使う。
どこにもなければ PATH の `float-headless` を起動し、spawn が `NotFound` を返したときだけ
PATH の `float-desktop` を試す。起動後の失敗では切り替えない。`mcp_endpoint_info` は stdio 用に
新入口自身ではなく隣の `float-desktop` を返し、なければ `null` とする。

`backend` のビルド基底は配布用 `release.yml` の `linux-portable` と同じ `ubuntu-24.04` に固定する。
Ubuntu 26.04 でビルドした `float-headless` は Debian 13 の glibc 2.41 にない `log10f@GLIBC_2.43` を要求した。
基底を更新するときは両ジョブを一緒に更新し、GTK のない Debian 13 と Ubuntu 26.04 で再確認する。
旧入口は GTK があるホストで、隣に新入口を置かずに検証する。

## Linux への配布

Linux だけ、別クレートの `float-headless` を Tauri の `externalBin` に加える。deb では `/usr/bin`、
その deb から作る展開版では `floatctl` の隣に置く。デモと音源の相対参照を保つため `factory/` は分割せず、
deb では `/usr/lib/Float DAW` の下、展開版では実行ファイルと同じ階層に配置する。
GTK がない環境の利用者には GUI パッケージの依存を変えず、展開版を提供する。
出荷前に実際の tar.gz を展開し、補助プログラムとリソースを含めた状態で両コンテナを検証する。

macOS と Windows では Linux の GTK 依存の問題がなく、従来の `float-desktop --headless` が使える。
実行ファイルを重複して配布しない。`float-daw --mcp-stdio` は `float-desktop` を直接起動するため、
Linux では引き続き GTK が必要である。
