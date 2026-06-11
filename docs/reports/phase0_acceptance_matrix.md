# Phase 0 受け入れマトリクス

作成日: 2026-06-11
対象: Phase 0 closeout
評価基準: 達成 / 部分達成 / 未達成

## v3 §13 Phase 0受け入れ条件 (7項目)

| ID | 条件 | 状態 | 根拠 |
|---|---|---|---|
| V3-1 | UI操作がCommandになり、AI操作も同じCommandになる | 部分達成 | 0006/0007で同一CommandBus経路を確認。UI実クリックの最終確認は手動確認手順書 項目1 |
| V3-2 | Batchがtransactionalに適用される(partial applyなし) | 達成 | 報告書0003(Transactional pipeline)・報告書0004(依存バッチ失敗時の不変性テスト) |
| V3-3 | undoが最低でもSnapshot方式で成立する | 達成 | 報告書0007(compile-before-switch undo/redo)・`facade_flow`テスト |
| V3-4 | save/loadがatomic save経由で行われる(.tmp->rename + .bak) | 達成 | 報告書0004 Save Transaction実装とcrash simulation |
| V3-5 | historyは監査ログとして残るが完全replayを復旧必須経路にしない | 達成 | 報告書0004 load rule、report文書化 |
| V3-6 | Tool APIは実装済みCommand(Available/ProposeOnly)だけ公開 | 達成 | 報告書0006 schemas cover published kinds / planned hidden |
| V3-7 | 履歴に人間操作とAI操作が同形で残り、AI提案をUIで採用/却下できる | 部分達成 | 報告書0006/0007で自動テスト確認。実UI採用導線は手動確認手順書 項目7 |

## v3.2 §13 Phase 0追記

### Time Model §1.5 (6条件を個別評価)

| ID | 条件 | 状態 | 根拠 |
|---|---|---|---|
| V32-T1 | audio clipを任意sample位置に置ける | 達成 | 報告書0001 property test / 報告書0008 Timeline操作 |
| V32-T2 | AbsoluteSample clipはtempo変更後もabsolute sample位置が不変 | 達成 | 報告書0001 property test |
| V32-T3 | Musical clipはtempo変更でsample位置が正しく変化 | 達成 | 報告書0001 property test |
| V32-T4 | 同一audio clipをsample単位で1000回nudgeして累積誤差ゼロ | 達成 | 報告書0001 property test |
| V32-T5 | export/import roundtripでAbsolute clip start sample一致 | 達成 | 報告書0004 persistence/proptest(保存復元一致) |
| V32-T6 | SetClipTimebase往復(Musical->Absolute->Musical)で位置不変 | 未達成 | v3.3で仕様差し替え(quantize_error_samples明示)により要件置換。報告書0001/ADR-0002 |

### 追加2条件

| ID | 条件 | 状態 | 根拠 |
|---|---|---|---|
| V32-7 | basedrop採用ゲート合格 | 達成 | 報告書0002 (stress 10,000, alloc違反0, Miri通過) |
| V32-8 | RT process pathにlookup/lockなし | 達成 | 報告書0002/0005 (RT direct reference, no registry lookup in callback path) |

## v3.3 §8 Phase 0追記 (7項目)

| ID | 条件 | 状態 | 根拠 |
|---|---|---|---|
| V33-1 | ClipPlacementが不正状態を作れない型 | 達成 | 報告書0001 (`ClipPlacement` enum) |
| V33-2 | AudioClipContent source_start/source_lenがsample単位保持 | 達成 | 報告書0001 clip model |
| V33-3 | audio clip start/duration/fadeがsample単位で扱える | 達成 | 報告書0001 (`DurationValue`, fade samples) |
| V33-4 | SetClipTimebase Absolute->Musicalでquantize_error_samplesを出す | 達成 | 報告書0001 / ADR-0002 |
| V33-5 | RT processor event queue最小実装(SetParam) | 達成 | 報告書0005 RT event queue実装 |
| V33-6 | Save Transaction Phase 0 minimumを満たす | 達成 | 報告書0004 |
| V33-7 | UIはsingle webview、Core permission deny-by-default | 達成 | 報告書0007 capability/ACL lint |

## 手動確認が必要な項目一覧

- V3-1: 手動確認手順書 項目1
- V3-7: 手動確認手順書 項目7

## 総括

- 達成: 19
- 部分達成: 2
- 未達成: 1

未達成/部分達成の扱い:
- V32-T6は仕様更新(v3.3)で受け入れ条件自体が置換されたため、v3.2原文に対しては未達成と正直評価した。Phase 1では「旧条件の再達成」ではなく、v3.3条件を正として運用する。
- V3-1/V3-7は自動テストで意味論は成立しているが、最終Go/No-Goは実機UI操作確認を完了してから確定する。
