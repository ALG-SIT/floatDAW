# 0048 編集コマンドの音声反映保証とコミット確定時の性能改善レポート

## 結論

タスク 0048 の受け入れ条件を満たす実装と回帰テストを追加した。

- コミットごとの `revision` 変更で全波形ピークを破棄していたことが、フェーダー/ノブ確定時のピーク IPC 再取得と WebGL 再投入の根本原因だった。revision 依存の全消去を廃止し、source coverage と bins が変わったクリップだけを再取得するようにした。
- 削除および split で消えた clip ID は、JS キャッシュ、pending 集合、renderer キャッシュのすべてから GC する。
- 通常コミット後の refresh から `semantic_summary` と `get_parameter_metadata` を外した。両者は初回、`drafts_changed`、エフェクト構成変更時だけ更新する。
- split 後に音声へ反映されないという報告は、既知ランプ波形を使ったオフライン/稼働中 RT 統合テストでは再現しなかった。エンジンの構造編集 publish、source offset、SharedCell 世代交換は正しく動作していた。UI が送る split JSON も `float_core::Command` と正しく往復した。したがって、根拠なくエンジン実装を変更せず、編集全種の音声保証テストを追加した。

## red → green の記録

### ピークキャッシュ（再現 red）

先に「無関係な revision 増加後も同一 coverage のクリップは再取得不要」というテストケースを作成した。旧実装相当（revision 通知で `cache.clear()`）ではキャッシュが消えるため、`needsPeakRequest(...)` が期待値 `false` に対して `true` となり fail することを確認した。旧実装の該当箇所は `Timeline.tsx` の `[revision]` effect であり、同時に pending と renderer peak も全消去していた。

修正後は `apps/desktop/src/peakCache.test.ts` の3テストが green:

1. 無関係なコミット/revision 更新で再取得しない。
2. split/trim で source coverage が変わったクリップだけ再取得する。
3. 削除・置換された clip ID だけ GC する。

実行結果: `3 passed`（全体では `31 passed`）。

### 音声編集（再現調査）

旧エンジン実装のまま先に統合テストを追加して実行した。テスト作成途中では destructive command のテスト用 policy が不適切で `Command(DestructiveNotAllowed)` となったが、これは音声反映不具合ではない。正しい確認済み destructive policy に直すと、製品コードを変更せず初回から全編集が green となった。このため、報告された split 音声不反映をエンジン/serde 境界では再現できなかった。

`committed_audio_edits_are_reflected_offline_and_in_the_live_rt_graph` は、既に RT callback を取得・再生開始した同一サービスに対し、次を順次コミットする。

- move_clip
- split_clip（左側不変、右側 source offset、分割点前後の連続性を既知ランプで検査）
- trim_clip start / end
- set_fade
- set_clip_gain
- delete_clip

各コミット直後に `render_current` と NullBackend の RT block を生成し、全サンプルの完全一致を検査する。`frontend_split_clip_json_deserializes_at_the_tauri_core_boundary` では、フロント形式の `{ kind, payload: { clip, right_clip, at } }` を `Command` に deserialize し、同一 JSON へ serialize できることも検査する。

## 実装内容

- `apps/desktop/src/peakCache.ts`
  - coverage/bins に基づく再取得判断を純粋関数化。
  - live clip ID に基づくキャッシュ/pending GC を追加。
- `apps/desktop/src/Timeline.tsx`
  - revision による全ピーク消去 effect を削除。
  - 上記キャッシュ層を利用し、影響クリップだけ再取得。
- `apps/desktop/src/WebGL2Renderer.ts`
  - clip 単位の `deletePeaks` を追加。
- `apps/desktop/src/App.tsx`
  - 通常 refresh を `query_state` + `list_drafts` に軽量化。
  - semantic/parameter metadata を初回、draft change、effect composition change に限定。
- `crates/float-engine/tests/engine_service_flow.rs`
  - 全編集のオフライン/RT音声反映統合テストを追加。
- `apps/desktop/src-tauri/tests/facade_flow.rs`
  - split command の UI JSON/serde round-trip テストを追加。
- 既存 graph swap stress テスト3件
  - 現行仕様では track parameter commit はグラフを交換せずインプレース更新するため、古い `graph_swaps` 期待値が不正だった。テスト目的に沿い `reinstantiate_plugins` による明示 publish で SharedCell swap を stress するよう修正した。

## 検証結果

2026-07-11、リポジトリルートで実行:

| コマンド | 結果 |
|---|---|
| `cargo build` | 成功 |
| `cargo clippy -- -D warnings` | 成功、warning 0 |
| `cargo fmt --check` | 成功 |
| `cargo test` | 成功（通常実行で明示的に ignored の性能計測テストを除く全テスト通過） |

`apps/desktop` で実行:

| コマンド | 結果 |
|---|---|
| `npx tsc -b` | 成功 |
| `npm run build` | 成功、Vite production build 完了 |
| `npx vitest run` | 成功、9 files / 31 tests passed |

途中の最初の `cargo test` では、今回の製品変更とは独立した既存 graph-swap stress 3件が「parameter commit は毎回 graph swap する」という旧期待値で fail した。上記のとおりテストを現行のインプレース parameter update 設計へ整合させた後、全体を再実行して成功を確認した。

## 性能所見と残課題

- `query_state` 単体の実機 IPC 所要時間は、このヘッドレス検証環境では信頼できる計測ができないため未計測。今回、通常コミットから明らかに重い ML 経路2件を除外した。実機でなお支配的なら、history 100件の縮小または track detail 差分取得を次段で検討する。
- エンジン/RT/serde の自動テストでは split 音声不反映を再現できなかった。実機で再発する場合は、対象プロジェクト、操作直前の transport sample、イベント/graph generation ログを採取し、デバイス固有 callback と UI 操作順を含む再現 fixture にする必要がある。
- ピークキャッシュは live clip による GC を備えたが、同時に存在するクリップ数自体への LRU 上限は設けていない。削除済み ID は残らないため現時点の要件には十分である。
