# Windows ローカル動作確認

commit `01cb432` のソースを Windows 実機で確認した。基本操作と WASAPI 出力は成功した。一方、品質ゲートには失敗が残っている。配布版全体の合格判定ではない。アプリの実装は変更していない。

## 環境と条件

- Windows 11 Home、OS version 10.0.26300、x86_64-pc-windows-msvc。
- Rust 1.97.1、Node.js 24.18.0、Python 3.12.10。
- `npm ci` 後のフロントエンドと、`cargo build -p float-desktop -p float-tools --bins` による debug バイナリ。e2e feature は使用していない。
- ネイティブ画面は WebView2。通常の Vite をポート 1420、実バックエンドに接続する floatui をポート 1437 で起動した。終了後、検証用の float-desktop、floatui、Vite のプロセスが残っていないことを確認した。
- 実出力は既定のスピーカー（Senary Audio）、WASAPI、48,000 Hz、480 frames。要求した 256 frames は、デバイスの条件により 480 frames に調整された。
- 生データ、ログ、検証コードは ignored の `tmp/windows-verification-20261002/` に置いた。認証用 discovery のトークンは、この文書には記載しない。

## 成功した動作

### バックエンド受け入れ

```powershell
cargo build -p float-desktop -p float-tools --bins
& 'C:\Program Files\Git\bin\bash.exe' scripts/agent_accept.sh --work tmp/windows-verification-20261002/accept --keep
```

新規プロジェクトの作成、トラックの追加、440 Hz WAV の読み込み、revision の待機、再生と停止、出力のキャプチャ、音声解析、認証付き HTTP の query_state、終了と discovery の撤去は成功した。結果は peak 0.5、48,384 frames、RMS 0.353543315、dropped_samples 0、non_finite 0、discontinuities 0。記録先は `accept.log`、`accept/capture.json`、`accept/analyze.json`。この結果は NullBackend による検証である。

### 実 React UI と状態の一致

headless を `--new-project --no-audio --automation-http-port 0` で起動し、次のコマンドを実行した。

```powershell
# apps/desktop から実行
node scripts/floatui.mjs --project ../../tmp/windows-verification-20261002/ui-project --port 1437 open
node scripts/floatui.mjs --project ../../tmp/windows-verification-20261002/ui-project click add-audio-track
node scripts/floatui.mjs --project ../../tmp/windows-verification-20261002/ui-project snapshot
node scripts/floatui.mjs --project ../../tmp/windows-verification-20261002/ui-project screenshot ../../tmp/windows-verification-20261002/ui.png
```

mock は false、トラックは 1 本、revision は 1。トラック ID は `floatctl state` と一致し、snapshot.errors は空だった。画像は `tmp/windows-verification-20261002/ui.png`。ビルドの負荷と並行して動かした NullBackend では xrun 通知が出た。そのため、無負荷の性能測定には使わない。

### ネイティブ WebView2 と WASAPI

`FLOAT_CONFIG_DIR` は検証専用のディレクトリに隔離し、次のコマンドで GUI を起動した。

```powershell
target/debug/float-desktop.exe --project tmp/windows-verification-20261002/native-project --new-project --non-interactive --automation --automation-http-port 0
```

検証時のみ `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9223` を設定し、Playwright の connectOverCDP で実際の WebView2 を操作した。トラックの追加、Ctrl+Z、Ctrl+Shift+Z、Ctrl+S が成功した。トラック数は 0 → 1 → 0 → 1、revision は 0 → 1 → 2 → 3 と遷移した。UI のトラック ID と revision はバックエンドと一致した。取得区間の pageerror は0件。画像は `tmp/windows-verification-20261002/native-ui.png`、状態は `native-ui.json` に記録した。

続けて、`floatctl import_media_new_track` で入力 WAV を追加し、`wait_revision`、`seek 0`、`play`、`capture native-capture.wav --seconds 1`、`stop`、`save_project` を実行した。結果は、トラック 2 本、revision 4、保存済み、48,480 frames、peak 0.5、RMS 0.353505433、dropped_samples 0、non_finite 0。実出力のマスタータップを測定した値であり、人による聴取評価ではない。

起動と編集の期間を通じた累積 xrun は6件。再生試験の前後はどちらも6件で、この1秒間の再生では増えなかった。callback timing は ArrivalInterval であり、処理時間とは解釈しない。条件と数値は `native-playback.json` に保存した。長時間・多トラックでの低遅延の安定性を保証する結果ではない。

終了後、同じ保存先を headless で再度開き、トラック 2 本、クリップ 1 件、revision 4、未保存の変更なしを確認した（`reopened-state.json`）。録音については、実マイクではなく、下記のファイル入力と MIDI 注入のテストが成功した。

## 品質ゲート

| コマンド | 結果 |
| --- | --- |
| `npm ci` | 成功。既存依存の audit は moderate 3、high 24 を報告。依存関係は変更していない |
| `npm run build` | 成功。chunk size と dynamic import の警告あり |
| `npm test` | Vitest 515成功、1失敗。後段の sidecar テストは実行されない |
| `npm run test:sidecars` | 単独実行で8成功、1失敗 |
| `npm run test:ui` | 44成功、1失敗 |
| `npm run test:ui -- playwright/session-feedback.spec.ts` | 4成功。同じ1件が再現 |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test --workspace` | 下記の automation_contract の失敗で停止。全体成功ではない |
| `cargo test -p float-desktop --test boot_non_interactive --test facade_flow --test recording_injection --test startup_contract` | 38成功 |
| `cargo test -p float-engine --test golden_render_0082` | 3成功。golden の更新なし |
| `training_venv/Scripts/python.exe -m pytest training` | 11成功、1 skipped |
| `scripts/agent_accept.sh` | 成功 |

Rust のワークスペースのテストは、初回は検証で起動した実行ファイルと再ビルドが競合し、Windows のファイルロックで停止した。アプリを終了して再実行すると、次の契約テストの失敗が出た。最初のファイルロックは、アプリの機能不良とは数えない。

## 再現した問題

1. **Windows のリンク作成権限**: `src/viteWatcher.test.ts:25` の `symlink(..., "dir")` が EPERM で失敗する。この環境では、Developer Mode か管理者権限に依存する試験になっている。アプリの起動失敗ではない。
2. **Windows に POSIX のパーミッションビットを要求するテスト**: `scripts/prepare-sidecars.test.mjs:64` が `executable bits must be set` で失敗する。macOS の bundle に対する `mode & 0o111` の判定を、Windows の stat に適用している。
3. **CRLF に対応していないソース契約の検査**: `automation_contract::service_waiting_gui_commands_yield_the_async_executor` が失敗する。検査対象の commands.rs は CRLF で、抽出器は関数の終端を `\n}\n` で探すため、その後の非コマンド関数まで取り込む。`save_project_template` と `mcp_endpoint_info` が facade を直接呼んでいると報告されたが、実装の template コマンドは run_service_call で offload 済みである。改行に依存した抽出を修正してから、再検証する必要がある。
4. **書き出し中のボタン位置の変化**: `playwright/session-feedback.spec.ts:45` で、Export Audio ボタンの y 座標が 666 から 658 に変わる（8 px 上へ移動）。全体の試験と対象ファイルの単独再実行の両方で再現した。試験は error と retry の後段に進む前に停止している。
5. **floatui open の Windows での終了時の assertion**: 初回の open は UI ready を出力した後、Node と libuv の `UV_HANDLE_CLOSING` の assertion で終了コード 1 になる。ブラウザの daemon は残っており、続く click、snapshot、screenshot、console、close は成功した。観測済みの CLI の問題として残す。

## 未確認の範囲

次の項目は検証していない。

- NSIS と MSI の生成、インストール、アンインストール
- release と custom-protocol の単体配布の起動
- 実機の MIDI とマイク録音
- ASIO
- 外部プラグインの実ロードと、degrade のすべての組み合わせ
- クラウド AI
- 長時間の負荷試験

GitHub Actions はこの検証では起動・照会していない。コミット、push、PR の作成も行っていない。

`docs/ai/agent_verification_guide.md` は、この checkout には存在しない。`docs/windows_build.md` の「Windows は Unix ソケット前提で、自動受け入れは未整備」という記述は、今回成功した Windows の HTTP 経路と受け入れ試験の結果と一致しない。配布版の検証状況とは区別して、この文書を更新する必要がある。
