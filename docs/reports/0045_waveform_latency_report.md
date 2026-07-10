# 0045 波形描画・再生開始レイテンシ改善レポート

実施日: 2026-07-10

## 結果

- 30秒/48 kHz（1,440,000 frames）の実 WAV を生成・import するハーネスで、`query_peaks` が全ソース範囲と要求 bin 数を返すことを確認した。
- 波形描画を可視ピクセル列単位に集約し、全可視 audio clip へ WebGL quad 予算を配分した。ズーム、スクロール、stretch、複数 clip のいずれでも先頭から末尾まで coverage を失わない。
- play/stop を一般 command 用の busy/refresh 経路から分離した。IPC acknowledgement を直ちに UI state へ反映し、15 Hz transport event を待たない。
- audio stream は従来から起動時に open/start され常駐していた。play 時の device open、graph compile、media decode はなく、atomic flag の切替だけであることをコードと callback ハーネスの双方で確認した。

## Part 1: 根本原因と実測

### バックエンド仮説の検証

`crates/float-engine/tests/engine_service_flow.rs` に30秒の振幅変化付き WAV を生成するテストを追加した。実際の `MediaImportService` と peak pyramid を通し、全範囲 `0..1,440,000` を問い合わせた結果は次のとおりだった（debug test build、同一マシンでの単発値）。

| requested bins | returned bins | waveform data を持つ bins | query time |
|---:|---:|---:|---:|
| 4 | 4 | 4 | 28 µs |
| 512 | 512 | 512 | 79 µs |
| 8,192 | 8,192 | 8,192 | 10,354 µs |

返却 bin 数の不足、末尾の zero-fill、peak pyramid の範囲縮小は再現しなかった。このためバックエンド切詰めは原因ではない。フロントでも `data.length === requestedBins * 2` を検証し、不一致データを要求範囲へ誤って対応付けないようにした。

### 根本原因

WebGL renderer は全 lane、clip body、全 waveform で固定 16,384 quad buffer を共有し、上限後の `pushQuad` は何も通知せず return していた。波形は source bin 順に追加されるため、長尺・高ズーム・複数可視 clip の組合せで予算を使い切ると、左側の一部分だけが描画され、残りは clip body の青一色になった。これは実機症状と同じ失敗形である。

0044 は viewport 部分範囲を clip ID 一つで cache していた問題を「全 source range の一 entry」に直したが、描画量を source bins に比例させる設計と共有 quad 上限は変更しなかった。そのため cache invariant は正しくても、renderer が後半の quad を捨て、症状が残った。

### 修正

- query 計画を `peakQueryPlan` に分離し、cache entry が常に clip の全 source range を表すことをテスト可能にした。
- source frame → unclipped `fullX/fullW` → visible screen の変換を `visibleWaveformColumns` に分離した。
- waveform を source bin ごとの quad ではなく可視物理ピクセル列へ min/max 集約する。処理量は source 長や zoom ではなく画面幅で上限づけられる。
- lane/clip body 分を除いた残り quad 数を全可視 audio clip に均等配分する。足りない場合は列幅を広げて再集約するため、解像度は段階的に下がるが右端まで coverage を維持する。
- 30秒、4段階の zoom、5箇所の scroll、非ゼロ source offset、stretch、32列までの強制予算縮小を単体テストした。

## Part 2: 計測、原因、改善

### 計測結果

resident `NullBackend`（256 frames）を使い、command 受信相当の時点から engine flag 反映、最初の callback 完了までを測った。

| 段階 | 実測/上限 |
|---|---:|
| command receive → engine playing 反映 | 0 µs（計時分解能未満） |
| command receive → 最初の callback 完了 | 66 µs（手動 callback ハーネス） |
| 実 device の次 callback までの周期上限（48 kHz / 256 frames） | 約 5.33 ms |
| 旧 UI transport event 待ち | 0–66.7 ms（15 Hz） |

`FLOAT_TRANSPORT_LATENCY_LOG=1` のとき Tauri command の受信から engine acknowledgement までを `command_to_engine_us` として stderr に出す。通常時に恒久ログ I/O はない。UI は debug console に click/invoke acknowledgement の時間を出す。RT callback 内にはログ、lock、allocation を追加していない。

UI の Space 経路は `run()` の既定値により transport IPC 完了後に `query_state`、`list_drafts`、`semantic_summary`、`get_parameter_metadata` の全再読込を待っていた。button は refresh を抑止していたが busy state を経由し、返却 transport state を捨てて次の15 Hz event を待っていた。バックエンド側は既にアプリ起動時から stream を常駐させており、play 時の stream open/graph compile/decode はなかった。

修正後は keyboard/button とも `controlTransport` を使う。busy と全 refresh を行わず、IPC が返す `{playing, position_sample}` を reducer へ即時反映する。定期 transport event は位置更新と外部 control の同期用として維持した。従って通常の押下→発音は IPC 時間 + 次 device callback（概ね数 ms）で、100 ms 目標を十分下回る設計である。

## 設計判断と既知の制限

- `query_peaks` の API 形状、command/diff/undo 体系は変更していない。
- quad 予算不足時は coverage を優先し、波形の横解像度を均等に落とす。極端に多数の可視 clip がある場合、各 clip は最低1列になる。
- NullBackend の 66 µs は deterministic なソフトウェア経路の値で、実 device/OS scheduling の実測値ではない。実 device では上記 opt-in command log と UI debug timingを使える。callback 内での timestamp logging は RT 安全性のため行わず、callback 周期からの上限を示した。
- UI event は引き続き15 Hzであり、連続する playhead 表示更新の最大粒度は66.7 ms。ただし再生開始表示は acknowledgement で即時反映される。

## 検証結果

- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `npx tsc -b --pretty false` (`apps/desktop`): PASS
- `npm test` (`apps/desktop`): PASS（6 files、23 tests）
- `npm run build` (`apps/desktop`): PASS
- 30秒 WAV peak harness: PASS
- resident transport first-callback harness: PASS
