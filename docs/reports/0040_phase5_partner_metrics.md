# タスク0040: Phase 5 評価指標(§7 パートナー検証メトリクス)の実装 報告書

## 1. 冒頭ステータス

- **ステータス**: 完了 (ソフトウェア実装・テスト検証・境界規律の維持をクリア)
- **担当者**: Antigravity (ドラフト/実装)

---

## 2. 受け入れマトリクス

| 受け入れ条件 | 検証結果 / テスト名 | ステータス |
|---|---|---|
| 1. refine journal から収束長分布・routing 分布・言い直し頻度・選好率を算出 | `test_partner_validation_metrics_calculation_and_degrade` (算出ロジックの決定性と正確性の実証) | PASS |
| 2. Tool API read で取得できる | `test_partner_validation_metrics_surfaced_via_api`, MCP `get_partner_metrics` ツールの追加、Bridge IPC への配線完了 | PASS |
| 3. 決定的・空 journal で degrade | 空 journal 時にはクラッシュせず `PartnerMetrics::default()` (安全な初期値) を返却する挙動をテストで実証 | PASS |
| 4. cargo build/test/clippy/fmt PASS | 全テスト通過・Clippy / Rustfmt による検証完了 | PASS |
| 5. 他タスク領域(float-ml / ml-worker / engine RT / training)非改変 | `git status` で `crates/float-tools` 外のファイルに変更がないことを確認 | PASS |

---

## 3. 追加・変更ファイル一覧

- **追加ファイル**:
  - `crates/float-tools/src/metrics.rs` (メトリクス算出コアロジックおよび型定義)
- **変更ファイル**:
  - `crates/float-tools/src/lib.rs` (metrics モジュールの再エクスポート追加)
  - `crates/float-tools/src/api.rs` (Tool API に `get_partner_metrics` エンドポイントを実装)
  - `crates/float-tools/src/mcp.rs` (MCP サーバーに `get_partner_metrics` ツールをマウント)
  - `crates/float-tools/src/bridge.rs` (Bridge の IPC 経路に `GetPartnerMetrics` リクエストを追加)
  - `crates/float-tools/tests/tool_api.rs` (算出の正確性と API 露出・degrade の検証テストを追加)
  - `crates/float-tools/tests/mcp_stdio.rs` (MCP ツールリストのアサーション調整)

---

## 4. §7 思想 (パートナー検証メトリクス) の明記

設計書 §7 (評価指標 — パートナーであることの検証) に基づき、本実装では以下の思想を適用しています。

- **採用率単独を成功指標としない**:
  AI 提案の「採用率」が高ければ良いというわけではありません。単に人間が思考停止して採用しているケースや、AI が無難な提案しかしないケースも含まれるためです。真の「パートナー」としての評価には、以下の多角的な検証メトリクスが必要です。
- **目標値 (Threshold) を現時点で設定しない**:
  各メトリクスに対する目標値（例えば「採用率80%以上」など）は設定していません。目標値の設定は実運用が開始され、十分な実軌跡データが蓄積されてから行われるべきです。本タスクの目的は、精度の高い導出可能性と算出ロジックの正確性を検証することに限定しています。

---

## 5. メトリクスの詳細仕様と実装内容

### A. 収束長分布 (`ConvergenceLengthDistribution`)
1つの `CreativeIntent` が採用（Adopted）されるまでに必要とした refine 回数の分布です。
- **計算方法**: `PreferenceAction::Adopted` に至ったドラフトを起点とし、`parent_draft_id` を遡って最初の提案に達するまでのステップ数（ホップ数）をカウントします。
- **統計指標**: 件数 (`count`)、平均 (`mean`)、および主要な分位数 (`p50`, `p90`, `p95`, `p99`) を返します。

### B. routing 分布 (`RoutingDistribution`)
提案がどのような修正 routing を辿ったかの頻度分布です。
- **計算方法**: レコードの `routing` フィールド（`Replace`/`Extend`/`Adjust`）および `preference: Refined(routing)` アクションの件数と割合を算出します。

### C. 言い直し頻度 (`RephraseFrequency`)
同じ意図 (`intent_ref`) に対する再プロンプトややり直しの頻度です。
- **計算方法**: 同一の `intent_ref` に対して `parent_draft_id` が `None` (新規の提案開始) であるレコードが複数回発生した際に、2回目以降を `rephrase_count` としてカウントします。

### E. 選好率 (`PreferenceRates`)
全体のアクションにおける選好のアクション種別の割合です。
- **計算方法**: `Adopted`, `Rejected`, `Refined`, `Abandoned` の件数およびその比率を算出します。

### F. オーナーシップ代理指標 (`OwnershipProxyMetrics`)
人間がどれだけ主体的に介在したかを推定する指標です。
- **計算方法**: 採用された各意図の系列において、系列の構成要素全体の数に対するリファインステップ数の比率 `refine_count / (refine_count + 1)` を計算し、それらの平均値を `human_involvement_ratio` として提供します。

---

## 6. 未達項目・引き継ぎ事項

- **未達項目**: なし。
- **引き継ぎ・将来展望**:
  - 今後、デスクトップ UI (apps/desktop) 上でこれらのメトリクスを可視化するためのビューの作成が想定されます。
  - 実運用データが十分に蓄積された時点で、各メトリクスに基づくパートナーシップの評価基準（目標値）の設定を行う必要があります。
