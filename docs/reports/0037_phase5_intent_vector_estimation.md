# Phase 5 意図ベクトル推定の本格化 報告書

## 1. 概要

`CreativeIntent` の選好履歴（`preference_log`）から、ユーザーの感性的・創作的な意図（Creative Intent）をベクトルとして推定する機能を実装した。
推定した意図ベクトルは、類似検索（`semantic_similarity_search`）と提案の多様化で、検索の方向を決める入力として使う。Adopted、Rejected、Refined、Abandoned の過去の判断を反映した支援を行う。

## 2. システム設計と変更箇所

### 2.1 境界規律

埋め込みベクトルの座標そのものは外部に出さず、「明るさ」「激しさ」のような特定の軸の意味も主張しない。
意図ベクトルは抽象的な方向を示す参照ハッシュ（`StateBlobRef`）としてのみ公開し、座標は内部のインメモリ領域で扱う。

### 2.2 インメモリ選好埋め込みキャッシュ

`PreferenceEvent` は `timestamp_ms` と `PreferenceAction` を持つ。ドラフトはコミットされるか破棄されると `DraftStore` から削除されるため、アクション実行時点の埋め込みベクトルを退避しておく必要がある。
このため `ToolApi` に次の 2 つのインメモリキャッシュを導入した。

- **`preference_embeddings`**: `HashMap<(CreativeIntentId, i64), Vec<f32>>`
  選好が発生した時点で、対象ドラフトが持っていた `semantic_embedding` を退避する。必要な場合は、その場でレンダリングして埋め込みを抽出したベクトルを使う。意図推定の段階で、常に正しい埋め込みを参照できるようにするためである。
- **`estimated_vectors`**: `HashMap<String, Vec<f32>>`
  推定した L2 正規化後の合成ベクトルを登録し、ハッシュ値から逆引きできるようにする。

### 2.3 意図推定（`estimate_intent_vector`）

`preference_log` に記録されたすべてのイベントについて、埋め込みベクトルを上記のキャッシュ、または残っているペンディングドラフトから取得する。その後、アクション種別ごとの重みで加重和を計算する。

- **`Adopted`**: `+1.0`（意図に沿う方向）
- **`Rejected`**: `-1.0`（意図と相反する方向）
- **`Refined(routing)`**: `+0.5`（部分的な改善の方向）
- **`Abandoned`**: `-0.25`（弱い否定の方向）

加重和のベクトルを L2 正規化して方向ベクトルとする。信頼度（`confidence`）と寄与イベント数は次の式で求める。

- **`confidence`**: `(寄与したアクティブイベント数 * 0.25).min(1.0) * |加重平均スコア|.min(1.0)`
- **`preference_events`**: キャッシュまたはドラフトから埋め込みベクトルを取得でき、集約に寄与したイベントの件数。

`EmbeddingWorker` が接続されていない（`self.semantic.is_none()`）場合は、推定できないものとして扱う。エラーにはせず、`vector_ref` は `None` を返す。

### 2.4 類似検索（`semantic_similarity_search`）との接続

検索対象の範囲に関連するクリエイティブ・インテントを `related_intents` で解決する。意図ベクトルが設定されている場合は、類似度の計算時に、その方向へのコサイン類似度を加味して距離をスケーリングする。これにより、ユーザーの選好が検索結果に反映される。

### 2.5 テスト用 API

外部のテストスイートから、合成ベクトルの推定結果を決定的に検証するため、次の API を追加した。

- `pub fn cache_custom_embedding(&self, intent: CreativeIntentId, timestamp_ms: i64, vector: Vec<f32>)`
- `pub fn get_estimated_vector(&self, hash: &str) -> Option<Vec<f32>>`

---

## 3. テスト項目と検証結果

`crates/float-tools/tests/tool_api.rs` に、受け入れ条件を確認する統合テストを 5 件追加した。

1. **`test_intent_vector_estimation_from_preference_log_deterministic`**
   - タイムスタンプ `t1`（Adopted）と `t2`（Rejected）の選好イベントに、モックの埋め込みをキャッシュとして注入する。加重合成と L2 正規化の結果が期待値と一致すること、`confidence` と `preference_events` が正しく算出されることを確認する。
2. **`test_intent_vector_estimation_connects_to_set_creative_intent_vector`**
   - 推定で得た `vector_ref` を `SetCreativeIntentVector` コマンドで `CreativeIntent` に格納し、接続と永続化が正しく行われることを確認する。
3. **`test_intent_vector_estimation_boundary_rule_coordinates_isolated`**
   - 境界規律の確認。外部出力の構造体（`IntentVectorEstimate`）に座標データが含まれず、シリアライズした JSON にも配列や座標値が含まれないことを確認する。
4. **`test_intent_vector_estimation_degrades_when_worker_absent`**
   - `EmbeddingWorker`（`SemanticRuntime`）が接続されていない場合に、エラーを返さず `vector_ref: None` を返すことを確認する。
5. **`test_intent_vector_estimation_injection_boundary`**
   - インテントのステートメントやノートに、権限の昇格を試みる文言を含めても、`get_capabilities` が返す接続ポリシーの権限レベルが上がらないことを確認する。

### 検証結果

- **静的解析（`cargo clippy --workspace`）**: 警告とエラーなし（PASS）
- **フォーマット（`cargo fmt --check`）**: 違反なし（PASS）
- **ユニット・統合テスト（`cargo test`）**: 追加した 5 件を含む全 31 件が PASS
