# 0053: テンポマップとタイムストレッチ

担当: Codex。**思い込み実装禁止。RT 安全性・時間変換の正確性が本タスクの核であり、
受け入れゲートは「テンポチェンジを跨ぐ musical-time クリップ再生とストレッチ再生の
サンプル正確性がテストで固定されていること」。**

## 背景

現状は単一テンポ(SetTempo)+単一拍子のみ。zrythm はテンポマップ+タイムワープを持ち、
openDAW もストレッチを持つ。また clip.rs には StretchMode が定義済みだが engine は
`stretch != StretchMode::None` を実装していない(graph.rs 参照)。モデルと実装の乖離を解消する。

## スコープ

### A. テンポマップ
- Project にテンポマップ(位置付きテンポチェンジのリスト、当面はステップ変化のみ・ランプは将来)を導入。
- 既存 `SetTempo` は「位置0のテンポ変更」として互換維持しつつ、
  `AddTempoChange { id, position, bpm }` / `MoveTempoChange` / `SetTempoChangeBpm` / `DeleteTempoChange`
  を Command に追加(diff/inverse/undo/MCPスキーマ含む、0051 と同じ流儀)。
- timing.rs の musical↔sample 変換をテンポマップ対応の区分線形変換に書き換える。
  **全変換の単調性・往復一致(roundtrip)を property test で固定。**
- musical-time 配置クリップ・オートメーション・ループ範囲・メトロノーム(0052)が
  テンポチェンジを正しく跨ぐこと。
- persist スキーマ変更+旧プロジェクト読込互換(単一テンポ → 位置0のみのマップ)。
- UI: タイムラインルーラーにテンポチェンジ表示+追加/編集/削除、拍グリッドの再計算。

### B. タイムストレッチ
- StretchMode に基づくオーディオクリップの非破壊タイムストレッチを実装する。
- アルゴリズム: 依存追加を避けるため、まず自前実装の高品質 WSOLA を float-dsp に実装
  (RT 中の割り当て禁止。解析・合成バッファはグラフ構築時に確保)。
  外部クレート(例: signalsmith-stretch 系)を使う場合は ADR に選定理由を記録し、
  ライセンス・ビルド互換(macOS/Windows)を確認すること。
- musical timebase のクリップがテンポに追従して伸縮する(Warp相当)経路と、
  明示的な stretch factor 指定の両方をサポート。
- `SetClipStretch { clip_id, mode, factor }` Command を追加。
- オフラインとRT(ワーカープール有効)の両経路で動作。RT では品質を落とした
  低遅延パス(粒度固定 WSOLA)でよいが、オフライン書き出し(0052)では高品質パスを使う。

## 受け入れ条件(ゲート)

- テンポマップ変換の property test(単調性・roundtrip・チェンジ境界のサンプル正確性)。
- テンポチェンジを跨ぐ musical クリップの発音開始サンプルが解析解と一致するテスト。
- ストレッチ: 正弦波クリップを 0.5x/2.0x したときの長さとピッチ不変性(周波数解析で許容誤差内)テスト。
- RT 経路: ワーカープール有効でテンポチェンジ+ストレッチクリップ再生がアンダーラン閾値内(既存の
  コールバックタイミング計測流儀で確認)。RT 割り当てゼロ。
- 旧プロジェクト読込互換テスト。
- undo/redo が新Command全種で完全復元。

## 検証(全部実行し、結果をレポートに記載)

- `cargo build` / `cargo clippy -- -D warnings` / `cargo fmt --check` / `cargo test`
- `apps/desktop`: `npx tsc -b` / `npm run build` / `npx vitest run`

## レポート

`docs/reports/0053_tempo_map_and_time_stretch_report.md` に実装差分・アルゴリズム選定理由・
計測値(ストレッチ品質・RT負荷)・設計判断・未解決事項をまとめること。
