# 受け入れ条件のテンプレート

IssueやPRの説明には、実装結果をコマンドや構造で判定できる条件を書く。手作業で「問題なさそう」と判断する条件だけを受け入れ基準にしない。閾値の根拠は[エージェント検証ガイド](ai/agent_verification_guide.md)の「数値判定」を参照する。

```markdown
## 受け入れ条件

### A. ビルドと静的検査
- `cargo fmt --all -- --check` → 終了コード0
- `cargo clippy -p <crate> --all-targets -- -D warnings` → 終了コード0（完了時はworkspace全体）
- `cargo test -p <crate>` → 失敗0件（新規テスト名を記載）
- フロントエンド変更時: `cd apps/desktop && bun run build && bun run test` → 終了コード0

### B. 画面を使わない機能検証
- `floatctl launch --project "$P" --new-project --no-audio --http-port 0` → discovery JSONと`.floatdaw/automation.json`を生成
- `floatctl --project "$P" <operation>` → `result`に期待値を含み、track数・revisionが指定値になる
- `floatctl --project "$P" wait_revision '{"min_revision":M}'` → 5秒以内に完了
- 拒否系: 不正な操作で`error.message`に期待文字列を含み、revisionが変わらない
- Undo: `floatctl --project "$P" undo` → revisionが戻り、stateが操作前と一致

### C. 音声検証
- 決定的な検証: `render_preview`または`cargo test -p float-engine --test engine_integration golden_render_0082::` → 差分2e-4以下。意図した変更では`FLOAT_UPDATE_GOLDEN=1`で基準WAVを更新し、差分をレビュー資料に添付
- 実時間検証: `seek 0 → play → capture out.wav --seconds N → stop` → `dropped_samples == 0`、`non_finite == 0`、`peak`が指定範囲内、`max_adjacent_step`が指定上限以下
- `float-audio-lab analyze --wav out.wav --kind full` → `discontinuities == 0`、`true_peak_dbtp <= 0`。音量を変える機能では`integrated_lufs`も指定範囲内
- 比較: `float-audio-lab compare --wav out.wav --reference expected.wav --tolerance 1e-4` → 終了コード0

### D. UI検証（画面を変更した場合）
- `floatui --project "$P" open` → ready
- `floatui snapshot` → panel/clipの状態が期待どおりで、`errors == []`
- `floatui click <testid>`後、snapshotと`floatctl state`のrevision/track状態が一致
- `floatui screenshot before.png`と`after.png`を保存し、差分を一文で説明
- `floatui console` → `console.error`が0件。既知の例外があれば列挙

### E. 縮退動作と境界
- `FLOAT_DISABLED_PLUGIN_BACKENDS=all`でBとCを実行し、plugin backend不在時も確認（`scripts/plugin_degrade_matrix.sh`）
- 録音機能では`record-audio`または`record-midi`へ入力を与え、clip生成とpeakまたはnote数を確認
- `shutdown`後に`.floatdaw/automation.json`が削除される
```

例の`$P`は検証用プロジェクトの絶対パスを設定するshell変数である。`<operation>`と`<testid>`、`M`、各閾値は対象機能に合わせて置き換える。
