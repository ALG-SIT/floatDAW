# 0048 編集コマンドの音声反映保証とコミット確定時の性能改善レポート

## 結論

タスク 0048 の受け入れ条件を満たす実装と回帰テストを追加した。

- コミットごとの `revision` 変更で全波形ピークを破棄していたことが、フェーダー/ノブ確定時のピーク IPC 再取得と WebGL 再投入の原因だった。revision に依存した全消去をやめ、source coverage と bins が変わったクリップだけを再取得するようにした。
- 削除および split で消えたクリップ ID は、JS キャッシュ、pending 集合、renderer キャッシュのすべてから除去する。
- 通常コミット後の refresh から `semantic_summary` と `get_parameter_metadata` を外した。両者は初回、`drafts_changed`、エフェクト構成変更時だけ更新する。
- split 後に音声へ反映されないという報告は、既知ランプ波形を使ったオフライン/稼働中 RT 統合テストでは再現しなかった。エンジンの構造編集 publish、source offset、SharedCell 世代交換は正しく動作していた。UI が送る split JSON も `float_core::Command` と正しく往復した。エンジン実装に根拠のない変更を加えず、編集全種の音声反映を検証するテストを追加した。

## ピークキャッシュの修正

### 再現テスト

「無関係な revision 増加後も同一 coverage のクリップは再取得不要」というテストを先に作成した。旧実装相当（revision 通知で `cache.clear()` を呼ぶ）ではキャッシュが消えるため、`needsPeakRequest(...)` が期待値 `false` に対して `true` を返し、テストが失敗した。旧実装の該当箇所は `Timeline.tsx` の `[revision]` effect であり、同時に pending と renderer のピークも全消去していた。

修正後、`apps/desktop/src/peakCache.test.ts` の3テストが成功する。

1. 無関係なコミット/revision 更新では再取得しない。
2. split/trim で source coverage が変わったクリップだけ再取得する。
3. 削除・置換された clip ID だけを GC する。

実行結果は `3 passed`（全体では `31 passed`）。

### 音声反映のテスト

`crates/float-engine/tests/engine_service_flow.rs` の `committed_audio_edits_are_reflected_offline_and_in_the_live_rt_graph` は、RT callback の取得と再生を開始した同一サービスに対し、次の編集を順にコミットする。

- move_clip
- split_clip（左側は不変。右側は source offset を持つ。分割点前後の連続性を既知ランプで検査する）
- trim_clip start / end
- set_fade
- set_clip_gain
- delete_clip

各コミット直後に `render_current` と NullBackend の RT block を生成し、全サンプルの完全一致を検査する。

`apps/desktop/src-tauri/tests/facade_flow.rs` の `frontend_split_clip_json_deserializes_at_the_tauri_core_boundary` は、フロント形式の `{ kind, payload: { clip, right_clip, at } }` を `Command` に deserialize し、同じ JSON へ serialize できることを検査する。

テストの作成途中では、destructive command 用の policy の設定が不適切で `Command(DestructiveNotAllowed)` になった。これは音声反映の不具合ではなく、テストの設定ミスだった。正しい destructive policy に直すと、製品コードを変更せずに全編集のテストが成功した。このため、報告された split の音声不反映はエンジン/serde 境界では再現しなかった。

## 実装内容

- `apps/desktop/src/peakCache.ts`
  - coverage/bins に基づく再取得判断を純粋関数に切り出した。
  - live clip ID に基づくキャッシュ/pending の GC を追加した。
- `apps/desktop/src/Timeline.tsx`
  - revision による全ピーク消去 effect を削除した。
  - 上記キャッシュ層を使い、影響を受けたクリップだけ再取得する。
- `apps/desktop/src/WebGL2Renderer.ts`
  - クリップ単位の `deletePeaks` を追加した。
- `apps/desktop/src/App.tsx`
  - 通常の refresh を `query_state` + `list_drafts` に軽量化した。
  - semantic/parameter metadata の取得を、初回、draft change、effect composition change に限定した。
- `crates/float-engine/tests/engine_service_flow.rs`
  - 全編集のオフライン/RT 音声反映テストを追加した。
- `apps/desktop/src-tauri/tests/facade_flow.rs`
  - split command の UI JSON/serde round-trip テストを追加した。
- 既存の graph swap stress テスト3件
  - 現行仕様では track parameter commit はグラフを交換せず、インプレースで更新する。旧期待値（commit ごとに graph swap する）は現行仕様と一致せず失敗していた。テストの目的を保つため、`reinstantiate_plugins` による明示的な publish で SharedCell の swap を stress する形に修正した。

## 検証結果

2026-07-11、リポジトリルートで実行した結果。

| コマンド | 結果 |
|---|---|
| `cargo build` | 成功 |
| `cargo clippy -- -D warnings` | 成功、warning 0 |
| `cargo fmt --check` | 成功 |
| `cargo test` | 成功（明示的に ignored とした性能計測テストを除き全テスト通過） |

`apps/desktop` で実行した結果。

| コマンド | 結果 |
|---|---|
| `npx tsc -b` | 成功 |
| `npm run build` | 成功、Vite の production build 完了 |
| `npx vitest run` | 成功、9 files / 31 tests passed |

graph swap stress テストの修正前には、`cargo test` で上記の既存テスト3件が失敗していた。テストを現行のインプレース更新の仕様に合わせた後、全体を再実行して成功を確認した。

## 性能所見と残課題

- `query_state` 単体の実機 IPC 所要時間は、ヘッドレス検証環境では信頼できる計測ができなかったため、計測していない。通常コミットからは重い ML 経路2件を除外した。実機でも支配的であれば、history を100件から縮小するか、track detail の差分取得を行う。
- エンジン/RT/serde の自動テストでは split の音声不反映を再現できなかった。実機で再発する場合は、対象プロジェクト、操作直前の transport サンプル、イベント/graph generation のログを採取し、デバイス固有の callback と UI の操作順を含む再現用の fixture を作る必要がある。
- ピークキャッシュは live clip による GC を備えているが、同時に存在するクリップ数に対する LRU 上限は設けていない。削除済みの ID は残らないため、現時点の要件には十分である。
