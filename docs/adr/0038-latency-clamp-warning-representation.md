# ADR-0038: Latency Clamp 警告表現の設計決定

- Status: Accepted
- Date: 2026-07-07
- Owners: Float DAW maintainers

## Context

子プロセスのプラグインが `MAX_SANDBOX_LATENCY_SAMPLES = 4096` を超える latency を報告した場合、ホスト側では `4096` サンプルでクランプし、その値で PDC（Plugin Delay Compensation）を行って再生処理を継続します。
このとき、遅延補償が完全に行われていない状態であることを、UI（ユーザー）および Tool API（AI エージェント）へ伝える（surfacing）必要があります。
この警告情報をホストやサービス層のどのようなデータ構造で表現するかが設計の課題となりました。

## Decision

`PluginHealth` enum（Available / BypassedUnhealthy / Crashed / Unavailable / IntentionallyClosed）に新しく `LatencyClamped` などの variant を追加するのではなく、**`PluginHealth` とは直交する警告フィールド (`latency_clamped: bool`, `raw_latency: u32`) を `PluginHealthSnapshot` および `PluginHealthView` に追加する**こととしました。

具体的には以下の設計を適用します：
1. **主要状態の維持**:
   - クランプ状態になってもプラグインは音を出し続けており動作可能であるため、`health` ステータスは `PluginHealth::Available` のままとします。
2. **警告情報の追加**:
   - `PluginHealthSnapshot` (engine層) および `PluginHealthView` (Tool API層 / UI層) に `latency_clamped: bool` と `raw_latency: u32` のフィールドを追加します。
3. **PDC 劣化の伝達**:
   - Tool API の `PreviewFidelity::Degraded` において、もしクランプされたプラグインを含むプレビューレンダリングであれば、警告コード `plugin_latency_clamped` を追加して AI が「トラックの遅延補償が不完全である」と判断できるようにします。

## Consequences

### Positive
- **堅牢性の維持**: 主要な生命状態としての `PluginHealth` は `Available` のままであるため、エンジン側のクラッシュ復旧ロジックやバイパスロジック、あるいは再生シーケンスに影響を与えずに安全に実装できます。
- **明確なUI表示**: デスクトップUI上で「動作中だが遅延補償に制限がある」という状態を、「Available · running (Warning: 報告 latency ... / 補償上限 4096 samples)」のように正確に表現できます。
- **構造化データの維持**: 自然文生成に頼らず、AIエージェントが構造化データ（JSON / `PreviewFidelity`）から直接「遅延補償が不完全である」という事実を正確に検出できます。

### Negative
- クランプ警告が追加の別スロットで伝達されるため、フロントエンドやAPIのシリアライザでフィールドをマッピングして受け渡しする手順が少し増えますが、スキーマに `#[serde(default)]` を設定することで互換性を確保して影響を最小化しました。

## Alternatives Considered

- **`PluginHealth::LatencyClamped` 列挙子の追加**:
  - `PluginHealth` に新しい variant を定義した場合、ホストやサービス層の既存の `health == PluginHealth::Available` のような判定ロジックが誤動作し、プラグインが生きているにもかかわらず「利用不可能」とみなされて再生中にバイパスされたり、不要な再接続・再生成処理が走る危険性があるため却下しました。
