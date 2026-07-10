# 0043: UI大幅修正 — アレンジメント統合トラックヘッダ + ミキサービュー

## 背景と問題意識

現在の floatDAW (apps/desktop) は、DAWとしての操作系統が一般的なDAW (Logic Pro / Ableton Live / Cubase 等) とかけ離れている。

主な問題:

1. トラック操作 (Gain/Pan/Mute/Solo) がアレンジメントから切り離された下部の「Tracks」カード一覧にあり、タイムラインのレーンと視覚的に結びついていない。
2. タイムライン (Timeline.tsx) にトラックヘッダ列が無く、レーンが無名 (クリップ内ラベルのみ)。
3. 「Detail Deck / Device Chain / Piano Roll / Audio Editor / Automation / Mixer」タブは飾りで機能せず、Device Chain は静的なモックHTML (App.tsx の `device-rack` セクション) になっている。
4. Gain/Pan が素の `<input type="range">` で、dBテーパー・センタースナップ・ダブルクリックでデフォルト値復帰・Shiftで微調整などの標準操作が無い。
5. トラックの選択・リネームができない。
6. Space=再生/停止、Cmd+Z/Cmd+Shift+Z などの標準ショートカットが無い。
7. レベルメーターが無い。

## 参考にしたOSSの設計パターン (調査済み・要点のみ)

- **openDAW**: タイムライン左に固定幅トラックヘッダ列 (名前 + Volノブ + Panノブ + M/S + 録音アーム + 水平ピークメーター)。ミキサーは縦型ChannelStrip (アイコン / AuxSend / Panノブ(センタースナップ) / dBフェーダー / ピークメーター / M/S / ダブルクリックリネーム / 出力ルーティング)。フェーダーは -12/-9/-6/-3 dB にスナップ点、目盛りは +6〜-96 dB の非線形配置。値表示はツールチップ+テキスト入力対応。
- **zrythm**: トラックレーンとチャンネルストリップが同一モデルを共有。fader は非線形 amp マッピング、pan law の概念を持つ。
- **waveform-playlist**: 各波形レーンの左に最小構成のコントロールパネル (Mute/Solo/Vol/Pan) を置くシンプルなパターン。

## ゴール

「一般的なDAWと同じ場所に、同じ操作系がある」状態にする。v1では以下を実装する。

## スコープ

### Phase A: バックエンド拡張 (Rust)

1. **`rename_track` コマンド追加**
   - `Command::RenameTrack { track, name }` を既存のコマンド/StructuredDiff/undo-redo 体系に沿って追加。
   - ドキュメント化された diff (before/after に旧名/新名) を出し、履歴・ドラフト機構と整合させる。
   - apps/desktop/src/types.ts の `Command` union にも `rename_track` を追加。
2. **トラックレベルメーター**
   - オーディオコールバック側で各トラックのポストフェーダー・ピーク値 (L/R、リニアamp) をatomicに蓄積し、UIへ供給する。
   - 供給方法はエンジン実装に合わせて判断してよい。推奨: 既存の `subscribe_events` イベントストリームに `{ type: "meter", levels: { [track_id]: [peak_l, peak_r] } }` を追加し、再生中のみ約30Hzで emit + 減衰。イベント化が困難な場合は `query_track_meters` ポーリングコマンドでも可 (UI側は rAF でポーリング)。
   - RTスレッドをブロックしない実装 (atomic / triple buffer 等)。既存の rt-memory 方針 (docs/rt-memory-fallback.md) に従う。
   - メーターが取得できない環境ではUIが無表示にグレースフルデグレードすること。

### Phase B: フロントエンド大改修 (apps/desktop/src)

#### B-1. レイアウト再構成

- App.tsx の縦積み構造を再構成する:
  - 上段: 既存ヘッダ + トランスポートバー (現状維持でよい)
  - 中段: **Arrangement** = 左に固定幅トラックヘッダ列 (約200px) + 右にタイムラインキャンバス。1つの縦スクロールコンテナで両者を同期スクロール。ルーラー行 (RULER_HEIGHT_PX) の左は空白またはスナップ設定。
  - 下段: **ボトムドック** (タブ切替が実際に機能する): `Mixer` / `Device Chain` / `Piano Roll` / `Clip`。既存の ClipInspector・PianoRoll は対応するタブに収容。静的モックの `device-rack` セクションと旧「Tracks」カード一覧セクションは**削除**。
- Timeline.tsx のキャンバス内部座標系は変えなくてよい (ヘッダ列はキャンバスの外に置く)。トラック数が多い場合の縦スクロールに対応 (ヘッダとレーンが常に一致すること)。

#### B-2. 共通コントロールコンポーネント (新規)

- `components/Fader.tsx` — 縦型dBフェーダー:
  - レンジ: -∞(-90dB床)〜+6dB。0dBがトラベルの約75〜80%に来る非線形テーパー (unit⇄dB マッピングは `components/dbMapping.ts` に分離し単体テストを書く)。
  - 0 / -3 / -6 / -9 / -12 dB にスナップ (ドラッグ中、閾値内で吸着)。
  - ダブルクリックで 0dB、Shift+ドラッグで微調整、ホイール対応。
  - dB目盛り表示 (+6, 0, -6, -12, -24, -48 程度で十分)。
  - 数値をクリックするとテキスト入力で直接dB指定可。
- `components/Knob.tsx` — 回転ノブ (Pan用途とヘッダ用小型Gain用途):
  - 縦ドラッグで相対変化、Shiftで微調整、ダブルクリックでデフォルト値、ホイール対応。
  - Pan: -1〜+1、中央スナップ、表示は "C" / "L50" / "R50" 形式。
- `components/PeakMeter.tsx` — 縦型 (ミキサー用) と水平型 (ヘッダ用):
  - dB表示 (-60〜0)、ピークホールド、0dB超えでクリップインジケータ(赤、クリックでリセット)。meterイベントが無い場合は非表示。

#### B-3. トラックヘッダ (`components/TrackHeader.tsx`)

各レーン (高さ LANE_HEIGHT_PX=80 に一致) に:

- トラック名 (ダブルクリックでインライン編集 → `rename_track`)、トラック種別 (audio/midi/bus/master) アイコンまたはラベル。
- トラックカラー: パレットからインデックスで決定的に割当 (フロントのみ)。ヘッダ左端の色帯 + Timelineクリップ描画にも同色を反映 (WebGL2Renderer/リージョンDOMの色に track index から同じパレットを適用)。
- 小型Gainノブ + Panノブ (既存の pointer-up で `set_track_param` を commit するパターン=pendingMix/commitMix を踏襲。undo履歴の粒度を守る)。
- M / S トグルボタン (現行実装を移植)。
- 水平ピークメーター (Phase Aのmeterデータ)。
- クリックでトラック選択 (選択状態を新設: ハイライト + Device Chain タブや Mixer の対象と連動)。
- 削除は右クリックコンテキストメニューまたは「…」メニューから (既存の confirm_destructive 経由)。
- ヘッダ列最下部に「+ Audio Track」「+ MIDI Track」ボタン (既存Add Track/Add MIDIの移設)。

#### B-4. Mixer タブ

- トラックごとの縦型チャンネルストリップを横並び: 上から [トラック名(ダブルクリックリネーム)] [Panノブ] [Fader + PeakMeter 並置] [dB数値表示] [M / S]。
- master/bus トラックが存在する場合は右端に固定配置。
- 選択トラックと連動 (ストリップクリックで選択)。

#### B-5. Device Chain タブ

- 静的モックを削除し、**選択中トラック**の `track.effects` を実データでレンダリング (既存のエフェクトparam UI・PluginHealthIndicator・enable/bypass・retry を移植)。
- トラック未選択時は「トラックを選択してください」の空状態。

#### B-6. キーボードショートカット

- Space: 再生/停止 (transport_control。input/textarea フォーカス時は無効)。
- Cmd+Z / Cmd+Shift+Z: undo / redo。
- 既存の S (スプリット) / Delete は維持。

#### B-7. テスト

- `dbMapping.ts` の単体テスト (0dB位置、往復変換、境界)。
- App.test.tsx を新レイアウトに追従させ、既存テスト (vitest) を全て green に。
- e2e/golden_path.spec.ts が壊れる場合は新UIに追従させる。

## スコープ外 (次フェーズ)

- トラックの並べ替え (move_track バックエンドコマンドが必要)
- センド/ルーティングUI、録音アーム
- オートメーションレーンの描画編集

## 制約

- `apply_batch` / undo / redo / draft のコマンドフローを壊さない。ミックス操作の commit は pointer-up 時 (ドラッグ中に履歴を汚さない)。
- 既存の WebGL2 タイムライン描画・ピーク取得 (query_peaks) の仕組みは維持。
- Rust側は cargo fmt / clippy / 既存テストを通すこと。フロントは tsc + vitest を通すこと。

## 完了時の作業

- `cargo check` / 関連crateのテスト / `npm run build` (apps/desktop) / vitest を実行し結果を記録。
- 作業結果 (実装内容、設計判断、既知の制限、テスト結果) を **docs/reports/0043_ui_overhaul_report.md** にまとめて保存すること。
