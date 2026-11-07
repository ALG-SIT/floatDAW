# macOS handoff supervisor の限定検証

`handoff_supervisor_native.py` は製品の `handoff_supervisor.rs` を直接読み込む小さな Rust helper を、専用 target で offline build する。Tauri や desktop 全体はコンパイルしない。macOS の GUI セッションと、依存 crate のローカル cache が必要。

```sh
# repository root。TMPDIR は許可された scratch directory を明示する。
TMPDIR=<scratch-directory> python3 apps/desktop/src-tauri/tests/handoff_supervisor_native.py \
  --output <evidence-directory>
```

使い捨て `.app` 内の同じ executable を親・子として直接起動し、親を production の private supervisor entry に exec する。別 executable の read-only `NSRunningApplication` query で、親の policy が Prohibited (2)、子が Regular (0) のままであることを確認する。子の release file を作る前に親が存続し、release 後に親が子の exit 37 を返すことも検査する。

追加のケースは `current_exe` 相当の lookup failure、exec failure、main-thread marker が取得できない経路、normal entry、invalid private arguments。lookup/exec failure は production の `exec_or_hide` を実行してから既存の child wait を継続する。policy setter の false return でも待機する契約は同じ production module の unit test で検査する。OS 自体に setter refusal を起こす試験ではない。

出力は source SHA-256、build / Clippy / unit log、ケース別 log と `results.json`。module の既存 strict arguments / nonchild rejection / exit status test も実行する。生成物は scratch 内だけに作り、通常終了時に削除する。既存 Float、利用者の project/config、Dock 設定には触れず、Accessibility 権限も要求しない。

## この検証が証明しないこと

activation policy は Dock の実画面で数えた icon 数ではない。helper での PID・policy・待機契約は確認できるが、Float の Tauri cleanup、Vite server、Hub readiness/rollback 全体の結合動作を代替しない。実製品の private entry が config 初期化より先であることは既存 `handoff_supervisor_exec` integration test の担当であり、この helper では未検証。

## coordinator の compile budget 承認後の製品回帰

以下は repository root、coordinator が割り当てた専用 `CARGO_TARGET_DIR` と build concurrency で実行する。未実行のコマンドを成功扱いにしない。

```sh
cargo fmt --all -- --check
cargo clippy -p float-desktop --all-targets -- -D warnings
cargo test -p float-desktop --lib handoff -- --test-threads=1
cargo test -p float-desktop --lib hub_handoff::tests -- --test-threads=1
cargo test -p float-desktop --test startup_contract -- --test-threads=1
cargo test -p float-desktop --test handoff_supervisor_exec -- --test-threads=1
```

その後、保護された既存 app を起動・再起動せず、専用 config / disposable project / 専用 Vite port の開発実行で次を確認する。

1. 通常起動の GUI は Regular のまま。project A → Hub → project B → Hub を繰り返し、各 readiness 完了後に親 supervisor の PID / policy 2、現在 GUI の policy 0、閉じた window の消失を記録する。可能なら既存の read-only GUI 観測経路だけで実際の Dock icon 数も記録する。権限追加が必要ならそこで観測を止め、未確認とする。
2. 全遷移で専用 Vite の PID と応答、後継 GUI の読み込みが維持されることを確認する。最後の GUI を閉じた後に supervisor chain が終了し、CLI 所有 Vite も終了することを確認する。
3. readiness timeout / spawn failure の rollback は元 project の編集可能状態・session guard が復元され、元 GUI が hidden にならないことを確認する。commit 前には policy 変更しない。
4. release 実行は開発 supervisor を作らず、通常 GUI の activation を変えないことを専用 build で確認する。

上記の繰り返し製品 GUI qualification と repository 必須 broad gate は coordinator の統合境界に残る。
