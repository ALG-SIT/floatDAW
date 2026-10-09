# Float DAW Phase 6 計画 — 「毎日使えるDAW」への実用化バッチ (2026-07-14)

前提: [2026年7月14日のギャップ分析](float_daw_gap_analysis_2026_07.md)

## 目的

ギャップ分析で特定した「Commandに語彙があるのにUIが無い」「全DAW標準なのに欠けている」
機能を解消し、人間側の編集道具をAI側の語彙と同水準に引き上げる。

## ロードマップ全体像

- Phase 6 (本バッチ): オートメーションUI / ピアノロール刷新 / サイクル再生+ノートチェイス /
  ルーティング一般化 (Bus→Bus, pre/post send)
- Phase 6.5 (次バッチ候補): ループ録音+パンチ+コンピング、ピッチベンド/CC、
  クロスフェード、拍子記号編集、GR/LUFSメーター、D&Dインポート+ブラウザ試聴
- Phase 7: App.tsx分割リファクタ、EQ/Comp実装統合、グループトラック/VCA、
  サイドチェイン、エディタレイアウト可変化
- Phase 8: AI実モデル統合 (stem separation実モデル、audio-to-MIDI、CLAP embedding)、
  アレンジャートラック、グルーヴテンプレート

## Phase 6 タスク

### 0062 オートメーションレーンUI
- トラック展開式オートメーションレーン (volume/pan/effectパラメータ選択)
- ポイントの追加/ドラッグ/削除、カーブ形状 (SetAutomationCurve)、Clear
- 既存 Command (AddAutomationPoint/SetAutomationCurve/ClearAutomation) のみ使用。
  コア/エンジンの変更は原則不可 (読み取りAPI追加のみ許可)
- 受け入れ: レーンでの編集がエンジン再生に反映され、undo/redoが機能し、
  vitest、tsc、cargoの検証にすべて成功する

### 0063 ピアノロール刷新
- 専用 PianoRoll.tsx へ抽出。キーボード列、ドラッグ作成/移動/リサイズ、
  ラバーバンド選択、velocityレーン、スナップ (既存tempo-map snap連携)、
  ズーム、Delete/Cmd+D等ショートカット
- 既存 Command (Add/Delete/Move/ResizeNotes/SetNoteVelocity/Quantize等) のみ使用
- Timeline.tsx は変更禁止 (0062と並行のため)
- 受け入れ: マウスだけで一連のMIDI編集を完結でき、全テストに成功する

### 0064 サイクル再生とノートチェイス
- ループ範囲 (プロジェクト保存)、トランスポートのサイクルon/off、
  ルーラーのループブレースUI (0062マージ後)、サンプル精度のループ折返し
- ノートチェイス: 途中再生開始時に鳴っているべきノートを発音
- 受け入れ: ループ折返しでクリックノイズがなく（デクリック）、回帰テストを備える

### 0065 ルーティングの一般化
- Bus→Bus センド (トポロジカルソート+循環検出、循環はRoutingViolation)
- センド pre/post fader 選択 (schema migration + UI)
- 受け入れ: 多段バス構成の音声パス試験と循環拒否試験に成功する

## 今バッチで対象外 (見送り理由)

- ピッチベンド/CC: シンセ・スキーマ・ピアノロール全層に跨るため0063安定後
- App.tsx分割: UI大規模変更 (0062/0063) と競合するためPhase 7冒頭
- AI実モデル統合: 土台優先の方針 (ギャップ分析 §5)
