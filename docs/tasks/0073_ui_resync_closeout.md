# タスク0073: macOS UI再同期・WebContent停止耐性の統合クローズアウト

作成日: 2026-07-17
実装・統合責任者: Claude Code（最新Sonnet）
製品・設計受け入れ: GPT/Codex

## 目的

`main` (`547cd25`) 上に存在する未コミットの UIRUN-01 / frontend resync / embedded
WebDriver / UI health 差分を、Float DAW の正式な製品コードとして採用可能な単独変更へ閉じる。

macOS が非アクティブな WKWebView の WebContent プロセスを停止し、backend の project
revision だけが進んで frontend projection が古くなる状況でも、復帰時に authoritative な
project snapshot へ必ず収束し、古い・混在した状態を画面へ適用しないことを中核成果とする。

このタスクでは「WebContent を常に起こし続けられる」とは主張しない。OS依存の停止そのものと、
停止後の状態整合性・復帰可能性を分離する。

## 必ず読む資料

- `docs/ai/handoffs/ui-automation/claude-fable-uirun01.md`
- `docs/ai/handoffs/ui-automation/claude-fable-ui-resync.md`
- `docs/ai/reviews/ui-resync-codex-review.md`
- `docs/ai/handoffs/ui-automation/claude-fable-ui-resync-integration.md`
- `docs/reports/0067_0071_phase6_5_batch_summary.md`
- `docs/float_daw_architecture_v3.md`

報告書の自己申告を正とせず、現在の実コード・差分・テストを直接確認すること。

## 作業開始状態

- branch: `main`
- base HEAD: `547cd25`
- UI再同期関連の tracked/untracked 差分が既に存在する。これらは前任者の作業成果であり、
  `git reset` / `git checkout --` / 一括削除で失わないこと。
- `.floatdaw/`, `autosave/`, `manifests/`, `project.json`, `tmp/`, `artifacts/` には実行生成物や
  調査証拠がある。内容を削除しない。正式コミット対象と実行生成物を分類すること。

## 不変条件

1. 状態変更はすべて既存の `Command -> CommandBus` を通す。再同期専用の状態変更経路を作らない。
2. backend の project state が正本。frontend は revision 付き projection のキャッシュである。
3. project revision と state fields は同一の `EngineSnapshot` から構築する。torn snapshot を許さない。
4. RT callback に確保・ロック・I/O・同期待ちを追加しない。
5. debug/test用 WebDriver・test hook・診断権限をproduction surfaceへ混入させない。
6. private WebKit APIは既定productionへ入れない。必要ならdefault-off featureに隔離する。
7. WebContent停止中のbackground更新を保証せず、復帰後のauthoritative resyncを保証する。
8. UIのdraft storeとproject snapshotのrevision境界を混同しない。
9. 既存の未コミット差分を尊重し、目的外のPhase 7機能・大規模リファクタを混ぜない。

## 実装対象

### A. snapshot / revision の正しさ

- `query_state` は1回取得した `EngineSnapshot` から `overview_from` / `track_detail_from` /
  `history_from` 等を使って全project fieldsを構築する。
- query途中にcommitが入っても、返却revisionと全project fieldsが同一snapshot由来であることを
  deterministic testで証明する。
- draftsはproject revisionとは別generation/sourceとして扱い、project snapshotのstale判定で
  draftsまで誤って一括上書き・破棄しない。

### B. frontend lifecycle / convergence

- async listener setupはunmount/StrictMode/HMR/reload時に古いlistenerを残さない。
- cancellationとsubscription generation fencingを実装し、旧世代callbackを無効化する。
- resync中の追加要求は失わず、callerのawaitはtrailing runを含むdrain完了を表す。
- focus/visibility/heartbeat復帰をdebounceし、stormを作らない。
- 一過性のlistener/query/pump失敗からbackoff付きで復帰し、3秒以上の継続失敗だけを
  non-modal stale bannerで表示する。
- 通常Command完了refreshとrevision event refreshの二重full snapshot取得を解消する。

### C. event pump / 性能境界

- project revisionの通知のために固定15Hzでfull `query_state`を組み立てない。
- revision receiver/dirty signalを正として、project projectionはrevision変化時または明示的な
  resync時だけ取得する。
- transport / recording / meter等の高頻度runtime stateが必要なら、既存または新規の軽量な
  runtime projectionへ分離する。project snapshot全体を高頻度取得しない。
- RT threadを待たせず、64track相当でもsnapshot projectionがUI frame budgetを継続的に
  侵食しないことを計測・記録する。

### D. E2E / production-test分離

- event-loss E2Eは、UI command wrapperの通常refreshで配送gateを迂回しない実際の欠落経路を
  作る。可能なら正規の別Command clientまたはtest transport adapterからbackendを更新する。
- 次をlive Tauriで検証する:
  1. revision event欠落 -> foreground/resume -> DOMとbackendが同じ最新revisionへ収束
  2. `location.reload()` -> 再購読 -> 最新revisionへ収束
  3. foreground復帰時にsnapshot stormが起きない
- harnessの起動race、embedded provider spawn、アプリ前面化を修正し、同一条件で10回連続成功を
  目標とする。OSがWebContentを停止する事実は失敗扱いにせず、復帰後の収束を判定する。
- production bundle/config/capabilityからWebDriver、test hook API、diagnostic write commandを除外し、
  静的検査をCI可能なテストとして残す。

### E. baseline hygiene

- 現在確認済みの `cargo fmt --all --check` 差分を解消する。
- `cargo clippy --workspace --all-targets -- -D warnings` の
  `float-clap-host-adapter` `items_after_test_module` を、allow追加ではなく項目順序の是正で解消する。
  これは既存commit由来だが、正式完了ゲートを閉じるため本タスクに含める。
- lockfile変更は依存変更の結果として説明可能なものだけを残す。

## 対象外

- Phase 7機能（ループ録音、パンチ、コンピング、VCA、サイドチェイン）
- App.tsx全体の分割リファクタ
- WebContent停止そのものをprivate APIで強制的に無効化するproduction依存
- Command/Project schemaの目的外変更
- 既存の実行生成物・ユーザープロジェクトの削除

## 必須検証

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p float-desktop --features e2e

cd apps/desktop
npx tsc -b
npx vitest run
npm run build
npm run build:test
npm run e2e:build
npm run e2e
```

必要に応じてVST3 SDK実体、自家製CLAP、release purity/capability lintの個別ゲートも再実行する。

## 受け入れ条件

1. snapshot/revisionの原子性がコードと競合テストで証明される。
2. WebContent停止・event欠落・reload後にfrontendが最新backend revisionへ収束する。
3. stale snapshot・旧listener・旧generationが現在UIを巻き戻せない。
4. project full snapshotの固定高頻度pollingがない。
5. production/test surface分離が静的・実行時の双方で確認できる。
6. 必須のfmt/clippy/test/buildがすべて緑。
7. live E2Eを実行し、成功回数と失敗層を証拠付きで記録する。10連続未達なら、原因を
   product code / harness / OS gateに切り分け、product correctnessを未証明のまま完了扱いしない。
8. `docs/reports/0073_ui_resync_closeout_report.md` に実差分、設計判断、性能値、全コマンド結果、
   live E2E証拠、残課題、コミット対象/除外対象を記載する。

## Partial = Failure

unit testだけを緑にしてlive復帰経路を未検証のまま終える、再同期を実装したままtorn snapshotを
残す、test hookをproductionへ残す、full snapshotを固定高頻度で取得し続ける、fmt/clippyを
既知失敗のまま報告する、のいずれも不合格。

## コミット

実装・検証・報告書作成までは行うが、最初の実行ではコミットしない。GPT/Codexが実差分と
検証結果を独立確認した後、追加指示で単独コミットする。
