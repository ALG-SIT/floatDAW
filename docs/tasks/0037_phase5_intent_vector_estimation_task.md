# タスク0037: Phase 5 意図ベクトル推定の本格化

担当: **Codex**。設計書 §3.3(選好は言葉を介さない意図表明)/ §2.4(境界規律)。前提: 0027 埋め込み worker(`float-ml` / `apps/ml-worker`)、0029 の `estimate_intent_vector`(現状は read 集約で vector-ref を返すのみ)、`CreativeIntent.preference_log`(Adopted/Rejected/Refined/Abandoned)、`SetCreativeIntentVector`(0029)。

## 0. スコープと境界(厳守)

0029 の意図ベクトル推定を、**選好履歴(preference_log)から実際に意図ベクトルを推定する**ところまで本格化する。変更してよい crate: `crates/float-tools`(推定ロジック・API)、`crates/float-ml`(必要なら埋め込み集約ヘルパ。ただし ml-worker バイナリの推論経路は極力据え置き、既存 embedding job を再利用)。**`apps/ml-worker` の推論本体は変更しない(既存 embedding job を使う)。`crates/float-persist` / `crates/float-datafactory` に触れない**(0038 が並行で触る)。float-engine RT・desktop は最小(結果表示があれば可、無くても可)。

**§2.4 境界規律(絶対)**: 埋め込み座標を説明に出さない。意図ベクトルは「方向の仮説」の内部データ。API 出力は候補・類似・方向・confidence まで。軸に意味を主張しない。

## 1. 実装

1. **選好からの方向推定**: preference_log の各エントリに対応する draft/state の埋め込み(0027 embedding job で取得)を用い、**Adopted 方向と Rejected 方向の差**(または Adopted の重心方向)として意図ベクトルを推定する集約アルゴリズム。Refined は routing に応じた中間、Abandoned は弱い負。手法は単純・説明可能に(重み付き平均・対比方向など)。埋め込みが無い/worker 不在なら推定不能として degrade(既存機能を壊さない)。
2. **`estimate_intent_vector` の本格化**: vector-ref だけでなく、推定した意図ベクトル(と confidence、寄与エントリ数)を返す。`SetCreativeIntentVector`(0029)経由で `CreativeIntent.vector` に格納する経路と接続(通常 Command 経路・ProposeOnly/ExecuteSafe)。
3. **用途**: 推定意図ベクトルを 0029 の類似検索/提案分散の「方向」入力に接続(あれば強化。無くても成立)。

## 2. 不変制約

- 変更範囲: float-tools(+必要なら float-ml のヘルパ)。ml-worker 推論本体・persist・datafactory 非変更。float-engine RT 非変更。
- §2.4 境界維持。注入境界(preference/intent テキストで権限昇格しない)テスト。
- 非RT・非同期・キャッシュ前提。worker 不在 degrade。埋め込みは非決定領域(bit 一致要求しない)。
- `unsafe` なし。workspace lint 尊重。desktop を触るなら npm test/tsc/build 維持。

## 3. 成果物

- 意図ベクトル推定アルゴリズム + API 本格化 + 用途接続。
- テスト: 選好列(Adopted/Rejected 混在)からの方向推定(合成埋め込みで決定的検証)/ worker 不在 degrade / 注入境界 / SetCreativeIntentVector 接続 / confidence・寄与数。
- 報告書 `docs/reports/0037_phase5_intent_vector_estimation.md`(ステータス・受け入れマトリクス・テスト名・検証結果・§2.4 境界維持明示・未達正直列挙・引き継ぎ)。

## 4. 受け入れ条件(テスト名付き)

1. preference_log から意図ベクトルを推定(合成埋め込みで決定的)。
2. `estimate_intent_vector` が vector + confidence + 寄与数を返し、`SetCreativeIntentVector` に接続。
3. §2.4 境界: 座標を説明に出さない。
4. worker 不在 degrade。注入境界で権限昇格しない。
5. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。desktop を触った場合は npm test/tsc/build PASS。
6. ml-worker 推論本体/persist/datafactory 未変更(`git status`)。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。推定アルゴリズムの説明。§2.4 境界維持。未達(実 CLAP モデル無しでの弁別能限界)。引き継ぎ。作業完了後コミットしないこと。報告書必須。web 調査可。
