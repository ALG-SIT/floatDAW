# Windows 検証で見つかった問題の修正

2026-10-02。`origin/main` を fetch し、`01cb432` から `e01c0bc` まで fast-forward した後、
`fix/windows-verification` で修正した。main の録音権限メタデータ、sample-rate pacing、
debug RT 最適化、生成物追跡の整理を取り込んでいる。初回検証の記録は
[windows-local-verification](2026-10-02-windows-local-verification.md) に残す。

## 変更と再現根拠

- **Vite watcher**: Windows のディレクトリリンク fixture を junction に変更。
  管理者権限を必要とする symlink の EPERM を解消し、実ファイルの変更通知と
  Cargo target のリンク先除外は同じアサーションで検査する。
- **macOS sidecar fixture**: 内容、通常ファイル、plist、再作成を全OSで検査する。
  POSIX execute bit の検査はそれを stat で取得できる Unix ホストで維持する。
- **ソース契約検査**: LF と CRLF を正規化してコマンド／async helper の終端を抽出。
  非コマンド helper を誤って取り込まない境界 fixture を追加した。Command や
  Automation RPC の契約を変更していない。
- **floatui CLI**: 新規 open で `UV_HANDLE_CLOSING` assertion と
  exit `-1073740791` を再現。CLI は強制 process.exit を使用せず、exitCode と
  通常のイベントループ終了で child/HTTP handle の終了処理を完了させる。
  Playwright から新規 open → snapshot → close を2回繰り返し、親CLIの正常終了、
  子プロセスの終了、不正オプションの exit 1 を確認する回帰試験を追加した。
- **Export Audio**: 720px の画面で Start Export をクリックすると、はみ出した
  footer を Playwright がスクロールし、ボタンの y が666 → 658へ動くことを再現。
  設定フィールドだけをスクロールさせ、進捗とアクションの高さを保持する。
  640px／720pxで preparing → error → retry の位置一致、進捗がfooterに隠れない
  ことを検査する。出力処理・コマンド・プロジェクト状態の変更はない。
- **Windows Tauri integration test の起動**: 全体試験を先へ進めると
  `import_waveform_latency_tests` が test main 前に `STATUS_ENTRYPOINT_NOT_FOUND`
  (`0xc0000139`) で停止した。dumpbin で `comctl32.dll!TaskDialogIndirect` の
  import を確認。MSVC の integration test にだけ Common Controls v6 manifest を
  embed する。製品の manifest・権限・RT を変更せず、unsafe／依存追加もない。
  修正後に同じ音声インポートテストが11成功、benchmark 1 ignoredとなった。
  TaskDialogIndirectのv6要件は[Microsoftの仕様](https://learn.microsoft.com/en-us/windows/win32/api/commctrl/nf-commctrl-taskdialogindirect)、
  testだけのlinker指定は[Cargoの仕様](https://doc.rust-lang.org/cargo/reference/build-scripts.html#rustc-link-arg-tests)に対応する。

## ローカル品質ゲート

環境は Windows 11 Home 10.0.26300 / Rust 1.97.1 / Node 24.18.0 / Python 3.12.10。
ログは ignored の `tmp/windows-fixes-20261002/` に保存する。

| コマンド | 結果 |
| --- | --- |
| `npm ci` | 成功、lockfile変更なし |
| `npm run build` | 成功 |
| `npm test` | Vitest 516成功、sidecar 9成功 |
| `npm run test:ui` | 47成功（CLI、640px／720pxのExport回帰を含む） |
| `cargo test -p float-desktop --test automation_contract` | 4成功 |
| `cargo test -p float-desktop --test import_waveform_latency_tests -- --test-threads=1` | 11成功、1 ignored |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test --workspace -- --test-threads=1` | 932成功、8 ignored、exit 0 |
| venvへ `training/requirements.txt` の導入 / `python -m pytest training` | 成功、11 passed / 1 skipped |

Export の画像は `artifacts/ux-session/export-{ready,working,error}-{640,720}.png`。
小さい画面で進捗と Start/Cancel が見えることを画像でも確認した。
生成画像・fixtureプロジェクト・機械ログはコミット対象にしない。

## 修正後の実アプリ確認

`cargo build -p float-desktop -p float-tools --bins` の完了後、Git Bashの
`scripts/agent_accept.sh --work tmp/windows-fixes-20261002/accept --keep` が成功した。
peak 0.5、48,384 frames、dropped_samples 0、non_finite 0、discontinuities 0。

隔離設定と `--project tmp/windows-fixes-20261002/native-final --new-project
--non-interactive --automation --automation-http-port 0` でWindows GUIを起動。
WebView2をCDPで操作し、トラック追加、可視Undo/Redoボタン、Save、Export WAV
ダイアログを確認した（1 track、revision 3、観測区間のpageerror 0）。
ダイアログは clientHeight=scrollHeight=701 で、意図しない全体スクロールはなかった。
画像は `tmp/windows-fixes-20261002/native-ui.png`。初回のCDPキー注入によるUndoは
待機timeoutとなったため、再検証では可視ボタンを使用した。最新ビルドでのネイティブ
キーボードショートカットの合格とは扱わない。

`floatctl import_media_new_track`、`wait_revision`、`seek 0`、`play`、
`capture native-capture.wav --seconds 1`、`stop`、`save_project` も実行。
WASAPI / Senary Audio / 48 kHz / 480 framesで、キャプチャ48,000 frames、peak 0.5、
RMS 0.353542596、dropped_samples 0、non_finite 0、xrun前後とも0。
2 tracks、revision 4、保存済みとなり、終了後のheadless再読み込みでも
2 tracks / 1 clip / revision 4 / 未保存変更なしを確認した。
`native-playback.json` と `reopened-state.json` が根拠。短い単一クリップの試験であり、
長時間や多トラックの性能改善の証明とはしない。

実GUIバックエンドに対する `floatui --project P --port 1437 open` も
mock=false、exit 0で終了した。続くsnapshot/closeも成功し、検証終了後の
float-desktop、floatui、Viteの残留はなかった。

## 文書と未確認事項

参照先の欠けていた `docs/ai/agent_verification_guide.md` を追加し、Windowsの
HTTP RPC、Git Bash受け入れ、floatui、exe lock を避ける終了手順を記載した。
`docs/windows_build.md` の Unix socket 専用という古い記述も訂正した。
mainのscratch除外方針を保ち、`.gitignore` は検証ガイド1ファイルだけを例外とした。

NSIS/MSI、release 配布版、ASIO、外部プラグインの実ロード、実機録音、長時間負荷、
macOS/Linuxでの今回の変更の実行は未確認。ignored の実機・ベンチマーク試験は
前提を満たさないため実行していない。GitHub Actions はローカル結果とは区別する。
この作業ではcommit/push/PR作成を行っておらず、今回の変更のActions結果は未確認。
