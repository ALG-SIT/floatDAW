# ADR-0010: Automation laneごとにtimebaseを選ぶ

- 状態: 採用
- 日付: 2026-06-12
- 担当: Float DAWの保守担当者

## 背景

Automationには、tempoに追従するmusical editと、audio timeline上のサンプル位置に固定するeffect changeの両方が必要である。すべてのlaneをmusicalにするとサンプル精度の位置を保持できず、すべてをabsoluteにすると通常のmix automationがbar/beatからずれる。

## 決定

各`AutomationLane`は`AutomationTimebase::Musical`または`AutomationTimebase::AbsoluteSample`を保存する。

- Musical laneは`ClipPlacement::Musical`のpointを保存し、RT イベント compile時にcanonical `TempoMap`を一度だけ使って解決する。
- Absolute laneは`ClipPlacement::Absolute`のpointを保存し、プロジェクト内のサンプル位置を正確に維持する。
- 一つのlaneに異なるpoint domainを混在させない。
- RTへ届くプラグイン イベントとCLAP イベントは、保存laneのtimebaseにかかわらずblock内サンプル offsetで表す。
- Active laneがパラメーター値を制御する。手動操作は一時的な変更とし、恒久変更はautomation pointの記録またはlaneのsuspendで行う。

## 理由

編集目的に応じて時間表現を選べば、beat基準の操作とサンプル精度の操作を両立できる。Beat/sample変換を`float-core`の外で重複実装する必要もない。

## 影響

Tempo編集時の動作をlaneごとに明示し、テストで固定できる。
