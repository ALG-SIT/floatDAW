# 0053：テンポマップとタイムストレッチ 実装レポート

## 結果

受け入れ条件をすべて実装し、自動テストで検証した。指定された Rust と desktop の検証コマンドは、すべて成功した。

## テンポマップ

- `TempoChangeId` を追加した。各 `TempoSegment` は、編集可能な安定した ID を持つエンティティになった。
- `TempoMap` に `add_change`、`move_change`、`set_change_bpm`、`delete_change`、`set_initial_bpm` を追加した。変更後は beat の順に並べ直し、先行する区間の BPM から後続の `start_sample` を再計算する。
- musical と sample の相互変換は、beat と sample の各アンカーを二分探索する既存の区分線形の経路を維持する。編集後は、連続性、ID と位置の重複、位置0の必須アンカーを検証する。
- 従来の `SetTempo` は位置0の BPM だけを変える。後続のチェンジは保持し、再アンカーする。
- Command を次のとおり追加し、検証、適用、diff、履歴、権限ポリシー、JSON Schema、MCP 公開に接続した。
  - `AddTempoChange { id, position, bpm }`
  - `MoveTempoChange { id, position }`
  - `SetTempoChangeBpm { id, bpm }`
  - `DeleteTempoChange { id }`
- テンポマップの diff は、変更前後の完全な `TempoMap` を保持する。`DeleteTempoChange` は破壊的な command に分類する。
- command schema の version を 5 に更新した。
- project schema の version を 2 に更新した。schema v1 の単一の `tempo_bpm` / `tempo` の値と、ID のない旧い `TempoSegment` は、位置0のテンポマップへ移行する。
- オートメーションは、graph のコンパイル時に正規化した `TempoMap` で sample へ変換する。musical な clip の範囲、MIDI、メトロノームも同じ map を使う。ループ再生は、正規化した sample の範囲を使う既存の経路を維持する。
- desktop の state に完全な `tempo_changes` を公開した。ルーラーの拍のグリッド、musical な clip と marker の幾何は、各区間の正規化した beat と sample のアンカーから再計算する。
- UI で、テンポチェンジの表示、追加、BPM の編集、移動、削除ができる。位置0は BPM の編集だけを許可する。

## タイムストレッチ

- 外部の依存を追加せず、`float-dsp` に自前の WSOLA を実装した。
- `WsolaQuality::Realtime` は512 frame の grain、`High` は2048 frame の grain を使う。正規化相互相関で最良の解析位置を探索し、sin² の窓でオーバーラップ加算する。
- `SetClipStretch { clip_id, mode, factor }` を Command、MCP、UI に追加した。明示の factor は、出力時間と入力時間の比である。0.5 は半分、2.0 は倍の長さになる。ピッチは保持する。
- `Rate(factor)` は、clip の範囲を `source_len * factor` に更新する。`FitMusicalLength` は、テンポマップで解決した musical な範囲と source の長さの比を使う。そのため、テンポを変えた後の長さに追従する。
- 解析、探索、合成、出力バッファの生成は、graph のコンパイル時に完了する。リアルタイムのコールバックは、変更されない伸縮済みのバッファを直接読む。コールバック内でメモリ確保、ロック、I/O は追加していない。
- リアルタイム再生とオフラインの書き出しは、同じコンパイル済みの graph を使う。WSOLA の計算はリアルタイムのコールバックには含まれない。そのため、両方の経路で `High` の設定により生成済みのバッファを使う。

## 受け入れテストと計測

- テンポ変換のプロパティテスト（各512ケース）
  - sample から musical への単調性。
  - sample から musical へ、さらに sample へ戻したとき、完全に一致すること。
  - musical から sample へ、さらに musical へ戻し、もう一度 sample へ戻したとき、量子化の後で完全に一致すること。
- 境界の解析値（48 kHz、120 BPM で4 beats の後に 60 BPM になる）
  - テンポチェンジの境界は 96,000 samples。
  - 5 beats の musical な clip の開始は 144,000 samples。
  - 境界の直前は無音で、sample 144,000 から発音することを、オフラインの graph のテストで確認した。
- WSOLA の sine テスト（48 kHz、440 Hz、1秒の入力）
  - 0.5倍：24,000 frames、支配周波数 440 Hz。
  - 2.0倍：96,000 frames、支配周波数 440 Hz。
  - 許容差 ±2 Hz に対して、誤差は 0 Hz。
- worker-pool のリアルタイムテスト（テンポ変更と `FitMusicalLength` の clip、2 workers、128 frame のコールバック、128 コールバック）
  - p99 = 100,917 ns（0.101 ms）
  - 128 frames / 48 kHz の締切は 2.667 ms
  - xrun = 0
  - リアルタイムのメモリ確保の違反は 0
- 新しい Command は、すべての種類で、スナップショットの完全一致によって undo / redo を確認した。`SetClipStretch` は、stretch mode と範囲の両方が完全に復元される。
- schema v1 の単一の `tempo_bpm` を持つ project を、schema v2 の位置0のテンポマップへ移行する互換テストを加えた。
- desktop では、テンポの境界の beat と sample の往復変換、musical な clip のピクセル座標の幾何を固定した。

## 設計判断

- テンポチェンジの位置は musical の tick で表す。テンポ自身の変更によってチェンジの位置が動かないため、sample のアンカーだけを決定論的に再計算できる。
- 位置0のチェンジは必須とし、削除と移動は不可とした。これにより、すべての非負の beat と sample に、必ず変換の区間が存在する。
- sample のアンカーは永続化するが、編集時は必ず先行する区間から再生成する。読み込み時は連続性を検証し、不整合なファイルは拒否する。
- WSOLA は、graph のコンパイル時にすべて生成する方式を選んだ。再生中の CPU の急増とメモリ確保をコールバックから排除するためである。また、worker-pool の既存の static-track の並列経路をそのまま利用できるからである。
- 外部のクレートを追加していない。そのため、ADR の追加、ライセンスの確認、プラットフォーム固有のビルド対応は不要である。

## 検証の結果

- `cargo build`：成功
- `cargo clippy -- -D warnings`：成功
- `cargo fmt --check`：成功
- `cargo test`：成功（既存の ignore されたローカル / Release 専用のゲートを除き、全件が通る）
- `apps/desktop`：`npx tsc -b`：成功
- `apps/desktop`：`npm run build`：成功（Vite の本番ビルド、33 modules）
- `apps/desktop`：`npx vitest run`：成功（10ファイル、38テスト）

## 残課題

この作業の受け入れ条件に対する未解決事項はない。テンポのランプは、タスクの記載どおり将来の拡張である。現在はステップ変化だけを受け付ける。
