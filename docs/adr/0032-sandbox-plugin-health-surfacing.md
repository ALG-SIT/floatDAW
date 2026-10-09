# ADR-0032: Sandbox プラグインのhealth状態を表示する

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

Phase 4のVST3 sandboxはchild processの失敗後も再生を続けられるが、health状態をdesktop UIやTool APIに表示していなかった。ADR-0017は初回readyとprocess終了を扱うだけで、processが生きたまま処理を停止した場合の分類を定めていない。ADR-0028はVST3が利用できない場合のdegradationを定めるが、稼働中のcrash表示や復旧方針は扱わない。

RT コールバックはallocation-freeかつlock-freeのままとする。heartbeatの読取、process polling、UIへの伝播、AI/APIへのシリアライズはRT外で行う。ユーザーがプラグインを削除した場合やグラフをteardownした場合はcrashとして扱わない。

## 決定

Sandbox プラグインのhealthを次のように分類する。

- `Available`: child heartbeatが新しく、Serviceが最近の期限 bypassを観測していない。
- `BypassedUnhealthy`: 出力 期限 miss後にRTがchildをbypassした状態。childは復帰する可能性がある。
- `Crashed`: child processが予期せず終了したか、期限までheartbeatが進まなかった。
- `Unavailable`: instantiateに失敗したか、必要なSDK、bundle、プラグイン資材がない。
- `IntentionallyClosed`: グラフ teardownまたは明示的終了処理のためengineがsandboxを終了した。

Sandbox audio childは100 msごとにshared-memory heartbeatを増加させる。Service側pollingはheartbeatが500 ms進まない場合に`Crashed`とする。これらの値は現行の128-frame sandbox quantumに対して保守的に設定し、RT schedulingには使わない。

グラフ teardown時はchild終了前にインスタンスを`IntentionallyClosed`へ設定する。これが設定されていないchildの終了やheartbeat 期限超過は`Crashed`とする。

healthは`EngineSnapshot`、Tool APIの`get_project_overview`、`get_track_detail`、`get_capabilities`を通じて型付きdataとして公開し、さらに`DesktopStateView`とReact 状態へ渡す。プロジェクト由来のstringをhealth 状態へ埋め込まない。

現在のプラグインのいずれかが`Crashed`、`Unavailable`、`BypassedUnhealthy`の場合、`PreviewFidelity::Degraded`に稼働中health 警告を含める。

復旧は手動とする。desktopは`Crashed`と`Unavailable`にretry操作を表示し、現在のプロジェクト用に新しくcompileしたグラフを再公開する。crashを繰り返すプラグインがバックグラウンドで再起動し続けないよう、自動respawnは行わない。

## 理由

process終了、期限 miss、利用不能、意図的な終了を区別すれば、UIとAI利用側が再生状態と復旧方法を判断できる。監視と復旧処理をRT外に保てる。

## 影響

- 利用者はsandbox プラグインのcrash・欠落と、単なるmix上の無音を区別できる。
- AI clientは構造化fieldを使い、プラグインが利用不能でプレビュー fidelityがdegradedであることを説明できる。
- RTパスではアトミックな健全性フラグと共有メモリリングの状態だけを読む。heartbeatの評価、プロセスのポーリング、子プロセスの終了処理、グラフの再公開、UIイベントはRT外で行う。
- 100 ms/500 msのheartbeat方針は合成試験に基づくため、target hardwareで実プラグインのhangを調べて再評価する。
- VST3の正式なterminate順序はここでは扱わず、Task 0021に割り当てる。

## 検討した代替案

crash後の自動respawnは、再起動loopを起こして利用者から失敗を隠すおそれがあるため採用しない。React UIからのpollingは行わず、既存desktop state/event経路でhealthを伝える。child終了をすべて`Crashed`にすると、グラフ teardownやユーザー操作による削除を誤報するため採用しない。
