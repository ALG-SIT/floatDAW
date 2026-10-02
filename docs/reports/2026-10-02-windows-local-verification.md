# Windows ローカル動作確認

2026-10-02、commit `01cb432` のソースを Windows 実機で確認した。基本操作と WASAPI 出力は成功したが、品質ゲートに失敗が残る。配布版全体の合格判定ではない。アプリの実装は変更していない。

## 環境と条件

- Windows 11 Home、OS version 10.0.26300、x86_64-pc-windows-msvc。
- Rust 1.97.1、Node.js 24.18.0、Python 3.12.10。
- `npm ci` 後のフロントエンドと `cargo build -p float-desktop -p float-tools --bins` による debug バイナリ。e2e feature は使用していない。
- ネイティブ画面は WebView2。通常の Vite を 1420、実バックエンド接続の floatui を 1437 で起動した。終了後、検証用 float-desktop、floatui、Vite の残留がないことを確認した。
- 実出力は既定のスピーカー（Senary Audio）、WASAPI、48,000 Hz、480 frames。要求した 256 frames はデバイス条件により 480 frames に調整された。
- 生データ、ログ、検証コードは ignored の `tmp/windows-verification-20261002/`。認証用 discovery の token はこの文書へ転記しない。

## 成功した動作

### バックエンド受け入れ

```powershell
cargo build -p float-desktop -p float-tools --bins
& 'C:\Program Files\Git\bin\bash.exe' scripts/agent_accept.sh --work tmp/windows-verification-20261002/accept --keep
```

新規プロジェクト作成、トラック追加、440 Hz WAV の読み込み、revision 待機、再生・停止、出力キャプチャ、音声解析、認証付き HTTP query_state、終了と discovery の撤去が成功した。結果は peak 0.5、48,384 frames、RMS 0.353543315、dropped_samples 0、non_finite 0、discontinuities 0。`accept.log`、`accept/capture.json`、`accept/analyze.json` に記録した。これは NullBackend の検証である。

### 実 React UI と状態一致

headless を `--new-project --no-audio --automation-http-port 0` で起動し、以下を実行した。

```powershell
# apps/desktop から実行
node scripts/floatui.mjs --project ../../tmp/windows-verification-20261002/ui-project --port 1437 open
node scripts/floatui.mjs --project ../../tmp/windows-verification-20261002/ui-project click add-audio-track
node scripts/floatui.mjs --project ../../tmp/windows-verification-20261002/ui-project snapshot
node scripts/floatui.mjs --project ../../tmp/windows-verification-20261002/ui-project screenshot ../../tmp/windows-verification-20261002/ui.png
```

mock=false、1 track、revision 1、track ID が `floatctl state` と一致、snapshot.errors=[]。画像は `tmp/windows-verification-20261002/ui.png`。ビルド負荷と並行した NullBackend には xrun 通知があり、無負荷性能の測定には使わない。

### ネイティブ WebView2 と WASAPI

`FLOAT_CONFIG_DIR` を検証専用ディレクトリへ隔離し、以下で GUI を起動した。

```powershell
target/debug/float-desktop.exe --project tmp/windows-verification-20261002/native-project --new-project --non-interactive --automation --automation-http-port 0
```

検証時のみ `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9223` を設定し、Playwright の connectOverCDP で **実際の WebView2** を操作した。トラック追加 → Ctrl+Z → Ctrl+Shift+Z → Ctrl+S が成功。トラック数は 0 → 1 → 0 → 1、revision は 0 → 1 → 2 → 3。UI の track ID と revision はバックエンドと一致した。取得区間の pageerror は0件。画像は `tmp/windows-verification-20261002/native-ui.png`、状態は `native-ui.json`。

続いて `floatctl import_media_new_track` で入力 WAV を追加し、`wait_revision`、`seek 0`、`play`、`capture native-capture.wav --seconds 1`、`stop`、`save_project` を実行した。結果は 2 tracks、revision 4、保存済み、48,480 frames、peak 0.5、RMS 0.353505433、dropped_samples 0、non_finite 0。実出力のマスタータップを測定したもので、人間の聴取評価ではない。

起動・編集期間の累積 xrun は6件。再生試験前後はともに6件で、この1秒間の再生では増加しなかった。callback timing は ArrivalInterval で、処理時間と解釈しない。`native-playback.json` に条件と数値を保存した。長時間・多トラックの低遅延安定性を保証する結果ではない。

終了後に同じ保存先を headless で再度開き、2 tracks、1 clip、revision 4、未保存変更なしを確認した（`reopened-state.json`）。録音については、実マイクではなく下記のファイル入力／MIDI 注入テストが成功した。

## 品質ゲート

| コマンド | 結果 |
| --- | --- |
| `npm ci` | 成功。既存依存の audit は moderate 3 / high 24 を報告。依存変更は行っていない |
| `npm run build` | 成功。chunk size / dynamic import の警告あり |
| `npm test` | Vitest 515成功 / 1失敗。後段の sidecar テストは実行されない |
| `npm run test:sidecars` | 独立実行、8成功 / 1失敗 |
| `npm run test:ui` | 44成功 / 1失敗 |
| `npm run test:ui -- playwright/session-feedback.spec.ts` | 4成功 / 同じ1件が再現 |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test --workspace` | 下記 automation_contract の失敗で停止。全体成功ではない |
| `cargo test -p float-desktop --test boot_non_interactive --test facade_flow --test recording_injection --test startup_contract` | 38成功 |
| `cargo test -p float-engine --test golden_render_0082` | 3成功、golden 更新なし |
| `training_venv/Scripts/python.exe -m pytest training` | 11成功 / 1 skipped |
| `scripts/agent_accept.sh` | 成功 |

Rust workspace 試験の初回は、検証者が起動した exe と再ビルドが競合して Windows の file lock で停止した。アプリを終了して再実行し、次の契約テスト失敗を得た。最初の file lock はアプリの機能不良として数えない。

## 再現した問題

1. **Windows のリンク作成権限**: `src/viteWatcher.test.ts:25` の `symlink(..., "dir")` が EPERM。この環境で Developer Mode や管理者権限に依存する試験になっている。アプリ起動失敗ではない。
2. **Windows に POSIX permission bit を要求するテスト**: `scripts/prepare-sidecars.test.mjs:64` が `executable bits must be set` で失敗。macOS bundle の `mode & 0o111` を Windows の stat へ適用している。
3. **CRLF 非対応のソース契約検査**: `automation_contract::service_waiting_gui_commands_yield_the_async_executor` が失敗。検査対象 commands.rs は CRLF で、抽出器が関数終端を `\n}\n` で探すため、その後の非コマンド関数まで取り込む。`save_project_template` と `mcp_endpoint_info` の直接 facade 呼び出しを報告したが、実装の template コマンドは run_service_call で offload 済み。改行依存の抽出を修正して再検証する必要がある。
4. **書き出し中のボタン位置変化**: `playwright/session-feedback.spec.ts:45` で Export Audio ボタンの y 座標が666 → 658（8 px上へ移動）。全体試験と対象ファイル再実行の双方で再現。試験は error/retry の後段へ進む前に停止している。
5. **floatui open の Windows 終了時 assertion**: 初回 open は UI ready を出力した後、Node/libuv の `UV_HANDLE_CLOSING` assertion で exit 1。ブラウザ daemon は残っており、続く click / snapshot / screenshot / console / close は成功した。観測済みの CLI 問題として残す。

## 未確認範囲

NSIS/MSI の生成・インストール・アンインストール、release/custom-protocol の単体配布起動、実機 MIDI／マイク録音、ASIO、外部プラグインの実ロードと degrade 全組み合わせ、クラウドAI、長時間負荷試験は実施していない。GitHub Actions はこの検証では起動／照会していない。コミット・push・PR作成も行っていない。

`docs/ai/agent_verification_guide.md` はこの checkout に存在しない。`docs/windows_build.md` の「Windows は Unix ソケット前提で自動受け入れ未整備」という記述は、今回成功した Windows HTTP 経路・受け入れ試験と食い違う。配布版の検証状況と区別して文書を更新する必要がある。
