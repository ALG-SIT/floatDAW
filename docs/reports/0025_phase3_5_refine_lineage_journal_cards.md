# 報告書: タスク 0025 Phase 3.5 Refine Lineage, Journal, and Cards

## 0. 概要

AIによる編集提案を、従来の一過性のバッチ適用から「系譜（Lineage）と反復精錬（Refine）のサイクル」に発展させました。
ドラフトは親ドラフトや意図への関連付けを持ち、Core側での精錬整合性ルール適用、CRC32チェック付き追記型ジャーナル (`refine_journal.jsonl`) による全軌跡の記録、デスクトップUI上の差分表・簡易マップ・日本語精錬指示入力によるUI拡張を実装・検証しました。

---

## 1. 設計と実装内容

### 1.1 `float-core`: 精錬整合性の検証と系譜の履歴永続化
- **`RefineRouting` の定義**: `Replace` (置換), `Extend` (追加), `Adjust` (微調整) の3種類のルーティングを定義。
- **構造変更検証 (`validate_refine_routing`)**:
  - `Adjust` (微調整) では、ボリュームやEQ of パラメータ調整のような「非構造的コマンド」のみを許容。トラックの削除/追加やクリップの追加などの「構造的コマンド」が含まれている場合は、Core側で `CommandError::RoutingViolation` エラーを返して却下（Reject）します。
  - `Extend` は構造的追加を許可、`Replace` はバッチ全体の差し替え。
- **履歴への系譜の記録**: `HistoryEntry` に `LineageSummary` 構造体を埋め込み、AI提案の採用時に、リファイン数、ルーティング系列、却下回数などの系譜統計を永続化ヒストリーログに記録します。
- **インメモリ選好ログの直接配線**: コミットを経ない `Rejected` や `Abandoned` 状態の遷移を `preference_log` に記録するため、`CommandBus::record_preference` および `EngineService::record_preference` を介してスレッドセーフに変更を配線できるようにしました。

### 1.2 `float-persist`: CRC32付き堅牢ジャーナル (`refine_journal.jsonl`)
- **行単位CRCチェック**: JSONLの各行に `crc32` フィールドを保持。
- **自動修復ロジック**: ジャーナルの読み込み時、破損（CRCミスマッチ、JSON不正）した行を発見した場合、それ以降の不正なアペンド行を安全に切り捨てて修復し、プロジェクト本体の読み込み処理を阻害しません。
- **評価計測の導出検証**: アペンドされたログの履歴から、以下の指標を直接集計できることをテストで証明しました：
  - **精錬収束長 (Refine Convergence Length)**: 同一 `intent_ref` から開始して採用（Adopted）されるまでのリファイン回数の分布。
  - **ルーティング分布 (Routing Distribution)**: 使用された `Replace` / `Extend` / `Adjust` の出現頻度。
  - **言い直し頻度 (Rephrase Rate)**: ユーザーが同じ意図で何度も精錬指示を繰り返した傾向の算出。

### 1.3 `float-tools` & Tauri: 独立Write操作 `refine_draft` と意図重複判定
- **`refine_draft` エンドポイントの実装**:
  - 親ドラフトの存在検証とCore検証のトリガー。
  - 新規精錬ドラフトの登録と、親ドラフトの `Refined` 状態への移行。
  - `refine_journal.jsonl` へのアペンド、およびインメモリ `preference_log` への `Refined(routing)` の追記。
- **部分重複判定 (`scopes_overlap`)**: `get_fx_proposal_context` 等で関連意図を抽出する際、時間範囲の重なりやトラック指定の有無を精密にパターンマッチングで判定し、スコープ同士の交差を正しく抽出できるようバグを修正しました。
- **期限切れに伴う Abandoned 追記**: Pending 状態のドラフトが期限切れ（Expired）に移行する契機で、自動的に `Abandoned` 選好をログとジャーナルに記録します。

### 1.4 フロントエンド (提案カードUI拡張)
- **実測差分表 (Analysis Comparison)**: `analysis_before` と `analysis_after` に基づき、LUFS ラウドネスやスペクトル重心 (Hz) の変化量をわかりやすく表形式で並列提示します。
- **簡易系譜マップ**: `[元提案 (abcd)] ➔ [調整] ➔ [現在の提案]` のように、その提案がどの祖先からどういったルーティングで変化してきたかをダイナミックにレンダリングします。
- **日本語 refine 操作フォーム**:
  - セレクトボックスで「調整する / 追加する / 置き換える」を選択可能（`routing` プログラム用語は「調整 / 追加 / 置き換え」といった日本語にローカライズ）。
  - 指示内容を日本語テキストで入力して「精錬実行」ボタンを押すことで、指定した親ドラフトからの系譜を繋いだ精錬案（`refine_draft`）をトリガー可能です。

---

## 2. 検証と品質監査結果

### 2.1 自動テスト (Rust & Vitest)
1. **Rust ワークスペーステスト (`cargo test --workspace`)**:
   ジャーナルの堅牢性テスト、部分重複判定のテスト、および既存のコンパイラやツール機能テストの全 100+ 件が **すべて成功 (Passed)** しています。
2. **ケイパビリティ一貫性テスト (`capability_lint.rs`)**:
   新設した `refine_draft` の Tauri コマンド、パーミッション、メインケイパビリティの一貫性が完全に合致し、テストをパスしています。
3. **フロントエンド型チェック & ユニットテスト (`npm run build`, `npm run test`)**:
   TypeScript コンパイルエラーは 0 件であり、Vitest のテスト（`App.test.tsx`, `state.test.ts`）もすべて合格しています。

### 2.2 プレビューキャッシュ予算
- 各ドラフトのプレビューレンダリングは非リアルタイム (非RT) で行われ、メモリ上限（512MB / 3案）を遵守する形で構築されています。
- フロントエンドUIからの「A/B Render」トリガーにより、必要な差分レンダリングのみがバックグラウンドで行われ、余計なリソース競合を起こしません。

---

## 3. 関連ドキュメント
- **ADR 0039**: [crates/float-tools/docs/adr/0039-refine-draft-as-independent-write-operation.md](file:///Volumes/FastSSD02/dev/floatAIDAW/docs/adr/0039-refine-draft-as-independent-write-operation.md) - 精錬を独立したWrite操作（非破壊でリビジョンを進めない）として切った設計決定根拠。
