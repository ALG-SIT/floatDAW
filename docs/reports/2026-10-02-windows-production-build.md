# Windows 製品ビルド

2026-10-02、Windows 11 Home / x86_64-pc-windows-msvcで製品ビルドが成功した。
`e01c0bc` を取り込んだ `fix/windows-verification` の作業ツリーを使用し、
直前のWindows修正（未コミット）も含めた。新規の実装変更は行っていない。

## 実行

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build_windows_installer.ps1
```

`npm ci` → プラグイン補助バイナリの `cargo build --release` →
フロントエンドの `npm run build` → Tauriのreleaseビルド → WiX/MSI・NSIS生成が
exit 0で完了した。DebugBundleとe2e featureは指定していない。
ログは ignored の `tmp/windows-production-20261002/build.log`。

## 成果物

| ファイル（リポジトリルートからの相対パス） | bytes | SHA-256 |
| --- | ---: | --- |
| `target/release/bundle/nsis/Float DAW_0.1.0_x64-setup.exe` | 16,178,272 | `6283804df7c348b84f892871318748837b14a3e1564748c972b8375af452139e` |
| `target/release/bundle/msi/Float DAW_0.1.0_x64_en-US.msi` | 25,804,800 | `018bdad010626968454c1bdcddd33f00feaf1a862ce240d8ffe89f899b362975` |

ハッシュは `target/release/bundle/SHA256SUMS.txt` にも保存した。
Windows Installer APIでMSIをread-onlyに開き、File tableに本体、
`float-plugin-host.exe`、`float-vst3-scanner.exe`、`floatctl.exe` があることを確認した。
これらの生成物はコミット対象にしない。

## 起動確認

Viteの1420にlistenerがない状態で、生成された `target/release/float-desktop.exe` を
検証専用project/configと `--new-project --non-interactive --automation
--automation-http-port 0` で起動した。検証時のみWebView2のCDPを9224に有効化した。

実WebView2は `http://tauri.localhost/` の同梱フロントエンドを表示し、トラック追加、
Save、Export WAVダイアログの表示が成功した。1 track、revision 1、観測区間の
pageerror 0。backendは WASAPI / 48 kHz / 480 frames、running。
画像は `tmp/windows-production-20261002/release-ui.png`、状態は `smoke.json` と
`backend-final.json`。保存後にshutdownし、検証プロセスを終了した。

初回の観測スクリプトはdebug用 `__FLOAT_AUTOMATION__` の存在を待ってtimeoutした。
製品側にそのhookがないため、通常のDOMとTauriのread-only `query_state` に切り替えて
上記を確認した。製品にテストhookやe2eを追加していない。

インストーラーは生成・同梱確認まで。インストール／アンインストール、クリーンPCでの
WebView2導入、コード署名、長時間再生、外部プラグインは今回未検証。
GitHubへのpush／公開／Actions実行は行っていない。
