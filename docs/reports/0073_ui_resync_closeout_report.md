# 0073: macOS UI 再同期のクローズアウト — 実装と検証の報告

---

## 1. 実施の概要

0071 の差分を基に、0073 の仕様（`0073_ui_resync_closeout.md`）が求める 5 項目（A〜E）を実装し、検証した。ライブの E2E も実行した。

ネイティブの WebDriver が停止する原因は、製品側の Timeline の描画ループの増殖にあった。その原因まで遡って修正した。最終版のコードでは、ライブの E2E を同じ条件で 10 回連続して成功させた。静的検査、単体テスト、統合テスト、ビルドの必須ゲートも合格した。

---

## 2. 変更したファイル

### 既存ファイルの変更

| ファイル | 主な変更内容 |
|---|---|
| `Cargo.lock` | 依存関係の更新に伴うロックファイルの変化 |
| `apps/desktop/e2e/wdio.config.ts` | embedded provider、workspace のターゲットのパス、古いプロセスの隔離、artifacts の設定 |
| `apps/desktop/package.json` | wdio / tauri-service の追加、e2e:build スクリプト |
| `apps/desktop/src-tauri/Cargo.toml` | e2e feature。tauri-plugin-wdio-webdriver を optional にした |
| `apps/desktop/src-tauri/permissions/desktop-commands.toml` | 診断コマンドの権限を追加（e2e 用） |
| `apps/desktop/src-tauri/src/commands.rs` | 診断コマンドを feature でゲートする。report_ui_health |
| `apps/desktop/src-tauri/src/facade.rs` | query_state は、単一の EngineSnapshot から全フィールドを作る（原子性） |
| `apps/desktop/src-tauri/src/lib.rs` | base / e2e の handler に分割。pump の再試行。FLOAT_TEST_ACTIVATE のゲート |
| `apps/desktop/src-tauri/tauri.conf.json` | backgroundThrottling: disabled（公開 API） |
| `apps/desktop/src-tauri/tests/capability_lint.rs` | feature を考慮するように変更（base / e2e の命令セットを分離） |
| `apps/desktop/src/App.tsx` | ResyncCoordinator の統合、世代による fencing、drafts の分離の修正 |
| `apps/desktop/src/Timeline.tsx` | 単一の requestAnimationFrame ループへ統合（描画の増殖を解消） |
| `apps/desktop/src/main.tsx` | StrictMode への配慮 |
| `apps/desktop/vite.config.ts` | test mode のビルド設定 |
| `crates/float-clap-host-adapter/src/lib.rs` | clippy 対応（items_after_test_module の順序） |
| `crates/float-tools/src/api.rs` | overview_from / track_detail_from / history_from を公開 |
| `crates/float-tools/tests/tool_api.rs` | 原子性のテストを 2 件追加 |

### 新規ファイル

| ファイル | 内容 |
|---|---|
| `apps/desktop/.env.test` | test mode の環境変数 |
| `apps/desktop/e2e/resync.spec.ts` | event-loss → resync の E2E シナリオ |
| `apps/desktop/e2e/uirun01.spec.ts` | UIRUN-01 の E2E シナリオ |
| `apps/desktop/src-tauri/src/webview_tuning.rs` | activate_app / keep_webcontent_alive（feature でゲート） |
| `apps/desktop/src-tauri/tauri.test.conf.json` | test 用の設定（main-editor capability の合成、withGlobalTauri、wdio の capability） |
| `apps/desktop/src-tauri/tests/release_purity.rs` | 製品と test の分離の静的テスト |
| `apps/desktop/src/resync.ts` | ResyncCoordinator の実装（単一の実行中処理と単調増加ガード） |
| `apps/desktop/src/resync.test.ts` | coordinator の単体テスト（末尾デバウンスと drafts の分離） |
| `apps/desktop/src/rafLoop.ts` | 未処理の frame を常に 1 件に保つ描画のスケジューラ |
| `apps/desktop/src/rafLoop.test.ts` | 100 frame で queue が増えないことを確かめる回帰テスト |
| `apps/desktop/src/testHooks.ts` | test だけの hook（__FLOAT_TEST__） |
| `apps/desktop/src/uiHealth.ts` | UI の健全性の情報を bridge / ファイルへ転送 |
| `crates/float-tools/tests/snapshot_perf.rs` | 性能の測定テスト |

---

## 3. 項目ごとの実装の状態

### A. snapshot / revision の正しさ（合格）

- `facade.query_state` は `service.snapshot()` で `EngineSnapshot` を 1 回だけ取得する。`ToolApi::overview_from` / `track_detail_from` / `history_from` で全フィールドを作る。そのため、状態が途中で混ざった snapshot はできない。
- 原子性のテスト（`crates/float-tools/tests/tool_api.rs`）：
  - `single_snapshot_pairs_state_and_revision_atomically`：rev0 と rev1 が同じ snapshot 内で整合することを確かめる。合格。
  - `snapshots_taken_between_commits_are_never_mixed`：16 コミット × 16 snapshot で、revision == track_count を検証する。合格。
- drafts と project revision の分離（仕様 §A-8）：
  - `DraftsChanged` イベントは、reducer に直接 dispatch する。`state.drafts = event.drafts` となる。
  - ResyncCoordinator の単調増加ガードは通さない。project revision が変わらない drafts だけの更新でも、drafts は正しく更新される。
  - `drafts_changed` のハンドラから、不要な `refresh()`（全体の query_state）を削除した。
  - テストを追加：「同じ project revision での drafts だけの更新は、単調増加ガードで弾かれない」ほか 2 件。合格。

### B. フロントエンドのライフサイクルと収束（合格）

- **キャンセルと世代による fencing**：`cancelled` フラグと `subscriptionGeneration` の照合。古い応答や古い listener が現在の UI を巻き戻さない。
- **有限の再試行**：`withRetry`（5 回、指数バックオフ 150 ms × 2^i、最大 2000 ms）。
- **ResyncCoordinator**（resync.ts）：
  - 単一の実行中処理（running / inflight）。drain が完了するまで await する。
  - まとめ処理（coalescing）：追加の要求は pendingReason に記録し、drain の後に実行する。
  - 末尾デバウンス（trailing debounce）：focus / visibility の連続を、250 ms の末尾の 1 回にまとめる。直前の resync からの時間が短くても、trigger は捨てない。
  - 古い・重複のガード：`lastAppliedRevision` という単調増加のカーソル。
  - skippedByCursorCount：適用済みの revision のイベントは、fetch しない（二重の snapshot 取得を解消）。
- stale のバナー：resyncState が `failed` の状態が 3 秒続いたときだけ表示する。

### C. イベントの pump と性能の境界（合格）

- **15 Hz の全体の query_state を排除**：revision のイベントを受けたときだけ `onRevisionEvent` から resync する。固定のタイマーは使わない。
- **頻度の高い runtime の状態を分離**：transport は 100 ms（録音中だけ）、meter は 33 ms。どちらも軽量な invoke（query_track_meters など）だけを使う。
- **Timeline の描画ループを修正**：frame callback の中で、二重に `requestAnimationFrame` を登録していた。そのため callback の数が指数的に増え、WebContent が WebGL / GPU の IPC 待ちで飽和していた。`startRafLoop` により、未処理の request は常に 1 件に制限した。100 frame の回帰テストを追加した。
- **性能の測定**（`crates/float-tools/tests/snapshot_perf.rs`。すべてのケースで 16.6 ms 未満）：

| ケース | snapshot | build_views | serialize | total |
|---|---|---|---|---|
| empty | 17 µs | 2 µs | 23 µs | 43 µs |
| 8-track | 15 µs | 10 µs | 227 µs | 252 µs |
| 64-track | 13 µs | 51 µs | 1125 µs | 1188 µs |
| 64-track×8clips(512) | 10 µs | 65 µs | 4072 µs | 4146 µs |

RT のロックは保持しない（snapshot() のコストは Arc の clone だけ）。

### D. E2E と製品・test の分離

#### 製品と test の静的な分離（合格）

- `base_invoke_handler()`（`#[cfg(not(feature="e2e"))]`）：診断コマンドを含まない。
- `e2e_invoke_handler()`（`#[cfg(feature="e2e")]`）：base に診断コマンドを加える。
- `release_purity.rs` の 6 テストが全て通る：
  - webdriver_plugin_is_feature_gated
  - private_webkit_keepalive_is_experimental_only
  - app_activation_is_test_gated
  - production_config_has_no_global_tauri
  - production_config_keeps_background_throttling
  - production_capability_has_no_webdriver_grant
- 製品のバンドル（`dist/assets/index-CWbXauYN.js`）に `__FLOAT_TEST__` は 0 件。

#### event-loss の E2E（合格。ゲート設計の正当性）

- `resync.spec.ts`：`window.__FLOAT_TEST__.setEventDelivery(false)` でイベントの配送を止める。その状態で `addTrack()`（UI のボタンのクリック。実際に apply_batch を通る）を 3 回行い、backend を 3 回進める。
- UI のコマンドの wrapper による refresh は、ゲートを迂回しない（仕様 §D の要件を満たす）。
- 手動の再開：`setEventDelivery(true)` と `resync("manual")`。
- foreground での再開：実際の `window.focus` の listener を経由して収束する。
- reload：イベントの欠落の後に WebView を reload し、初期の snapshot から backend の revision へ収束する。
- trigger storm：focus を 20 回連続しても、snapshot の実行は最大 2 回にまとめる（coalesce / debounce）。
- すべて、backend の revision、DOM の revision、トラック数、未処理のエラーを照合する。

#### ライブの E2E の結果（合格）

```
実行のコマンド：npm run e2e
証拠：          /tmp/float-e2e-10x-accepted.Abrjtd/run-{1..10}.log（ローカルの一時ディレクトリ）
成功の回数：    full suite を 10/10 回連続で成功
各 run：        UIRUN-01 2 件 + resync 4 件 = 6 件（合計 60 件）
環境：          macOS 27.0 (26A5378n)、tauri-plugin-wdio-webdriver 1.2.0 の embedded provider
```

**確認したライブの経路**：

| 経路 | 結果 |
|---|---|
| embedded provider の起動と session の作成 | 10/10 合格 |
| アプリの shell、heartbeat、実際の UI での AddTrack、backend と DOM の一致 | 10/10 合格 |
| イベントの欠落 → 手動の再開 → authoritative snapshot への収束 | 10/10 合格 |
| イベントの欠落 → 実際の focus による trigger → 収束 | 10/10 合格 |
| イベントの欠落 → `location.reload()` → 再購読と収束 | 10/10 合格 |
| focus の 20 回連続 → snapshot の連発の抑制 | 10/10 合格 |
| UI の健全性：`lastAppliedRevision == backend revision`、未処理のエラー 0 | 10/10 合格 |

**根本原因と修正**：

- ワークスペースの実際のバイナリは `target/debug/float-desktop`。古い `src-tauri/target` の参照を修正した。
- `tauri.test.conf.json` は、製品の `main-editor` capability を置き換えていた。そのため、明示的に合成するようにした。
- `@wdio/tauri-service` は、存在しない古い `plugin:wdio` の focus API を呼ぶ。単一 window の E2E では、その probe を無効にした。
- config / service の `before` hook の同時起動による競合を、`browser.tauri` の明示的な wait で解消した。
- 中断した run が残したアプリ、ポート、プロジェクトの再利用を、開始前に排除する。
- native WebContent の `sample` により、Timeline の frame callback が WebGL2 の `clear` / `bufferSubData` / GPU IPC 待ちを指数的に増やしていることを特定した。frame callback の中の二重の schedule を、単一のスケジューラへ置き換えた。
- focus の回復が、直前の resync から 250 ms 以内の場合に trigger を捨てていた。末尾に必ず 1 回 resync する方式に変えた。
- event のゲートを再開する前に、`lastEmittedRevision >= backend.revision` かつ `lastAppliedRevision < backend.revision` になるのを待つ。queue された event との E2E の競合を排除した。

**上流の teardown の警告（ブロックしない）**：最後の 10 回のうち 7 回は、6 つの spec が全て合格した後に、`@wdio/tauri-service 1.2.0` の未使用の mock cleanup が、削除中の session へ `execute/sync` を送り、約 30 秒の script timeout を記録した。テストの中で製品や WebDriver が止まったわけではない。全 run の終了コードは 0 だった。残りの 3 回は、同じコードと条件で 4〜5 秒で完走した。上流の service の teardown の順序の問題として記録し、製品の受け入れは妨げないとした。

### E. ベースラインの衛生（合格）

```
cargo fmt --all --check                                  → EXIT 0（差分 0）
cargo clippy --workspace --all-targets -- -D warnings   → EXIT 0（warning 0）
```

float-clap-host-adapter の items_after_test_module：テストのモジュールは 993 行目に正しく置かれている。allow は追加していない。

---

## 4. すべてのコマンドの結果

```
# フォーマット
cargo fmt --all                                EXIT 0
cargo fmt --all --check                        EXIT 0（差分 0）

# Clippy
cargo clippy --workspace --all-targets -D warnings  EXIT 0（warning 0）

# Rust のテスト
cargo test --workspace                         EXIT 0
  float-tools: 39 passed（atomicity 2 件、snapshot_perf 1 件を含む）
  float-engine: 55 passed
  全スイート：failed 0

cargo test -p float-desktop --features e2e     EXIT 0
  release_purity: 6 passed
  startup_contract: 3 passed

# TypeScript
npx tsc -b                                     EXIT 0
npx vitest run                                 EXIT 0
  19 files、89 tests passed（rAF ループの回帰、末尾デバウンス、drafts の分離を含む）

# ビルド
npm run build（production）                    EXIT 0  403.99 kB
npm run build:test（test mode）                EXIT 0  404.30 kB
npm run e2e:build                              EXIT 0  float-desktop 82 MB（--features e2e）

# ライブの E2E
npm run e2e                                   EXIT 0
  full suite：UIRUN-01 2 件 + resync 4 件 = 6 件/run
  最後の 10 回連続：10/10 合格（合計 60 件）
  証拠：/tmp/float-e2e-10x-accepted.Abrjtd/run-{1..10}.log
  ui-health.json：lastAppliedRevision=8、backendRevision=8、errors=0
```

---

## 5. 設計の判断

### drafts と project revision の分離（§A-8）

**問題**：修正前は、`drafts_changed` のイベントの時に `refresh()`（= `requestResync` = 全体の query_state）を呼んでいた。project revision が変わらない drafts の操作（reject_draft）では、`applySnapshot` が重複として落とすため、drafts の UI が更新されない可能性があった。

**修正**：`DraftsChanged` のイベントは、reducer が直接 `state.drafts = event.drafts` で適用する。ResyncCoordinator の単調増加ガードは通さない。effect の metadata の更新（`refreshExpensiveMetadata()`）だけは残す。

**根拠**：drafts は project revision とは独立した source（DraftStore）である。project snapshot の単調増加ガードは、project の状態の収束を保証するためのものである。drafts の世代に適用すべきではない。

### event-loss ゲートの正当性

`window.__FLOAT_TEST__.setEventDelivery(false)` は、test mode のビルドにだけ存在する。
backend は、UI のボタンのクリック（addTrack = DOM の button → apply_batch）で更新される。通常のコマンドの経路を使うため、コマンドの後の refresh がゲートを迂回することはない。

### 性能の境界

serialize（JSON 化）がコストの大部分を占める（64 トラック × 8 クリップで 4 ms）。
RT のスレッドには関係しない。serialize は service スレッドと JS スレッドで行われる。snapshot() の Arc の clone の後は、RT のロックは不要である。

---

## 6. 残課題

- 受け入れを妨げる残課題はない。
- 非ブロッキングの保守項目として、`@wdio/tauri-service 1.2.0` の embedded session の teardown 時に起きる mock cleanup の順序を、上流を更新する時に再確認する。製品の spec は、その前に完了している。同じコードで timeout なしの run も確認済みである。
- 残余リスク（ブロッキングではない）：
  - macOS の WebContent の停止そのものは防がない。停止からの復帰後に収束することを保証する設計である。
  - E2E の bridge の固定の 10 秒の timeout は、極端に高負荷な CI では調整の余地がある。
- 独立した読み取り専用の確認では、Timeline の単一の RAF、ResyncCoordinator、App の lifecycle と世代による fencing、native E2E、製品と test の分離、snapshot の原子性について、対応が必要な指摘はなかった。

---

## 7. 受け入れ条件の確認

| 条件 | 状態 |
|---|---|
| 1. snapshot / revision の原子性を、コードと競合のテストで証明する | 合格 |
| 2. WebContent の停止、イベントの欠落、reload の後に、frontend が最新の backend revision へ収束する | 合格。native E2E で 10/10 |
| 3. stale の snapshot、古い listener、古い世代が、現在の UI を巻き戻せない | 合格 |
| 4. project の全体の snapshot を、固定の高頻度で polling しない | 合格 |
| 5. 製品と test の surface の分離を、静的にも実行時にも確認できる | 合格 |
| 6. 必須の fmt / clippy / test / build がすべて通る | 合格 |
| 7. ライブの E2E を実行し、成功の回数と失敗の層を証拠付きで記録する | 合格。full suite 10/10、合計 60 件。teardown の警告は分けて記録 |
| 8. docs/reports/0073_ui_resync_closeout_report.md に、実際の差分と証拠を記載する | 合格（本報告書） |

**総合判定：合格**。0073 の全条件を満たした。
