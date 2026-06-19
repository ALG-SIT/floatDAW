# 0010 Phase 1 実装まとめ

Date: 2026-06-12
Scope: Phase 1「編集ソフトとして成立」全項目(v3 §13 / v3.1 §F・§J / v3.2 §4・§13 / v3.3 §6・§8)

## 0. Phase 0 検証結果

実装着手前に全ベースラインを再実行し、Phase 0 は全テスト緑であることを確認した。

- `cargo test --workspace`: 全PASS
- `npm test` / `npm run build` (apps/desktop): PASS
- 修正を要する Phase 0 の意図しない実装は検出されなかった
- 既知の未達(E2E: `tauri_plugin_wdio_webdriver` 未導入)は 0009 の決定どおり据え置き

Phase 0 期の仕様前提を Phase 1 仕様に合わせて更新したテストが2件ある(意図的変更):

- `command_bus_properties::planned_command_returns_phase_in_not_available_error`
  SetTempo が Phase 1 で Available になったため、planned 検証対象を InsertEffect (Planned{3}) に差し替え
- `mcp_stdio` / `tool_api`: 「set_tempo がスキーマに現れない」→「set_tempo / set_media_storage が現れ、insert_effect 等が現れない」に更新

## 1. float-core: Phase 1 コマンド公開

### SetTempo (Planned{1} → Available)
- 適用: `TempoMap::constant(sample_rate, bpm)` への置換(定数テンポのみ。`at` アンカー指定は
  `TempoAnchorUnsupported` で拒否し、暗黙の挙動を作らない)
- diff: `DiffTarget::Project` / `DiffValue::Tempo(bpm)` の before/after
- テスト: `set_tempo_moves_musical_clips_and_round_trips_through_undo`
  (120→60 BPM で Musical 配置 clip の resolved sample が 96,000→192,000 に移動、undo で復帰)

### SetMediaStorage (新規コマンド)
v3 §10.2 の storage_mode 遷移(relink / proxy 継続 / copy-in)を「Service が I/O を解決し、
Core は純粋な状態変更として記録する」形でコマンド語彙に追加。

- payload: `{ media, storage_mode, original_ref }`
- validate: `ProxyOnlyRecovered` 以外は `original_ref` 必須 (`MissingOriginalRef`)
- PublishedCommandSchema / COMMAND_KINDS / Tool API スキーマに公開 (Available / Safe)
- これにより遷移が history・undo・AI 提案で他コマンドと同形に扱われる

### その他
- `fade / clip gain / mixer (volume・pan・mute・solo)` は Phase 0 で型・コマンド・RT 適用済みのため、公開状態の確認のみ
- マルチトラック: トラック数制限は存在しないことを確認

## 2. float-persist: Save Transaction full + autosave / recovery / history CRC

### 2.1 Save Transaction full (v3.1 §F.2)
`save_project_with_observer` として全ステップ後に kill 注入可能な形へ拡張:

```text
1. CommitStaging     staging/ → 最終位置へ rename (content-addressed、衝突=同一内容)
2. WriteProjectTmp   project.json.tmp 書込 + fsync
3. PreserveBackup    .bak 1世代維持
4. ReplaceProject    project.json atomic replace
5. WriteManifestTmp  manifest tmp 書込 + fsync
6. ReplaceManifest   manifests/current.json atomic replace (= コミット点)
7. RecordGc          参照されなくなった ref を gc/ledger.jsonl へ追記(即削除しない)
```

- manifest 拡張: `required_media[] (media_id/proxy_ref/hash)` / `required_blobs[]` / `created_at`
  (serde default で Phase 0 manifest と後方互換)
- `stage_file()` API で staging/ へ書き、次回 save で commit
- 旧 API `save_project()` は no-op observer で同一経路

### 2.2 Load 拡張 (v3.1 §F.3)
- manifest 検証成功後、pool 全 asset の proxy / original の実在を検証し
  `LoadOutcome::media_issues()` として報告
- 欠損は「破損として開かない」ではなく **resolver 分岐**(プロジェクトは開く)
- manifest 不一致時の silent load なし(従来どおり UseProjectBak / EnterRecovery を明示)

### 2.3 autosave (v3 §8)
- `autosave/autosave-<seq>-r<rev>.json`(tmp→fsync→rename)、既定 10 世代ローテーション
- `latest_valid_autosave()` は parse + core validation を通る最新世代のみ返す(破損世代はスキップ)

### 2.4 セッションロック / クリーン終了マーカー
- `recovery/session.lock`(pid + opened_at)。`SessionGuard::close()` が clean shutdown
- close されずに残ったロックを次回 open が `PreviousUnclean` として検出 → recovery 提案へ

### 2.5 history.jsonl (行単位 CRC)
- 行形式: `crc32_hex<space>compact_json\n`(CRC-32/IEEE、依存追加なしの自前実装・既知ベクタ検証付き)
- record: `{entry_id, revision, actor(User/Ai{session_id}), label, command_kinds, timestamp}`
- `read_history_log`: CRC 不一致・parse 失敗・末尾の途切れ行で **その行以降を無効化**
- `repair_history_log`: 有効 prefix へ物理切り詰め
- 監査ログであり復旧必須経路にしない、の位置づけは不変

### 2.6 遅延 GC (v3.1 §F.3)
- save 時に retired ref を台帳へ追記
- `run_gc(grace, now)`: 猶予期間内は保持 / **current manifest または autosave 世代が参照する ref は削除対象外** / 復活した ref は台帳から除去

## 3. float-media: proxy 完成 + peak pyramid

### 3.1 import 所有モード (v3 §10.1)
- `import_wav_with_ownership(CopyOriginal | ReferenceOriginal)`
- ReferenceOriginal: original は外部参照のまま `ExternalOriginalWithProxy` で登録

### 3.2 検証と missing file resolver (v3 §10.2)
- `verify_media_asset / verify_pool`: 存在検証 + BLAKE3 hash 再検証(opt-in)
- `resolve_missing_original`:
  - `Relink{path}`: 候補ファイルを read→BLAKE3 比較。**不一致は RelinkHashMismatch で拒否**
  - `ContinueWithProxy` / `SilencePlaceholder`: `ProxyOnlyRecovered` へ遷移
  - 返り値は純粋な `SetMediaStorage` コマンド(適用は CommandBus 経由)
- `load_playback_buffer`: proxy 欠損時も無音プレースホルダでタイムラインを再生可能に保つ

### 3.3 peak pyramid (cache/peaks/)
- `PeakPyramid`: base 256 frames/bin の min/max を倍々に縮小する複数レベル(チャンネル別)
- `.fpk` 形式で `cache/peaks/<hash>-<sr>.fpk` に保存/読込。**壊れた cache は None(再生成)**
- 表示エンベロープがブルートフォース min/max を必ず包含することをテストで保証

## 4. float-engine

- `EngineService` が media ごとに pyramid を構築(`new` / import / register 時)
- `query_peaks`: frames/bin ≥ base のとき pyramid から応答、ズームイン時は従来の raw decimation
- `autosave_project` を Service/ServiceThread に追加(Service スレッド上で実行)
- `enable_history_log(dir)`: **commit 一点 (apply_batch 成功直後)** で history.jsonl に追記。
  UI / AI(MCP bridge) / import の全経路が同一地点を通るため取りこぼしがない
- graph swap ストレステスト (v3.1 §J): RT スレッドが process し続ける中で 1,000 回 publish →
  `graphs_retired == graph_swaps + 1`、drop audit により「ちょうど1回」の回収を assert
- fade / clip gain の RT 出力テスト追加: Linear fade-in + EqualPower fade-out + −6 dB を
  sample 単位で期待値照合(`clip_gain_and_fades_shape_rt_output`)

## 5. desktop (Tauri / React)

### Rust 側
- 起動: `SessionGuard::acquire` → unclean 検出時、**最新 autosave が保存 revision より新しい場合のみ**
  未保存操作一覧(history.jsonl の未反映 entry)付きでネイティブダイアログ提案 →
  受諾で autosave を full save transaction により current 化してから通常 load
- 終了: `RunEvent::Exit` で `SessionGuard::close()`(クラッシュ時のみロックが残る)
- autosave タイマー: 2 分周期、revision が進んだ時のみ書き込み(10 世代)
- project open: proxy 欠損があっても無音フォールバックで開く + history.jsonl 修復
- 新 IPC: `resolve_missing_media` / `relink_missing_media`(ネイティブファイルダイアログ → hash 検証 relink)
  - permissions / capabilities / capability_lint に明示登録(deny-by-default 維持)
- `DesktopStateView` 拡張: `tempo_bpm` / `media_issues[]`

### React 側
- **Media issues バナー**: original/proxy 欠損を表示し「Relink…」「Continue with proxy」を提供
- **Clip inspector**(選択 clip): clip gain スライダー、fade in/out (ms) + curve (Linear/EqualPower)
  → `set_clip_gain` / `set_fade` コマンド発行(0 ms で fade 解除)
- **Tempo 入力**: transport バーに BPM 入力(Enter で `set_tempo`)
- simple mixer: Phase 0 のトラックカード(gain/pan/mute/solo)を踏襲し、clip 側の gain/fade を追加

## 6. Phase 1 受け入れ条件マトリクス

詳細: `docs/reports/phase1_acceptance_matrix.md`

| 条件 | 状態 |
|---|---|
| proxy が project asset (storage_mode 実装) | 達成 |
| external original 欠損時、proxy で再生継続 (ProxyOnlyRecovered) | 達成 |
| autosave→強制終了→recovery 実テスト | 達成 |
| media hash + missing file resolver | 達成 |
| audio backend §5.1 mac/Win | 部分達成 (mac 済 / Win 実機未検証) |
| crash point matrix full (v3.2 §4) | 達成 |
| manifest 参照整合性チェック (v3.1 §J) | 達成 |
| proxy 欠損復旧分岐テスト (v3.1 §J) | 達成 |
| graph swap ストレステスト (v3.1 §J) | 達成 |
| clip extent/fade/source range save/load roundtrip (v3.3 §1.4) | 達成 (persistence proptest) |
| history.jsonl 行単位 CRC・破損行以降切捨て | 達成 |

## 7. 実行コマンドと結果要約

- `cargo test --workspace`: 全35スイート PASS(新規テスト含む)
  - 新規: `phase1_persistence`(crash matrix / autosave→kill→recovery / history CRC / staging+manifest / GC / rotation)
  - 新規: `phase1_media`(ProxyOnlyRecovered 再生継続 / relink hash 検証 / silence placeholder / pyramid roundtrip)
  - 新規: `graph_swap_stress`、`clip_gain_and_fades_shape_rt_output`
  - 新規: `set_tempo_moves_musical_clips...` / `set_media_storage_transitions...`
- `cargo clippy --workspace --all-targets`: warning 0
- `apps/desktop`: `npm test` PASS / `npx tsc --noEmit` PASS / `npm run build` PASS

## 8. 手動確認が必要な項目

1. 実機での autosave→強制終了(kill -9)→再起動→recovery ダイアログ→復元の一連動作
2. Media issues バナーからの Relink… / Continue with proxy 実操作
3. Clip inspector の fade/gain が再生音に反映されること(試聴)
4. Tempo 入力で Musical 配置 clip が移動すること
5. Windows での audio backend §5.1(デバイス SR 交渉・xrun)
6. E2E (WDIO): Phase 0 から継続の既知未達(plugin 導入は別タスク)

## 9. 変更ファイル一覧(主要)

- `crates/float-core/src/{command,project,clip?}.rs`(SetTempo/SetMediaStorage、setter 追加)
- `crates/float-core/tests/command_bus_properties.rs`
- `crates/float-persist/src/{lib,autosave,gc,history_log,session}.rs`
- `crates/float-persist/tests/phase1_persistence.rs`(新規)
- `crates/float-media/src/{lib,peaks,verify}.rs`
- `crates/float-media/tests/phase1_media.rs`(新規)
- `crates/float-engine/src/service.rs`
- `crates/float-engine/tests/{graph_swap_stress.rs(新規),playback_phase0.rs}`
- `crates/float-tools/src/project.rs` / `tests/{tool_api,mcp_stdio}.rs`
- `apps/desktop/src-tauri/src/{lib,facade,commands}.rs`、`permissions/`、`capabilities/`、`tests/capability_lint.rs`
- `apps/desktop/src/{App.tsx,types.ts,styles.css}`
