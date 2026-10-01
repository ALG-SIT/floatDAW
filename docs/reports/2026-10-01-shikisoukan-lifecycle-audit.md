# しきそうかん plugin-host shutdown audit (2026-10-01)

## 観測

- `tmp/shikisou0101/first-shutdown.json` はshutdown RPCから **1.059秒後**に14個の `float-plugin-host` が残り、全PIDのPPIDが1だったことを記録する。PIDは4548, 4549, 4564, 4799, 5725, 5726, 24048, 24050, 24051, 24088, 24090, 24099, 24106, 24107。
- 記録ファイルのmtimeは16:08:41 JST。16:10:09 JST（07:10:09 UTC）のread-only `ps -p <14 PID> -o pid=,ppid=,comm=`では14 PIDすべて不在。記録時刻から少なくとも約88秒後には消失していた。個々の終了時刻は観測しておらず、正確な残存時間は不明。
- `/Users/maluyuu/Library/Logs/DiagnosticReports` と `/Library/Logs/DiagnosticReports` をファイル名で照合。15:53 JST以降に作成された `float-plugin-host` / Kontakt / Raum / Ozone 関連reportは見つからなかった。該当名で見つかった唯一の古いreportは `float-plugin-host_2026-10-01-074149_Mac-Studio.hang`（mtime 07:48:36 JST）で、今回の時間窓より前。
- この確認は指定14 PIDの現在状態とファイル名/mtimeに限る。別runtimeが起動したplugin-hostや、reportがないことからクラッシュ全般の不在は推論しない。

## 判定

shutdown直後に14子プロセスが孤児化していた事実は確認できる。少なくとも記録から約88秒後の再確認時には、その14 PIDは残っていなかった。個別終了時刻は未観測。

## Dock表示とbundle identity

- 現行の `float-plugin-host` はTauri `externalBin`で生の実行ファイルとして同梱され、実bundleでは `Float DAW.app/Contents/MacOS/float-plugin-host` に配置される（`apps/desktop/src-tauri/tauri.conf.json`、`docs/reports/2026-09-28-au-vst3-hosting-verification.md`）。AU/VST3 spawnは `crates/float-plugin-sandbox/src/lib.rs` で `Command::new(executable).spawn()`。専用 `.app` / `Info.plist` の生成は `apps/desktop/scripts/prepare-sidecars.mjs` にない。
- 子hostはentryでAppKitを初期化してAccessory policyを設定し、AU/VST3初期化後と実行loop中にも再設定する（`crates/float-plugin-sandbox/src/bin/float-plugin-host.rs:28`、`src/native_editor.mm:7-16`、`src/lib.rs:3636-3638,4230-4232`）。従って、観測されたDock登録はpolicy値だけで説明できない。
- `tmp/shikisou0101/dock-apps-before.json` のOS application metadataは23件中、親runtime 1件が`ChatGPT / com.openai.codex / policy 0`、22 hostがすべて`ChatGPT / com.openai.codex / policy 1`。実行ファイルをCodex/ChatGPTのprocess identityで起動した際、ホスト側bundle identityが各plugin childに関連付いたという強い証拠。
- task-local workaroundはproductionとhostの専用bundleを作成し、host `Info.plist` に `CFBundleIdentifier=local.floatdaw.production.pluginhost`、`CFBundleExecutable=float-plugin-host`、`LSUIElement=true` を設定してそのbundle内の実行ファイルを起動した。`dock-apps-wrapped.json` は親1件`Float Production / local.floatdaw.production / policy 0`、host22件`Float Plugin Host / local.floatdaw.production.pluginhost / policy 1` を記録する。独立したapp identityを与えるとOS metadataが意図どおり分離されることを確認した。
- CUA Dock screenshotの取得はtimeoutし、wrapped状態でDockにタイルが描画されないことまでは視覚確認できていない。metadata結果はDock app identityの検証であり、Dock画面上の不可視性の証明ではない。

## 既存テストと不足

- `native_editor.rs:226-234` のmacOS単体テストはAccessory policy値が1になることを確認する。
- `tests/live_editor.rs:13-60` のignore付き実機テストはKontakt AU/VST3で、vendor初期化後とeditor open後のpolicy値、editor寸法、close、shutdownを確認する。
- どちらも`NSRunningApplication`のbundle identifier、独立host bundleのplist、LaunchServices identity、Dock tile表示を検査しない。既存成功はpolicyの確認であり、今回のOS metadata/Dock問題をカバーしていなかった。

今回のDock増殖については、Accessory policyが1でも生host binaryのOS application identityが`com.openai.codex`となったことを直接確認した。専用 `.app` wrapperはmetadata上の回避策として期待どおり動作した。Dock screenshotが取れていないため、恒久対策の見た目の最終確認は未完了。
