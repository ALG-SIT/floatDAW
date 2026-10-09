# 0042: desktop起動時ダイアログのメインスレッド・デッドロック修正

## 目的
起動時のdialog処理を非メインスレッドへ移し、runtime初期化と画面表示の順序を保証する。変更範囲は`apps/desktop/src-tauri`と最小限のfrontend bootstrap gateに限る。

## 背景と再現条件
- インタラクティブ起動(`--project` 引数なし)で「Open or create a Float DAW project directory」フォルダ選択ダイアログ表示後にビーチボール(メインスレッド完全ハング)。
- 原因: `apps/desktop/src-tauri/src/lib.rs` の `.setup()` クロージャ(= Tauri v2ではメインスレッド)内で以下のブロッキングダイアログを呼んでいる:
  - `select_project_dir` -> `blocking_pick_folder()`
  - `propose_autosave_recovery` -> `blocking_show()`
  - `approve_load_plan` -> `blocking_show()`(LoadBackup / EnterRecovery 分岐)
- Tauri v2 の blocking ダイアログはメインスレッドから呼ぶとデッドロックする(パネルを駆動すべきmain run loop自身がブロックされる)。パネルは表示されるが操作で固まる。
- `--project <path>` 指定時は `select_project_dir` がダイアログを出さず即returnするため踏まない。`--project`経路ではdialogが出ないため、この経路だけのテストでは検出できない。
- 補足: `commands.rs` の `blocking_pick_file`(#[command]内)はコマンド用スレッドで走るため本件対象外。触らないこと。

## 要求
**起動シーケンス全体(プロジェクト選択 -> SessionGuard取得 -> 異常終了時autosave復旧提案 -> ロードプラン承認(backup/recovery) -> プロジェクトopen -> audio/http/bridge起動 -> runtime管理)をメインスレッド外へ移し、いかなるダイアログもメインスレッドで呼ばれない状態にする。かつ既存の起動セマンティクス(選択・復旧・承認・open・cancel/decline時の挙動・SessionGuardのclean/uncleanマーカー)を完全保存する。**
## 実装上の条件
1. `.setup()` は即returnさせTauriイベントループを直ちに起動。起動処理本体は `AppHandle` をcloneした別スレッド(`std::thread` もしくは `tauri::async_runtime::spawn_blocking`)で実行する。blockingダイアログAPIは非メインスレッドから呼ぶ限り正しく動作する(UIはmain run loopへdispatchされる)。
2. config定義のwindow "main" は `"visible": false` に変更し、起動スレッドが `app.manage(DesktopRuntime{..})` を終えた**後に** window `.show()` する。
3. frontend初期化(`App.tsx` mount effectの `refresh()` / `refreshHttpGrants()` / `subscribe_events` 等のruntime依存invoke)が runtime管理完了より前に走らないよう、**レース安全な**readiness handshakeを入れる。推奨: `wait_until_ready` コマンド(runtime未管理なら短間隔で待機し管理され次第Ok、bounded)を追加し、mount effect冒頭で `await invoke("wait_until_ready")` してから既存処理へ。イベントemitのみの方式は「listener登録前にemitして取りこぼす」レースが起きるため、コマンドpull型かつ冪等にすること。
4. cancel(ピッカー取消)/decline(復旧・backup承認でNo/エラー)時: アプリをクリーンに終了(`app_handle.exit`)。中途半端な起動継続をしない。SessionGuard取得後にdeclineした場合はセッションロックを正しく解放/マークし、次回起動が誤って `PreviousUnclean` にならないこと(現行の drop / close_session 相当のセマンティクスを保存)。
5. `--project <path>` 経路は従来どおり(ダイアログなし即open)動作を維持。回帰させない。

## 不変条件(immutable constraints)
- **メインスレッドで blocking_* / モーダルダイアログを一切呼ばない。** これが一丁目一番地。
- RT/audioコールバック経路・CommandBus・権限(PermissionLevel)・注入境界のセマンティクスは不変。変更は `apps/desktop/src-tauri`(+ `App.tsx` 等の最小bootstrap gate)に限定。float-engine等の他crateのRTコードを触らない。
- 既存の起動時セマンティクス(復旧提案・backup承認・open decision・load_notice表示)を保存。ダイアログ文言・分岐条件は変えない(スレッドだけ動かす)。

## 受け入れ条件
| # | 条件 | 検証手段 |
|---|---|---|
| 1 | `.setup()` および同期メインスレッド経路から blocking_* ダイアログ呼び出しが消えた | コールグラフ提示 + grep |
| 2 | 起動処理が非メインスレッドで実行される | 実装記述 + スレッド名/assert |
| 3 | windowはruntime管理完了後に表示される | 実装記述 |
| 4 | frontend初期invokeがraceなくready後に走る | 実装記述 + diff |
| 5 | cancel/declineでクリーン終了、SessionGuardマーカー整合 | 実装記述 + テスト/手動手順 |
| 6 | `--project` 経路の回帰なし | 手動起動手順 or e2e smoke |
| 7 | `cargo build -p float-desktop` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo fmt --all --check` PASS | コマンド出力 |
| 8 | `npm test` / `npx tsc -b` / `npm run build` PASS | コマンド出力 |
| 9 | 可能な範囲で回帰ガード追加(native dialog自動化が困難ならその旨と代替を明記) | テスト or 未達理由 |
| 10 | ADR-0040追加(desktop起動のスレッド契約・window表示タイミング・ダイアログ非メインスレッド原則) | `docs/adr/0040-*.md` |

実機では引数なし起動でpickerを操作し、選択・取消の双方が応答することを確認する。

## 成果物
- 実装(上記)。
- `docs/adr/0040-desktop-startup-off-main-thread.md`(仮名可)。
- `docs/reports/0042_desktop_startup_deadlock.md`: 変更内容、呼び出し経路、検証結果、残課題。
