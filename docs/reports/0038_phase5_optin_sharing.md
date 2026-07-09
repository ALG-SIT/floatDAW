# タスク0038: Phase 5 opt-in 共有（特徴量形式・粒度選択・local-first）検証報告書

## 1. ステータス (Status)
- **ステータス**: 完了 (Completed)
- **完了日**: 2026-07-09

---

## 2. 受け入れマトリクス (Acceptance Matrix)

| 条件ID | 要求事項 | 検証用テスト名 / 確認方法 | ステータス | 備考 |
| :--- | :--- | :--- | :--- | :--- |
| **AC-1** | opt-in 無し（既定）では共有バンドルが生成されない（local-first ゲート） | `test_opt_in_local_first_gate` | **PASS** | 既定の `ExportPolicy` が opt-out となり、その状態では空のベクタを返すことを保証 |
| **AC-2** | 粒度選択によって含まれる特徴が変わる（最小粒度は生オーディオ/生プロジェクトを含まない） | `test_sharing_granularity_differences` | **PASS** | `MeasurementsOnly` / `MeasurementsPlusBatch` / `FullTrajectory` の3段階で、期待されるフィールドのみがシリアライズされることを検証 |
| **AC-3** | versioned 共有バンドル roundtrip・決定的。匿名化オプション | `test_versioned_shared_bundle_roundtrip_and_determinism`<br>`test_anonymization_modes` | **PASS** | JSONL 経由での roundtrip、同一ポリシー・入力に対する決定性、Blake3 を用いたハッシュ化/ドロップの匿名化を検証 |
| **AC-4** | `float-tools`, `float-ml`, `apps/ml-worker`, `float-engine`, `desktop` 未変更 | `git status` コマンド出力 | **PASS** | 指定された `float-persist` と `float-datafactory` 以外の不要な変更がないことを確認 |
| **AC-5** | `cargo build/test/clippy/fmt --workspace` PASS | `cargo build`, `cargo test`, `cargo clippy`, `cargo fmt` を実行 | **PASS** | ワークスペース全体でビルド・テストが成功し、コード品質とフォーマット基準をクリア |

---

## 3. §8.3 原則（local-first / 寄付 / 粒度 / 特徴量形式）の担保方法

### 3.1 local-first 原則と「寄付」の担保
ユーザーデータは既定で厳格にローカル環境に留まります。外部共有はユーザー自身の明示的な意思表示である **opt-in が無い限り絶対に実行されません**（これを `ExportPolicy::opt_in` フラグと `export_journal_records` / `export_training_examples` の入り口に設けたガード条件で担保しています）。コード内および本ドキュメントにおいて、このエクスポートデータが特徴量の「寄付（voluntary donation）」であることを明確化しています。

### 3.2 粒度選択 (Granularity)
以下の3段階の粒度を `Granularity` enum として定義し、ユーザーが共有の深度を選択できるように設計しました：
- **`MeasurementsOnly`** (既定/最小): 実測特徴量（AnalysisSummary 相当）および選好ラベル（PreferenceAction）のみ。パラメータコマンドやプロジェクトメタデータは非包含。
- **`MeasurementsPlusBatch`**: 上記の実測特徴量に加え、適用されたパラメータコマンドバッチ（Batch）を含む。
- **`FullTrajectory`**: 上記に加え、ドラフトUUID、セッションID、タイムスタンプなどの軌跡追跡用メタデータ（SharedMetadata）を含む。

### 3.3 特徴量形式の厳守
いずれの粒度を選択した場合であっても、**生オーディオ（WAVファイル等）や生プロジェクトファイルそのものは一切共有バンドルに含めません**。すべて機械可読な特徴メタデータおよび評価値に絞られた「特徴量形式」のみが出力されます。

### 3.4 匿名化ポリシー (Anonymization)
共有データからプライバシーおよびアイデンティティを保護するため、以下の3段階の匿名化をサポートします：
- **`None`**: 識別子をそのまま出力。
- **`Hash`**: 暗号学的ハッシュ関数である `Blake3` を用いて、UUID（ドラフトID、親ドラフトID、インテントID等）やセッションIDを一方向ハッシュ化して出力（同一性を担保しつつ追跡を困難化）。またタイムスタンプはプライバシー保護のため自動的にドロップ。
- **`Drop`**: 識別子およびタイムスタンプ関連のフィールドをすべて `None` に置き換えて完全に削除。

---

## 4. 追加・変更ファイル (Modified/Added Files)

### 4.1 `crates/float-persist`
- **`src/export.rs` (新規追加)**: 
  - `ExportPolicy`, `Granularity`, `Anonymization`, `SharedRecord` 等の共有データモデルおよび Blake3 を使った匿名化ヘルパー関数を実装。
  - refine journal (`JournalRecord`) から `SharedRecord` へのエクスポートロジックを実装。
- **`src/lib.rs` (変更)**: 
  - `export` モジュールを登録し、外部（`float-datafactory` 等）から参照できるよう re-export。

### 4.2 `crates/float-datafactory`
- **`src/dataset.rs` (変更)**: 
  - `TrainingExample` から `SharedRecord` への変換関数 `export_training_examples` を実装.
  - エクスポートされた JSONL ファイルの読み書きのための `write_shared_jsonl` / `read_shared_jsonl` を実装。
- **`tests/datafactory_tests.rs` (変更)**: 
  - 新規機能に対する統合テストコード群を追加（opt-in ゲート、粒度、決定性、roundtrip、匿名化検証）。

---

## 5. 未達項目・制限事項 (Unachieved List)
- **なし**: スコープ内の全要件を完了。

---

## 6. 引き継ぎ事項 (Handover & Future Work)
- **実際の共有チャネルおよびUIの実装 (将来タスク)**: 
  今回実装したのはデータのエクスポートモデル、ポリシー、およびゲート処理のバックエンドロジックです。将来的に、ユーザーが設定画面で opt-in するためのUIや、実際にサーバーへ「寄付（アップロード）」を行うためのネットワーク通信チャネル（HTTPS / gRPC 等）を構築する際は、今回定義した `ExportPolicy` と `export_training_examples` / `export_journal_records` のゲート関数をそのまま繋ぎこんで利用してください。
- **作業の完了とコミット**: 
  指示通り、作業完了後の git コミットは行いません。このまま変更を維持してタスクを終了します。
