# タスク0037: Phase 5 意図ベクトル推定の本格化 報告書

## 1. 概要
本タスクでは、`CreativeIntent` の選好履歴（`preference_log`）に基づいて、ユーザーの感性的・創作的意図（Creative Intent）のベクトル表現を本格的に推定する機能を実装しました。
推定された意図ベクトルは、類似検索（`semantic_similarity_search`）や提案の多様化における検索クエリ／方向の入力として機能し、ユーザーの過去の意思決定（Adopted, Rejected, Refined, Abandoned）を踏まえたインタラクティブな支援を実現します。

## 2. システム設計と変更箇所
### §2.4 境界規律の遵守
本実装および関連するドキュメント、インターフェース設計においては、埋め込みベクトルの「座標そのもの」を直接的に露出させず、また特定の軸に対して「明るさ」「激しさ」といった具体的な意味を主張しない設計を徹底しています。意図ベクトルは抽象的な方向性を示す参照ハッシュ（`StateBlobRef`）としてのみ公開され、座標は安全なインメモリ領域で処理されます。

### 2.1 インメモリ選好埋め込みキャッシュの導入
`PreferenceEvent` は `timestamp_ms` および `PreferenceAction` を持ちますが、ドラフト自体がコミットされたり破棄されたりすると元のドラフトデータが `DraftStore` から削除されるため、アクション実行時の埋め込みベクトルを退避する必要があります。
これに対応するため、`ToolApi` に以下のインメモリキャッシュを導入しました：
- **`preference_embeddings`**: `HashMap<(CreativeIntentId, i64), Vec<f32>>`
  選好発生時に、対象ドラフトが保持していた `semantic_embedding`（または必要に応じてその場でレンダリング・埋め込み抽出したベクトル）を退避し、意図推定の段階で常に正しい埋め込みを参照できるようにします。
- **`estimated_vectors`**: `HashMap<String, Vec<f32>>`
  推定された L2 正規化後の合成ベクトルを登録し、ハッシュ値から逆引きできるようにします。

### 2.2 意図推定アルゴリズムの本格化 (`estimate_intent_vector`)
`preference_log` に記録されている全イベントについて、上記のキャッシュまたは現在残っているペンディングドラフトから対応する埋め込みベクトルを取得し、アクション種別に応じた重み付け総和を算出します：
- **`Adopted`**: `+1.0` (意図に沿う方向)
- **`Rejected`**: `-1.0` (意図と相反する方向)
- **`Refined(routing)`**: `+0.5` (部分的な改善方向)
- **`Abandoned`**: `-0.25` (弱い否定方向)

重み付け総和ベクトルを L2 正規化し、方向ベクトルとします。
信頼度（`confidence`）および寄与イベント数は以下の仕様で計算します：
- **`confidence`**: `(寄与したアクティブイベント数 * 0.25).min(1.0) * |加重平均スコア|.min(1.0)`
- **`preference_events`**: 実際にキャッシュまたはドラフト内から埋め込みベクトルが引けた（＝集約に寄与した）イベント件数。

また、`EmbeddingWorker` がアタッチされていない（`self.semantic.is_none()`）状態では、推定不能として安全に degrade し、`vector_ref` に `None` を返します。

### 2.3 類似検索（`semantic_similarity_search`）との接続
検索対象のターゲット範囲に関連するクリエイティブ・インテントを `related_intents` で解決し、意図ベクトルが設定されている場合は、類似度計算時にその意図ベクトルの「方向」への一致度（コサイン類似度）を加味してスコア（距離）をスケーリングし、ユーザーの選好を検索結果に自動反映させます。

### 2.4 テストヘルパの追加
外部のテストスイートから安全かつ決定的に合成ベクトルの推定結果を検証するため、以下のテスト用 API を追加しました：
- `pub fn cache_custom_embedding(&self, intent: CreativeIntentId, timestamp_ms: i64, vector: Vec<f32>)`
- `pub fn get_estimated_vector(&self, hash: &str) -> Option<Vec<f32>>`

---

## 3. 追加されたテスト項目と検証結果
`crates/float-tools/tests/tool_api.rs` に、受け入れ条件を満たす5つの統合テストケースを追加しました。

1. **`test_intent_vector_estimation_from_preference_log_deterministic`**
   - タイムスタンプ `t1` (Adopted) と `t2` (Rejected) の選好イベントに対してモック埋め込みをキャッシュ注入し、重み付き合成・L2正規化後の結果が決定的に期待値と一致すること、および `confidence` や `preference_events` が正しく算出されることを検証。
2. **`test_intent_vector_estimation_connects_to_set_creative_intent_vector`**
   - 推定によって得られた `vector_ref` を `SetCreativeIntentVector` コマンドでプロジェクトの `CreativeIntent` に格納し、正しく接続・永続化（接続経路）されることを検証。
3. **`test_intent_vector_estimation_boundary_rule_coordinates_isolated`**
   - 境界規律の検証。API の外部出力構造体（`IntentVectorEstimate`）に座標データが一切露出せず、シリアライズした JSON にも配列や座標値が含まれないことを検証。
4. **`test_intent_vector_estimation_degrades_when_worker_absent`**
   - `EmbeddingWorker`（`SemanticRuntime`）がアタッチされていない状況において、エラーを投げることなく安全に degrade させて `vector_ref: None` を返すことを検証。
5. **`test_intent_vector_estimation_injection_boundary`**
   - インテントステートメントやノートなどのデータフィールドに悪意あるプロンプト（権限昇格を試みる文言）を注入しても、`get_capabilities` による接続ポリシーの権限レベルが昇格しないことを検証。

### 検証結果
`cargo test`、`cargo clippy`、および `cargo fmt` を実行し、すべてのチェックが正常にパスすることを確認しました。

- **静的解析 (`cargo clippy --workspace`)**: 警告およびエラーなし（PASS）
- **フォーマット (`cargo fmt --check`)**: フォーマット違反なし（PASS）
- **ユニット/統合テスト (`cargo test`)**: 追加した 5 件を含む全 31 件のテストが完全に PASS
