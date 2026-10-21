# 開発起動からホームへの復帰（2026-10-21）

## 原因と変更

`return_to_startup_hub`は、未保存確認と編集freezeの後にsession lockを解放し、同じ実行ファイルを別プロセスとして起動して元のアプリを終了する。`tauri dev`ではCLIが元のアプリの終了を検出するとViteも終了させるため、後継アプリのホームが画面サーバーを失っていた。外部プラグインを必要とせず、空プロジェクトでも再現した。

修正前の実行ファイルは変更開始時に`target/debug/float-desktop.exe`から保存したものを使った（checkoutは`026bc4d`。バイナリのビルドコミットまでは再検証していない）。通常のTauri CLIのCargo runnerだけをその実行ファイルへ向け、空プロジェクトからホームへ戻した。後継のホームは読み込みを開始したが、その後の`http://127.0.0.1:1420/`へのアクセスは`ECONNREFUSED`となった。ログ末尾には報告されたものと同じ`Failed to unregister class Chrome_WidgetWin_0. Error = 1412`も出た。このログだけをプラグインのクラッシュ原因とは扱わない。

Tauriを`run_return`で通常終了させた後、開発ビルドだけは後継の終了を待つ。WindowsのTauri cleanupはWebViewを隠すだけなので、元のイベントループ上でウィンドウの破棄と終了を順に予約する。元のプラグインホスト、音声、workerを終了してから待つため、元のプロジェクトを実行し続けて開発サーバーを維持することはない。埋め込みUIの`custom-protocol`ビルドでは後継を待たない。

未保存確認、CommandBus、RT、schema、権限、session解放前後の順序、起動失敗時のrollbackは変更していない。

## Windows実機確認

利用者のプロジェクトと設定を使わず、`tmp/home-handoff-20261021/verified/`の専用設定と新規プロジェクトで確認した。同じcheckoutの本体とSDKありhelperを通常のhookでビルドした。

```text
npm run tauri -- dev --no-watch -- -- --no-audio
```

`e2e` featureは使用していない。本物のWebView2をCDPで観測し、操作には公開Tauriコマンドを使用した。`choose_startup_project`で作成し、Massive Xは`apply_batch`の`AddTrack`と`InsertEffect`で追加した。`open_plugin_editor`と`agent_call(get_plugin_editor_snapshot)`でネイティブ画面を確認し、`save_project`の後、画面を開いたまま`return_to_startup_hub`を実行した。

| 条件 | 結果 |
| --- | --- |
| 空プロジェクトからホームへ戻る | `phase=hub`、errorなし、Vite HTTP 200、元のWebView破棄、CLI生存 |
| ホームから次のプロジェクトを作成 | 成功 |
| Massive Xのネイティブ画面を開いてホームへ戻る | `phase=hub`、errorなし、Vite HTTP 200、元のWebView破棄、元のプラグインhost終了 |
| 最後のホームを閉じる | 待機していた各アプリとCLIが終了、CLI終了コード0、1420のlistenerなし |

Massive Xを追加した時点ではrevision 1、1 track、48 kHz、Null backend。再試行も同じ結果だった。音声の再生・capture・性能測定はこのライフサイクル確認の対象外であり、音質やxrunの合格を意味しない。

証跡は`tmp/home-handoff-20261021/`配下に保存した（生成物のためコミットしない）。

- 修正前: `before/tauri-dev.log`、`before/acceptance.json`。同JSONの`expectedBeforeFailure=false`はharnessがCLI終了だけを期待し、実際のfetch失敗を分類しなかったため。`error=TypeError: fetch failed`とポート1420の接続拒否を確認した。
- 修正後: `verified/acceptance.json`、`verified/tauri-dev.log`。
- ネイティブ画面: `verified/Massive-X-native-before.png`。
- 復帰後の実画面: `verified/empty-hub.png`、`verified/Massive-X-hub.png`。

検証前から残っていた別の4アプリは終了させず、検証の根拠には含めていない。今回起動したアプリ、plugin host、Viteは終了済み。

## 品質ゲート

- `npm ci`、`npm run build`: 成功。
- `npm test`: Vitest 90ファイル・885テスト、Node 22テスト成功。
- `cargo fmt --all -- --check`: 成功。
- `cargo clippy --workspace --all-targets -j 2 -- -D warnings`: 最終版で成功。
- 引き継ぎ関連Rustテスト: 9 passed、subprocess fixture 1 ignored（親テストから子として明示実行）。
- `cargo test -p float-desktop --test startup_contract -j 2`: 14 passed。
- `training_venv/Scripts/python.exe -m pytest training`: 11 passed、1 skipped。
- `cargo test --workspace -j 2`: 最初の並列実行では`concurrent_preset_commit_does_not_replace_the_state_queued_for_capture`が失敗。単独で1 passedを確認した。原因はこの変更では切り分けておらず、閾値やテストを変更していない。
- `cargo test --workspace -j 2 -- --test-threads=1`: 最終版で成功。124件のsuite summary、1763 passed、0 failed、18 ignored。最初に失敗した音色captureテストも成功した。ログは`workspace-tests-final.log`。

## CIと未確認範囲

PR #48は#47のブランチをbaseとする。実装コミット`fbaea31`の[Actions run 39532366662](https://github.com/maluyuu/floatAIDAW/actions/runs/39532366662)は、アカウントの支払い失敗またはspending limitについてのannotationにより全6ジョブがstep開始前に停止した。CI成功として扱わず、Draftを維持する。

macOS／LinuxのネイティブGUI、配布インストーラー、物理オーディオ機器、長時間連続動作は未確認。
