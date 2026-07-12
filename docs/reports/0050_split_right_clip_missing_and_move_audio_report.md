# 0050 実機バグ修正レポート

## 結論

両症状はエンジンの split/move 実装ではなく、desktop UI のコミット／描画経路にあった。

- 症状1（split 後の右クリップ非表示）: revision が変わるたびにピーク CPU/GPU キャッシュを全消去する表示ライフサイクルと、非同期ピーク取得が競合していた。分割で同じ media を参照する左右クリップが生じると、不要な全消去・再取得・GPU 再登録が走り、右側が表示されない状態を作れた。region の存在も canvas のピーク状態に依存していたため、データ上は2クリップでも見えなかった。
- 症状2（移動が音に反映されない）: `resolveOverlaps` が完全被覆時に自動生成する `delete_clip` を、`App.onApplyBatch` がユーザーの明示削除と区別せず、move と一緒のバッチ全体を `confirm_destructive` に送っていた。ダイアログ拒否／非表示時には move も原子的に未コミットとなるため、表示プレビューだけ移動し、再生グラフは変わらなかった。

隣接境界の実装は `existing.end <= activeStart || existing.start >= activeEnd` で正しく、`end == start` 自体は原因ではなかった。ただし将来の退行を防ぐ専用テストを追加した。split は `resolveOverlaps` を呼ばず、split コマンド JSON、Core の insert、detail 返却にも問題がないことを再確認した。

## red → green

### 症状1

red では revision 更新時に `peaksRef`、pending set、WebGL peaks を一律 clear する経路を、split 後の左右 coverage を使うキャッシュテストで再現した。変更前は無関係な revision でも全キャッシュが失われ、分割直後の2 region を DOM として保証するテストも存在しなかった。

green ではキャッシュキーを clip id + source coverage + bins とし、coverage が変わった左右だけを再取得するようにした。削除済み clip id のみ CPU/pending/GPU から GC する。さらに `Timeline.test.tsx` で split 結果の隣接2クリップが `.timeline-region` と accessibility option の双方に2件描画されることを固定した。結果は 1/1 pass。

### 症状2

red の純関数再現では、既存 clip を移動 clip が完全被覆すると `resolveOverlaps` が `delete_clip` を返した。変更前の `App` は `batch.commands.some(kind === "delete_clip")` により move を含む複合バッチ全体を `confirm_destructive` に送るため、拒否時には move も commit されなかった。

green では Timeline の明示削除と内部 overlap 整合を別 callback に分離し、後者を新設した `apply_internal_arrangement_batch` に送るようにした。この経路は move/add の少なくとも一つを必須とし、move/add/delete/trim/split 以外を拒否する。Core の通常トランザクション、revision、history を通すため atomicity と監査記録は維持される。対象 engine worker-pool 統合テスト、ACL lint、全 frontend tests は pass した。

## UX 方針

自動 overlap 解決の delete/trim はユーザーが Delete を明示した操作ではなく、move/paste の配置規則を原子的に満たす内部整合処理として確認なしで適用する。一方、Delete キー／メニューからの削除は従来どおり native confirmation を通す。

「完全被覆を長さ1へ trim」する案は不可視に近い不要 clip を残し、音・履歴・選択に別の不整合を持ち込むため採用しなかった。専用 facade 経路はコマンド allowlist と primary command 必須条件で権限を限定し、通常 history を監査ログとして利用する。

## 追加・更新したテスト

- `arrangementEditing.test.ts`: 完全被覆、左右 overlap、中抜き、および `end == start` の左右両方向が非 overlap であること。
- `Timeline.test.tsx`: split 後の左右2 region のコンポーネント描画。
- `peakCache.test.ts`: revision 非依存、split/trim coverage 差分取得、削除 id の GC。
- `engine_service_flow.rs`: split/move/trim/fade/gain/delete の offline と worker-pool 有効 RT graph の一致。
- 既存 `playback_phase0.rs`: worker deadline miss 時の直前完成 buffer fallback と xrun 加算、および worker graph swap stress。
- `capability_lint.rs`: 新しい Tauri command、permission、main capability の一致。

split の再分割と undo/redo は既存 `facade_flow.rs::split_clip_round_trips_through_undo_and_redo`、音声編集列は worker-pool 統合テストで継続して保証される。

## 検証結果

2026-07-11 (Asia/Tokyo) に以下を実行した。

- `cargo build`: pass
- `cargo clippy -- -D warnings`: pass（warning 0）
- `cargo fmt --check`: pass（最初に差分1件を検出し `cargo fmt` 適用後に再実行）
- `cargo test`: pass（ignored の明示的な release 専用計測テストを除き failure 0）
- `apps/desktop: npx tsc -b`: pass
- `apps/desktop: npm run build`: pass（Vite production build 完了）
- `apps/desktop: npx vitest run`: pass（10 files、36 tests）

対象確認として `cargo test -p float-engine --test engine_service_flow committed_audio_edits_are_reflected_offline_and_in_the_worker_pool_rt_graph` は 1 pass、`cargo test -p float-desktop --test capability_lint` は 1 pass。

## 残課題

自動 overlap のポリシー（完全被覆時は既存 clip を削除）は今回維持した。将来レイヤー／take 合成を導入する場合、このポリシー自体をユーザー設定化する余地がある。実機固有 GPU driver の目視 E2E は自動ゲート外だが、region を DOM 層でも保証したため WebGL peak upload の成否で clip 本体が消える依存は解消した。
