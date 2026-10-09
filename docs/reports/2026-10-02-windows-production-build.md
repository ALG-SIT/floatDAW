# Windows 製品ビルド

Windows 11 Home / x86_64-pc-windows-msvc で製品ビルドが成功した。対象は `e01c0bc` を取り込んだ `fix/windows-verification` の作業ツリーで、直前のWindows修正（未コミット）を含む。新規の実装変更は行っていない。

## 実行

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build_windows_installer.ps1
```

`npm ci`、プラグイン補助バイナリの `cargo build --release`、フロントエンドの `npm run build`、Tauri の release ビルド、WiX/MSI と NSIS の生成が、exit 0 で完了した。DebugBundle と e2e feature は指定していない。ログは ignored の `tmp/windows-production-20261002/build.log` に保存した。

## 成果物

| ファイル（リポジトリルートからの相対パス） | bytes | SHA-256 |
| --- | ---: | --- |
| `target/release/bundle/nsis/Float DAW_0.1.0_x64-setup.exe` | 16,178,272 | `6283804df7c348b84f892871318748837b14a3e1564748c972b8375af452139e` |
| `target/release/bundle/msi/Float DAW_0.1.0_x64_en-US.msi` | 25,804,800 | `018bdad010626968454c1bdcddd33f00feaf1a862ce240d8ffe89f899b362975` |

ハッシュは `target/release/bundle/SHA256SUMS.txt` にも保存した。Windows Installer API で MSI を読み取り専用で開き、File table に本体、`float-plugin-host.exe`、`float-vst3-scanner.exe`、`floatctl.exe` が含まれることを確認した。これらの生成物はコミットの対象にしない。

## 起動確認

Vite のポート 1420 に listener がない状態で、生成された `target/release/float-desktop.exe` を、検証専用の project と config、および `--new-project --non-interactive --automation --automation-http-port 0` で起動した。検証時のみ WebView2 の CDP をポート 9224 で有効にした。

実 WebView2 は `http://tauri.localhost/` の同梱フロントエンドを表示した。トラックの追加、Save、Export WAV ダイアログの表示が成功した。トラックは 1 本、revision は 1、観測区間の pageerror は 0 件。バックエンドは WASAPI、48 kHz、480 frames で稼働していた。画像は `tmp/windows-production-20261002/release-ui.png`、状態は `smoke.json` と `backend-final.json` に保存した。保存後に shutdown し、検証プロセスを終了した。

初回の観測スクリプトは、デバッグ用の `__FLOAT_AUTOMATION__` の存在を待ち、timeout した。製品側にはこの hook がないため、通常の DOM と Tauri の読み取り専用 `query_state` による確認に切り替えた。製品にテスト用の hook や e2e は追加していない。

## 未検証の範囲

インストーラーは、生成と同梱の確認までを対象とする。次の項目は未検証である。

- インストールとアンインストール
- クリーンな PC での WebView2 の導入
- コード署名
- 長時間の再生
- 外部プラグイン

GitHub への push、公開、Actions の実行は行っていない。
