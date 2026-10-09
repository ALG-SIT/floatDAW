# Windows 検証で見つかった問題の修正

`origin/main` を取り込み、`01cb432` から `e01c0bc` まで fast-forward した状態の `fix/windows-verification` で修正した。main の録音権限メタデータ、sample-rate pacing、debug RT の最適化、生成物追跡の整理を含む。初回検証の記録は [Windows ローカル動作確認](2026-10-02-windows-local-verification.md) に残す。

## 変更と再現の根拠

- **Vite watcher**: Windows のディレクトリリンクの fixture を junction に変更した。管理者権限を必要とする symlink の EPERM を解消した。実ファイルの変更通知と Cargo target のリンク先の除外は、同じアサーションで検査する。
- **macOS sidecar の fixture**: 内容、通常ファイル、plist、再作成を全 OS で検査する。POSIX の execute bit の検査は、stat で取得できる Unix ホストでのみ維持する。
- **ソース契約の検査**: LF と CRLF を正規化し、コマンドと async helper の終端を抽出する。非コマンドの helper を誤って取り込まない境界の fixture を追加した。Command や Automation RPC の契約は変更していない。
- **floatui CLI**: 新規 open で `UV_HANDLE_CLOSING` の assertion と、終了コード `-1073740791` を再現した。CLI は強制的に process.exit を使わず、exitCode と通常のイベントループの終了によって、child と HTTP の handle の終了処理を完了させる。Playwright から、新規 open → snapshot → close を2回繰り返す回帰試験を追加した。この試験で、親 CLI の正常終了、子プロセスの終了、不正オプションの終了コード 1 を確認する。
- **Export Audio**: 720px の画面で Start Export をクリックすると、はみ出した footer を Playwright がスクロールし、ボタンの y 座標が 666 から 658 に動くことを再現した。設定フィールドだけをスクロールさせ、進捗とアクションの高さを保持するようにした。640px と 720px で、preparing → error → retry の間のボタン位置が一致し、進捗が footer に隠れないことを検査する。出力処理、コマンド、プロジェクト状態は変更していない。
- **Windows の Tauri integration test の起動**: 全体の試験を先へ進めると、`import_waveform_latency_tests` が test の main より前に `STATUS_ENTRYPOINT_NOT_FOUND`（`0xc0000139`）で停止した。dumpbin で `comctl32.dll!TaskDialogIndirect` の import を確認した。MSVC の integration test にだけ Common Controls v6 の manifest を埋め込んだ。製品の manifest、権限、RT は変更していない。unsafe の追加や依存の追加もない。修正後、同じ音声インポートのテストは11件成功、benchmark は1件 ignored となった。TaskDialogIndirect の v6 要件は [Microsoft の仕様](https://learn.microsoft.com/en-us/windows/win32/api/commctrl/nf-commctrl-taskdialogindirect)、test だけの linker 指定は [Cargo の仕様](https://doc.rust-lang.org/cargo/reference/build-scripts.html#rustc-link-arg-tests) に対応する。

## ローカル品質ゲート

環境は Windows 11 Home 10.0.26300、Rust 1.97.1、Node 24.18.0、Python 3.12.10。ログは ignored の `tmp/windows-fixes-20261002/` に保存する。

| コマンド | 結果 |
| --- | --- |
| `npm ci` | 成功。lockfile の変更なし |
| `npm run build` | 成功 |
| `npm test` | Vitest 516成功、sidecar 9成功 |
| `npm run test:ui` | 47成功（CLI と 640px／720px の Export の回帰を含む） |
| `cargo test -p float-desktop --test automation_contract` | 4成功 |
| `cargo test -p float-desktop --test import_waveform_latency_tests -- --test-threads=1` | 11成功、1 ignored |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test --workspace -- --test-threads=1` | 932成功、8 ignored、exit 0 |
| venv へ `training/requirements.txt` を導入し、`python -m pytest training` | 成功。11 passed、1 skipped |

Export の画像は `artifacts/ux-session/export-{ready,working,error}-{640,720}.png` にある。小さい画面で進捗と Start/Cancel が見えることを、画像でも確認した。生成画像、fixture プロジェクト、機械的なログはコミットの対象にしない。

## 修正後の実アプリ確認

`cargo build -p float-desktop -p float-tools --bins` の完了後、Git Bash で `scripts/agent_accept.sh --work tmp/windows-fixes-20261002/accept --keep` が成功した。peak は 0.5、48,384 frames、dropped_samples は 0、non_finite は 0、discontinuities は 0。

隔離した設定と `--project tmp/windows-fixes-20261002/native-final --new-project --non-interactive --automation --automation-http-port 0` で Windows の GUI を起動した。WebView2 を CDP で操作し、トラックの追加、可視の Undo/Redo ボタン、Save、Export WAV ダイアログを確認した。結果は 1 track、revision 3、観測区間の pageerror は 0 件。ダイアログの clientHeight と scrollHeight はどちらも 701 で、意図しない全体スクロールはなかった。画像は `tmp/windows-fixes-20261002/native-ui.png`。

初回は、CDP のキー注入による Undo が待機の timeout になった。そのため、再検証では可視のボタンを使った。最新ビルドでネイティブのキーボードショートカットが合格したとは扱わない。

`floatctl import_media_new_track`、`wait_revision`、`seek 0`、`play`、`capture native-capture.wav --seconds 1`、`stop`、`save_project` も実行した。WASAPI、Senary Audio、48 kHz、480 frames で、キャプチャは 48,000 frames、peak 0.5、RMS 0.353542596、dropped_samples 0、non_finite 0。xrun は前後とも 0 件。トラックは 2 本、revision 4、保存済みとなった。終了後の headless での再読み込みでも、トラック 2 本、クリップ 1 件、revision 4、未保存の変更なしを確認した。根拠は `native-playback.json` と `reopened-state.json`。短い単一クリップの試験であり、長時間や多トラックでの性能改善の証明ではない。

実 GUI バックエンドに対する `floatui --project P --port 1437 open` は、mock=false、exit 0 で終了した。続く snapshot と close も成功した。検証の終了後、float-desktop、floatui、Vite のプロセスは残っていない。

## 文書と未確認事項

参照先が欠けていた `docs/ai/agent_verification_guide.md` を追加し、Windows の HTTP RPC、Git Bash での受け入れ、floatui、exe のロックを避ける終了手順を記載した。`docs/windows_build.md` にあった、Unix socket 専用という古い記述も訂正した。main の scratch 除外方針は保っている。`.gitignore` は、検証ガイドの1ファイルだけを例外とした。

次の項目は未確認である。

- NSIS と MSI
- release の配布版
- ASIO
- 外部プラグインの実ロード
- 実機の録音
- 長時間の負荷
- macOS と Linux での今回の変更の実行

ignored の実機とベンチマークの試験は、前提を満たさないため実行していない。GitHub Actions の結果は、ローカルの結果とは区別する。この作業では commit、push、PR の作成を行っていない。そのため、今回の変更に対する Actions の結果は未確認である。
