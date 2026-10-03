# 0081 Automation RPC（floatctl / HTTP shim）

正式な手順は `docs/ai/agent_verification_guide.md`。ここでは RPC の契約だけをまとめる。

## トランスポート

* Unix ソケット、改行区切り JSON。発見ファイル `<project>/.floatdaw/automation.json`
  （`socket_path`, `token`, `pid`, `http_url`, `project_dir`、mode 0600）。
* リクエスト `{"id":…,"token":"…","method":"…","params":{…}}` → `{"id":…,"result":…}` / `{"id":…,"error":{"message":…}}`。
* `{"method":"subscribe"}` 後、同じ接続に `{"event":"float://event","payload":…}` が push される
  （`float://event`, `float://import-progress`, `float://export-progress`）。
* HTTP: `POST /invoke/<method>`（Bearer、body=params）、`GET /events`（SSE、`data:` に同じ JSON）。
  `--automation-http-port 0` で空きポート。OPTIONS preflight 対応。

## メソッド

* Tauri コマンド名と同一（`commands.rs`）。params は snake_case。契約テスト `tests/automation_contract.rs`。
* RPC 専用: `ping`, `describe`, `subscribe`, `shutdown`, `capture_start {path, sample_rate?}`, `capture_stop`,
  `capture_status`, `runtime_metrics`, `wait_revision {min_revision, timeout_ms?}`, `wait_transport {playing, timeout_ms?}`。
* ダイアログ代替: `import_media {path}`, `relink_missing_media {media_id, path}`, `add_loop_folder {folder}`,
  `confirm_destructive {batch, approve?}`, `undo/redo {approve?}`。`pick_audio_file` は常にエラー。
* `TransportAction` は `{"action": {"action": "play" | "stop" | "seek", ...}}`（internally tagged, tag=`action`）。

`shutdown {}` は保存・確認ダイアログなしで終了する。応答は
`{"shutting_down":true,"unsaved_changes_discarded":true|false,"recovery_location_kind":"project_autosave","autosave_available":true|false}`。
破棄フラグは要求時の未保存状態。`project_autosave` はプロジェクト内 `autosave/` を示す種別で、
応答に絶対パスは含めない。`autosave_available` は検証済みの既存世代があることだけを示し、
全破棄変更の回復を保証しない。終了時に新しいautosaveを作らず、通常終了後の起動で
自動回復する保証もない。保存する場合は先に `save_project` を呼び、状態を確認する（ADR-0096）。

`insert_effect` / `replace_plugin_chain` はホストが解決した外部楽器にも一トラック一楽器を適用し、
二重挿入はBatch全体を `MultipleInstruments` で拒否する。置換は明示的なremove/insert Batchで行う。
楽器のあるチェーンで外部プラグインの役割を確認できなければ `PluginRoleUnresolved` で拒否する。
旧二重楽器プロジェクトは読み込めるが `query_state.load_notice` に修復警告を返す。

```sh
floatctl launch --project /tmp/demo.floatproj --new-project --no-audio --http-port 0
floatctl --project /tmp/demo.floatproj add-track "T1"
floatctl --project /tmp/demo.floatproj transport_control '{"action":{"action":"seek","sample":0}}'
floatctl --project /tmp/demo.floatproj play
floatctl --project /tmp/demo.floatproj capture /tmp/demo.wav --seconds 1
floatctl --project /tmp/demo.floatproj shutdown
```
