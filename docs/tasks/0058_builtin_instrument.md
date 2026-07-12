# 0058: 内蔵インストゥルメント(ポリシンセ)とインストゥルメントトラック拡充

## 背景
現在 MIDI トラックの発音は `graph.rs` の `CompiledMidiNote::render_sample` にハードコードされた
サイン波(固定 64 サンプル AR 包絡)のみ。本タスクで本格的な内蔵ポリシンセ "float.synth" を
実装し、MIDI トラックを実用的なインストゥルメントトラックにする。

## 要件

### 1. float-dsp: ポリフォニックシンセ実装
- 16 ボイス、ボイススチール(最古ノート優先)。
- オシレータ: sine / triangle / saw / square(saw/square は polyBLEP でエイリアス低減)。
- ADSR 包絡(attack/decay/sustain/release、指数カーブ推奨)。
- フィルタ: SVF ローパス(cutoff 20Hz〜20kHz 対数、resonance、envelope amount)。
- velocity → 音量感度(sens パラメータ)、master gain。
- 全パラメータは既存 ParameterMetadata 形式で公開し、SetEffectParam / オートメーション対応。
- RT 安全: process 内 alloc 禁止、デノーマル対策(flush-to-zero か DC オフセット注入)。
- ノートイベントはサンプル正確(ブロック内オフセット付き note on/off)で受け取る設計にする。

### 2. float-engine: グラフ統合
- インストゥルメントは builtin プロセッサ(ThreeBandEq/Compressor と同じ経路)として
  plugin_id "float.synth" で InsertEffect により MIDI トラックへ挿入可能にする。
- MIDI トラックに float.synth が挿入されている場合、CompiledMidiNote 群を
  ノートイベントとしてシンセに供給し、従来のハードコードサイン波は発音しない。
  未挿入トラックは従来サイン波でフォールバック(後方互換)。
- 新規 MIDI トラック作成時に float.synth をデフォルト挿入する(UI 側バッチで良い)。
- 再生開始位置がノート途中の場合の挙動(鳴らす/鳴らさない)を決めて報告書に明記。
- 録音済み・既存プロジェクトの後方互換(persist)を維持。

### 3. UI(apps/desktop)
- Device Chain タブ: float.synth のパラメータ編集 UI(オシレータ波形セレクタ、ADSR、
  フィルタ cutoff/res/env、velocity sens、gain)。既存の effect-param-grid を拡張してよいが、
  シンセは専用レイアウト(波形選択はボタン群)を推奨。
- ファクトリープリセット 4〜6 個(Lead / Bass / Pad / Pluck 等)をフロント側定義で用意し、
  ワンクリックで全パラメータ適用(単一 Command バッチ、undo 可)。
- MIDI トラック新規作成フローに float.synth デフォルト挿入を組み込む。
- 文言は i18n(t())対応(en/ja/ko/de 全ロケールにキー追加)。

### 4. テスト
- ボイス割当/スチールの単体テスト。
- ADSR 遷移(attack 中の再トリガ等)テスト。
- レンダリング決定性(同一入力→同一出力)テスト。
- polyBLEP のエイリアス抑制は簡易スペクトル検証(ナイキスト近傍エネルギー比較)があると良い。
- 既存の録音 E2E・再生系テスト全緑維持。
- RT: assert_no_alloc 経路にシンセ処理を含めて検証。

## 検証(全て PASS させること)
- `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check && cargo test`
- `cd apps/desktop && npx tsc -b && npm run build && npx vitest run`

## 成果物
- コミットはしない(レビューは呼び出し側)。
- 作業結果まとめを `docs/reports/0058_builtin_instrument_report.md` に保存。
  内容: 設計判断(ボイス管理、ノート途中再生開始、フォールバック)、変更ファイル、検証結果、残課題。
