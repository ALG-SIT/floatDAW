# 0018 Phase 4 VST3 SDK アダプタの報告

対象: 0017 のサンドボックス転送の上に、実際の Steinberg VST3 SDK に基づくプロセッサを載せる。SDK に基づくプロセッサ自体は未完成であり、結果は部分達成である。

## 状況

部分達成であり、受け入れ条件は完了していない。

実装済みの内容:

- `float-vst3` のアダプタ crate の境界。SDK のチェックアウトの探索と、型付きの「利用不可」エラーを持つ。
- `mlock` によるサンドボックス転送のマッピングのロック。RT でのページフォルトとページアウトのリスクを下げる。
- 決定的なフィクスチャの名前空間の整理。子テナントは `builtin-test:dev.floatdaw.sandbox-gain`、グラフのフィクスチャ ID は `dev.floatdaw.sandbox-gain-test`。
- バックエンドに依存しない RT のプラグインのパラメータアドレス: `ClapParamId(u32)` と `Vst3ParamId(u32)`。
- サンドボックスのゲインのフィクスチャを通した、サンプルオフセット付きの `Vst3ParamId(0)` のライブのイベントの検証。
- 実際の VST3 が利用できない経路: `plugin_unavailable` の警告、既存の警告パイプラインによる劣化プレビュー。無音の偽の代替は行わない。
- ローカルの決定的フォールバックは、子プロセスの経路と同じ固定のプロセッサレイテンシを適用する。子プロセスが設定されていないときも、PDC のテストを維持する。

未実装の内容:

- 公式 Steinberg VST3 SDK の CMake ビルドの統合。
- AGain / adelay のサンプルのビルドと読み込み。
- VST3 のモジュールファクトリ、`IComponent` / `IEditController`、setupProcessing、ストリームの状態、process-replacing の ABI 呼び出し。
- VST3 の `getState` / `setState` による、内容アドレス方式の blob の往復。
- 実際の VST3 が報告するレイテンシと、転送の PDC の位相の検証。

## ADR

- ADR-0024: VST3 SDK アダプタのバインディング計画。
- ADR-0025: ロックされたサンドボックス転送のマッピング。
- ADR-0026: バックエンドに依存しないプラグインのパラメータアドレス。
- ADR-0027: 設定可能なサンドボックスのスラック。
- ADR-0028: 実際の VST3 の利用不可・劣化の方針。

## 受け入れの対応表

| # | 条件 | 状態 | 根拠 |
|---|---|---|---|
| 1 | 公式 Steinberg VST3 SDK 3.8 以降がビルドでき、サンプルプラグインが子プロセスで読み込める | 未達成 | `float-vst3` は境界と探索のみ。SDK の CMake と ABI の統合は未完了。 |
| 2 | AGain が 0017 の共有メモリ転送を通って、ライブの `CompiledGraph` で動く | 未達成 | 決定的なサンドボックスのフィクスチャが転送を確認するのみ。AGain の処理は未実装。 |
| 3 | VST3 の状態の blob の保存、読み込み、undo の往復 | 未達成 | 既存の `float-persist` の blob の経路は利用できるが、VST3 の get/set state は未実装。 |
| 4 | バックエンドに依存しないパラメータアドレスで、ライブの VST3 のパラメータを操作する | 部分達成 | `backend_neutral_vst3_param_id_drives_sandbox_gain_test_live` が、サンドボックスのフィクスチャを通して `Vst3ParamId(0)` を操作する。実際の VST3 のパラメータ ID は未検証。 |
| 5 | VST3 のレイテンシと 128 の転送の PDC の位相が一致する | 部分達成 | `pdc_aligns_tracks_through_sandbox_gain_test_latency_exactly` が、フィクスチャのレイテンシと転送を検証する。実際の VST3 のレイテンシの問い合わせは未実装。 |
| 6 | 子プロセスまたは SDK が利用できない場合は、利用不可・劣化となり、無音の偽の代替はしない | コンパイル経路では達成 | `unavailable_sdk_vst3_is_bypassed_with_typed_degraded_warning` が `plugin_unavailable` を出し、バイパスされた音声を描画する。 |
| 7 | 転送のマッピングが、RT のページフォルト経路を避ける | 部分達成 | 現在のプラットフォームでは、マッピングの設定時に `mlock` を適用する。名前付きの共有メモリと、Windows の `VirtualLock` は未対応。 |
| 8 | 決定的なフィクスチャを改名し、`vst3:` は実際の SDK に基づくテナント用に予約する | 現行コードでは達成 | フィクスチャのテナントと ID を `builtin-test:` / `sandbox-gain-test` へ移した。`dev.floatdaw.sandbox-gain` は利用不可の警告を出す。0016・0017 の `vst3:dev.floatdaw.sandbox-gain` は当時の名称である。 |
| 9 | Phase 0〜3 と 0017 のテストが通り続ける | 一部検証 | 対象の Rust パッケージのテストは合格。ワークスペースとデスクトップの検証は下記。 |

## 検証

今回の実行で合格:

- `cargo test -p float-vst3`
- `cargo test -p float-plugin-sandbox`
- `cargo test -p float-engine`
- `cargo test --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cd apps/desktop && npm test`
- `cd apps/desktop && npx tsc --noEmit`
- `cd apps/desktop && npm run build`

clippy は、警告をエラーとして実行し、通過した。

## 計測と留意点

- 固定の転送レイテンシは、引き続き 128 サンプル。
- サンドボックスのリングの深さは、引き続き 8 ブロック。
- PDC のフィクスチャのピークの整列は、引き続きサンプル 160（プロセッサの遅延 32 サンプル + 転送の遅延 128 サンプル）。
- NullBackend と合成のテストは、意味の正しさの確認だけである。実デバイスの xrun の挙動や、重いプラグインのスケジューリングは示さない。

## ライセンスと商標の注記

想定する SDK の元ソースは、MIT ライセンスの公式 Steinberg VST3 SDK 3.8 以降である。AGain などのサンプルプラグインは、再現可能な CI のために SDK のソースからビルドする必要がある。SDK のビルドを追加するときは、ライセンス表記と VST / VST3 の商標の使用を維持する。

## 既知の問題

- 最も大きな作業である C++ の SDK のビルドと ABI の統合は、未完了である。
- `mlock` は、OS のメモリロックの上限によって失敗することがある。現在のコードでは、これをセットアップのエラーとして扱う。
- Windows では、RT の安全性を確認する前に、名前付きの共有メモリと `VirtualLock` が必要。
- 1ブロックのスラックは、軽い決定的なフィクスチャには十分である。ただし、重い実プラグインでは、より大きな読み取りオフセットやリングの方針が必要になるかもしれない。
- 子プロセスの RT 優先度は、ADR-0022 に従い延期している。

## 残る作業の順序

1. VST3 SDK の取得と CMake ビルド。
2. `float-plugin-host` での `float-vst3` の ABI 読み込みの実装。
3. AGain の状態・パラメータ・レイテンシのテスト。
4. 重いプラグイン向けのスラックと、子プロセスの RT 優先度の確認。

AU と、サードパーティの CLAP のサンドボックスへの移行は、さらに後の作業である。サンドボックスの健全性と UI / API の表示は、別の作業として扱う。
