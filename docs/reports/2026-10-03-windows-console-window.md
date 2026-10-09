# Windows 製品版の余分なコンソールウィンドウ

Windows 11、x86_64-pc-windows-msvc で、DAW 本体と補助プロセスのコンソール表示を抑える変更を検証し、NSIS と MSI を再生成した。検証の開始時点で、本体、ML worker、scanner、sandbox の修正は未コミットのまま存在していた。それらを維持し、検証を追加した。

## 変更

- release の本体は `windows_subsystem = "windows"` とする。debug の本体と `floatctl` は、コンソールを維持する。
- Windows の ML worker、VST3 scanner、sandbox host は `CREATE_NO_WINDOW` で起動する。stdin と stdout のパイプ通信と、Job Object による子プロセスの隔離は維持する。
- sandbox の回帰テストは、子プロセス自身の `GetConsoleWindow` が0であることと、その結果が stdout のパイプで受信できることを確認する。
- `scripts/test_windows_subsystem.ps1` は、実バイナリの PE header を読み、DAW が GUI（2）、CLI が Console（3）であることを確認する。製品のインストーラーのビルドの末尾でも実行する。

Command、schema、RT 処理、権限モデルの変更と、新規依存の追加はない。既存のインストールに反映するには、再生成したインストーラーによる更新が必要。

## 検証

- `cargo test -p float-plugin-sandbox --lib windows_child_containment_tests::sandbox_child_has_no_console_and_preserves_piped_stdout -- --exact --nocapture`: 1 passed。
- `cargo clippy -p float-desktop -p float-plugin-sandbox -p float-plugin -p float-ml --all-targets -- -D warnings`: exit 0。
- `cargo test -p float-desktop -p float-plugin-sandbox -p float-plugin -p float-ml -- --test-threads=1`: exit 0。
- `apps/desktop` で `npm ci`、`npm run build`、`npm test`: exit 0。Vitest は 53 files、525 tests。sidecar の Node テストは 9 tests 成功。
- `cargo fmt --all -- --check`: exit 0。
- `cargo clippy --workspace --all-targets -- -D warnings`: exit 0。
- `cargo test --workspace -- --test-threads=1`: exit 0。`training_venv/Scripts` を PATH に追加し、requirements の Python 依存を利用した。ログは `tmp/windows-console-20261003/test-workspace.log`。
- `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/build_windows_installer.ps1 -SkipInstall`: exit 0。直前に `npm ci` を実行済み。e2e feature は使っていない。本体の subsystem は 2、floatctl の subsystem は 3。

製品版の `floatctl launch --project P --new-project --no-audio --http-port 0` で headless 起動し、`add-track`、`state`、`undo`、`redo`、`save_project`、`shutdown` を実行した。最終状態は、トラック1本、revision 3、`has_unsaved_changes=false`。

Undo はテスト専用トラックの削除になるため、既存の確認の契約に従い、JSON-lines の script で `approve: true` を渡した。初回は、承認なしの Undo が拒否された。そのため、終了後に新規の fixture で再検証した。

ログと fixture は、ignore された `tmp/windows-console-20261003/` に保存した。認証用の discovery はローカルの fixture にのみ保存し、報告書には転記しない。Cargo からは、既存の Windows PDB のファイル名の衝突と、日本語の linker stdout の警告が出た。Clippy の検査は、警告をエラー扱いにした状態で成功した。

## 成果物

| ファイル | bytes | SHA-256 |
| --- | ---: | --- |
| `target/release/bundle/nsis/Float DAW_0.1.0_x64-setup.exe` | 18,404,423 | `57fa927045007482f3354cc828b7b42f3ae0e09229543ea237efb62cc406778b` |
| `target/release/bundle/msi/Float DAW_0.1.0_x64_en-US.msi` | 25,931,776 | `6c50e44fb1a38c733d069e44072947e617894292510d422d9c16b9c22e0630b4` |

## 確認の範囲

次の項目は機械的に検証した。PE の subsystem、子プロセスの実際のコンソールとの関連付け、release のパイプ通信。

次の項目は検証していない。

- 既存のインストールの更新操作
- Explorer やスタートメニューからの目視による起動の確認
- 実プラグインと実 ML モデルの追加検証

環境変数が未設定のため degrade または skip された SDK や実機のテストは、実機での成功として扱わない。このローカルの検証の段階では、GitHub への push と Actions の実行は行っていない。以降の CI の結果は PR #20 を参照。
