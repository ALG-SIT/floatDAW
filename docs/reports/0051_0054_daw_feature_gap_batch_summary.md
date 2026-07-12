# Float DAW 実装まとめ — DAWギャップ解消バッチ (0051〜0054)

作成日: 2026-07-12 / 作成者: Claude (開発パートナー)

## 1. 背景と経緯

zrythm / openDAW / web-synth / AudioMass / waveform-playlist の5実装と Float DAW を比較調査し、
「DAWとして足りない機能」を4テーマに整理して1バッチで実装した。
スコープは maluyuu が全項目を選択(編集言語拡充・書き出し+メトロノーム・テンポマップ+ストレッチ・録音)。

## 2. タスク経緯と担当

| タスク | 内容 | 実装 | 検証・クローズ |
|---|---|---|---|
| 0051 | 編集言語拡充(12 Command) | Antigravity | Codex (0051b closeout) + Claude |
| 0052 | WAV書き出し(mixdown/stem)+メトロノーム | Antigravity | Claude (capability_lint 修正1件) |
| 0053 | テンポマップ+タイムストレッチ(WSOLA) | Codex (effort=high) | Claude |
| 0054 | 録音(オーディオ/MIDI入力キャプチャ) | Codex (effort=high) | Claude |

コミット: 994b9ec(ベースライン+タスク定義)→ bd5572b (0051) → bdaabc7 (0052) → 7fd8b8b (0053) → ea0a096 (0054)

## 3. 実装された機能

### 0051: 編集言語拡充
- 新Command 12種: DuplicateClip / SetClipMuted / SetClipColor / SetClipReversed、
  AddMarker / MoveMarker / RenameMarker / DeleteMarker、
  QuantizeNotes / TransposeNotes / HumanizeNotes(seed決定性) / LegatoNotes
- 全て diff/inverse/undo/persist後方互換/MCP公開スキーマ/UI(右クリックメニュー・マーカーレーン・PianoRollボタン・Normalize)まで貫通

### 0052: オーディオ書き出し+メトロノーム
- ミックスダウン/ステムWAV書き出し(44.1k/16bit TPDFディザ・48k/24bit、範囲選択、進捗イベント、書き出しダイアログ)
- RT安全メトロノーム(事前生成クリックバッファ、assert_no_alloc検証、書き出しには含めない)
- 書き出し・メトロノームは Command/undo に乗せない整理(一時状態)。書き出し実行は履歴ログに記録

### 0053: テンポマップ+タイムストレッチ
- TempoMap(安定ID付きテンポチェンジ、区分線形変換)。新Command 4種(Add/Move/SetBpm/Delete TempoChange)
- project schema v2 / command schema v5 に更新。旧形式は位置0マップへ自動移行
- 自前WSOLA (float-dsp): Realtime(512grain)/High(2048grain)、SetClipStretch Command、
  Rate指定と FitMusicalLength(テンポ追従)両対応。RT callback は事前生成バッファ読みのみ
- property test 512ケース×3種(単調性・roundtrip)、境界サンプル正確性の解析解照合、
  0.5x/2.0x ピッチ不変(440Hz誤差0Hz)

### 0054: 録音
- オーディオ: cpal入力(デバイス列挙・全フォーマットf32変換)→ rtrb ring → 専用writerスレッド → 
  一時WAV → BLAKE3 CAS登録 → `AddMediaAsset + AddClip` 単一バッチ確定(undo可能)
- MIDI: midir 0.11(ADR: docs/adr/0054-midi-input.md)→ 固定サイズイベントring → 
  note pairing・tempo-map tick変換 → `AddClip`(notes入り)バッチ確定
- カウントイン(0/1/2小節、メトロノーム連動、入力prefixをサンプル正確に破棄)
- アーム・入力選択・録音ボタン・カウントイン設定・入力レベル/受信ノートのライブ表示 UI
- アーム等は一時状態として Command/履歴に乗せない。InputOverflow はイベント+atomicカウンタで通知
- モックE2E 5本(NullBackend合成入力): 配置サンプル正確性・履歴・undo・MIDI tick照合

## 4. 検証ステータス (main HEAD = ea0a096)

- `cargo build` / `cargo clippy --workspace -- -D warnings` / `cargo fmt --check`: PASS
- `cargo test`: 65 スイート全緑 (TEST_EXIT=0)
- `apps/desktop`: `npx tsc -b` / `npm run build` PASS、`npx vitest run` 11ファイル39テスト全緑
- 各タスクの詳細は docs/reports/0051〜0054 の各レポート参照

## 5. 既知の暫定措置・残課題

- 0052: 書き出し中は再生停止する方針(並行再生は将来課題)
- 0053: テンポチェンジはステップ変化のみ(ランプは将来)。拍子マップは未対応(単一拍子のまま)
- 0054: ループ録音・パンチイン/アウト・コンピングは未実装(将来タスク候補)
- 比較調査で確認済みだが今回スコープ外: フォルダ/グループトラック、シーン(クリップランチャー)、
  モジュレータ、サイドチェインルーティング、PDC(プラグイン遅延補償)の体系的検証、クロスフェード

## 6. maluyuu 手動確認チェックリスト(実機)

1. 録音: 実マイクで Audio トラックにアーム→カウントイン付き録音→波形確認→undo
2. 録音: 実MIDIキーボードで Midi トラックに録音→PianoRoll でノート確認
3. 書き出し: 実プロジェクトで mixdown / stems を書き出し、他DAW(Logic)で開いて確認
4. メトロノーム: 再生中のクリック聴感確認、テンポチェンジ跨ぎの追従確認
5. ストレッチ: オーディオクリップの 0.5x/2.0x 聴感確認(アーティファクト許容判断)
6. UI: マーカーレーン操作、クリップ右クリック(duplicate/mute/color/reverse)、クオンタイズ系ボタン

## 7. 次フェーズ入口候補

- 拍子マップ+ランプテンポ / クロスフェード+コンピング / PDC検証 / クリップランチャー
- 録音トラジェクトリを refine journal(System B)へ接続し「録音→編集」も自己訓練データ化する検討
