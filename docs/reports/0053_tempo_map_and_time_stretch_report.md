# 0053: テンポマップとタイムストレッチ 実装レポート

## 結果

受け入れ条件をすべて実装・自動テスト化し、指定された Rust/desktop の検証コマンドはすべて成功した。

## 実装差分

### テンポマップ

- `TempoChangeId` を追加し、各 `TempoSegment` を編集可能な安定 ID 付きエンティティにした。
- `TempoMap` に `add_change` / `move_change` / `set_change_bpm` / `delete_change` / `set_initial_bpm` を追加した。変更後は beat 順に並べ直し、先行区間の BPM から後続 `start_sample` を再計算する。
- musical→sample と sample→musical は、beat/sample の各アンカーを二分探索する既存の区分線形経路を維持しつつ、編集後の連続性、ID/位置重複、位置 0 の必須アンカーを検証するようにした。
- 従来の `SetTempo` は位置 0 の BPM だけを変更し、後続チェンジを保持して再アンカーする。
- Command に以下を追加し、validate/apply/diff/history/policy/JSON Schema/MCP 公開を接続した。
  - `AddTempoChange { id, position, bpm }`
  - `MoveTempoChange { id, position }`
  - `SetTempoChangeBpm { id, bpm }`
  - `DeleteTempoChange { id }`
- テンポマップ diff は変更前後の完全な `TempoMap` を保持する。`DeleteTempoChange` は destructive command として分類した。
- command schema version を 5 に更新した。
- project schema version を 2 に更新した。schema v1 の `tempo_bpm`/`tempo` 単一値、および ID のない旧 `TempoSegment` を位置 0 のテンポマップへ移行する。
- automation は graph compile 時に canonical `TempoMap` で sample 化され、musical clip extent、MIDI、メトロノームも同じ map を使用する。ループ再生は canonical sample 範囲を使用する既存経路を維持した。
- desktop state に完全な `tempo_changes` を公開した。ルーラーの拍グリッド、musical clip/marker geometry は各区間の canonical beat/sample anchor で再計算する。
- UI にテンポチェンジの表示、追加、BPM 編集、移動、削除を追加した。位置 0 は BPM 編集のみ許可する。

### タイムストレッチ

- 外部依存を追加せず `float-dsp` に自前 WSOLA を実装した。
- `WsolaQuality::Realtime` は 512-frame grain、`High` は 2048-frame grain とし、normalized cross-correlation で最良の解析位置を探索し、sin² window で overlap-add する。
- `SetClipStretch { clip_id, mode, factor }` を Command/MCP/UI に追加した。明示 factor は出力時間/入力時間の比であり、0.5 は半分、2.0 は倍の長さになる。pitch は保持する。
- `Rate(factor)` は clip extent を `source_len * factor` に更新する。`FitMusicalLength` は tempo map で解決した musical extent と source length の比を使用するため、テンポ変更後の長さへ追従する。
- 解析、探索、合成、出力バッファ生成は graph compile 時に完了し、RT callback は immutable stretched buffer を直接読む。callback 中の allocation/lock/I/O は追加していない。
- RT と offline export は同じ compiled graph を使用する。現在は RT callback 自体に WSOLA 計算がないため、両経路で High 設定の生成済みバッファを使用する。

## 受け入れテストと計測

- テンポ変換 property test: 各 512 cases。
  - sample→musical の単調性
  - sample→musical→sample の完全一致
  - musical→sample→musical→sample の量子化後完全一致
- 境界解析値: 48 kHz、120 BPM で 4 beats 後に 60 BPM。
  - change boundary = 96,000 samples
  - 5 beats の musical clip start = 144,000 samples
  - 境界直前は無音、sample 144,000 から発音することを offline graph test で確認した。
- WSOLA sine test: 48 kHz、440 Hz、1 秒入力。
  - 0.5x: 24,000 frames、dominant frequency 440 Hz
  - 2.0x: 96,000 frames、dominant frequency 440 Hz
  - 許容差 ±2 Hz に対して誤差 0 Hz。
- worker-pool RT test: tempo change + `FitMusicalLength` clip、2 workers、128-frame callback、128 callbacks。
  - p99 = 100,917 ns (0.101 ms)
  - 128 frames/48 kHz deadline = 2.667 ms
  - xrun = 0
  - RT allocation violation = 0
- 新 Command 全種は snapshot の完全一致で undo/redo を確認した。`SetClipStretch` は stretch mode と extent の双方が完全復元される。
- schema v1 の単一 `tempo_bpm` project を schema v2 の位置 0 テンポマップへ移行する互換テストを追加した。
- desktop は tempo boundary の beat/sample roundtrip と musical clip pixel geometry を固定した。

## 設計判断

- テンポチェンジ位置は musical tick とした。テンポ自身の変更でチェンジ位置が動かず、sample anchor だけを決定論的に再計算できるためである。
- 位置 0 のチェンジは必須かつ削除/移動不可とした。これにより全 non-negative beat/sample に必ず変換区間が存在する。
- sample anchor は永続化するが、編集時には必ず先行区間から再生成する。読込時には連続性を検証し、不整合なファイルを拒否する。
- WSOLA は graph compile 時に完全生成する方式を選んだ。再生中の CPU spike と allocation を callback から排除し、worker-pool の既存 static-track parallel path をそのまま利用できるためである。
- 外部クレートを追加していないため、追加 ADR、ライセンス確認、プラットフォーム固有ビルド対応は不要である。

## 検証結果

- `cargo build`: 成功
- `cargo clippy -- -D warnings`: 成功
- `cargo fmt --check`: 成功
- `cargo test`: 成功（既存の明示的 ignored ローカル/Release 専用ゲートを除き全件 pass）
- `apps/desktop: npx tsc -b`: 成功
- `apps/desktop: npm run build`: 成功（Vite production build、33 modules）
- `apps/desktop: npx vitest run`: 成功（10 files、38 tests）

## 未解決事項

本タスクの受け入れ条件に対する未解決事項はない。テンポランプはタスク記載どおり将来拡張であり、現在は step change のみを受理する。
