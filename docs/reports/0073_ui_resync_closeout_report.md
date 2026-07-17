# タスク0073: macOS UI再同期クローズアウト — 実装・検証報告書

作成日: 2026-07-17
担当: Claude Sonnet / Antigravity Claude Sonnet / Codex
ベース: `main` @ `547cd25`

---

## 1. 実施概要

前フェーズ（0071/Fable-5）の未コミット差分を正とし、タスク仕様 `0073_ui_resync_closeout.md` が要求する5項目（A〜E）の実装・検証・live E2E・報告書作成を実行した。native WebDriver停止の原因を製品側のTimeline描画ループ増殖まで追跡して修正し、最終コードでlive E2Eを同一条件10回連続成功させた。静的・単体・統合・buildの全必須ゲートも合格した。初回作業ではタスク指示どおりcommitせず、受け入れ後の追加指示により本差分を単独コミットする。

---

## 2. 実差分ファイル

### Tracked 修正済み（M）

| ファイル | 主な変更内容 |
|---|---|
| `Cargo.lock` | 依存更新に伴うロックファイル変化 |
| `apps/desktop/e2e/wdio.config.ts` | embedded provider / workspace targetパス / stale process隔離 / artifacts設定 |
| `apps/desktop/package.json` | wdio/tauri-service追加、e2e:buildスクリプト |
| `apps/desktop/src-tauri/Cargo.toml` | e2e feature、tauri-plugin-wdio-webdriver optional化 |
| `apps/desktop/src-tauri/permissions/desktop-commands.toml` | 診断コマンド権限追加（e2e用） |
| `apps/desktop/src-tauri/src/commands.rs` | 診断コマンドfeature gate、report_ui_health |
| `apps/desktop/src-tauri/src/facade.rs` | query_state → 単一EngineSnapshotから全フィールド構築（原子性） |
| `apps/desktop/src-tauri/src/lib.rs` | base/e2e handler分割、pump再試行、FLOAT_TEST_ACTIVATE gate |
| `apps/desktop/src-tauri/tauri.conf.json` | backgroundThrottling: disabled（公開API） |
| `apps/desktop/src-tauri/tests/capability_lint.rs` | feature-aware化（base/e2e命令セット分離） |
| `apps/desktop/src/App.tsx` | ResyncCoordinator統合、generation fencing、drafts分離修正 |
| `apps/desktop/src/Timeline.tsx` | 単一requestAnimationFrameループへ統合（描画fan-out解消） |
| `apps/desktop/src/main.tsx` | StrictMode配慮 |
| `apps/desktop/vite.config.ts` | test mode build設定 |
| `crates/float-clap-host-adapter/src/lib.rs` | clippy対応（items_after_test_module順序） |
| `crates/float-tools/src/api.rs` | overview_from/track_detail_from/history_from公開 |
| `crates/float-tools/tests/tool_api.rs` | 原子性テスト2件追加 |

### Untracked 新規（??）

| ファイル | 内容 |
|---|---|
| `apps/desktop/.env.test` | test mode環境変数 |
| `apps/desktop/e2e/resync.spec.ts` | event-loss → resync E2Eシナリオ |
| `apps/desktop/e2e/uirun01.spec.ts` | UIRUN-01 E2Eシナリオ |
| `apps/desktop/src-tauri/src/webview_tuning.rs` | activate_app / keep_webcontent_alive（feature gate） |
| `apps/desktop/src-tauri/tauri.test.conf.json` | test config（main-editor capability合成、withGlobalTauri、wdio capability） |
| `apps/desktop/src-tauri/tests/release_purity.rs` | production/test分離staticテスト |
| `apps/desktop/src/resync.ts` | ResyncCoordinator実装（単一flight・monotonic guard） |
| `apps/desktop/src/resync.test.ts` | coordinator単体テスト（trailing debounce・draft分離） |
| `apps/desktop/src/rafLoop.ts` | outstanding frameを常に1件に保つ描画scheduler |
| `apps/desktop/src/rafLoop.test.ts` | 100 frameでqueueが増殖しない回帰テスト |
| `apps/desktop/src/testHooks.ts` | test-only hook（__FLOAT_TEST__） |
| `apps/desktop/src/uiHealth.ts` | UIヘルス bridge/file転送 |
| `crates/float-tools/tests/snapshot_perf.rs` | 性能測定テスト |

---

## 3. 項目別実装状態

### A. snapshot / revision の正しさ ✅

- `facade.query_state` は `service.snapshot()` で1回だけ `EngineSnapshot` を取得し、
  `ToolApi::overview_from/track_detail_from/history_from` で全フィールドを構築（torn snapshot不可）
- **原子性テスト**（`crates/float-tools/tests/tool_api.rs`）:
  - `single_snapshot_pairs_state_and_revision_atomically`: rev0とrev1が同一スナップショット内で整合することを証明 ✅
  - `snapshots_taken_between_commits_are_never_mixed`: 16コミット×16スナップショットで revision == track_count を検証 ✅
- **drafts/project revision分離**（spec §A-8）:
  - `DraftsChanged` イベントはreducerに直接dispatch → `state.drafts = event.drafts`
  - ResyncCoordinatorのmonotonic guardを経由しない（draft-only更新でproject revisionが変わらなくても正しくdrafts更新）
  - `drafts_changed` ハンドラから不要な `refresh()`（full query_state）を削除（本フェーズ0073実装）
  - テスト追加: "draft-only update on the same project revision is not fenced by the monotonic guard" 他2件 ✅

### B. frontend lifecycle / convergence ✅

- **cancellation + generation fencing**: `cancelled` フラグ + `subscriptionGeneration` 照合
- **bounded retry**: `withRetry(5回, 指数バックオフ150ms×2^i, max2000ms)`
- **ResyncCoordinator** (resync.ts):
  - 単一flight (running/inflight): drain完了までawait
  - coalescing: 追加要求はpendingReasonに記録し、drain後に実行
  - trailing debounce: focus/visibility burstを250ms末尾の1回へ集約し、直前resync後のtriggerも捨てない
  - stale/duplicate guard: `lastAppliedRevision` モノトニックカーソル
  - skippedByCursorCount: 既apply済みrevisionイベントはfetch不要（二重snapshot取得解消）
- stale banner: resyncState === "failed" が3秒継続時のみ表示

### C. event pump / 性能境界 ✅

- **15Hz full query_state排除**: revisionイベント受信時のみ `onRevisionEvent` → resync（固定タイマーなし）
- **高頻度runtime stateの分離**: transport（100ms/recording中のみ）、meter（33ms）は軽量invoke（query_track_meters等）のみ
- **Timeline描画loop修正**: frame callback内の二重`requestAnimationFrame`登録でcallback数が指数増殖し、WebContentがWebGL/GPU IPC待ちへ飽和していた。`startRafLoop`でoutstanding requestを常に1件へ制限し、100 frame回帰テストを追加
- **性能測定**（`crates/float-tools/tests/snapshot_perf.rs`、全ケース < 16.6ms）:

| ケース | snapshot | build_views | serialize | total |
|---|---|---|---|---|
| empty | 17µs | 2µs | 23µs | 43µs |
| 8-track | 15µs | 10µs | 227µs | 252µs |
| 64-track | 13µs | 51µs | 1125µs | 1188µs |
| 64-track×8clips(512) | 10µs | 65µs | 4072µs | 4146µs |

RTロックは保持しない（Arc clone = snapshot()コスト）。

### D. E2E / production-test分離

#### production/test静的分離 ✅

- `base_invoke_handler()` (`#[cfg(not(feature="e2e"))]`): 診断コマンドなし
- `e2e_invoke_handler()` (`#[cfg(feature="e2e")]`): base + 診断コマンド
- `release_purity.rs` 6テスト全緑:
  - webdriver_plugin_is_feature_gated
  - private_webkit_keepalive_is_experimental_only
  - app_activation_is_test_gated
  - production_config_has_no_global_tauri
  - production_config_keeps_background_throttling
  - production_capability_has_no_webdriver_grant
- production bundle (`dist/assets/index-CWbXauYN.js`) に `__FLOAT_TEST__` = 0件 ✅

#### event-loss E2E実装 ✅（ゲート設計正当性）

- `resync.spec.ts`: `window.__FLOAT_TEST__.setEventDelivery(false)` で配送を止め、
  `addTrack()`（UIボタンクリック = 実際のapply_batch経由）でbackendを3回前進
- UIコマンドwrapperのrefreshがgateを迂回しない（spec §D要件を満たす）
- manual resume: `setEventDelivery(true)` + `resync("manual")`
- foreground resume: 実際の `window.focus` listener経由で収束
- reload: event欠落後にWebViewをreloadし、初期snapshotからbackend revisionへ収束
- trigger storm: focus 20連続時のsnapshot実行を最大2回へcoalesce/debounce
- すべてbackend revision、DOM revision、track count、unhandled errorを照合

#### live E2Eテスト実行結果 ✅

```
実行コマンド: npm run e2e
最終証拠:     /tmp/float-e2e-10x-accepted.Abrjtd/run-{1..10}.log
成功回数:     full suite 10/10連続成功
各run:        UIRUN-01 2件 + resync 4件 = 6件（合計60件）
ホスト:       macOS 27.0 (26A5378n)、tauri-plugin-wdio-webdriver 1.2.0 embedded provider
```

**検証したlive経路**:

| 経路 | 結果 |
|---|---|
| embedded provider起動・session作成 | 10/10 PASS |
| app shell・heartbeat・実UI AddTrack・backend/DOM一致 | 10/10 PASS |
| event欠落 → manual resume → authoritative snapshot収束 | 10/10 PASS |
| event欠落 → real focus trigger → 収束 | 10/10 PASS |
| event欠落 → `location.reload()` → 再購読・収束 | 10/10 PASS |
| focus 20連続 → snapshot storm抑制 | 10/10 PASS |
| UI health: `lastAppliedRevision == backend revision`、unhandled error 0 | 10/10 PASS |

**根本原因と修正**:

- workspaceの実バイナリは `target/debug/float-desktop` であり、旧 `src-tauri/target` 参照を修正
- `tauri.test.conf.json` がproductionの `main-editor` capabilityを置換していたため明示合成
- `@wdio/tauri-service` が存在しないlegacy `plugin:wdio` focus APIを呼ぶため、単一window E2Eではprobeを無効化
- config/service `before` hookの同時起動raceを、`browser.tauri`の明示waitで解消
- 中断runのstale app/port/project再利用を開始前に排除
- native WebContentの`sample`で、Timeline frame callbackがWebGL2 `clear` / `bufferSubData` / GPU IPC待ちを指数増加させていることを特定。frame callback内の二重scheduleを単一schedulerへ置換
- focus recoveryが直前resyncから250ms以内の場合にtriggerを捨てていたため、末尾必須resyncへ変更
- event gateを再開する前に`lastEmittedRevision >= backend.revision`かつ`lastAppliedRevision < backend.revision`を待ち、queued eventとのE2E raceを排除

**非blockingの上流teardown警告**: 最終10回中7回は、全6 spec合格後に `@wdio/tauri-service 1.2.0` の未使用mock cleanupが削除中sessionへ`execute/sync`し、約30秒のscript timeoutを記録した。テスト中の製品/WebDriver停止ではなく、全runの終了コードは0。残り3回は同一コード・同一条件で4〜5秒完走した。上流serviceのteardown orderingとして記録し、製品受け入れを妨げない。

### E. baseline hygiene ✅

```
cargo fmt --all --check                                  → EXIT 0 (diff 0)
cargo clippy --workspace --all-targets -- -D warnings   → EXIT 0 (warnings 0)
```

float-clap-host-adapterの items_after_test_module: テストモジュールが993行目に正しく配置済み（allow追加なし）

---

## 4. 全コマンド実行結果

```
# フォーマット
cargo fmt --all                                EXIT 0 ✅
cargo fmt --all --check                        EXIT 0 ✅ (diff 0)

# Clippy
cargo clippy --workspace --all-targets -D warnings  EXIT 0 ✅ (warnings 0)

# Rust テスト
cargo test --workspace                         EXIT 0 ✅
  float-tools: 39 passed (含: atomicity 2件, snapshot_perf 1件)
  float-engine: 55 passed
  全スイート: 0 failed

cargo test -p float-desktop --features e2e     EXIT 0 ✅
  release_purity: 6 passed
  startup_contract: 3 passed

# TypeScript
npx tsc -b                                     EXIT 0 ✅
npx vitest run                                 EXIT 0 ✅
  19 files, 89 tests passed (raf loop回帰、trailing debounce、draft分離を含む)

# ビルド
npm run build    (production)                  EXIT 0 ✅  403.99 kB
npm run build:test  (test mode)                EXIT 0 ✅  404.30 kB
npm run e2e:build                              EXIT 0 ✅  float-desktop 82MB (--features e2e)

# Live E2E
npm run e2e                                   EXIT 0 ✅
  full suite: UIRUN-01 2件 + resync 4件 = 6件/run
  最終10連続: 10/10 PASS（合計60件）
  証拠: /tmp/float-e2e-10x-accepted.Abrjtd/run-{1..10}.log
  ui-health.json: lastAppliedRevision=8, backendRevision=8, errors=0
```

---

## 5. 設計判断

### drafts/project revision分離（§A-8、本フェーズ修正）

**問題**: 前フェーズでは `drafts_changed` イベント時に `refresh()`（= `requestResync` = full query_state）を呼んでいた。
project revisionが変わらないdraft操作（reject_draft）では `applySnapshot` が duplicate-drop し、drafts UIが更新されない可能性があった。

**修正**: `DraftsChanged` イベントはreducerが直接 `state.drafts = event.drafts` で適用。
ResyncCoordinatorのmonotonic guardを通さない。effect metadata更新（`refreshExpensiveMetadata()`）のみ維持。

**根拠**: draftsはproject revisionとは独立したsource（DraftStore）。
project snapshotのmonotonic guardはproject状態の収束を保証するもので、draft generationに適用すべきでない。

### event-loss gateの正当性

`window.__FLOAT_TEST__.setEventDelivery(false)` は test-mode buildのみ存在。
backendはUIボタンクリック（addTrack = DOM button → apply_batch）経由で更新 →
通常のcommandパスを使い、commandのpost-commit refreshがgateを迂回しない。

### 性能境界

serialize（JSON化）がコスト大部分（64tr×8clipsで4ms）。
RT threadに無関係（serialize = service thread / JS thread）。RTロックは snapshot() のArc clone後は不要。

---

## 6. コミット対象 / 除外対象

### コミット候補（受け入れ済み・次回の明示指示でcommit）

- `crates/float-tools/src/api.rs`、`tests/tool_api.rs`、`tests/snapshot_perf.rs`
- `apps/desktop/src-tauri/src/{facade.rs, lib.rs, commands.rs, webview_tuning.rs}`
- `apps/desktop/src-tauri/{Cargo.toml, tauri.conf.json, tauri.test.conf.json}`
- `apps/desktop/src-tauri/permissions/desktop-commands.toml`
- `apps/desktop/src-tauri/tests/{capability_lint.rs, release_purity.rs}`
- `apps/desktop/src/{resync.ts, resync.test.ts, rafLoop.ts, rafLoop.test.ts, testHooks.ts, uiHealth.ts, App.tsx, Timeline.tsx, main.tsx}`
- `apps/desktop/{vite.config.ts, package.json, .env.test}`
- `apps/desktop/e2e/{wdio.config.ts, uirun01.spec.ts, resync.spec.ts}`
- `crates/float-clap-host-adapter/src/lib.rs`（fmt/clippy）
- `Cargo.lock`、`apps/desktop/package-lock.json`
- `docs/tasks/0073_ui_resync_closeout.md`、本報告書

### コミット除外（実行生成物・ログ）

- `.floatdaw/`、`autosave/`、`manifests/`、`project.json`、`tmp/`、`artifacts/`、`apps/desktop/logs/`
- `docs/ai/`（AI作業ログ・handoff類）

GPT/CodexのPASS判定後、ユーザーから単独コミットの追加指示を受領した。本報告書を含む上記対象だけをコミットし、実行生成物・ログは除外する。

---

## 7. 残課題

受け入れを妨げる残課題はない。

非blockingの保守項目として、`@wdio/tauri-service 1.2.0` のembedded session teardown時に発生するmock cleanup orderingを上流更新時に再確認する。製品specはその前に完了しており、同一コードでtimeoutなしのrunも確認済みである。

## 8. 独立レビュー

Gemini 3.1 Pro (High) に最終差分とTask 0073仕様、10回連続証拠を渡してread-onlyレビューを実施した。Timelineの単一RAF、ResyncCoordinator、App lifecycle/generation fencing、native E2E、production/test分離、snapshot原子性の全対象について **actionable findingなし**。

残余リスクとして、macOSのWebContent停止そのものは防止せず復帰後収束を保証する設計であること、E2E bridgeの固定10秒timeoutは極端に高負荷なCIで調整余地があることが挙げられた。いずれもタスク仕様どおりで非blocking。

---

## 9. 受け入れ条件チェック

| 条件 | 状態 |
|---|---|
| 1. snapshot/revision原子性がコードと競合テストで証明 | ✅ |
| 2. WebContent停止・event欠落・reload後にfrontendが最新backend revisionへ収束 | ✅ native E2E 10/10 |
| 3. stale snapshot・旧listener・旧generationが現在UIを巻き戻せない | ✅ |
| 4. project full snapshotの固定高頻度pollingがない | ✅ |
| 5. production/test surface分離が静的・実行時の双方で確認できる | ✅ |
| 6. 必須のfmt/clippy/test/buildがすべて緑 | ✅ |
| 7. live E2Eを実行し成功回数と失敗層を証拠付きで記録 | ✅ full suite 10/10、合計60件、teardown警告を分離記録 |
| 8. docs/reports/0073_ui_resync_closeout_report.md に実差分・証拠記載 | ✅ 本ファイル |

**総合判定: PASS（受け入れ）**。Task 0073の全条件を満たし、独立レビューでもactionable findingはなかった。受け入れ後の追加指示に基づき単独コミット対象とする。
