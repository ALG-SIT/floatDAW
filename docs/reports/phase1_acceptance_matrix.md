# Phase 1 受け入れマトリクス

作成日: 2026-06-12
対象: Phase 1「編集ソフトとして成立」
評価基準: 達成 / 部分達成 / 未達成

## v3 §13 Phase 1 受け入れ条件 (5項目)

| ID | 条件 | 状態 | 根拠 |
|---|---|---|---|
| P1-1 | proxy が project asset として扱われる (storage_mode 実装) | 達成 | `SetMediaStorage` コマンド / GC は manifest・autosave 参照 proxy を削除対象外 / `phase1_media.rs` |
| P1-2 | external original 欠損時、proxy で再生継続できる (ProxyOnlyRecovered 遷移) | 達成 | `missing_external_original_recovers_to_proxy_only_and_keeps_playing` |
| P1-3 | autosave→強制終了→recovery が実テストで成功する | 達成 | `autosave_then_kill_then_recovery_succeeds`(SessionGuard 未 close = kill 模擬 → unclean 検出 → autosave 採用 → full save → 再 load) |
| P1-4 | media hash と missing file resolver が動く | 達成 | BLAKE3 記録(Phase 0)+ `relink_verifies_hash_and_rejects_different_content` / resolver UI (Relink / Continue with proxy / Silence) |
| P1-5 | audio backend 受け入れ条件(§5.1)を mac/Win で満たす | 部分達成 | mac: Phase 0 報告書 0008(SR 交渉・実機)/ Win: 実機未検証(手動確認項目 5) |

## v3.1 §J Phase 1 追加 (4項目)

| ID | 条件 | 状態 | 根拠 |
|---|---|---|---|
| V31-1 | save transaction の crash injection テストが通る | 達成 | `crash_point_matrix_is_fully_defined`(全7ステップ kill → load 結果が全ケース定義どおり) |
| V31-2 | manifest による proxy/blob 参照整合性チェック | 達成 | manifest `required_media[]` + load 時実在検証 (`LoadOutcome::media_issues`) / `staging_commits_on_save_and_manifest_lists_required_media` |
| V31-3 | media/proxy 欠損時の復旧分岐 (ProxyOnlyRecovered 含む) がテストされる | 達成 | `phase1_media.rs` 全4テスト + 欠損 proxy でも open 継続(無音フォールバック) |
| V31-4 | graph swap ストレステストが通る (basedrop Collector 回収確認) | 達成 | `thousand_graph_swaps_under_active_rt_are_all_reclaimed`(1,000 swap / retired = swaps+1 / drop audit) |

## v3.2 §13 Phase 1 追加

| ID | 条件 | 状態 | 根拠 |
|---|---|---|---|
| V32-1 | crash point matrix 完備、manifest 不一致時に silent load しない | 達成 | 同上 + 不一致は `UseProjectBak{reason}` / `EnterRecovery{reason}` を必ず返す |

## v3.3 §8 Phase 1 追加

| ID | 条件 | 状態 | 根拠 |
|---|---|---|---|
| V33-1 | Save Transaction full へ拡張、crash point matrix が full 仕様で通る | 達成 | staging / required refs / autosave+recovery / GC 遅延削除 / 全ステップ kill テスト |
| V33-2 | clip extent / fade / source range の save/load roundtrip が通る | 達成 | `persistence.rs` proptest(fades・gain・source range 含む保存復元一致) |

## 実装範囲チェック (v3 §13 Phase 1 scope)

| 項目 | 状態 | 備考 |
|---|---|---|
| 複数トラック | 達成 | 制限なし(Phase 0 から) |
| fade | 達成 | RT 反映 + sample 単位出力テスト + Clip inspector UI |
| clip gain | 達成 | 同上 |
| simple mixer | 達成 | track gain/pan/mute/solo + clip gain/fade UI |
| peak pyramid | 達成 | `PeakPyramid` + `cache/peaks/*.fpk` + `query_peaks` 統合 |
| proxy 完成 | 達成 | storage_mode 遷移 / resolver / 参照 import / hash 検証 |
| autosave | 達成 | 2分×10世代 / Service スレッド実行 |
| recovery | 達成 | session lock + clean shutdown marker + autosave 採用ダイアログ |
| history.jsonl (CRC) | 達成 | 行単位 CRC32 / 破損行以降切捨て / 全 commit 経路で追記 |
| SetTempo (Planned{1} の解消) | 達成 | Available 化 + Musical clip 移動テスト + BPM UI |

## 総括

- 受け入れ条件（上の4表、12項目）: 達成 11、部分達成 1（P1-5）、未達成 0
- 実装範囲（scope表、10項目）: 達成 10、部分達成 0、未達成 0

部分達成の扱い:
- P1-5 は、実装と自動テストが完了している。残るのは Windows 実機での §5.1 計測だけである。
  Windows ノート（RTX 5060 Laptop）での確認を、手動検証項目として持ち越す。
