# しきそうかん plugin-host 停止監査（2026-10-01）

## 観測

- `tmp/shikisou0101/first-shutdown.json` は、shutdown RPCから **1.059秒後**に14個の `float-plugin-host` が残り、全PIDのPPIDが1だったことを記録する。PIDは 4548, 4549, 4564, 4799, 5725, 5726, 24048, 24050, 24051, 24088, 24090, 24099, 24106, 24107。
- 記録ファイルの更新時刻（mtime）は16:08:41 JST。16:10:09 JST（07:10:09 UTC）に、読み取りのみの `ps -p <14 PID> -o pid=,ppid=,comm=` を実行したところ、14 PIDすべてが存在しなかった。記録時刻から少なくとも約88秒後には消失していた。個々の終了時刻は観測しておらず、正確な残存時間は不明。
- `~/Library/Logs/DiagnosticReports` と `/Library/Logs/DiagnosticReports` をファイル名で照合した。15:53 JST以降に作成された `float-plugin-host` / Kontakt / Raum / Ozone 関連のレポートは見つからなかった。該当名で見つかった唯一の古いレポートは `float-plugin-host_2026-10-01-074149_Mac-Studio.hang`（mtime 07:48:36 JST）で、今回の確認の時間範囲より前である。
- この確認は、指定した14 PIDの現在の状態と、ファイル名・mtimeに限る。別のruntimeが起動したplugin-hostや、レポートがないことから、クラッシュ全般の不在は推論しない。

## 判定

shutdown直後に14の子プロセスが孤児化していた事実は確認できる。少なくとも記録から約88秒後の再確認時には、その14 PIDは残っていなかった。個別の終了時刻は未観測。

## Dock表示とbundle identity

- 現行の `float-plugin-host` は、Tauri `externalBin` で生の実行ファイルとして同梱される。実bundleでは `Float DAW.app/Contents/MacOS/float-plugin-host` に配置される（`apps/desktop/src-tauri/tauri.conf.json`、`docs/reports/2026-09-28-au-vst3-hosting-verification.md`）。AU/VST3の spawn は `crates/float-plugin-sandbox/src/lib.rs` で `Command::new(executable).spawn()` によって行う。専用の `.app` / `Info.plist` の生成は `apps/desktop/scripts/prepare-sidecars.mjs` にない。
- 子hostは、entryでAppKitを初期化してAccessory policyを設定する。AU/VST3の初期化後と実行loop中にも再設定する（`crates/float-plugin-sandbox/src/bin/float-plugin-host.rs:28`、`src/native_editor.mm:7-16`、`src/lib.rs:3636-3638,4230-4232`）。したがって、観測されたDock登録はpolicy値だけでは説明できない。
- `tmp/shikisou0101/dock-apps-before.json` のOS application metadataは23件。内訳は、親runtime 1件が `ChatGPT / com.openai.codex / policy 0`、22 hostがすべて `ChatGPT / com.openai.codex / policy 1`。生の実行ファイルをCodex/ChatGPTのプロセス識別子で起動したとき、ホスト側のbundle identityが各プラグインの子に関連付いたことを強く示す証拠である。
- 作業用の回避策では、productionとhostの専用bundleを作成した。host の `Info.plist` に `CFBundleIdentifier=local.floatdaw.production.pluginhost`、`CFBundleExecutable=float-plugin-host`、`LSUIElement=true` を設定し、そのbundle内の実行ファイルを起動した。`dock-apps-wrapped.json` は、親1件 `Float Production / local.floatdaw.production / policy 0`、host 22件 `Float Plugin Host / local.floatdaw.production.pluginhost / policy 1` を記録する。独立したapp identityを与えると、OS metadataが意図どおり分離されることを確認した。
- CUAのDockスクリーンショットの取得はtimeoutした。wrapped状態でDockにタイルが描画されないことまでは、視覚的に確認できていない。metadataの結果はDock app identityの検証であり、Dock画面上で見えないことの証明ではない。

## 既存テストと不足

- `native_editor.rs:226-234` のmacOS単体テストは、Accessory policyの値が1になることを確認する。
- `tests/live_editor.rs:13-60` のignore付きの実機テストは、Kontakt AU/VST3で、vendor初期化後とeditor open後のpolicy値、editor寸法、close、shutdownを確認する。
- どちらも、`NSRunningApplication` のbundle identifier、独立host bundleのplist、LaunchServices identity、Dockのタイル表示は検査しない。既存の成功はpolicyの確認であり、今回のOS metadataとDockの問題はカバーしていなかった。

今回のDock増殖については、Accessory policyが1でも、生のhost binaryのOS application identityが `com.openai.codex` となったことを直接確認した。専用の `.app` wrapperは、metadata上の回避策として期待どおり動作した。Dockのスクリーンショットが取れていないため、恒久対策の見た目の最終確認は未完了である。
