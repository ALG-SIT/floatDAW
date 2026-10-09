# 0010 Phase 1 実装のまとめ

日付: 2026-06-12
範囲: Phase 1「編集ソフトとして成立」の全項目（v3 §13 / v3.1 §F・§J / v3.2 §4・§13 / v3.3 §6・§8）

## 0. Phase 0 の検証結果

実装に着手する前に、すべてのベースラインを再実行した。Phase 0 のテストはすべて成功している。

- `cargo test --workspace`: すべて成功
- `npm test` と `npm run build`（apps/desktop）: 成功
- 修正が必要な、Phase 0 の意図しない実装は見つからなかった。
- 既知の未達（E2E: `tauri_plugin_wdio_webdriver` が未導入）は、0009 の決定どおり据え置く。

Phase 1 の仕様に合わせて、Phase 0 時点の仕様の前提を更新したテストが2件ある（意図的な変更）。

- `command_bus_properties::planned_command_returns_phase_in_not_available_error`
  SetTempo が Phase 1 で Available になったため、Planned の検証対象を InsertEffect（Planned{3}）に差し替えた。
- `mcp_stdio` / `tool_api`: 「set_tempo がスキーマに現れない」を、「set_tempo と set_media_storage が現れ、insert_effect などは現れない」に更新した。

## 1. float-core: Phase 1 のコマンドの公開

### SetTempo（Planned{1} から Available へ）

- 適用: `TempoMap::constant(sample_rate, bpm)` への置換。定数テンポのみ対応する。`at` のアンカー指定は `TempoAnchorUnsupported` で拒否し、暗黙の動作を作らない。
- 差分: `DiffTarget::Project` / `DiffValue::Tempo(bpm)` の before と after。
- テスト: `set_tempo_moves_musical_clips_and_round_trips_through_undo`
  （120 から 60 BPM に変えると、Musical 配置のクリップの解決後のサンプルが 96,000 から 192,000 に移動し、undo で元に戻る）

### SetMediaStorage（新規のコマンド）

v3 §10.2 の storage_mode の遷移（relink、プロキシの継続、copy-in）を、「Service が I/O を解決し、Core は純粋な状態の変更として記録する」形で、コマンドの語彙に追加した。

- ペイロード: `{ media, storage_mode, original_ref }`
- 検証: `ProxyOnlyRecovered` 以外では `original_ref` が必須（`MissingOriginalRef`）。
- PublishedCommandSchema、COMMAND_KINDS、Tool API のスキーマに公開する（Available、Safe）。
- これにより、遷移は履歴、undo、AI の提案で、ほかのコマンドと同じ形で扱われる。

### その他

- fade、クリップのゲイン、ミキサー（volume、pan、mute、solo）は、Phase 0 で型、コマンド、RT への適用がすでに済んでいる。公開の状態を確認しただけである。
- マルチトラック: トラック数の上限は存在しないことを確認した。

## 2. float-persist: 保存のトランザクションの完全版、autosave、復旧、history の CRC

### 2.1 保存のトランザクションの完全版（v3.1 §F.2）

`save_project_with_observer` として拡張し、各ステップの後に強制終了を注入できる形にした。

```text
1. CommitStaging     staging/ → 最終位置へ rename (content-addressed、衝突=同一内容)
2. WriteProjectTmp   project.json.tmp 書込 + fsync
3. PreserveBackup    .bak 1世代維持
4. ReplaceProject    project.json atomic replace
5. WriteManifestTmp  manifest tmp 書込 + fsync
6. ReplaceManifest   manifests/current.json atomic replace (= コミット点)
7. RecordGc          参照されなくなった ref を gc/ledger.jsonl へ追記(即削除しない)
```

- マニフェストの拡張: `required_media[]`（media_id、proxy_ref、hash）、`required_blobs[]`、`created_at`。serde のデフォルト値により、Phase 0 のマニフェストと後方互換がある。
- `stage_file()` の API で、staging/ に書き込み、次の保存でコミットする。
- 旧 API の `save_project()` は、何もしない observer で、同じ経路を通る。

### 2.2 読み込みの拡張（v3.1 §F.3）

- マニフェストの検証に成功した後、プール内のすべてのアセットについて、プロキシと原本の存在を検証する。結果は `LoadOutcome::media_issues()` で報告する。
- 欠損は「破損として開かない」のではなく、**resolver の分岐**として扱う。プロジェクトは開く。
- マニフェストが一致しないときに、黙って読み込むことはない。従来どおり、UseProjectBak と EnterRecovery を明示する。

### 2.3 autosave（v3 §8）

- `autosave/autosave-<seq>-r<rev>.json` を書く（tmp、fsync、rename の順）。既定は10世代のローテーション。
- `latest_valid_autosave()` は、解析と core の検証を通る最新の世代だけを返す。破損した世代はスキップする。

### 2.4 セッションのロックとクリーン終了のマーカー

- `recovery/session.lock`（pid と opened_at）。`SessionGuard::close()` が、クリーンな終了を記録する。
- close されずに残ったロックは、次回の open で `PreviousUnclean` として検出し、復旧の提案に進む。

### 2.5 history.jsonl（行単位の CRC）

- 行の形式: `crc32_hex<space>compact_json\n`（CRC-32/IEEE。依存を追加せず、自前で実装した。既知のベクタで検証している）
- レコード: `{entry_id, revision, actor(User/Ai{session_id}), label, command_kinds, timestamp}`
- `read_history_log`: CRC が一致しない、解析に失敗する、末尾の行が途切れている場合、**その行以降を無効化**する。
- `repair_history_log`: 有効な先頭の部分へ、物理的に切り詰める。
- 監査のためのログであり、復旧に必須の経路にはしない。この位置づけは変えない。

### 2.6 遅延した GC（v3.1 §F.3）

- 保存のときに、退避された ref を台帳へ追記する。
- `run_gc(grace, now)`: 猶予期間の内は保持する。**current のマニフェスト、または autosave の世代が参照する ref は削除対象外**とする。復活した ref は台帳から除く。

## 3. float-media: プロキシの完成と peak pyramid

### 3.1 取り込みの所有モード（v3 §10.1）

- `import_wav_with_ownership(CopyOriginal | ReferenceOriginal)`
- ReferenceOriginal: 原本は外部参照のまま、`ExternalOriginalWithProxy` として登録する。

### 3.2 検証と、欠損ファイルの resolver（v3 §10.2）

- `verify_media_asset` と `verify_pool`: 存在の検証と、BLAKE3 のハッシュの再検証（任意で有効にする）。
- `resolve_missing_original`:
  - `Relink{path}`: 候補のファイルを読み、BLAKE3 で比較する。**一致しない場合は RelinkHashMismatch で拒否**する。
  - `ContinueWithProxy` / `SilencePlaceholder`: `ProxyOnlyRecovered` へ遷移する。
  - 返り値は、純粋な `SetMediaStorage` コマンドである。適用は CommandBus を通す。
- `load_playback_buffer`: プロキシが欠損していても、無音のプレースホルダでタイムラインを再生できる状態を保つ。

### 3.3 peak pyramid（cache/peaks/）

- `PeakPyramid`: 基本の 256 フレーム／ビンの min/max を、倍々に縮小する複数のレベル（チャンネルごと）。
- `.fpk` 形式で `cache/peaks/<hash>-<sr>.fpk` に保存と読み込みを行う。**壊れたキャッシュは None とし、再生成する**。
- 表示のエンベロープが、ブルートフォースの min/max を必ず包含することを、テストで保証している。

## 4. float-engine

- `EngineService` は、メディアごとに pyramid を構築する（`new`、取り込み、登録のとき）。
- `query_peaks`: フレーム／ビンが基本以上のとき pyramid から応答する。ズームインしたときは、従来の raw のデシメーションを使う。
- `autosave_project` を Service と ServiceThread に追加する（Service のスレッド上で実行する）。
- `enable_history_log(dir)`: **コミットの一点（apply_batch の成功直後）** で history.jsonl に追記する。UI、AI（MCP ブリッジ）、取り込みのすべての経路が同じ地点を通るため、取りこぼしがない。
- graph swap のストレステスト（v3.1 §J）: RT のスレッドが処理を続けている中で、1,000 回公開する。`graphs_retired == graph_swaps + 1` を満たし、drop の監査により「ちょうど1回」の回収を assert する。
- fade とクリップのゲインの RT 出力のテストを追加した。線形のフェードイン、EqualPower のフェードアウト、−6 dB を、サンプル単位で期待値と照合する（`clip_gain_and_fades_shape_rt_output`）。

## 5. desktop（Tauri / React）

### Rust 側

- 起動: `SessionGuard::acquire`。クリーンでない終了を検出し、**最新の autosave が保存されたリビジョンより新しい場合だけ**、未保存の操作の一覧（history.jsonl に未反映の entry）付きで、ネイティブのダイアログを提示する。承諾された場合は、autosave を保存のトランザクションの完全版で current にしてから、通常の読み込みを行う。
- 終了: `RunEvent::Exit` で `SessionGuard::close()` を呼ぶ（クラッシュしたときだけ、ロックが残る）。
- autosave のタイマー: 2分の周期。リビジョンが進んだときだけ書き込む（10世代）。
- プロジェクトを開く: プロキシが欠損していても、無音のフォールバックで開く。history.jsonl を修復する。
- 新しい IPC: `resolve_missing_media` と `relink_missing_media`（ネイティブのファイルダイアログ -> ハッシュを検証した relink）。
  - permissions、capabilities、capability_lint に明示的に登録する（既定で拒否する方針を維持）。
- `DesktopStateView` の拡張: `tempo_bpm` と `media_issues[]`。

### React 側

- **メディアの問題のバナー**: 原本やプロキシの欠損を表示し、「Relink…」と「Continue with proxy」を提供する。
- **クリップのインスペクタ**（選択中のクリップ）: クリップのゲインのスライダー、フェードイン／アウト（ms）とカーブ（Linear／EqualPower）。`set_clip_gain` と `set_fade` のコマンドを発行する（0 ms でフェードを解除する）。
- **テンポの入力**: トランスポートのバーに BPM の入力欄を置く（Enter で `set_tempo` を発行する）。
- シンプルなミキサー: Phase 0 のトラックカード（gain、pan、mute、solo）を引き継ぎ、クリップ側のゲインとフェードを追加する。

## 6. Phase 1 の受け入れ条件のマトリクス

詳細: `docs/reports/phase1_acceptance_matrix.md`

| 条件 | 状態 |
|---|---|
| プロキシがプロジェクトのアセットになる（storage_mode を実装） | 達成 |
| 外部の原本が欠損しても、プロキシで再生を続ける（ProxyOnlyRecovered） | 達成 |
| autosave、強制終了、復旧の実テスト | 達成 |
| メディアのハッシュと、欠損ファイルの resolver | 達成 |
| audio backend §5.1 の mac／Win | 部分達成（mac は完了。Win は実機未検証） |
| クラッシュポイントの完全なマトリクス（v3.2 §4） | 達成 |
| マニフェストの参照整合性チェック（v3.1 §J） | 達成 |
| プロキシ欠損からの復旧の分岐テスト（v3.1 §J） | 達成 |
| graph swap のストレステスト（v3.1 §J） | 達成 |
| クリップの extent、フェード、ソース範囲の保存と読み込みのラウンドトリップ（v3.3 §1.4） | 達成（persistence のプロパティテスト） |
| history.jsonl の行単位の CRC と、破損した行以降の切り捨て | 達成 |

## 7. 実行したコマンドと結果の要約

- `cargo test --workspace`: 全35スイートが成功（新規のテストを含む）。
  - 新規: `phase1_persistence`（クラッシュのマトリクス、autosave、強制終了、復旧、history の CRC、staging とマニフェスト、GC、ローテーション）
  - 新規: `phase1_media`（ProxyOnlyRecovered での再生の継続、relink のハッシュ検証、無音のプレースホルダ、pyramid のラウンドトリップ）
  - 新規: `graph_swap_stress`、`clip_gain_and_fades_shape_rt_output`
  - 新規: `set_tempo_moves_musical_clips...` / `set_media_storage_transitions...`
- `cargo clippy --workspace --all-targets`: 警告0件。
- `apps/desktop`: `npm test` 成功、`npx tsc --noEmit` 成功、`npm run build` 成功。

## 8. 手動で確認が必要な項目

1. 実機での、autosave、強制終了（kill -9）、再起動、復旧ダイアログ、復元の一連の動作。
2. メディアの問題のバナーからの Relink… と Continue with proxy の実際の操作。
3. クリップのインスペクタのフェードとゲインが、再生の音に反映されること（試聴）。
4. テンポの入力で、Musical 配置のクリップが移動すること。
5. Windows での audio backend §5.1（デバイスのサンプルレートの交渉、xrun）。
6. E2E（WDIO）: Phase 0 から続く既知の未達（プラグインの導入は別タスク）。

## 9. 変更したファイルの一覧（主要）

- `crates/float-core/src/{command,project,clip?}.rs`（SetTempo、SetMediaStorage、setter の追加）
- `crates/float-core/tests/command_bus_properties.rs`
- `crates/float-persist/src/{lib,autosave,gc,history_log,session}.rs`
- `crates/float-persist/tests/phase1_persistence.rs`（新規）
- `crates/float-media/src/{lib,peaks,verify}.rs`
- `crates/float-media/tests/phase1_media.rs`（新規）
- `crates/float-engine/src/service.rs`
- `crates/float-engine/tests/{graph_swap_stress.rs(新規),playback_phase0.rs}`
- `crates/float-tools/src/project.rs` / `tests/{tool_api,mcp_stdio}.rs`
- `apps/desktop/src-tauri/src/{lib,facade,commands}.rs`、`permissions/`、`capabilities/`、`tests/capability_lint.rs`
- `apps/desktop/src/{App.tsx,types.ts,styles.css}`
