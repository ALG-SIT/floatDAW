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

## 2026-10-02 amendment: UI-thread component/controller connection

The SDK's `pluginterfaces/vst/ivstmessage.h` specifies **UI-thread & Connected**
for `IConnectionPoint::notify`, and UI-thread contracts for connect/disconnect.
Its `public.sdk/source/vst/hosting/connectionproxy.cpp` rejects notifications
outside the thread that created the proxy with `kResultFalse`.

Float now places one host proxy in each direction between separate components
and controllers. The creating thread is the child main thread, including in
headless mode. UI-thread messages are forwarded synchronously, in call order,
and preserve the vendor's result. Any other thread receives `kResultFalse`
before the proxy accesses mutable destination state or touches the message.
The rejection path performs no allocation, reference-counting, lock, wait,
logging, OS message posting, or vendor call. A combined component/controller
continues to use its existing single-object lifecycle.

Both proxies are disabled before either vendor disconnect call. Reentrant
notifications during disconnect and notifications from retained proxy references
are rejected; vendor connection references and host endpoint references are
released before controller/component termination and module unload. A failed
connect is rolled back and reported as an instantiation failure. The sandbox's
main-thread `Vst3EditorHost` retains the shared native owner until after worker
join, even without an open editor, so final disconnect/termination happens on
the creating thread. Response-pipe write/flush errors also pass through this
cleanup instead of returning with a detached worker. The processing worker
never destroys the final owner on these normal/error exits.

### Why reject rather than marshal

Rejecting matches the reference host and avoids changing a synchronous vendor
protocol into an asynchronous one. `IMessage` and its attributes are mutable:
retaining a reference alone does not establish exclusive ownership of the
contents. The SDK `HostMessage` allocates its ID, lazily allocates an attribute
list, and `HostAttributeList` allocates map entries and string/binary storage.
Cloning such messages on a processing thread is not RT-safe. Merely enqueueing
the existing object would require an additional immutability/lifetime contract
with vendors, plus bounded multi-producer admission and UI-thread reclamation.
No connection-message queue is introduced, so overflow accounting/draining and
queued-message release do not apply. Existing processing-to-main parameter
queues and Win32/AppKit pumps remain in place.

The tradeoff is that a plug-in relying on out-of-contract processing-thread
`notify` can lose those private messages, as it would in the SDK reference host.
Do not interpret successful instantiation/state restore as proof that every
vendor feature works. Regression coverage checks synchronous ordering/results,
off-thread rejection concurrent with teardown without message access,
bidirectional disconnect suppression, reference release, failed-connect rollback,
SDK bundles, and opt-in headless real-plug-in processing/state recreation.

## 2026-10-04 amendment: isolated discovery and macOS module entry

The scanner uses the same child-process exit boundary as the audio sandbox.
Vendor C/OS stdout is redirected to stderr before loading a module; a preserved
protocol pipe carries only the flushed JSON response. After scanner-owned
module/factory objects are destroyed, the child exits without process-wide
static destructors. Real NI bundles crashed in Qt/static teardown after emitting
valid metadata, and Komplete Kontrol/Piapro additionally wrote vendor logs to the
protocol stdout. These are separate failures; tolerating malformed JSON would
hide the transport problem rather than fixing it.

On macOS, `bundleExit` now pairs a **successful** `bundleEntry` after factory
release. Missing exports and rejected entry do not invoke cleanup. Modules remain
mapped as before; this does not reintroduce `CFBundleUnloadExecutable`/`dlclose`.
A native scanner fixture verifies vendor log isolation, skipped `atexit` handlers,
and successful/rejected module-entry pairing. Existing version-2 failure
blacklists are invalidated once because they can reflect the old scanner rather
than a broken vendor bundle. Current crashes remain fingerprinted and blocked.

Distribution builds must verify the **staged executable's** SDK capability,
not a cached Cargo build-script output. A release checkout fetches the pinned
SDK recursively; SDK-less packaging fails unless explicitly requested as a
local development stub. Cold catalogs may need multiple bounded passes:
`floatctl scan-plugins` reuses scan cache and respects the existing singleton
worker and per-pass deadlines. It never starts another worker merely because
the reporting timeout expired.
