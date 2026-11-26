# ADR-0132: Undoで戻せる編集は承認なしで反映する

- 状態: 採用
- 日付: 2026-11-27

## 背景

以前は、楽器の差し替えやトラックの削除を、コマンド名や差分中の削除数で破壊的と判定していた。そのため、内蔵Partnerの直接編集でも差し替えごとに承認待ちのDraftが作られ、利用者はカードの「採用」とネイティブダイアログの両方で同じ変更に同意していた。

CommandBusの履歴には、編集前後のプロジェクト全体が保存される。Undoはトラックやクリップだけでなく、プラグインの状態参照、パラメーター、バイパス、オートメーション、SENDをまとめて復元する（[ADR-0095](0095-plugin-state-capture-and-undo.md)）。メディアやプラグイン状態の回収は起動時に行い、既定で7日の猶予と参照の検査を設ける。セッション内のUndoが参照するファイルを編集時に削除する必要はない。

## 決定

- **破壊的操作**は、CommandBusのUndoで変更前の状態を完全に復元できない操作とする。現在の全`CommandKind`を`Safe`とする。トラックやクリップの削除、プラグインの差し替え、エフェクトの削除も通常の編集として扱う。
- 標準ポリシーでは、`ExecuteSafe`と`ExecuteDestructiveRequiresConfirm`のどちらも可逆編集を承認なしで実行する。Undo／Redoにも追加承認を求めない。`ReadOnly`と`ProposeOnly`は編集の実行を引き続き拒否する。認証済み主体の権限、対象revision、Batchの検証と一括適用は従来どおり維持する。
- 承認判定はコマンドのcapabilityを使う。互換性のため残す`destructive_effects`は、削除された項目の数を示す参考値であり、実行権限や承認を決めない。
- 内蔵Partnerは直接モードの可逆編集をコミットする。依頼内のコミットを既存のUndoグループに入れ、結果欄の「戻す」で取り消せる。比較や提案を依頼された場合はDraftモードを使う。
- Draftカードの「採用」を利用者の明示操作として扱う。保存済みのDraftだけを、そのDraftの基点revisionで採用する。採用後のネイティブ確認は重ねない。将来、戻せない操作を追加する場合は、対象revisionと正確な内容に結びついた明示承認を一度だけ求める。`PermissionClass::Destructive`、`confirm_destructive`、外部APIの承認証票はそのために維持する。

## 適用範囲

[ADR-0004](0004-draft-adoption-is-a-trusted-ui-action.md)、[ADR-0109](0109-shared-production-skills-api.md)、[ADR-0110](0110-partner-harness.md)、[ADR-0115](0115-external-acp-partners.md)の承認方針を更新する。保存形式、履歴の保持期間、プロジェクトを閉じた後のUndoの扱いは変えない。ACPエージェント自身のファイル・シェル操作の許可は、DAWの編集承認とは別に扱う。
