---
name: production
description: 制作全体を計画し、作曲、編曲、音色選び、評価、ミックス、納品の手順へ案内する。
---

# 音楽制作

制作の複数段階を扱うときに使う。利用者の目標と制約を確認し、共通DAW APIから現在の状態を読む。会話の記憶をプロジェクト状態の根拠にしない。

1. 構成、テンポ、拍子、区間、トラック、MIDIと音声、音源、エフェクト、ルーティング、メディアの状態、revisionを取得する。
2. 区間の構成、トラックの役割、主旋律と伴奏の優先度、音域と密度、音色、強弱と空間、維持する条件、未定事項を記録する。
3. 作曲、編曲、音色選び、評価、ミックス、納品のうち、対象に合うSkillを読む。根拠が別の段階の問題を示す場合は、そのSkillへ戻る。ループやワンショットが音楽上の役割に合う作曲・編曲・音色選びでは、明示的な検索指示を待たず登録サンプルも候補にし、sound-selectionの手順で検索・確認する。単純なゲイン変更には検索や取り込みを足さない。サンプル禁止と明示された音源・プラグインの指定を優先する。
4. 共通Command APIで編集し、音楽上の目的ごとに関連操作をまとめる。比較候補や一部採用にはbranchとdraftを使う。直接編集は付与された権限に従い、revisionと履歴を記録する。
5. 対象区間をレンダリングし、大きな変更の後は全曲も評価する。比較する範囲、状態、fidelity、再生条件をそろえる。
6. 測定した事実と原因の仮説を分ける。原因に応じて作曲、編曲、音色、ミックスを直し、再レンダーで副作用を確認する。
7. 行った変更、根拠、残る問題、仮定を報告する。聴取していない印象を聴取結果として述べない。

数値は美的評価そのものではない。測定事実と原因の仮説を分け、soloと全体で確かめる。全操作面で共通APIとCommandBus、取得したschema・権限・revision・Undoを守る。

## 個別の手順

- [作曲](../composition/SKILL.md)
- [編曲](../arrangement/SKILL.md)
- [音色選び](../sound-selection/SKILL.md)
- [評価](../evaluation/SKILL.md)
- [ミックス](../mixing/SKILL.md)
- [納品](../delivery/SKILL.md)

## 長い編集と失敗からの復帰

`get_capabilities`の`max_batch_size`は一回の編集（既定4,096コマンド・影響する項目数）、`max_history_size`はまとめて戻す履歴の独立した上限（既定4,096件）である。引数の512 KiB上限も守る。ブランチ累積64コマンドやトラックプリセット64コマンドの専用上限とは区別する。音符列には`create_midi_part`と`write_notes`を使い、一音ずつCommandを作らない。曲を工程ごとに編集し、各結果のrevisionを次の操作へ渡す。一括で成功させる必要がある操作を、拒否回避のために分割しない。

エラーの`commit_applied`がtrueなら同じ編集を再実行しない。取り込み・書き出しはjobの完了を確認し、開始しただけで成功にしない。音源の挿入、音色のロード、発音の確認を別々に行う。

## 制作記録・証拠・再開

- 長い依頼は`create_production_session`で記録し、返却IDを保管する。再開は`get_production_session`から依頼・plan・recordsと現project revisionを読む。
- 工程の開始・終了ごとに`update_production_session`する。`expected_session_revision`は直前の読取・更新応答の値。planとrecord/evidenceに完了・未完了、根拠、次の操作、project revision、返却された正確なIDを残す。架空のIDは使わない。
- 計画件数でなく実際に返されたツール結果を集計する。`end_turn`や`settled`を制作完了の証拠にしない。許可済みの残工程は再確認せず進め、停止・変更指示は優先する。
- 測定は同じ応答の`revision`／`source_revision`、対象（全体／track／clip）、`range`、`fidelity`、`truncated`を一組で保存する。活動表示の`measurement_revision`と現在の`observed_revision`は別。存在しないfieldを作らない。
- 部分解析から全曲や最終WAVの品質を断定しない。全曲判定と納品の詳細は評価・納品Skillへ。根拠が欠ける場合は未検証と報告する。
