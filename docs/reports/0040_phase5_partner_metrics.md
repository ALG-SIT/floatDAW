# Phase 5 評価指標（§7 パートナー検証メトリクス）の実装 報告書

## 1. ステータス

完了。ソフトウェアの実装、テストによる検証、境界規律の維持を満たす。

---

## 2. 受け入れ条件

| 受け入れ条件 | 検証結果 / テスト名 | ステータス |
|---|---|---|
| 1. refine journal から収束長の分布、routing の分布、言い直しの頻度、選好率を算出する | `test_partner_validation_metrics_calculation_and_degrade`（算出ロジックの決定性と正確性を確認） | PASS |
| 2. Tool API の read で取得できる | `test_partner_validation_metrics_surfaced_via_api`。MCP の `get_partner_metrics` ツールを追加し、Bridge IPC に接続した | PASS |
| 3. 決定的に動き、journal が空のときは縮退する | journal が空のときもクラッシュせず、`PartnerMetrics::default()`（安全な初期値）を返すことをテストで確認 | PASS |
| 4. cargo build/test/clippy/fmt が PASS する | 全テストが成功し、Clippy と Rustfmt の検証も完了 | PASS |
| 5. 他の領域（float-ml、ml-worker、engine の RT、training）を変更しない | `git status` で、`crates/float-tools` 以外に変更がないことを確認 | PASS |

---

## 3. 変更ファイル

- **追加**:
  - `crates/float-tools/src/metrics.rs`（メトリクスの算出ロジックと型定義）
- **変更**:
  - `crates/float-tools/src/lib.rs`（metrics モジュールの re-export を追加）
  - `crates/float-tools/src/api.rs`（Tool API に `get_partner_metrics` エンドポイントを実装）
  - `crates/float-tools/src/mcp.rs`（MCP サーバーに `get_partner_metrics` ツールを追加）
  - `crates/float-tools/src/bridge.rs`（Bridge の IPC 経路に `GetPartnerMetrics` リクエストを追加）
  - `crates/float-tools/tests/tool_api.rs`（算出の正確性、API への露出、縮退のテストを追加）
  - `crates/float-tools/tests/mcp_stdio.rs`（MCP のツール一覧に対するアサーションを調整）

---

## 4. 評価の方針（§7 パートナー検証メトリクス）

設計書 §7（評価指標: パートナーであることの検証）に基づき、次の方針で実装する。

- **採用率だけを成功指標にしない**:
  AI 提案の採用率が高くても、それが良い結果とは限らない。人間が考えずに採用している場合や、AI が無難な提案しかしていない場合も、採用率は高くなるためである。パートナーとしての評価には、以下の複数の指標が必要である。
- **目標値（Threshold）は現時点で設定しない**:
  「採用率 80% 以上」のような目標値は設定しない。目標値は、実運用が始まり、十分な軌跡データが蓄積されてから決める。今回の対象は、導出の妥当性と算出ロジックの正確性の検証に限る。

---

## 5. 指標の仕様

### A. 収束長の分布（`ConvergenceLengthDistribution`）

1 つの `CreativeIntent` が採用（Adopted）されるまでに必要だった refine の回数の分布。

- **計算方法**: `PreferenceAction::Adopted` に至ったドラフトを起点として、`parent_draft_id` をたどり、最初の提案に達するまでのステップ数（ホップ数）を数える。
- **統計値**: 件数（`count`）、平均（`mean`）、主要な分位数（`p50`、`p90`、`p95`、`p99`）を返す。

### B. routing の分布（`RoutingDistribution`）

提案がどの修正 routing をたどったかの頻度の分布。

- **計算方法**: レコードの `routing` フィールド（`Replace`、`Extend`、`Adjust`）と、`preference: Refined(routing)` のアクションの件数と割合を算出する。

### C. 言い直しの頻度（`RephraseFrequency`）

同じ意図（`intent_ref`）に対する、再プロンプトややり直しの頻度。

- **計算方法**: 同じ `intent_ref` で `parent_draft_id` が `None`（新しい提案の開始）のレコードが複数あるとき、2 回目以降の回数を `rephrase_count` として数える。

### E. 選好率（`PreferenceRates`）

全アクションに占める、選好のアクション種別の割合。

- **計算方法**: `Adopted`、`Rejected`、`Refined`、`Abandoned` の件数と、その比率を算出する。

### F. オーナーシップの代理指標（`OwnershipProxyMetrics`）

人間がどの程度主体的に関与したかを推定する指標。

- **計算方法**: 採用された各意図の系列ごとに、リファインのステップ数の比率 `refine_count / (refine_count + 1)` を求め、その平均を `human_involvement_ratio` として提供する。

---

## 6. 未達と後続への引き継ぎ

- **未達**: なし。
- **後続への引き継ぎ**:
  - 今後は、デスクトップ UI（apps/desktop）でこれらの指標を可視化するビューを作ることを想定する。
  - 実運用のデータが十分に蓄積された時点で、各指標に基づくパートナーシップの評価基準（目標値）を設定する必要がある。
