# 0057: オーディオ編集ギャップ解消第2弾(ピッチシフト / コンソリデート / クリップループ)

## 背景
0044〜0053 で split/trim/fade/crossfade/gain/reverse/stretch(WSOLA)/tempo map まで実装済み。
残るオーディオ編集の主要ギャップとして以下3機能を実装する。

## 要件

### 1. クリップピッチシフト(SetClipPitch)
- 新 Command `SetClipPitch { clip, semitones: f64 }`(範囲 ±24.0、cents は小数で表現)。
- 実装方式: 既存 WSOLA(float-dsp)+リサンプリングによるオフライン事前計算。
  SetClipStretch の precompiled buffer 経路と同じ構造で、stretch と pitch の併用可
  (合成: 時間長は stretch のみに従い、ピッチのみ semitones 分シフト)。
- リサンプラは品質を考慮(最低でも線形補間、可能なら windowed-sinc)。理由を報告書に記す。
- RT コールバックは事前計算バッファの読み出しのみ(alloc/ロック禁止、assert_no_alloc 維持)。
- undo/inverse/diff/persist 後方互換/MCP 公開スキーマ/schema version 更新(必要なら)。
- UI: クリップ右クリックメニューまたはクリップインスペクタ(Clip タブ)に semitones 入力。

### 2. コンソリデート / バウンス・イン・プレース
- 選択した同一トラック上のオーディオクリップ群(または単一クリップ)を範囲オフライン
  レンダリングし、クリップ状態(gain/fade/stretch/pitch/reverse/mute)を焼き込んだ
  新規 WAV を生成 → 既存の CAS(BLAKE3)登録経路 → `AddMediaAsset + AddClip + DeleteClip×n`
  を単一 Command バッチで確定(undo 1回で完全復元)。
- トラックのエフェクト/ミックス(gain/pan)は焼き込まない(クリップ状態のみ)。
- 書き出しは既存の 0052 エクスポート系のオフラインレンダリング基盤を可能な限り再利用する。
- MIDI クリップは対象外(将来課題として報告書に明記)。
- UI: 右クリックメニュー「Consolidate」(複数選択時は範囲、単独時はそのクリップ)。

### 3. クリップループ(SetClipLoop)
- 新 Command `SetClipLoop { clip, looped: bool }`。クリップの extent をソース長より長く
  伸ばした場合にソースを繰り返し再生する(オーディオ/MIDI 両対応が理想、まずオーディオ必須)。
- RT: CompiledClip でソース長 modulo 読み出し。事前計算バッファ(stretch/pitch 済み)にも適用。
- TrimClip との整合: ループ有効時は右端トリムで extent をソース長超に伸ばせるようにする。
- 波形描画: ループ繰り返し部分も波形を繰り返して表示。ループ境界に薄い縦線を描く。
- undo/persist/MCP スキーマ貫通。

## 共通要件
- RT 安全性が最優先。オーディオコールバック内での alloc / ロック / ブロッキング禁止。
  既存の assert_no_alloc テスト・RT 検証パターンを踏襲し、新機能分のテストを追加する。
- 事前計算(pitch 等)は非 RT スレッドで行い、完成後にグラフスワップする既存パターンに従う。
- float-core のコマンド追加時は EXPECTED_COMMANDS(capability_lint)/ permissions toml /
  capabilities main.json の3点同期を忘れないこと(過去に事故あり)。
- property test / 境界テスト(ピッチ精度: 440Hz→semitones シフト後の周波数誤差検証、
  ループ境界のサンプル連続性、コンソリデートの roundtrip 波形一致)を追加。

## 検証(全て PASS させること)
- `cargo build && cargo clippy --workspace -- -D warnings && cargo fmt --check && cargo test`
- `cd apps/desktop && npx tsc -b && npm run build && npx vitest run`

## 成果物
- コミットはしない(レビューは呼び出し側)。
- 作業結果まとめを `docs/reports/0057_audio_editing_gap2_report.md` に保存。
  内容: 設計判断(特にリサンプラ品質・ループとstretchの合成順)、変更ファイル、検証結果、残課題。
