# Phase 5 opt-in 共有（特徴量形式・粒度選択・local-first）検証報告書

## 1. ステータス

完了。

---

## 2. 受け入れマトリクス

| 条件ID | 要求事項 | 検証用テスト名 / 確認方法 | ステータス | 備考 |
| :--- | :--- | :--- | :--- | :--- |
| **AC-1** | opt-in がない既定の状態では共有バンドルが生成されない（local-first ゲート） | `test_opt_in_local_first_gate` | **PASS** | 既定の `ExportPolicy` は opt-out であり、その状態では空のベクタを返すことを保証する |
| **AC-2** | 粒度の選択によって含まれる特徴が変わる。最小粒度は生オーディオと生プロジェクトを含まない | `test_sharing_granularity_differences` | **PASS** | `MeasurementsOnly` / `MeasurementsPlusBatch` / `FullTrajectory` の 3 段階で、期待されるフィールドだけがシリアライズされることを検証する |
| **AC-3** | versioned 共有バンドルは roundtrip の結果が一致し、決定的である。匿名化オプションがある | `test_versioned_shared_bundle_roundtrip_and_determinism`<br>`test_anonymization_modes` | **PASS** | JSONL 経由の roundtrip、同一のポリシーと入力に対する決定性、Blake3 によるハッシュ化とフィールドの削除による匿名化を検証する |
| **AC-4** | `float-tools`、`float-ml`、`apps/ml-worker`、`float-engine`、`desktop` は変更しない | `git status` の出力 | **PASS** | 対象の `float-persist` と `float-datafactory` 以外に変更がないことを確認する |
| **AC-5** | `cargo build/test/clippy/fmt --workspace` が PASS する | `cargo build`、`cargo test`、`cargo clippy`、`cargo fmt` を実行 | **PASS** | ワークスペース全体でビルドとテストが成功し、警告とフォーマットの基準を満たす |

---

## 3. 原則の担保方法（local-first、寄付、粒度、特徴量形式）

### 3.1 local-first と寄付

ユーザーのデータは既定でローカル環境に留まる。外部への共有は、ユーザーが明示的に opt-in した場合にのみ行う。
この制約は、`ExportPolicy::opt_in` フラグと、`export_journal_records` と `export_training_examples` の入口にあるガード条件で担保する。
エクスポートされたデータは、特徴量の寄付（voluntary donation）として扱う。

### 3.2 粒度の選択

共有の深さを選べるように、次の 3 段階の粒度を `Granularity` enum として定義する。

- **`MeasurementsOnly`**（既定かつ最小）: 実測の特徴量（AnalysisSummary 相当）と選好ラベル（PreferenceAction）のみを含む。パラメータコマンドとプロジェクトのメタデータは含まない。
- **`MeasurementsPlusBatch`**: 上記に加えて、適用されたパラメータコマンドのバッチ（Batch）を含む。
- **`FullTrajectory`**: 上記に加えて、ドラフト UUID、セッション ID、タイムスタンプなどの軌跡追跡用メタデータ（SharedMetadata）を含む。

### 3.3 特徴量形式

どの粒度を選んでも、生オーディオ（WAV ファイルなど）と生プロジェクトファイルは共有バンドルに含めない。
出力されるのは、機械可読な特徴メタデータと評価値だけである。

### 3.4 匿名化

共有データのプライバシーを守るため、次の 3 段階の匿名化を用意する。

- **`None`**: 識別子をそのまま出力する。
- **`Hash`**: 暗号学的ハッシュ関数 `Blake3` で、UUID（ドラフト ID、親ドラフト ID、インテント ID など）とセッション ID を一方向にハッシュ化して出力する。同一性は保ちつつ、追跡を難しくする。タイムスタンプは自動的に削除する。
- **`Drop`**: 識別子とタイムスタンプに関するフィールドをすべて `None` に置き換えて削除する。

---

## 4. 変更ファイル

### 4.1 `crates/float-persist`

- **`src/export.rs`（新規）**:
  - `ExportPolicy`、`Granularity`、`Anonymization`、`SharedRecord` などの共有データモデルと、Blake3 を使った匿名化の関数を実装する。
  - refine journal（`JournalRecord`）から `SharedRecord` へのエクスポート処理を実装する。
- **`src/lib.rs`（変更）**:
  - `export` モジュールを登録し、`float-datafactory` などの外部から参照できるように re-export する。

### 4.2 `crates/float-datafactory`

- **`src/dataset.rs`（変更）**:
  - `TrainingExample` から `SharedRecord` へ変換する `export_training_examples` を実装する。
  - エクスポートした JSONL ファイルを読み書きする `write_shared_jsonl` と `read_shared_jsonl` を実装する。
- **`tests/datafactory_tests.rs`（変更）**:
  - 新機能の統合テストを追加する（opt-in ゲート、粒度、決定性、roundtrip、匿名化）。

---

## 5. 未達項目と制限事項

なし。スコープ内の要件はすべて完了している。

---

## 6. 後続への引き継ぎ

今回実装したのは、データのエクスポートモデル、ポリシー、ゲート処理のバックエンドである。
後続の作業で、ユーザーが設定画面で opt-in する UI や、サーバーへ寄付（アップロード）するネットワーク通信（HTTPS、gRPC など）を構築する場合は、`ExportPolicy` と `export_training_examples` / `export_journal_records` のゲート関数をそのまま接続して使う。
