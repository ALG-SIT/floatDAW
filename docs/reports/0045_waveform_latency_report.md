# 波形描画と再生開始レイテンシの改善レポート

## 結果

- 30 秒、48 kHz（1,440,000 frames）の実際の WAV を生成して import するハーネスで、`query_peaks` が全ソース範囲と要求された bin 数を返すことを確認した。
- 波形の描画を、可視のピクセル列ごとに集約した。可視のすべての audio clip に WebGL の quad 予算を配分する。ズーム、スクロール、stretch、複数の clip のいずれの場合も、先頭から末尾まで被覆が欠けない。
- play と stop を、一般のコマンド用の busy と refresh の経路から分離した。IPC の acknowledgement を直ちに UI の state に反映し、15 Hz の transport event を待たない。
- audio stream は、従来どおりアプリの起動時に open と start を行い、常駐させている。play のときに device の open、graph の compile、media の decode は行わない。atomic flag の切り替えだけである。これはコードと callback のハーネスの両方で確認した。

## 第 1 部: 根本原因と実測

### バックエンドの仮説の検証

`crates/float-engine/tests/engine_service_flow.rs` に、30 秒の振幅変化つき WAV を生成するテストを追加した。実際の `MediaImportService` と peak pyramid を通して、全範囲 `0..1,440,000` を問い合わせた結果は次のとおりである（debug テストビルド、同一マシン上の単発の値）。

| requested bins | returned bins | waveform data を持つ bins | query time |
|---:|---:|---:|---:|
| 4 | 4 | 4 | 28 µs |
| 512 | 512 | 512 | 79 µs |
| 8,192 | 8,192 | 8,192 | 10,354 µs |

返却される bin 数の不足、末尾のゼロ埋め、peak pyramid の範囲の縮小は再現しなかった。したがって、バックエンドでの切り詰めは原因ではない。フロントエンドでも `data.length === requestedBins * 2` を検証し、不一致のデータを要求範囲に誤って対応づけないようにした。

### 根本原因

WebGL の renderer は、全 lane、clip body、全波形で、固定の 16,384 quad のバッファを共有している。上限に達した後の `pushQuad` は、何も通知せずに return していた。波形は source bin の順に追加されるため、長尺、高ズーム、複数の可視 clip が重なると予算を使い切る。その結果、左側の一部分だけが描画され、残りは clip body の青一色になった。これは実機で見られた症状と同じ形である。

0044 では、viewport の部分範囲を clip ID 一つでキャッシュしていた問題を、「全 source range を一つのエントリで持つ」形に直した。しかし、描画量を source bins に比例させる設計と、共有 quad の上限は変えていなかった。そのため、キャッシュの不変条件は正しくても、renderer が後半の quad を捨て、症状が残った。

### 修正

- query の計画を `peakQueryPlan` に分離した。キャッシュのエントリが常に clip の全 source range を表すことを、テストできるようにした。
- source frame から unclipped の `fullX` と `fullW` を経て、visible の画面座標へ変換する処理を `visibleWaveformColumns` に分離した。
- 波形は、source bin ごとの quad ではなく、可視の物理ピクセル列ごとに min と max を集約する。処理量は、source の長さやズームではなく、画面の幅で上限が決まる。
- lane と clip body の分を除いた残りの quad 数を、可視のすべての audio clip に均等に配分する。足りない場合は列の幅を広げて集約し直す。解像度は段階的に下がるが、右端まで被覆を保つ。
- 単体テストでは、30 秒、4 段階の zoom、5 か所の scroll、非ゼロの source offset、stretch、32 列までの強制的な予算の縮小を確認した。

## 第 2 部: 計測、原因、改善

### 計測結果

resident の `NullBackend`（256 frames）を使い、コマンドを受信した時点から、engine の flag への反映、最初の callback の完了までを測った。

| 段階 | 実測または上限 |
|---|---:|
| command receive → engine playing 反映 | 0 µs（計時の分解能未満） |
| command receive → 最初の callback 完了 | 66 µs（手動 callback ハーネス） |
| 実 device の次の callback までの周期の上限（48 kHz / 256 frames） | 約 5.33 ms |
| 旧 UI の transport event の待ち時間 | 0–66.7 ms（15 Hz） |

`FLOAT_TRANSPORT_LATENCY_LOG=1` のとき、Tauri command の受信から engine の acknowledgement までを `command_to_engine_us` として stderr に出す。通常時は、恒久的なログの I/O は行わない。UI は、クリックと invoke の acknowledgement の時間をデバッグコンソールに出す。RT callback の内部には、ログ、lock、allocation を追加していない。

UI の Space の経路では、`run()` の既定値により、transport の IPC が完了した後に `query_state`、`list_drafts`、`semantic_summary`、`get_parameter_metadata` の全再読込を待っていた。button は refresh を抑止していたが、busy の state を経由し、返却された transport の state を捨てて、次の 15 Hz の event を待っていた。バックエンドは、アプリの起動時から stream を常駐させており、play のときの stream の open、graph の compile、decode はなかった。

修正後は、keyboard と button のどちらも `controlTransport` を使う。busy と全 refresh は行わず、IPC が返す `{playing, position_sample}` を reducer に即時反映する。定期的な transport event は、位置の更新と外部からの操作の同期のために残す。したがって、押下から発音までは、IPC の時間と次の device callback（概ね数 ms）の合計になる。100 ms の目標を十分に下回る設計である。

## 設計判断と既知の制限

- `query_peaks` の API の形状と、command、diff、undo の仕組みは変更していない。
- quad の予算が不足したときは被覆を優先し、波形の横方向の解像度を均等に下げる。極端に多くの clip が可視の場合、各 clip は最低 1 列になる。
- NullBackend の 66 µs は、決定的なソフトウェア経路の値であり、実 device や OS のスケジューリングの実測値ではない。実 device では、前述の opt-in のコマンドログと UI のデバッグ用の計時を使う。callback の内部で timestamp のログを出すことは、RT の安全性のため行わない。代わりに、callback の周期から上限を示した。
- UI の event は引き続き 15 Hz である。連続する playhead の表示更新の最大の粒度は 66.7 ms である。ただし、再生開始の表示は acknowledgement により即時に反映される。

## 検証結果

- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `npx tsc -b --pretty false`（`apps/desktop`）: PASS
- `npm test`（`apps/desktop`）: PASS（6 files、23 tests）
- `npm run build`（`apps/desktop`）: PASS
- 30 秒 WAV の peak ハーネス: PASS
- resident transport の first-callback ハーネス: PASS
