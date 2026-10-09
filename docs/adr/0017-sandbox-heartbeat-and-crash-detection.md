# ADR-0017: Sandboxのheartbeatとcrash検出

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

crashを隔離するには、RT経路外でprocessの終了やheartbeat欠落を検出し、プラグインの状態をUIとAI利用側へ伝える必要がある。

## 決定

Service側の`SandboxSupervisor`がchild process handleを所有し、`try_wait`で状態を確認する。childが終了した場合、または設定したheartbeat期限を超えた場合は`PluginHealth::Unavailable`とする。RT nodeはhealth flagが解除されるとbypassする。heartbeatとprocessの確認はRT外でのみ行う。

現行の最小child processは`ready`を報告し、正常終了をサポートする。定期heartbeat messageとグラフ healthのdesktop 状態への伝播は後続作業とする。

## 理由

プロセス監視をService側へ置けば、ホストは子プロセスの異常終了後も動作を続けられる。RTコールバックにはアトミックな健全性確認だけを残せる。

## 影響

完全な受け入れには、UIとAI利用側へのhealth表示を追加する必要がある。
