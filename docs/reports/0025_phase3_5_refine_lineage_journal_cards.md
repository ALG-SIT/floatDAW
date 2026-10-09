# 報告書: タスク 0025 Phase 3.5 Refine の系譜、ジャーナル、提案カード

## 0. 概要

AIによる編集提案を、従来の一過性のバッチ適用から「系譜（Lineage）と反復精錬（Refine）のサイクル」に発展させた。
ドラフトは親ドラフトや意図への関連付けを持つ。Core側で精錬の整合性ルールを適用し、CRC32チェック付き追記型ジャーナル（`refine_journal.jsonl`）に全軌跡を記録する。デスクトップUIには、差分表、簡易系譜マップ、日本語の精錬指示入力を加えた。これらを実装し、検証した。

---

## 1. 設計と実装内容

### 1.1 `float-core`: 精錬整合性の検証と系譜の履歴永続化
- **`RefineRouting` の定義**: `Replace`（置換）、`Extend`（追加）、`Adjust`（微調整）の3種類のルーティングを定義する。
- **構造変更の検証（`validate_refine_routing`）**:
  - `Adjust`（微調整）では、ボリュームやEQなどのパラメータ調整のような「非構造的コマンド」のみを許容する。トラックの削除・追加やクリップの追加などの「構造的コマンド」が含まれている場合は、Core側で `CommandError::RoutingViolation` を返して却下する。
  - `Extend` は構造的な追加を許可する。`Replace` はバッチ全体の差し替えである。
- **履歴への系譜の記録**: `HistoryEntry` に `LineageSummary` 構造体を埋め込む。AI提案の採用時に、リファイン数、ルーティングの系列、却下回数などの系譜統計を永続化された履歴ログに記録する。
- **インメモリ選好ログへの記録**: コミットを経ない `Rejected` や `Abandoned` の遷移を `preference_log` に記録する。そのため、`CommandBus::record_preference` と `EngineService::record_preference` を介して、スレッドセーフに記録できるようにした。

### 1.2 `float-persist`: CRC32付きの破損耐性のあるジャーナル（`refine_journal.jsonl`）
- **行単位のCRCチェック**: JSONLの各行に `crc32` フィールドを保持する。
- **自動修復**: 読み込み時に破損した行（CRCの不一致、JSONの不正）を見つけた場合、それ以降の不正な追記行を切り捨てて修復する。プロジェクト本体の読み込みは妨げない。
- **評価計測の導出**: 追記されたログから、以下の指標を直接集計できることをテストで確かめた。
  - **精錬収束長（Refine Convergence Length）**: 同一 `intent_ref` から開始して採用（Adopted）されるまでのリファイン回数の分布。
  - **ルーティング分布（Routing Distribution）**: 使用された `Replace` / `Extend` / `Adjust` の出現頻度。
  - **言い直し頻度（Rephrase Rate）**: ユーザーが同じ意図で精錬指示を繰り返した頻度。

### 1.3 `float-tools` と Tauri: 独立した書き込み操作 `refine_draft` と意図の重複判定
- **`refine_draft` エンドポイントの実装**:
  - 親ドラフトの存在を検証し、Core検証を起動する。
  - 新規の精錬ドラフトを登録し、親ドラフトを `Refined` 状態へ移す。
  - `refine_journal.jsonl` へ追記し、インメモリの `preference_log` に `Refined(routing)` を追記する。
- **部分重複の判定（`scopes_overlap`）**: `get_fx_proposal_context` などで関連意図を抽出する際、時間範囲の重なりとトラック指定の有無で判定する。これによりスコープ同士の交差を正しく抽出できるよう、バグを修正した。
- **期限切れに伴う Abandoned の追記**: Pending 状態のドラフトが期限切れ（Expired）に移る時点で、`Abandoned` の選好をログとジャーナルに自動的に記録する。

### 1.4 フロントエンド（提案カードUIの拡張）
- **実測差分表（Analysis Comparison）**: `analysis_before` と `analysis_after` に基づき、LUFS ラウドネスやスペクトル重心（Hz）の変化量を表形式で並べて示す。
- **簡易系譜マップ**: `[元提案 (abcd)] ➔ [調整] ➔ [現在の提案]` のように、その提案がどの祖先からどのルーティングで変化してきたかを動的に描画する。
- **日本語の refine 操作フォーム**:
  - セレクトボックスで「調整する / 追加する / 置き換える」を選択できる。`routing` のプログラム用語は「調整 / 追加 / 置き換え」と日本語にローカライズした。
  - 指示内容を日本語で入力し「精錬実行」ボタンを押すと、指定した親ドラフトから系譜をつないだ精錬案（`refine_draft`）を作成する。

---

## 2. 検証と品質監査の結果

### 2.1 自動テスト（Rust と Vitest）
1. **Rust ワークスペーステスト（`cargo test --workspace`）**:
   ジャーナルの堅牢性テスト、部分重複判定のテスト、既存のツール機能テストを含む100件以上が、すべて成功した。
2. **ケイパビリティ一貫性テスト（`capability_lint.rs`）**:
   新設した `refine_draft` の Tauri コマンド、パーミッション、メインケイパビリティが完全に一致し、テストに合格した。
3. **フロントエンドの型チェックとユニットテスト（`npm run build`、`npm run test`）**:
   TypeScript のコンパイルエラーは0件であり、Vitest のテスト（`App.test.tsx`、`state.test.ts`）もすべて合格した。

### 2.2 プレビューキャッシュの予算
- 各ドラフトのプレビューレンダリングは非リアルタイム（非RT）で行い、メモリ上限（512MB、3案）を守って構築した。
- フロントエンドUIの「A/B Render」（UI上のラベル）を操作すると、必要な差分のレンダリングだけがバックグラウンドで行われ、不要なリソース競合は起きない。

---

## 3. 関連ドキュメント
- **ADR 0039**: [crates/float-tools/docs/adr/0039-refine-draft-as-independent-write-operation.md](../adr/0039-refine-draft-as-independent-write-operation.md) - 精錬を独立した書き込み操作（非破壊で、リビジョンを進めない）として切り出した設計決定の根拠。
