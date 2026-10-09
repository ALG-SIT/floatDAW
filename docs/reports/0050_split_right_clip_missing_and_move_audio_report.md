# 0050 実機バグ修正レポート

## 結論

2つの症状の原因は、エンジンの split と move の実装にはなく、desktop UI のコミットと描画の経路にあった。

- **症状1（split の後に右のクリップが表示されない）**：revision が変わるたびにピークの CPU / GPU キャッシュを全消去する処理と、非同期のピーク取得が競合していた。分割で同じ media を参照する左右のクリップが生じると、不要な全消去、再取得、GPU への再登録が走る。その結果、右側が表示されなかった。region の描画も canvas のピークの状態に依存していたため、データ上は2つのクリップがあっても見えなかった。
- **症状2（move が音に反映されない）**：`resolveOverlaps` が完全被覆のとき自動生成する `delete_clip` を、`App.onApplyBatch` がユーザーの明示的な削除と区別していなかった。そのため、move と同じバッチ全体を `confirm_destructive` へ送っていた。ダイアログを拒否する、または表示されないと、move も含めてバッチ全体が未コミットになる。その結果、表示のプレビューだけが移動し、再生のグラフは変わらなかった。

隣接する境界の判定 `existing.end <= activeStart || existing.start >= activeEnd` は正しく、`end == start` は原因ではなかった。将来の退行を防ぐため、専用のテストを加えた。split は `resolveOverlaps` を呼ばない。split のコマンド JSON、Core への insert、detail の返却にも問題はなかった。

## 修正の内容

### 症状1：キャッシュのキーと描画

再現テストでは、revision の更新時に `peaksRef`、pending の集合、WebGL のピークを一律に clear する経路を、split 後の左右の参照範囲（coverage）を使うキャッシュのテストで検出した。修正前は、無関係な revision でも全キャッシュが失われていた。分割直後の2つの region を DOM として検証するテストも存在しなかった。

修正後は、キャッシュのキーを clip id + source coverage + bins とした。参照範囲が変わった左右のクリップだけを再取得する。削除されたクリップ ID だけを CPU、pending、GPU の各キャッシュから GC する。`Timeline.test.tsx` では、split 後の隣接する2つのクリップが、`.timeline-region` とアクセシビリティ用の要素の双方に2件描画されることを検証する。結果は1/1で成功。

### 症状2：内部の重なり解消と明示的な削除の分離

再現テストでは、純粋関数の段階で再現した。既存のクリップを移動したクリップが完全に覆うと、`resolveOverlaps` が `delete_clip` を返した。修正前の `App` は、`batch.commands.some(kind === "delete_clip")` によって、move を含む複合バッチ全体を `confirm_destructive` へ送っていた。

修正後は、Timeline の明示的な削除と、内部の重なりの整合処理を別の callback に分けた。後者は新設の `apply_internal_arrangement_batch` へ送る。この経路は、move / add の少なくとも一方を必須とし、move / add / delete / trim / split 以外のコマンドを拒否する。Core の通常のトランザクション、revision、history を通すため、原子性と監査の記録は維持される。対象の engine の worker-pool 統合テスト、権限設定の検査（ACL lint）、フロントエンドの全テストは成功した。

## UI の方針

自動の重なり解消による delete / trim は、ユーザーが Delete を明示した操作ではない。move や paste の配置規則を原子的に満たすための内部の整合処理である。そのため、確認なしで適用する。
一方、Delete キーやメニューからの削除は、従来どおりネイティブの確認を通す。

「完全被覆を長さ1へ trim する」案は採用しなかった。ほぼ見えない不要なクリップが残り、音、履歴、選択に別の不整合を持ち込むためである。
専用の facade の経路は、コマンドの許可リストと、primary command の必須条件で権限を限定している。通常の履歴を監査のログとして利用する。

## 追加と更新したテスト

- `arrangementEditing.test.ts`：完全被覆、左右の重なり、中抜き、`end == start` の左右両方向で、重ならないこと。
- `Timeline.test.tsx`：split 後の左右2つの region の描画。
- `peakCache.test.ts`：revision に依存しないこと、split / trim による参照範囲の差分の取得、削除された ID の GC。
- `engine_service_flow.rs`：split / move / trim / fade / gain / delete のオフライン結果と、worker-pool を有効にした RT graph の一致。
- 既存の `playback_phase0.rs`：worker の締切を逃したとき、直前に完成したバッファを代わりに使うこと、xrun（音切れ）の加算、worker graph swap の stress。
- `capability_lint.rs`：新しい Tauri コマンド、permission、main capability の一致。

split の再分割と undo / redo は、既存の `facade_flow.rs::split_clip_round_trips_through_undo_and_redo` が保証する。音声編集の一連の操作は、worker-pool の統合テストで保証する。

## 検証結果

2026-07-11（Asia/Tokyo）に実行した結果は次のとおり。

- `cargo build`：成功
- `cargo clippy -- -D warnings`：成功（warning 0）
- `cargo fmt --check`：最初に差分が1件あったため、`cargo fmt` を適用してから再実行し、成功
- `cargo test`：成功（明示的な release 専用の計測テストは ignore。failure は0）
- `apps/desktop`：`npx tsc -b` が成功
- `apps/desktop`：`npm run build` が成功（Vite の本番用ビルドが完了）
- `apps/desktop`：`npx vitest run` が成功（10ファイル、36テスト）

対象の確認として、次も個別に実行し、成功した。
`cargo test -p float-engine --test engine_service_flow committed_audio_edits_are_reflected_offline_and_in_the_worker_pool_rt_graph`（1件成功）と、`cargo test -p float-desktop --test capability_lint`（1件成功）。

## 残課題

- 自動の重なり解消ポリシー（完全被覆のとき、既存のクリップを削除する）は今回維持した。将来、レイヤーやテイクの合成を導入する場合には、このポリシーをユーザーの設定にできる。
- 実機の特定の GPU ドライバでの目視 E2E は、自動検証の対象外である。region を DOM の層でも描画するようにしたため、WebGL のピークの upload の成否によってクリップ本体が消える依存は解消した。
