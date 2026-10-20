# WindowsのClaudeサブスクリプションログイン

## 修正

Windows版Partnerのサブスクリプションログインで、Chromeの「Sign in - Claude」が開き、認証後にACPセッションを作成できた。通常の開発用実行ファイルにも修正版を反映した。コードはGitHubの`codex/partner-acp`からWindowsへ取得した。

ログインは接続先が広告した`claude-ai-login`を使う。OAuthのURLや認証方式をFloat側で固定しない。ユーザーのログイン操作はブラウザーで行い、認証情報はClaudeの公式CLIが管理する。

## 原因と対処

通常のACP接続はRustのprocess APIで`npx.cmd`を起動していたが、ログインはportable-ptyのConPTY経由だった。ConPTYは`CreateProcessW`へ実行ファイルを直接渡す。[Microsoftの仕様](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-createprocessw)に合わせ、WindowsではNode.jsとnpmの`npx-cli.js`を別々の引数として起動する。接続とログインで同じ解決結果を使い、空白やシェル記号を含むパスも保持する。シェルへの文字列展開は追加しない。

Nodeを起動しただけでは、擬似ターミナル内のnpmが終了しなかった。ConPTYは初期カーソル位置を継承するために`ESC [ 6 n`を送る。Floatのログイン画面は端末出力を表示するだけで、この問い合わせへ返答していなかった。受信を子プロセスの起動前に始め、問い合わせが読み取りの境界で分割されても認識し、初期位置の`ESC [ 1 ; 1 R`を返す。他のエスケープシーケンスには返答しない。

起動失敗時も読み取りを継続しながらConPTYを閉じる。子プロセスを起動してから読み取りを始める方式では、初期問い合わせや出力の排出待ちでログイン処理が停止するためである。

CommandBus、プロジェクトschema、音声処理、クラウド同意、ACPの権限は変更していない。新しい依存関係とunsafeは追加していない。認証用URL、コード、ログイン端末の生出力を検証記録へ保存していない。

## Windows実機

- Windows 11 Home 10.0.26300、Node.js 24.18.0、npm 11.16.0、Rust 1.97 MSVC。
- `windows_npm_can_start_in_a_login_terminal`: 修正前は終了せず、修正後は0.20秒で成功。実際のNode.js／npmとConPTYを使用した。
- Float GUIはログイン中のsession 1で起動した。`authenticate`に`method_id: claude-ai-login`を渡し、`login_started`、Claudeの認証URLの出力、Chromeの「Sign in - Claude」、`login_finished`、ACPセッション作成の順に確認した。
- ユーザーがブラウザーでログインを完了した。通常のFloatを閉じた後に修正版を反映し、別のGUIランタイムでClaudeへ再接続した。`get_project_overview`の実呼び出しが完了し、revision 0、0トラックを確認した。Claudeの日本語の返答と`stopReason: end_turn`も得た。
- 反映した`target/debug/float-desktop.exe`のSHA-256: `BDA9A02674ED6B0A031941E0D6DAA1D0F431AE85763DA5E911E48C71868779D4`。
- `cargo clippy -p float-desktop --all-targets -- -D warnings`: Windowsで成功。
- ACPの対象テスト: Windowsで28 passed、1 ignored。ConPTYのignoredテストは前述のとおり別途実行した。
- Macの`cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- Macの`cargo test --workspace`: 125グループ、1,766 passed、0 failed、19 ignored。接続終了理由を追加した後のデスクトップlibも530 passed、1 ignored。

検証には`POST /invoke/acp_request`の`connect`、`authenticate`、`poll`を使用した。UIのサブスクリプションボタンも同じ`authenticate`を発行することを、クリックを含む既存のUIテストで確認した。

## WindowsのClaudeによる画面操作

Claude ACP 0.93.0はFloat MCPだけでMassive Xのネイティブ画面を取得し、Anxious Arpの行をクリックした。再取得した画像ではヘッダーが`Anxious Arp*`へ変わり、Timbre／Noise1／Noise2などのマクロを確認した。`plugin_editor_input`は対象インスタンスに束縛した一回のクリックだけを許可した。

`Windows Claude screen acceptance 20261020`をVST3音色として保存した。preset IDは`5d2d548680ab78df`、29,988 bytes、revisionは1から2へ進んだ。最初の保存は状態取得不可で拒否され、次の要求で成功した。ロード中だったという説明はモデルの推測であり、拒否と成功を区別して記録する。

保存後にBassy Circuitへ変更し、保存した音色を読み込んだ。revisionは2から3へ進み、再表示した画面のヘッダーとマクロがAnxious Arpへ戻った。4秒のレンダーは192,000 frames、−16.238 LUFS、−3.921 dBTPだった。`plugin_load_readiness_unverified`は残る。証拠は`windows-claude-restored-acceptance.json`、`windows-claude-different.png`、`windows-claude-restored.png`で照合できる。

ツールの許可は検証対象のFloat MCP操作へ一回ずつ与えた。シェル、任意ファイル操作、恒久的な許可は追加していない。実行結果は`windows-claude-screen-acceptance.json`、画像は`windows-claude-selected.png`に保存した。

## 回帰テスト

Windowsの実ConPTYテストは次で実行する。CIのWindows jobにも同じ検査を追加した。

```sh
cargo test -p float-desktop --lib \
  acp::executable::tests::windows_npm_can_start_in_a_login_terminal \
  -- --exact --ignored --test-threads=1
```

Node.jsとnpmの場所を分けた場合、空白と`&`を含むパス、NodeまたはCLIスクリプトがない場合、読み取りをまたぐカーソル位置問い合わせ、他の端末制御文字の除外をunit testで検査する。`ExternalPartnerPanel.test.tsx`は8件成功した。

証拠は`tmp/plugin-agent-20261020/`と、Windowsの`tmp/plugin-agent-windows-20261020/`にある。ログインの結果は`windows-login-acceptance.json`、認証後のツールと返答は`windows-claude-authenticated-tools.json`、ブラウザーの確認は`login-browser-probe.json`、ConPTYは`login-pty-fixed.log`、UIは`login-ui-tests.log`で照合できる。認証URLの確認記録はホスト名だけを残す。

初回のMCPツール呼び出しはACPの許可要求を伴う。最初の応答確認では、検証側が`get_project_overview`への要求を処理せず、制限時間で停止した。これは認証失敗やアダプターの異常終了ではない。接続終了理由に固定の分類を追加し、再検証では正確なツール名と空の引数を確認して`allow_once`を選んだ。恒久的な許可や任意のコマンド実行の許可は追加していない。
