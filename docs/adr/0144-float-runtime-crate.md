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

## 残る PR

6 本目で Linux の `floatctl` の探索順、検証スクリプト、CI を扱う。7 本目で配布物に新しい入口を含める。

現状の `apps/desktop/src-tauri/factory/` はデスクトップが丸ごと同梱し、デモが同じ木のドラムと楽器を相対パスで参照する。
木を分割せず、共通クレートはビルド時にその場所から音源を埋め込む。配布時の `float-headless` がデモを探す場所と
資源ツリーの最終配置は、7 本目で一緒に決める。
