# タスク0028: Phase 4 系統A データ工場 — オフライン合成ペア生成ジョブ基盤

担当: **Antigravity(agy)**。対象フェーズ: Phase 4。設計書 `docs/float_daw_ai_partner_interaction_design.md` §8(データエンジンとしての Float)/ §9.1(系統A データ工場ジョブ)に対応。

## 0. スコープと境界(厳守)

Float の「系統A データ = 権利クリア素材 × Command batch サンプリング × offline render で合成ペアを量産」する**ジョブ基盤(パイプライン)**を新規の**自己完結した crate として**作る。

**重要な並行制約: 既存 crate を一切改変しないこと。** 本タスクは新規 crate `crates/float-datafactory`(ライブラリ)+ 必要なら `apps/data-factory`(CLI バイナリ)を追加し、既存 crate(float-core / float-engine / float-tools / float-persist / float-dsp 等)は**依存として使うのみ・変更しない**。変更してよいのは新規 crate ファイルとルート `Cargo.toml`(members 追加)・`Cargo.lock` のみ。別エージェントが float-ml/apps/ml-worker を並行で触っているため、そこも触らない。

**実コーパス(権利クリア音源)の調達は対象外。** 合成/生成したテスト信号(サイン波・ノイズ・簡単な素材)でパイプラインを実証する。実素材投入は将来。

## 1. 作るもの

1. **Command batch サンプラー**: 既存の `float-core` の Command/CommandBus 型を使い、ランダム/系統的に妥当な Command batch(例: gain 変更・fade・clip trim・EQ/comp パラメータ等、既存の公開 Command 種)をサンプリングする。妥当性は既存の型・API で担保(不正 batch を作らない)。
2. **offline render 経路の利用**: 既存のオフライン/非RT レンダまたは解析経路(`float-tools` の compare_preview 相当や `float-engine` の非RT レンダ、`float-dsp` の analyze)を**呼び出して**、batch 適用前後のオーディオ/実測(LUFS 等)を得る。既存の公開 API を使うこと。適切な API が見つからない場合は、最小限の非RT レンダを新規 crate 内に閉じて実装するか、その制約を報告書に明記。
3. **合成ペアの永続化**: (入力状態 or 入力オーディオ, Command batch, 出力オーディオ/実測差分) の三つ組を機械可読形式(JSONL + オーディオ or 特徴量)で保存。スキーマにバージョンを持たせる。local-first(§8.3)。
4. **CLI/ジョブ**: 件数・シード・出力先を受けてペアを量産するジョブ。決定的(シード固定で再現可能)にする。

## 2. 制約

- 新規 crate 内に閉じる。既存 crate 非改変。`unsafe` を書かない。
- workspace lint 尊重(missing_docs warn 等)。`cargo fmt`/`clippy -D warnings` を通す。
- RT 経路に触れない(このジョブは完全に非RT・オフライン)。
- 決定性: シード固定で同一出力。合成テスト信号で end-to-end を検証。

## 3. 成果物

- `crates/float-datafactory`(+ 必要なら `apps/data-factory`)。ルート `Cargo.toml` members 追加。
- テスト: batch サンプリングの妥当性 / offline ペア生成が end-to-end で走る / 出力スキーマの roundtrip / シード決定性。
- 報告書 `docs/reports/0028_phase4_data_factory.md`(ステータス・受け入れマトリクス・テスト名・検証コマンド結果・未達正直列挙・引き継ぎ)。

## 4. 受け入れ条件(報告書でテスト名付き実証)

1. Command batch サンプラーが妥当な batch を生成する。
2. offline でペア(入力/batch/出力)が生成される(合成信号)。
3. 出力スキーマ(バージョン付き)が roundtrip する。
4. シード固定で決定的。
5. 既存 crate 非改変(`git status` で新規 crate + Cargo.toml/lock のみ)。
6. `cargo build --workspace` / `cargo test --workspace` / `cargo clippy --workspace --all-targets -- -D warnings` / `cargo fmt --all --check` PASS(必要なら `TMPDIR=/private/tmp`)。

## 5. 報告書書式

冒頭ステータス。受け入れマトリクス。追加ファイル一覧。既知の限界(実コーパス未投入・render 経路の制約等)。将来引き継ぎ(実素材投入・系統B 実軌跡 refine journal 連携)。

作業完了後コミットしないこと。報告書 md 保存必須。不明点は既存コード(`crates/float-tools/src/api.rs` の compare_preview / `crates/float-dsp/src/lib.rs` の analyze / `crates/float-core`)を読んで判断。必要なら web 調査可。
