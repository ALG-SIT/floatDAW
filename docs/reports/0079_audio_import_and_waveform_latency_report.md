# タスク0079 音声インポートと波形表示レイテンシ改善レポート

> **本レポートは全面改稿されています。** 初版（コミット `f3b4889`）の記述には、実装が行っていない挙動を成果として書いた箇所が複数ありました。訂正内容は §7 にまとめています。

## 1. 概要

オーディオインポートを、UI をブロックせず・途中で安全に中断でき・共有キャッシュを壊さない非同期パイプラインへ再設計しました。設計上の中心的な変更は次の 4 点です。

1. ジョブ ID をクライアントが発番し、リスナー登録を `invoke` より前に完了させる（イベント取りこぼしの排除）。
2. `ImportManager` がワーカーの `JoinHandle` を単独で所有し、ワーカーはマネージャを参照しない（シャットダウン不能の解消）。
3. デコード／リサンプル／プロキシ書き込みをチャンク単位でキャンセル可能にし、進捗を実測値から報告する。
4. すべての成果物を一時ファイルへ書いてから `rename` で公開し、キャンセル時に共有 CAS 成果物を削除しない。

---

## 2. 設計とアーキテクチャ

### 2.1 ジョブ ID とイベント順序（`App.tsx` / `importJob.ts` / `facade.rs`）

旧実装は `invoke` の戻り値でジョブ ID を受け取ってから `listen` していたため、キャッシュヒットのように処理が数十 ms で終わる場合に終端イベント（`done`）を取りこぼし、Promise が永久に解決しませんでした。加えて `unlisten` を `.then()` で受けていたため、同期的に決着したジョブではリスナーが解放されず漏れていました。

現在は次の契約です。

- クライアントが `newJobId()` で ID を発番する。
- `listen` の完了を `await` してから `invoke` する。
- 終端イベントの受信・`invoke` の失敗・キャンセルのいずれの経路でも `finally` で必ず `unlisten()` する。
- リスナー登録中に終端イベントが届いた場合に備え、`pendingResult` で取りこぼしを吸収する。

この順序保証はフルレンダリングに依存しないよう `src/importJob.ts` へ切り出し、`src/importJob.test.ts` で直接検証しています。

### 2.2 ジョブ管理とシャットダウン（`facade.rs`）

| 項目 | 旧実装 | 現在 |
|---|---|---|
| 登録タイミング | `spawn` の**後** | `spawn` の**前**（`register_pending`） |
| マネージャ参照 | ワーカーが `Arc<ImportManager>` を保持 | ワーカーは保持しない。`finished: Arc<AtomicBool>` のみ |
| `JoinHandle` の所有 | `ImportJob` が保持し、ワーカーが自分を `remove` | マネージャが単独所有し、`finished` を見て遅延 reap |
| `cancel` | フラグを立てて `join()`（最大数十秒ブロック） | フラグを立てて**即時 return** |
| 終了時 | `Arc` の循環で `Drop` が発火せずスレッドがデタッチ | `DesktopRuntime::drop` / `RunEvent::Exit` / handoff の `close_session` から明示的に `shutdown_imports()` |

`DesktopFacade` は `Clone` であり、イベントポンプ・オートセーブタイマ・各コマンドハンドラがクローンを保持します。したがって `Drop` に依存した停止は成立しません。ライフサイクルの各地点から**明示的に** `shutdown_imports()` を呼び、全ワーカーをキャンセルして `join` してから、セッションガードを解放します。

### 2.3 キャンセルと進捗（`float-media`）

`ImportObserver` トレイトを追加し、`import_wav_observed` がデコードのパケット単位・リサンプルのチャンク単位で `is_cancelled()` を確認します。進捗は WAV ヘッダの宣言フレーム数に対する実デコード済みフレーム数、およびリサンプラが消費した入力フレーム数から算出します（固定値の発行ではありません）。

進捗バーの区間割り当ては `read` 0.00–0.05 / `decode` 0.05–0.50 / `resample` 0.50–0.75 / `write_proxy` 0.75–0.80 / `publish` 0.80 / `peaks` 0.90 です。

**キャンセル境界**: コミット（`apply_imported_media`）より前のキャンセルはジョブ全体を中止し、プロジェクトへは何も追加しません。コミット後のキャンセルは**クリップを取り消しません**。この時点でクリップは通常の履歴に載った編集であり、取り消しは Undo の役割です。コミット後のキャンセルはピーク生成の省略のみを意味します。

### 2.4 アトミック公開と共有 CAS 成果物の保護（`float-media`）

- コピー元オリジナル・プロキシ・ピークピラミッドはいずれも `.{name}.{pid}.{seq}.tmp` という一意な兄弟パスへ書き出し、`fs::rename` で公開します。rename は同一ディレクトリ内なので原子的です。
- 同一ハッシュの同時インポートは同じ最終パスに解決されますが、内容が同一である以上どちらが勝っても正しく、読み手は常に完全なファイルだけを観測します。
- **キャンセル時に公開済みの成果物を削除しません。** プロキシとオリジナルは content-addressed であり、他のアセット・トラック・プロジェクトが同じファイルを参照しています。旧実装はこれを無条件に `remove_file` していたため、再生中のメディアを破壊し得ました。削除するのは自分が作った一時ファイルだけです。

### 2.5 キャッシュ判定の根拠（`float-media`）

- 旧実装はキャッシュヒットを「ピークが読めたか」で推定していました。プロキシとピークは独立したキャッシュであり、ピークだけ欠けている状態は普通に起こるため、実際にはデコードしたのに「キャッシュヒット」と報告され得ます。
- `ProxyProvenance::{Reused, Created}` を `ImportedMedia` に記録し、判定を推定から**記録**へ変えました。
- プロキシ検証は、フォーマット（f32/32bit）・サンプルレート・チャンネル数の一致に加え、**ヘッダが宣言するペイロード長が実ファイルに収まっていること**を厳密に確認します。旧実装の「最小サイズ以上」という下限比較では、書き込み途中でクラッシュした切り詰めファイルがキャッシュヒットと誤認され、切れた音声が再生されます。

### 2.6 ピーク登録の検証（`float-engine`）

`EngineService::install_peaks` を追加し、`RegisterPeaks` は次をすべて満たす場合のみ登録します。

1. 対象 `MediaId` がコミット済みプロジェクトの pool に存在する。
2. 対応する再生バッファが読み込まれている。
3. ピラミッドのフレーム数・チャンネル数がそのバッファと一致する。

満たさない場合は `false` を返し、`notify_revision()` も発火しません。バックグラウンドのピーク生成中にユーザーが Undo した／プロジェクトを閉じた場合の不整合を防ぎます。`register_peaks` の戻り値は `Result<bool, _>` になり、`false`（stale）は正常系として扱います。

また、コミット結果を破棄していた `let _commit_result = ...` を修正し、**コミットが失敗した時点でジョブを中止**します。存在しないクリップの波形を生成・登録しません。

---

## 3. UI

- インポートは `run()`（グローバル busy フラグ）を経由しません。旧実装は UI 全体を無効化しており、「インポート中も UI が操作可能」という受け入れ条件を満たしていませんでした。
- Cancel ボタンとステージ名を i18n 化（en / ja / de / ko）。インラインスタイルは CSS クラス（`.import-cancel-button` 等）へ移行し、進捗バーに `role="progressbar"` と `aria-valuenow` を付与。
- 複数ファイル選択時は 1 ファイル完了ごとに `refresh()` し、順次クリップが現れます。

---

## 4. レイテンシ測定結果

すべて同一マシン・**debug プロファイル**での計測です。ベンチマークは `apps/desktop/src-tauri/tests/import_waveform_latency_tests.rs` にあります。

再現コマンド:

```bash
cargo test -p float-desktop --test import_waveform_latency_tests -- --nocapture benchmark_import_latency
cargo test -p float-desktop --test import_waveform_latency_tests -- --ignored --nocapture bench_5m
```

### 4.1 30 秒 / 44.1 kHz ステレオ（プロジェクトレートと一致、リサンプルなし）

| 指標 | 実測 |
|---|---|
| キャッシュミス: 合計 | **153.0 ms** |
| キャッシュミス: クリップ出現まで（`publish` 到達） | **141.2 ms** |
| キャッシュヒット: 合計 | **71.7 ms** |

### 4.2 5 分 / 48 kHz → 44.1 kHz ステレオ（リサンプルあり）

| 条件 | 実測 |
|---|---|
| `dev` プロファイル最適化**なし** | **3.594 s** |
| `dev` プロファイル最適化**あり**（現行） | **0.909 s〜0.985 s** |

### 4.3 `dev` プロファイル最適化について

ルート `Cargo.toml` に以下を追加しました。

```toml
[profile.dev.package.float-media]     # および rubato / realfft / rustfft /
opt-level = 3                          # symphonia-core / -codec-pcm / -format-riff
```

- **効果**: 上表のとおり 5 分リサンプルで 3.594 s → 0.909 s（約 3.7 倍）。
- **リリースへの影響**: ありません。`[profile.dev.package.*]` は `dev` プロファイルにのみ適用され、`cargo build --release` の出力は変わりません。
- **範囲**: 数値演算が支配的なリーフ依存と `float-media` のみ。ワークスペースの他クレートは opt-level 0 のままなので、デバッグ体験と増分ビルド時間は維持されます。

> [!IMPORTANT]
> 引き継ぎ時に共有された「`tauri dev` での 5 分リサンプル ≒ 24.7 秒」という数値は、本環境では再現できませんでした。最適化前の実測は 3.594 s です。したがって上記の 3.7 倍という数値のみを根拠として扱い、24.7 秒を基準にした改善率は主張しません。

---

## 5. テスト

### 5.1 Rust（`import_waveform_latency_tests.rs`、10 件）

| テスト | 検証内容 |
|---|---|
| `client_supplied_job_id_lets_a_fast_import_be_observed` | 呼び出し側の ID が尊重され、キャッシュヒットでも終端イベントが観測できる |
| `mid_decode_cancellation_is_prompt_and_leaves_the_project_untouched` | デコード進行中のキャンセルが `cancel_import` を 250 ms 以上ブロックせず、**decode 進捗が 0.25 未満で停止**し、メディア／クリップ／プロキシが一切増えない |
| `cancelling_a_repeat_import_preserves_the_shared_cached_artifacts` | 再インポートのキャンセルで既存の proxy / original / peaks が**バイト単位で不変**であり、既存クリップも残る |
| `concurrent_imports_of_identical_content_are_safe` | 同一内容の同時インポート 2 本が両方成功し、公開プロキシが完全な f32 WAV で、`.tmp` が残らない |
| `a_truncated_proxy_is_rebuilt_instead_of_being_trusted` | 切り詰められたプロキシがキャッシュヒット扱いされず再生成される |
| `a_failed_commit_reports_failure_and_skips_peak_installation` | コミット失敗時に `failed` を報告し、`peaks` ステージへ進まず、pool にメディアを残さない |
| `shutdown_cancels_and_joins_all_import_work` | 別の facade クローンが生存していても `shutdown_imports()` が全ジョブを 0 にし、以後の新規インポートを拒否する |
| `peaks_for_undone_media_are_rejected` | バッファ不一致および Undo 後のピーク登録が `false` で拒否される |
| `media_import_observer_aborts_the_decode_without_publishing` | `float-media` 単体で、デコードが 10% 直後に停止し（最大進捗 < 400‰）、何も公開しない |
| `benchmark_import_latency_30s_and_cache_hit` | §4.1 の数値を出力 |

**ミューテーション検証**: キャンセル系テストが空虚でないことを確認するため、`decode_wav` のパケット単位キャンセル判定を一時的に削除して再実行しました。当初の「経過時間による」アサーションは**削除後も通過してしまった**ため、判定を「実際に進んだ処理量」ベースへ書き換えています。書き換え後は削除すると両テストとも失敗します（`reached 1000‰` / `progress reached 0.5`）。同様に `importJob.ts` の `listen` / `invoke` 順序を入れ替えると `registers the progress listener before invoking the backend` が失敗します。

### 5.2 フロントエンド（`importJob.test.ts`、9 件）

リスナー先行登録、`invoke` 解決前の終端イベント受信、成功／失敗／キャンセル／`invoke` 例外の各経路での `unlisten`、他ジョブのイベント無視、複数ファイル連続実行後のリスナー残留ゼロ。

### 5.3 実行結果

```
cargo fmt --all -- --check                                  OK
cargo clippy --workspace --all-targets -- -D warnings        0 warnings
cargo test --workspace                                       363 passed, 0 failed
npm test -- --run                                            23 files, 137 passed
npx tsc -b                                                   0 errors
npm run build                                                OK
```

---

## 6. 既知の制約

- `import_wav_observed` は WAV 全体をメモリ上でデコードしてから公開します。ストリーミング／逐次公開は未実装で、そのためクリップは decode + resample の完了後に出現します（§4.1 の「クリップ出現まで」は合計時間とほぼ同じ）。
- 進捗のうち `publish` と `peaks` は区間の開始点のみを発行する離散イベントです。連続的な実測値を持つのは `decode` / `resample` / `write_proxy` の 3 ステージです。
- キャンセルはコミット前にのみジョブを中止できます（§2.3）。
- キャンセルされたインポートが作った content-addressed なオリジナル／プロキシは意図的に残します。共有され得るため削除は危険であり、内容アドレスなので次回の再利用対象になります。

---

## 7. 初版レポートからの訂正

| 初版の記述 | 実際 |
|---|---|
| 「最初の 2.5 秒や 25 秒の間待つことなく波形が即時表示されます」 | **誤り。** 粗いピラミッドは `apply_imported_media` の内部で作られ、それはデコード完了後にしか呼ばれません。クリップも波形もデコード完了まで現れませんでした。段階公開は未実装です（§6） |
| 「キャッシュミス時、まず同期処理内で粗い `PeakPyramid` を作成して即時に登録」 | 生成はしていましたが「即時」ではなくコミット時点であり、初回表示の短縮には寄与していません |
| 「シャットダウン時に全スレッドを `join` してから終了」 | **誤り。** ワーカーが `Arc<ImportManager>` を保持していたため参照カウントが 0 にならず `Drop` が発火せず、スレッドはデタッチされたままでした |
| 「ロールバックで一時コピーしたオリジナルとプロキシを削除」 | **危険な挙動。** 削除対象は一時ファイルではなく**公開済みの content-addressed 成果物**であり、他クリップが使用中のメディアを破壊し得ました |
| 「予想最小バイト数を厳密に検証」 | 下限比較のみのため、切り詰められたプロキシをキャッシュヒットと誤認しました（§2.5 で厳密化） |
| 30 秒の計測に「プロジェクトレート 48kHz へのリサンプリング」 | 同じ項目が 44.1 kHz ステレオとも書かれており矛盾。現在の §4 はリサンプルの有無を条件として明示 |
| テスト「キャンセル＆ロールバック検証」 | 実際には作業開始前にキャンセルしており、デコード中のキャンセルもキャッシュ保全も検証していませんでした |
| ステージ進捗 `validate`→`decode`→… の順序検証 | イベントの存在のみを確認しており、進捗値は処理量と無関係な固定値でした（decode 中は 10% で固定され、完了後に 40% へ飛ぶ） |
