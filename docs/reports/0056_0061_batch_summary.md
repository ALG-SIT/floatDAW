# Float DAW 実装まとめ — 多言語化・楽器/FX拡充・UX・エンジン監査バッチ (0056〜0061)

作成日: 2026-07-13 / 作成者: Claude (開発パートナー、自律実行)

## 1. 背景

maluyuu の指示(外出中の長時間自律実装)により、以下5テーマ+全体監査を1バッチで実施した。
(1) i18n 完全化+韓国語/ドイツ語 (2) UX改善 (3) オーディオ編集の不足機能
(4) インストゥルメントトラック拡充 (5) オーディオエフェクト拡充 (6) 既存実装の全体点検と修正。

## 2. タスクと担当

| タスク | 内容 | 実装 | コミット |
|---|---|---|---|
| 0056 | i18n完全化+ko/de(247キー×4ロケール) | Antigravity | 611fc7d |
| 0057 | ピッチシフト/コンソリデート/クリップループ | Codex (effort=high) | 4811419 |
| 0058 | 内蔵ポリシンセ float.synth | Codex (effort=high) | bf150c2 |
| 0059 | 内蔵FX 6種+Add Effectブラウザ | Codex (effort=high) | 1a0e657 |
| 0060 | UXバッチ(ショートカット/スナップ/ナビ/トラック操作) | Antigravity | feffaab |
| 0061 | エンジン監査修正(Claude がレビューで発見→Codex 実装) | Claude+Codex | da68079 |

0060(フロントエンド)と 0061(エンジン)はファイル領域が素であることを確認の上、並行実行した。

## 3. 実装された機能

### 0056: i18n
- 全UI文言の t() 化完了(Timeline コンテキストメニュー、PianoRoll、確認ダイアログ、
  Device Chain、ブラウザペイン等)。辞書 67→247 キー。
- ko.ts / de.ts 新規(型レベルでキー一致強制)。設定UI・バックエンド LANG 判定も4言語対応。
- Command バッチラベルは翻訳しない設計判断を維持(undo履歴・自己訓練データの共通言語)。

### 0057: オーディオ編集第2弾
- SetClipPitch(±24st、32-tap Hann windowed-sinc リサンプル→WSOLA。stretch と直交)
- コンソリデート(クリップ状態焼き込みオフラインレンダー→CAS登録→単一undoバッチ)
- SetClipLoop(ソース長 modulo のRT読み、ループ境界の波形繰り返し描画、右端トリム拡張)
- MCP command schema v6。RT コールバックは事前計算バッファ読みのみ(alloc 0 検証済)。

### 0058: 内蔵インストゥルメント
- float.synth: 16ボイス(最古スチール)、sine/tri/saw/square(polyBLEP)、指数ADSR、
  SVF LPF(cutoff/res/env amount)、velocity感度、デノーマル対策。
- ハードコードサイン波を置換(synth未挿入トラックはフォールバックで後方互換)。
- 新規MIDIトラックにデフォルト挿入。専用Device Chain UI+プリセット5種。
- 途中再生開始時はノートを発音しない仕様(ノートチェイスは将来課題)。

### 0059: 内蔵FX 6種
- StereoDelay(テンポ同期12段階・再生中のテンポチェンジ追従・ping-pong・ループ内damping)
- Reverb(Freeverb系 comb8+allpass4、predelay/size/damp/width、mix=0で完全dry)
- Limiter(1〜10ms lookahead、真ピーク寄り検出、レイテンシをPDCへ正確に報告)
- Saturator(tanh、2x oversampling)、Chorus(2-3voice)、NoiseGate(ヒステリシス付き)
- 全FX: パラメータのサンプル単位平滑化(クリックレス)、alloc 0、デノーマルフラッシュ、
  インパルス応答等の定量DSPテスト付き。
- UI: Add Effect ブラウザ(説明付き)、削除・並べ替え(ReplacePluginChain)。

### 0060: UX
- グローバルショートカット(Space/R/Cmd+Z/Cmd+S/Delete/Cmd+D/Cmd+E/M/L/±/0/Shift+F、
  ?で一覧オーバーレイ。IME・入力フィールド対応)
- テンポマップ対応グリッドスナップ(小節〜1/32・三連、Altで一時無効)
- Zoom to fit、プレイヘッド追従、指数ピンチズーム
- トラック色パレット、DnD並べ替え、インラインリネーム、confirm の i18n 統一

### 0061: エンジン監査修正(オーディオの正しさに関わる重要修正)
Claude のコードレビューで発見した問題を Codex が修正:
1. **センドのソーストラック二重レンダリング**(ステートフルFXの状態が1サンプルに2回
   進み音が壊れる+CPU倍)→ ポストフェーダー値をスクラッチに1回だけ書き再利用。
2. **Busのエフェクトチェーン素通り** → センド合算→Bus processors→mix の正順に修正。
3. **Masterトラック完全無視**(マスターフェーダーが飾りだった)→ Master チェーン+
   gain/pan/mute+メーターを最終段に適用。旧プロジェクトはビット一致の回帰テスト付き。
4. 旧 builtin EQ/Compressor のデノーマル対策追加。

## 4. 検証ステータス (main HEAD = da68079)

- `cargo build` / `cargo clippy --workspace -- -D warnings` / `cargo fmt --check`: PASS
- `cargo test`: 全緑(0061 の回帰テスト含む)
- `apps/desktop`: `npx tsc -b` / `npm run build` PASS、`npx vitest run` 14ファイル57テスト全緑
- 各タスク詳細は docs/reports/0056〜0061 の各レポート参照

## 5. 既知の残課題(将来タスク候補)

- MIDI クリップのコンソリデートとループ(0057 はオーディオのみ)
- ノートチェイス(途中再生開始時の発音)、シンセのピッチベンド/モジュレーション
- Bus→Bus 多段ルーティング(トポロジカルソート+循環検出が必要)
- Limiter のGRメーター等の視覚フィードバック
- ループ録音・パンチイン/アウト・コンピング(0054 からの継続課題)
- 長尺素材の pitch/stretch 事前計算の進捗表示・キャンセル・バックグラウンド化
- 言語のOSロケール判定の二重系統一(0055 からの継続)
- float-dsp と float-plugin の EQ/Comp 実装二重管理の統合(係数計算の共有)
- リバースクリップのフェードが素材側に追従する現仕様の是非(タイムライン固定が一般的)

## 6. maluyuu 手動確認チェックリスト(実機)

1. 設定→言語で 한국어 / Deutsch に切替、全画面の表示確認
2. MIDIトラック新規作成→float.synth で演奏、プリセット切替、ADSR/フィルタ操作
3. Device Chain→Add Effect で delay/reverb/limiter を挿し聴感確認(特にテンポ同期delay)
4. センド→Bus(リバーブ)構成で 0061 修正後の音を確認(以前と音が変わっている可能性:
   以前はセンド時にFX状態が壊れていたため、修正後の方が正しい)
5. マスターフェーダーが効くようになったことを確認
6. クリップのピッチシフト(±12st)、コンソリデート、ループ伸長の動作確認
7. ショートカット(?キーで一覧)とスナップの使用感確認
