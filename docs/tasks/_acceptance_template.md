# 受け入れ条件テンプレート（エージェント自己検証用）

`docs/tasks/<id>_<name>.md` を書くとき、以下のブロックをそのまま埋める。人間が見て判断する項目を残さない。
各行は「コマンド → 期待値」の形にし、期待値は数値・構造・ファイルの存在で表す。
閾値の根拠は `docs/ai/agent_verification_guide.md` §7。

```markdown
## 受け入れ条件（機械判定）

### A. ビルド・静的チェック
- `cargo fmt --all -- --check` → exit 0
- `cargo clippy -p <crate> --all-targets -- -D warnings` → exit 0（完了前は `--workspace`）
- `cargo test -p <crate>` → 0 failed（新規テスト名: …）
- フロント変更時: `cd apps/desktop && npm run build && npm test` → exit 0

### B. ヘッドレス機能検証（`scripts/agent_accept.sh` と同じ流儀）
- `floatctl launch --project $P --new-project --no-audio --http-port 0` → discovery JSON、`.floatdaw/automation.json` 生成
- `floatctl --project $P <操作1>` → `result` に … が含まれる／`state.tracks.len == N`／`revision == M`
- `floatctl --project $P wait_revision '{"min_revision":M}'` → 5 秒以内
- 失敗系: `floatctl --project $P <不正操作>` → `error.message` に "…" を含み、`revision` が変わらない
- Undo: `floatctl --project $P undo` → `revision` が戻り、`state` が操作前と等しい

### C. 音の検証
- 決定的: `render_preview` / golden（`cargo test -p float-engine --test golden_render_0082`）→ 差分 ≤ 2e-4、
  意図した変更なら `FLOAT_UPDATE_GOLDEN=1` で更新し WAV 差分を PR に添付
- RT: `seek 0 → play → capture out.wav --seconds N → stop` →
  `dropped_samples == 0`、`non_finite == 0`、`peak ∈ [下限, 上限]`、`max_adjacent_step ≤ …`
- `float-audio-lab analyze --wav out.wav --kind full` → `discontinuities == 0`、`true_peak_dbtp ≤ 0`、
  `integrated_lufs ∈ [..]`（音量に意味がある変更のみ）
- 比較: `float-audio-lab compare --wav out.wav --reference expected.wav --tolerance 1e-4` → exit 0

### D. UI の検証（UI に触れた変更のみ）
- `floatui --project $P open` → ready
- `floatui snapshot` → `openPanels.<…>`／`tracks[i].clips[j]` が期待値、`errors == []`
- `floatui click <testid>` → `snapshot` と `floatctl state` の `revision`/`tracks` が一致
- `floatui screenshot before.png` / `after.png` を handoff に添付（差分の説明を 1 行）
- `floatui console` → `console.error` が 0 件（既知の例外は列挙）

### E. degrade・境界
- `FLOAT_DISABLED_PLUGIN_BACKENDS=all` で B と C が通る（`scripts/plugin_degrade_matrix.sh`）
- 入力注入: `record-audio` / `record-midi`（該当機能のみ）→ クリップ生成、`peak > 0` または note 数 ≥ 1
- `shutdown` 後に `.floatdaw/automation.json` が消えている（クラッシュ検出）
```
