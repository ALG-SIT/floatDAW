# タスク0079 音声インポートと波形表示レイテンシ改善レポート

> 本レポートは改稿版である。旧版からの主な変更は §7 にまとめる。

## 1. 概要

オーディオインポートを、UI をブロックせず、途中で安全に中断でき、共有キャッシュを壊さない非同期パイプラインに再設計した。中心となる変更は次の 4 点である。

1. ジョブ ID をクライアントが発番し、リスナー登録を `invoke` より前に完了させる（イベントの取りこぼしを防ぐ）。
2. `ImportManager` がワーカーの `JoinHandle` を単独で所有し、ワーカーはマネージャを参照しない（シャットダウン不能を解消する）。
3. デコード、リサンプル、プロキシ書き込みをチャンク単位でキャンセル可能にし、進捗を実測値から報告する。
4. すべての成果物を一時ファイルへ書いてから `rename` で公開し、キャンセル時に共有の内容アドレス（CAS）成果物を削除しない。

---

## 2. 設計とアーキテクチャ

### 2.1 ジョブ ID とイベント順序（`App.tsx` / `importJob.ts` / `facade.rs`）

`invoke` の戻り値でジョブ ID を受け取ってから `listen` する方式では、キャッシュヒットのように処理が数十 ms で終わるとき、終端イベント（`done`）を取りこぼす。その結果、Promise が永久に解決しない。また `unlisten` を `.then()` で受けていたため、同期的に決着したジョブではリスナーが解放されず残っていた。

現在の契約は次のとおりである。

- クライアントが `newJobId()` で ID を発番する。
- `listen` の完了を `await` してから `invoke` する。
- 終端イベントの受信、`invoke` の失敗、キャンセルのどの経路でも、`finally` で必ず `unlisten()` する。
- リスナー登録中に終端イベントが届いた場合に備え、`pendingResult` で取りこぼしを吸収する。

この順序保証は、フルレンダリングに依存しないよう `src/importJob.ts` に切り出し、`src/importJob.test.ts` で直接検証する。

### 2.2 ジョブ管理とシャットダウン（`facade.rs`）

| 項目 | 旧実装 | 現在 |
|---|---|---|
| 登録タイミング | `spawn` の**後** | `spawn` の**前**（`register_pending`） |
| マネージャ参照 | ワーカーが `Arc<ImportManager>` を保持 | ワーカーは保持しない。`finished: Arc<AtomicBool>` のみ |
| `JoinHandle` の所有 | `ImportJob` が保持し、ワーカーが自分を `remove` | マネージャが単独で所有し、`finished` を見て遅延 reap する |
| `cancel` | フラグを立てて `join()`（最大数十秒ブロック） | フラグを立てて**即時 return** |
| 終了時 | `Arc` の循環で `Drop` が発火せず、スレッドがデタッチされる | `DesktopRuntime::drop` / `RunEvent::Exit` / handoff の `close_session` から `shutdown_imports()` を明示的に呼ぶ |

`DesktopFacade` は `Clone` であり、イベントポンプ、オートセーブタイマ、各コマンドハンドラがクローンを保持する。そのため `Drop` に頼る停止は成立しない。ライフサイクルの各地点から `shutdown_imports()` を明示的に呼び、全ワーカーをキャンセルして `join` してから、セッションガードを解放する。

### 2.3 キャンセルと進捗（`float-media`）

`ImportObserver` トレイトを追加した。`import_wav_observed` は、デコードのパケット単位とリサンプルのチャンク単位で `is_cancelled()` を確認する。進捗は、WAV ヘッダで宣言されたフレーム数に対する実際のデコード済みフレーム数と、リサンプラが消費した入力フレーム数から算出する（固定値は発行しない）。

進捗バーの区間割り当ては次のとおり。

- `read` 0.00–0.05
- `decode` 0.05–0.50
- `resample` 0.50–0.75
- `write_proxy` 0.75–0.80
- `publish` 0.80
- `peaks` 0.90

**キャンセル境界**: コミット（`apply_imported_media`）より前のキャンセルはジョブ全体を中止し、プロジェクトへは何も追加しない。コミット後のキャンセルはクリップを取り消さない。この時点のクリップは通常の履歴に載った編集であり、取り消しは Undo の役割である。コミット後のキャンセルはピーク生成を省略することだけを意味する。

### 2.4 アトミック公開と共有 CAS 成果物の保護（`float-media`）

- コピー元オリジナル、プロキシ、ピークピラミッドは、いずれも `.{name}.{pid}.{seq}.tmp` という一意な兄弟パスへ書き出し、`fs::rename` で公開する。rename は同一ディレクトリ内の操作なので原子的である。
- 同一ハッシュの同時インポートは同じ最終パスに解決される。内容は同一なので、どちらが勝っても正しい。読み手は常に完全なファイルだけを観測する。
- **キャンセル時に公開済みの成果物は削除しない。** プロキシとオリジナルは内容アドレス方式であり、他のアセット、トラック、プロジェクトが同じファイルを参照している。旧実装はこれを無条件に `remove_file` していたため、再生中のメディアを壊しうる。削除するのは自分が作った一時ファイルだけである。

### 2.5 キャッシュ判定の根拠（`float-media`）

- 旧実装は、キャッシュヒットを「ピークが読めたか」で推定していた。プロキシとピークは独立したキャッシュであり、ピークだけが欠けている状態は普通に起こる。そのため、実際にはデコードしたのに「キャッシュヒット」と報告されうる。
- `ProxyProvenance::{Reused, Created}` を `ImportedMedia` に記録し、判定を推定から**記録**に変えた。
- プロキシ検証では、フォーマット（f32/32bit）、サンプルレート、チャンネル数の一致に加え、**ヘッダが宣言するペイロード長が実ファイルに収まっていること**を厳密に確認する。旧実装の「最小サイズ以上」という下限比較では、書き込み途中でクラッシュして切り詰められたファイルがキャッシュヒットと誤認され、途切れた音声が再生されていた。

### 2.6 ピーク登録の検証（`float-engine`）

`EngineService::install_peaks` を追加した。`RegisterPeaks` は次をすべて満たす場合にだけ登録する。

1. 対象の `MediaId` がコミット済みプロジェクトの pool に存在する。
2. 対応する再生バッファが読み込まれている。
3. ピラミッドのフレーム数とチャンネル数が、そのバッファと一致する。

満たさない場合は `false` を返し、`notify_revision()` も発火しない。バックグラウンドのピーク生成中にユーザーが Undo した場合や、プロジェクトを閉じた場合の不整合を防ぐ。`register_peaks` の戻り値は `Result<bool, _>` になり、`false`（stale）は正常系として扱う。

また、コミット結果を破棄していた `let _commit_result = ...` を修正した。**コミットが失敗した時点でジョブを中止**し、存在しないクリップの波形を生成・登録しない。

---

## 3. UI

- インポートは `run()`（グローバルの busy フラグ）を経由しない。旧実装は UI 全体を無効化していたため、「インポート中も UI を操作できる」という受け入れ条件を満たしていなかった。
- Cancel ボタンとステージ名を i18n 化した（en / ja / de / ko）。インラインスタイルは CSS クラス（`.import-cancel-button` など）に移し、進捗バーに `role="progressbar"` と `aria-valuenow` を付与した。
- 複数ファイルを選択した場合は、1 ファイル完了ごとに `refresh()` し、クリップを順次表示する。

---

## 4. レイテンシ測定結果

すべて同一マシンの **debug プロファイル**で測定した。ベンチマークは `apps/desktop/src-tauri/tests/import_waveform_latency_tests.rs` にある。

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
| `dev` プロファイル、最適化**なし** | **3.594 s** |
| `dev` プロファイル、最適化**あり**（現行） | **0.909 s〜0.985 s** |

### 4.3 `dev` プロファイルの最適化

ルートの `Cargo.toml` に次を追加した。

```toml
[profile.dev.package.float-media]     # および rubato / realfft / rustfft /
opt-level = 3                          # symphonia-core / -codec-pcm / -format-riff
```

- **効果**: 上表のとおり、5 分のリサンプルは 3.594 s から 0.909 s になった（約 3.7 倍）。
- **リリースへの影響**: なし。`[profile.dev.package.*]` は `dev` プロファイルにのみ適用されるため、`cargo build --release` の出力は変わらない。
- **範囲**: 数値演算が支配的なリーフ依存と `float-media` のみ。ワークスペースの他のクレートは opt-level 0 のままなので、デバッグ体験と増分ビルド時間は維持される。

> [!IMPORTANT]
> 引き継ぎ時に共有された「`tauri dev` での 5 分リサンプル ≒ 24.7 秒」という数値は、本環境では再現できなかった。最適化前の実測は 3.594 s である。したがって、根拠として扱うのは上記の 3.7 倍のみであり、24.7 秒を基準にした改善率は主張しない。

---

## 5. テスト

### 5.1 Rust（`import_waveform_latency_tests.rs`、10 件）

| テスト | 検証内容 |
|---|---|
| `client_supplied_job_id_lets_a_fast_import_be_observed` | 呼び出し側の ID が尊重され、キャッシュヒットでも終端イベントを観測できる |
| `mid_decode_cancellation_is_prompt_and_leaves_the_project_untouched` | デコード中のキャンセルが `cancel_import` を 250 ms 以上ブロックせず、**decode の進捗が 0.25 未満で停止**し、メディア、クリップ、プロキシが一切増えない |
| `cancelling_a_repeat_import_preserves_the_shared_cached_artifacts` | 再インポートのキャンセルで既存の proxy / original / peaks が**バイト単位で変わらず**、既存のクリップも残る |
| `concurrent_imports_of_identical_content_are_safe` | 同一内容の同時インポート 2 本がともに成功し、公開されたプロキシが完全な f32 WAV で、`.tmp` が残らない |
| `a_truncated_proxy_is_rebuilt_instead_of_being_trusted` | 切り詰められたプロキシはキャッシュヒットとして扱われず、再生成される |
| `a_failed_commit_reports_failure_and_skips_peak_installation` | コミット失敗時に `failed` を報告し、`peaks` ステージへ進まず、pool にメディアを残さない |
| `shutdown_cancels_and_joins_all_import_work` | 別の facade クローンが生きていても `shutdown_imports()` が全ジョブを 0 にし、以後の新規インポートを拒否する |
| `peaks_for_undone_media_are_rejected` | バッファ不一致と Undo 後のピーク登録が `false` で拒否される |
| `media_import_observer_aborts_the_decode_without_publishing` | `float-media` 単体で、デコードが 10% 直後に停止し（最大進捗 < 400‰）、何も公開しない |
| `benchmark_import_latency_30s_and_cache_hit` | §4.1 の数値を出力する |

**ミューテーション検証**: キャンセル系のテストが空虚でないことを確認するため、`decode_wav` のパケット単位のキャンセル判定を一時的に削除して再実行した。経過時間に基づくアサーションは削除後も通過したため、判定を「実際に進んだ処理量」に基づくものへ書き換えた。書き換え後は、判定を削除すると両テストが失敗する（`reached 1000‰` / `progress reached 0.5`）。同様に、`importJob.ts` の `listen` / `invoke` の順序を入れ替えると `registers the progress listener before invoking the backend` が失敗する。

### 5.2 フロントエンド（`importJob.test.ts`、9 件）

リスナーの先行登録、`invoke` の解決前に届く終端イベントの受信、成功・失敗・キャンセル・`invoke` 例外の各経路での `unlisten`、他ジョブのイベントの無視、複数ファイルの連続実行後にリスナーが残らないこと。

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

- `import_wav_observed` は WAV 全体をメモリ上でデコードしてから公開する。ストリーミングや逐次公開は未実装である。そのため、クリップは decode と resample の完了後に現れる（§4.1 の「クリップ出現まで」は合計時間とほぼ同じ）。
- 進捗のうち `publish` と `peaks` は区間の開始点だけを発行する離散イベントである。連続的な実測値を持つのは `decode` / `resample` / `write_proxy` の 3 ステージである。
- キャンセルで中止できるのはコミット前のジョブだけである（§2.3）。
- キャンセルされたインポートが作った内容アドレスのオリジナルとプロキシは意図的に残す。共有されうるため削除は危険であり、内容アドレスなので次回の再利用対象になる。

---

## 7. 旧版からの主な変更

- 初回の波形表示: 旧版は「即時に波形が表示される」と書いていたが、実際はデコード完了後にしか表示されない。粗いピラミッドは `apply_imported_media` の内部で、コミット時に作られる。段階的な公開は未実装である（§6）。
- シャットダウン: 旧版は「全スレッドを join して終了する」と書いていたが、ワーカーが `Arc<ImportManager>` を保持していたため `Drop` が発火せず、スレッドはデタッチされたままだった（§2.2）。
- ロールバック: 旧版は一時コピーを削除すると書いていたが、実際は公開済みの内容アドレス成果物を削除しており、他のクリップが使うメディアを壊しうる挙動だった（§2.4）。
- 下限検証: プロキシの検証は最小サイズの比較だけだったため、切り詰められたプロキシをキャッシュヒットと誤認していた（§2.5）。
- 30 秒の測定: 同じ項目に 48 kHz へのリサンプルと 44.1 kHz ステレオの両方が書かれていた。現在の §4 では、リサンプルの有無を条件として明示する。
- キャンセルのテスト: 旧版のテストは作業開始前にキャンセルしていたため、デコード中のキャンセルとキャッシュの保全は検証していなかった（§5.1）。
- 進捗の検証: 旧版は進捗の順序をイベントの存在だけで確認していた。進捗値は処理量と無関係な固定値で、decode 中は 10% のまま完了後に 40% へ飛んでいた。
