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

```sh
floatctl launch --project /tmp/demo.floatproj --new-project --no-audio --http-port 0
floatctl --project /tmp/demo.floatproj add-track "T1"
floatctl --project /tmp/demo.floatproj transport_control '{"action":{"action":"seek","sample":0}}'
floatctl --project /tmp/demo.floatproj play
floatctl --project /tmp/demo.floatproj capture /tmp/demo.wav --seconds 1
floatctl --project /tmp/demo.floatproj shutdown
```
