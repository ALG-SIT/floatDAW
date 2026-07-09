# ADR-0033: VST3 正式 Teardown シーケンスの確立

- Status: Accepted
- Date: 2026-06-19
- Owners: Float DAW maintainers

## Context

以前の外国プラグイン・サンドボックス設計では、終了時（Teardown時）に子プロセスをいきなり `SIGKILL` などで強制終了させていました。
しかし、このアプローチでは、プラグイン（特にVST3やC++ブリッジリソース）の EditController や IComponent などの解放処理が安全かつ正しい順序で行われません。結果として、ファイル記述子のリーク、メモリリーク、場合によってはホストや子プロセスの終了時にクラッシュを引き起こすリスクがありました。
VST3 規格では、各種インターフェースの無効化と終了シーケンスの順序が厳密に定められています。

## Decision

子プロセスの安全で決定論的な終了シーケンスを保証するため、以下の teardown 処理を実装・強制します。

1. **穏やかな終了シグナル送信**: ホストが終了する際、共有メモリ上の health 状態を `IntentionallyClosed` に設定します。
2. **自然な終了の待機**: 子プロセスのイベントループはこの health 状態の変化を検知し、自らイベントループを離脱します。
3. **正しい C++ Bridge 解放順序の実行**: `FloatVst3Handle` のデストラクタ（`float_vst3_destroy`）において、以下の順序でリソースを破棄します：
   - `IAudioProcessor::setProcessing(false)` (処理の停止)
   - `IComponent::setActive(false)` (アクティブ化の解除)
   - `IConnectionPoint` (コンポーネントとコントローラーの切断)
   - `IEditController::terminate()` (コントローラーの終了処理 - 追加)
   - `IComponent::terminate()` (コンポーネントの終了処理)
   - 最後に、プラグインモジュールのアンロード (`LoadedModule` の解放)

## Consequences

### Positive
- teardown 時のメモリリーク、ファイル記述子リークを防止。
- プラグイン終了時の不正メモリアクセスによるクラッシュを完全に排除。

### Negative
- 子プロセスがフリーズしている場合、自然終了を待つためのタイムアウト時間（ホスト側の待機）がわずかに発生する（ハング時はフォールバックとして `SIGKILL` を送信）。

## Alternatives Considered

- **SIGKILL のみによる強制終了**: 簡潔であるが、メモリデバッグツールでの検出時に大量の偽陽性リーク警告が発生し、VST3 規格外の動作となるため却下。
