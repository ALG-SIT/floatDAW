# Windows製品版の余分なコンソールウィンドウ

Windows 11 / x86_64-pc-windows-msvcで、DAW本体と補助プロセスのコンソール表示を
抑える変更を検証し、NSIS/MSIを再生成した。開始時点で本体・ML worker・scanner・
sandboxの修正が未コミットで存在していたため、それを維持して検証を追加した。

## 変更

- release本体は`windows_subsystem = "windows"`とする。debug本体と`floatctl`は
  コンソールを維持する。
- WindowsのML worker、VST3 scanner、sandbox hostは`CREATE_NO_WINDOW`で起動する。
  stdin/stdoutのパイプ通信とJob Objectによる子プロセスの隔離は維持する。
- sandboxの回帰テストは子プロセス自身の`GetConsoleWindow`が0であることと、
  その結果がstdoutのパイプで受信できることを確認する。
- `scripts/test_windows_subsystem.ps1`は実バイナリのPE headerを読み、
  DAWがGUI (2)、CLIがConsole (3)であることを確認する。
  製品インストーラービルドの末尾でも実行する。

Command、schema、RT処理、権限モデルの変更、新規依存の追加はない。
既存インストールへの反映には、再生成したインストーラーによる更新が必要。

## 検証

- `cargo test -p float-plugin-sandbox --lib windows_child_containment_tests::sandbox_child_has_no_console_and_preserves_piped_stdout -- --exact --nocapture`: 1 passed。
- `cargo clippy -p float-desktop -p float-plugin-sandbox -p float-plugin -p float-ml --all-targets -- -D warnings`: exit 0。
- `cargo test -p float-desktop -p float-plugin-sandbox -p float-plugin -p float-ml -- --test-threads=1`: exit 0。
- `npm ci`、`npm run build`、`npm test` (`apps/desktop`): exit 0。
  Vitestは53 files / 525 tests、sidecarのNodeテストは9 tests成功。
- `cargo fmt --all -- --check`: exit 0。
- `cargo clippy --workspace --all-targets -- -D warnings`: exit 0。
- `cargo test --workspace -- --test-threads=1`: exit 0。
  `training_venv/Scripts`をPATHへ追加し、requirementsのPython依存を利用した。
  ログは`tmp/windows-console-20261003/test-workspace.log`。
- `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build_windows_installer.ps1 -SkipInstall`:
  exit 0。直前に`npm ci`を実行済み。e2e featureなし。
  本体subsystem=2、floatctl subsystem=3。

製品版の`floatctl launch --project P --new-project --no-audio --http-port 0`で
headless起動し、`add-track`、`state`、`undo`、`redo`、`save_project`、`shutdown`を
実行した。最終状態は1 track / revision 3 / `has_unsaved_changes=false`。
Undoはテスト専用トラックの削除となるため、既存の確認契約に従いJSON-lines scriptで
`approve: true`を渡した。初回は承認なしのUndoが拒否され、終了後に新規fixtureで再検証した。

ログ・fixtureはignoredの`tmp/windows-console-20261003/`に保存。
認証discoveryはローカルfixtureにのみ保存し、報告書へ転記しない。
Cargoから既存のWindows PDB名衝突・日本語linker stdoutのwarningが出た。
Clippy検査はwarningをエラー扱いした状態で成功。

## 成果物

| ファイル | bytes | SHA-256 |
| --- | ---: | --- |
| `target/release/bundle/nsis/Float DAW_0.1.0_x64-setup.exe` | 18,404,423 | `57fa927045007482f3354cc828b7b42f3ae0e09229543ea237efb62cc406778b` |
| `target/release/bundle/msi/Float DAW_0.1.0_x64_en-US.msi` | 25,931,776 | `6c50e44fb1a38c733d069e44072947e617894292510d422d9c16b9c22e0630b4` |

## 確認範囲

PE subsystemと子プロセスの実コンソール関連付け、releaseのパイプ通信を機械検証した。
既存インストールの更新操作、Explorer/スタートメニューからの目視起動確認、
実プラグイン・実MLモデルの追加検証は行っていない。環境変数未設定のSDK/実機テストの
degrade/skipを実機成功として扱わない。このローカル検証段階ではGitHubへのpushと
Actions実行は行っていない。以降のCI結果はPR #20を参照。
