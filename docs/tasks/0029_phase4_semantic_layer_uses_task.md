# タスク0029: Phase 4 意味層の用途接続 — 埋め込みの product-facing 利用

担当: **Codex**。前提: 0027(`crates/float-ml` の embedding worker + EP + cache、コミット `5093f9e`)。設計書 §2.3 / §2.4(境界規律)/ §3.3(選好からの意図推定)/ §9.1。

## 0. スコープと境界(厳守)

0027 で作った ml-worker 埋め込み基盤を**製品面へ接続**する。変更してよい crate: `crates/float-dsp`(AnalysisKind 追加)・`crates/float-core`(必要な型/Command)・`crates/float-tools`(Tool API・float-ml 統合)・`apps/desktop`(最小の UI 表示)。**`crates/float-ml` / `apps/ml-worker` は変更しない**(別エージェントが並行で触る)。float-engine の RT callback も触らない。

**§2.4 境界規律(絶対)**: ユーザー/AI への「説明」に埋め込み座標を直接使わない。説明は常に実測層(解釈可能な軸)+ StructuredDiff。埋め込みは「候補・類似・方向の仮説」の内部データとしてのみ。軸に意味を主張しない(意味は方向と距離のみ)。

## 1. 実装

1. **AnalysisKind::Embedding**: `float-dsp` の `#[non_exhaustive] AnalysisKind` に `Embedding` を追加。ただし埋め込みは DSP ではなく ml-worker 経路。`float-dsp` 内では DSP 解析として処理せず、`float-tools` 側で `AnalysisKind::Embedding` を ml-worker(`float-ml` supervisor)へルーティングする。結果エンベロープに埋め込みベクトルを収容できるようにする(既存の実測結果とは別フィールド)。
2. **float-tools が float-ml を統合**: `float-tools` が `float-ml` supervisor を保持し、非同期・非RT で embedding job を起動。proxy hash を `EmbeddingInput.proxy_hash` に接続(proxy 生成側の content hash)。worker 不在時も graceful degrade(意味層なしで既存機能が成立する設計を維持)。
3. **意味層の3用途**(いずれも §2.4 準拠の内部利用):
   - リファレンス/過去プロジェクトとの**類似検索**(埋め込み距離)。
   - 提案の**意味層分散**(複数案を埋め込み空間で離す。実測差分の提示は従来どおり)。
   - 選好ログ(`CreativeIntent.preference_log`)からの**意図ベクトル推定**(§3.3)。`CreativeIntent.vector`(0027 まで常に None)に推定値を入れる経路。
4. **Tool API 露出**: 上記を Tool API に追加(Read 集約側。ProposeOnly 既定・session_id・注入境界を維持)。`COMMAND_SCHEMA_VERSION` を必要に応じて bump(2→3)。
5. **desktop 最小 UI**: 類似/分散の結果を最小限表示(重い UI は不要。存在確認できる程度でよい)。説明文は実測層のみ(埋め込み座標を出さない)。

## 2. 不変制約

- 変更範囲: float-dsp / float-core / float-tools / apps/desktop のみ。float-ml / apps/ml-worker / float-engine RT callback は不変。
- `unsafe` を書かない。workspace lint 尊重。
- **注入境界**: 既存の prompt injection boundary テストと同型で、埋め込み関連の新経路でも権限昇格しないことをテスト。
- 埋め込み利用は非RT・非同期・キャッシュ前提。ml-worker 出力が RT/golden 経路へ混入しない。
- 意味層は「あれば強化、なくても成立」。worker 不在で既存機能が壊れないこと(degrade テスト)。

## 3. 成果物

- 上記実装。テスト: AnalysisKind::Embedding ルーティング / 類似検索 / 提案分散 / 意図ベクトル推定 / 注入境界 / worker 不在 degrade / schema version。
- 報告書 `docs/reports/0029_phase4_semantic_layer_uses.md`(ステータス・受け入れマトリクス・テスト名・検証結果・未達正直列挙・引き継ぎ)。
- 必要なら ADR(AnalysisKind::Embedding のルーティング設計 / 意図ベクトル推定の位置づけ)。

## 4. 受け入れ条件(テスト名付き実証)

1. AnalysisKind::Embedding が ml-worker へルーティングされベクトルを返す(worker 経由)。
2. 類似検索・提案分散・意図ベクトル推定が動く(各テスト)。
3. §2.4 境界: 説明/カードに埋め込み座標が出ない(実測層 + StructuredDiff のみ)。
4. 注入境界: 埋め込み経路で権限昇格しない。
5. worker 不在で既存機能 degrade 成立(壊れない)。
6. `COMMAND_SCHEMA_VERSION` / `get_capabilities` が整合。
7. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。desktop は `cd apps/desktop && npm test && npx tsc -b && npm run build` PASS。
8. float-ml/apps/ml-worker/float-engine RT 未変更(`git status` と allocation-gated 違反0)。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。§2.4 境界維持の明示。未達・既知の限界(実 CLAP モデル未統合なら意味層の弁別能は限定的、の明記)。引き継ぎ。

作業完了後コミットしないこと。報告書必須。web 調査可。
