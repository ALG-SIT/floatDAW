# 0020 Phase 4 サンドボックスの健全性の表面化の報告

日付: 2026-06-19

## 状況

部分達成である。

サンドボックスのプラグインの健全性は、分類され、RT の経路の外で観測され、デスクトップ / UI と Tool API / AI に表示され、プレビューの忠実度に接続されている。合成の SIGKILL、ハートビートの停止、意図的な終了の回帰テストは合格する。

実 AGain の VST3 による SIGKILL の確認は、未実施である。必要な環境変数（`FLOAT_PLUGIN_HOST`、`FLOAT_VST3_AGAIN_BUNDLE`）が未設定のため、この環境では実行していない。

## 実装の要点

- サンドボックスの健全性を、`Available/Unavailable` から、`Available`、`BypassedUnhealthy`、`Crashed`、`Unavailable`、`IntentionallyClosed` の5種類へ拡張した。
- 共有メモリの子プロセスのハートビートを追加した。
  - 子プロセスのハートビートの周期: 100 ms
  - Service 側のハング判定の期限: 500 ms
- RT の経路の外でサンドボックスをポーリングする。
  - 意図的な終了の印なしに子プロセスが終了 → `Crashed`
  - ハートビートの期限切れ → `Crashed`
  - Service が観測した RT の出力期限の超過によるバイパス → `BypassedUnhealthy`
  - グラフの破棄、または子プロセスの明示的な終了 → `IntentionallyClosed`
- サンドボックスの RT の締め切りのフォールバックを、無音の出力から、バイパス（そのまま通す）に変更した。
- `PluginHealthSnapshot` をエンジンのスナップショットとグラフの健全性のポーリングに追加した。
- 健全性を次の経路で表示する。
  - Tool API の `get_project_overview`、`get_track_detail`、`get_capabilities`
  - デスクトップの `DesktopStateView`
  - React のトラック行とエフェクト行
- デスクトップに手動の再試行を追加した。
  - `reinstantiate_plugins` は、現在のプロジェクトについて、新しくコンパイルしたグラフを公開し直す。
  - 自動の再起動はしない。
- ライブの健全性を、`Crashed`、`Unavailable`、`BypassedUnhealthy` のとき `PreviewFidelity::Degraded` に接続した。
- ADR-0032 を追加した。ハートビートの時間、健全性の分類、終了とクラッシュの区別、手動の復旧の方針を定める。

## 設計上の注記

RT の不変条件は保たれている。音声処理は、アトミックな健全性と共有メモリのリングだけを読む。プロセスのポーリング、ハートビートの期限の評価、子プロセスの終了、状態のスナップショット、UI のイベント、再試行と再コンパイルは、すべて RT のコールバックの外で行う。

健全性は型付きの enum データとして表す。プロジェクトに由来する名前やプラグインの ID はデータのフィールドにとどめ、プロンプトや制御文字列へ変換しない。既存のプロンプトインジェクションの回帰テストは合格を維持する。

`IntentionallyClosed` は、グラフの破棄が子プロセスを終了させる前に設定する。これにより、通常のグラフの差し替えや終了が、クラッシュとして報告されない。

## 受け入れの対応表

| # | 条件 | 状態 | 根拠・注記 |
|---|---|---|---|
| 1 | 再生中に実際の VST3 AGain の子プロセスを SIGKILL → ホストは xrun ゼロで継続、ノードはバイパス、`Crashed` がデスクトップ / UI / AI / プレビューの忠実度に反映される | 部分達成 | 合成のクロスプロセスの SIGKILL テストが合格し、`Crashed` を報告する。実 AGain の確認は、環境変数が未設定のため未実施。 |
| 2 | 停止しているが生きている子プロセスが、ハートビートの期限で `Crashed` と検出される | 達成 | `heartbeat_deadline_detects_hung_child_as_crashed` が合格。 |
| 3 | エンジンが意図的に閉じた場合は `Crashed` ではなく `IntentionallyClosed` になる | 達成 | `intentional_shutdown_is_not_reported_as_crash` が合格。グラフの `Drop` は、子プロセスを終了させる前に印を付ける。 |
| 4 | UI が `Crashed` と `Unavailable` を区別し、手動で再有効化できる。自動の再起動はしない | 達成 | React のエフェクト行は、状態ごとのラベルと、`Crashed` / `Unavailable` の再試行ボタンを表示する。再試行は `reinstantiate_plugins` を呼ぶ。自動の再起動ループは追加していない。 |
| 5 | 健全性は AI 向けの型付きデータであり、プロンプトインジェクションの境界は保たれる | 達成 | `PluginHealthView` は、overview / detail / capabilities で構造化された enum データである。`prompt_injection_text_stays_data_and_cannot_elevate_policy` が合格。 |
| 6 | RT の経路の不変条件が保たれる | 達成 | ハートビートとポーリングは RT の外で動く。RT の経路は、健全性の判断のためにアトミックな健全性だけを読み、ロックもプロセスのポーリングもしない。 |
| 7 | Phase 0〜3 が合格し、プラグインなしのゴールデンがビット単位で一致し、0017〜0019 のサンドボックス・転送・実 VST3 のテストが合格する | 部分達成 | `cargo test --workspace` が合格。既存のサンドボックス・転送と、SDK 依存の VST3 のテストを含む。環境変数が未設定の箇所では、SDK 依存の実 AGain のテストはスキップされた。 |

## 検証

実行したコマンド:

- `cargo test -p float-plugin-sandbox -p float-engine -p float-tools`: 合格
- `cargo test --workspace`: 合格
- `cargo clippy --workspace --all-targets`: 合格。警告 0
- `cargo fmt --all --check`: 整形後に合格
- `cd apps/desktop && npm test`: 合格
- `cd apps/desktop && npx tsc --noEmit`: 合格
- `cd apps/desktop && npm run build`: 合格

実 VST3 の確認:

- `FLOAT_PLUGIN_HOST`、`FLOAT_VST3_AGAIN_BUNDLE`、`VST3*` の環境変数を確認した。
- いずれもこのシェルには設定されていなかったため、実 AGain の SIGKILL の確認は実行していない。

## 既知の問題

- 実 AGain の SIGKILL の確認は、この環境では完了していない。
- ハートビートの時間は合成の既定値であり、実機とプラグインでの検証が必要である。
- VST3 の正式な terminate の順序は、ADR-0030 に従い、次の段階で扱う。
- `BypassedUnhealthy` は、RT の underrun カウンタが進んだ後に Service が観測する。プロセスのポーリングが RT から通知するものではない。

## 次に扱う項目

- プロセス寿命による解放の代わりに、VST3 の正式な terminate の順序を実装する。
- AGain のパラメータ ID `0` 以外の、VST3 のパラメータ列挙。
- `IComponentHandler::restartComponent` と HostChecker による、非ゼロのレイテンシ / PDC の検証。

その後の残項目:

- Windows での VST3 の読み込み、`VirtualLock`、名前付きの共有メモリ。
- 子プロセスの RT 優先度の確認。
- 実機での64トラックの確認。
