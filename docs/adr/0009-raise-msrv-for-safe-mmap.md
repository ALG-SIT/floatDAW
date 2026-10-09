# ADR-0009: WorkspaceのMSRVをRust 1.89へ上げる

- 状態: 採用
- 日付: 2026-06-12
- 担当: Float DAWの保守担当者

## 背景

Phase 2で読み取り専用 proxy マッピング用に`mmap-guard 0.2.0`を採用した。このversionはRust 1.89を必要とする一方、workspaceはRust 1.85を宣言していた。そのためマニフェスト上のMSRVでは解決済みdependency グラフをbuildできなかった。

Phase 3ではworkspace MSRVを上げるか、別のsafe マッピング abstractionへ置き換える必要があった。Float DAWのworkspace crateではunsafe codeを禁止しているため、独自mmap wrapperを追加するには別途監査済みunsafe dependencyが必要になるか、既存abstractionを重複実装することになる。

## 決定

`workspace.package.rust-version`を1.85から1.89へ上げる。隔離されたsafe マッピング abstractionとして`mmap-guard 0.2.0`を維持する。CIとrelease builderはRust 1.89以降を使う。

## 理由

宣言するMSRVをproduction dependency グラフの最低要件に合わせ、検証済みmmap streaming実装とRT動作を維持する。

## 影響

- マニフェストと解決済みproduction dependency グラフの最低versionが一致する。
- Rust 1.85〜1.88はworkspaceの対象外となる。
- 将来MSRVを下げるには、対象versionを超える全dependencyを置換またはdowngradeし、そのtoolchainでworkspace全体を検証する。

## 検討した代替案

- **独自safe wrapperへ置換する:** workspaceがunsafeを禁止しており、新しいwrapperがsecurityと移植性のreview範囲を広げるため採用しない。
- **古いマッピング crateへ固定する:** 検証済みの置換候補がrepositoryになく、不正確なマニフェスト宣言を維持するためだけにPhase 2 streaming実装を変えると回帰リスクが増えるため採用しない。
