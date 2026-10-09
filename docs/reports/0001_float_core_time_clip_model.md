# Float Core 時間・クリップモデル実装レポート

- 日付: 2026-06-11
- 範囲: Phase 0 のワークスペース骨格と `float-core` の純粋なモデルロジック
- 設計の根拠:
  - `docs/float_daw_architecture_v3.md` §14
  - `docs/float_daw_architecture_v3_1_addendum.md` A.2-A.3
  - `docs/float_daw_v3_2_pre_implementation_fixes.md` §1
  - `docs/float_daw_v3_3_final_patch.md` §1-§3

## 実装した構成

```text
Cargo.toml
rustfmt.toml
clippy.toml
.github/workflows/ci.yml
crates/
  float-core/
    src/lib.rs
    src/time.rs
    src/clip.rs
    tests/time_clip_properties.rs
  float-engine/   # placeholder lib
  float-plugin/   # placeholder lib
  float-dsp/      # placeholder lib
  float-media/    # placeholder lib
  float-persist/  # placeholder lib
  float-tools/    # placeholder lib
  float-ffi/      # placeholder lib
docs/
  adr/0000-template.md
  reports/0001_float_core_time_clip_model.md
```

ワークスペースは unsafe コードを禁止し、ワークスペース共通の Clippy lint を有効にする。GitHub Actions には、フォーマット確認、Clippy、ワークスペースのテストを行う最小限のジョブを置く。

## 公開API

### `float_core::time`

- 定数: `TICKS_PER_QUARTER`
- 整数の値域: `BeatTick`, `SampleTime`
- テンポモデル: `TempoCurve`, `TempoSegment`, `TempoMap`
- 検証: `TimeModelError`
- 正準変換:
  - `TempoMap::beat_to_sample`
  - `TempoMap::sample_to_beat`
- 整数の編集:
  - `BeatTick::checked_add`
  - `SampleTime::checked_add`

`BeatTick` と `SampleTime` は内部値を非公開にする。コンストラクタと serde のデシリアライザは負の値を拒否する。テンポセグメントは `start_sample` を保存する。変換の丸めは、選んだセグメントの起点を基準に `f64::round`（四捨五入、0から遠い方向）で行う。

### `float_core::clip`

- ID とスカラー値: `ClipId`, `MediaId`, `Db`
- 配置: `TimeBase`, `ClipPlacement`
- タイムライン上の長さ: `ClipExtent`, `DurationValue`
- 内容: `ClipContent`, `AudioClipContent`, `MidiClipContent`, `Note`
- フェードとストレッチ: `ClipFades`, `Fade`, `FadeCurve`, `StretchMode`
- 集約: `Clip`
- 時間基準の変換:
  - `set_clip_timebase`
  - `SetClipTimebaseDiff`
- 検証: `ClipModelError`

`ClipPlacement` は内部タグ付きの serde 列挙型（`type = musical|absolute`）である。そのため、起点と時間基準の不一致は表現できず、時間基準を別フィールドとして保存しない。オーディオのソース上の位置と長さは常にサンプル単位で、タイムライン上の配置と長さからは独立している。

## テスト結果

最終結果:

```text
float-core unit tests:        4 passed, 0 failed
float-core integration tests: 11 passed, 0 failed
workspace total:              15 passed, 0 failed
doc tests:                     0 passed, 0 failed
```

統合テストスイートには、各256ケースで実行するプロパティテストが8件ある。1回の完全実行で生成されるプロパティケースは2,048件である。対象は次のとおり。

1. オーディオクリップの任意の絶対サンプル配置。
2. テンポ変更をまたぐ絶対配置の安定性。
3. ソースの長さと内容を変えずに、Musical の開始位置を動かす操作。
4. 1,000回の順方向と1,000回の逆方向のサンプル単位の微調整で、累積誤差がゼロであること。
5. Musical から Absolute への厳密な変換。
6. Absolute から Musical への厳密な変換と、量子化の残差の報告。
7. 配置、長さ、フェード、内容の各バリアントをまたぐ Clip 全体の serde ラウンドトリップ。
8. 負の `BeatTick` と `SampleTime` の拒否。

単体テストでは、両方向の変換における正の半境界の丸め、セグメント境界での起点の決定、列挙型タグのシリアライズ、非ゼロの量子化残差、ソースとタイムラインの長さの独立性も確認している。

## 設計上の解釈と ADR 候補

1. **テンポマップの起点と連続性の検証**
   `TempoMap::new` は、最初のセグメントが拍0・サンプル0から始まることを要求する。後続の各 `start_sample` は、直前のセグメントを `start_beat` で変換した丸め後の値と一致しなければならない。設計は最初の拍を0とし、保存されたサンプル起点を求めている。ただし、コンストラクタの検証規則は定めていない。この検証により、隙間や曖昧な対応づけを防ぐ。ADR で確定させる。

2. **量子化残差の符号**
   `quantize_error_samples` は `old_absolute_sample - new_musical_resolved_sample` と定義する。したがって `original = quantized + error` が成り立つ。最終パッチは厳密な符号付き誤差を求めるが、符号の規約は定めていない。

3. **ID の表現**
   `ClipId` と `MediaId` は UUID の newtype で、UUID 文字列としてシリアライズする。引用した Clip の仕様では、具体的な表現は定まっていない。

4. **MIDI ノートとフェード曲線の最小語彙**
   `Note` は `start`, `len`, `key`, `velocity` を持つ。`FadeCurve` は現在 `Linear` と `EqualPower` を提供する。最終パッチはこれらの型の名前を挙げているが、フィールドとバリアントは定めていない。

5. **変換のオーバーフロー（極端な値）**
   正準変換は、Rust の飽和型の浮動小数点から整数へのキャストに従う。起点への加算は `i64` の上限で飽和させる。通常のプロジェクトの範囲には影響しないが、設計はタイムラインの最大範囲とオーバーフロー時の動作を定めていない。将来の ADR で、プロジェクトの明示的な上限を定めるか、失敗しうる変換APIにするかを選ぶ。

本実装では、オーディオ I/O、UI、永続化の I/O、MCP、スレッド処理、クロックへのアクセス、unsafe コードを追加していない。

## 未解決事項と引き継ぎ

- 永続化のスキーマが安定する前に、上記の ADR 候補を決める。
- `TempoCurve` は、Phase 2 までの要件どおり `Constant` のみを対応する。
- `float-persist` で、プロジェクトの保存と読み込みを実装するときは、浮動小数点の JSON ラウンドトリップを正確にする（または別の安定した形式を選ぶ）。プロパティスイートは serde_json の `float_roundtrip` 機能を使う。
- 公開されているサンプル長の列挙型バリアントを直接構築して不正な値を作れる点について、検証で扱い続けるか、非負の長さを表す別の newtype に置き換えるかを決める。
- `float-persist` の作業を始めるときに、スキーマのバージョン管理と移行のテストを追加する。

## 実行したコマンド

```text
rustc --version
  rustc 1.90.0 (1159e78c4 2025-09-14)

cargo --version
  cargo 1.90.0 (840b83a10 2025-07-30)

cargo fmt --all
  completed successfully

cargo fmt --all -- --check
  initial check reported formatting differences
  final check completed successfully with no differences

cargo clippy --workspace --all-targets -- -D warnings
  completed successfully; 0 warnings

cargo test --workspace
  initial development run: 14 passed, 1 failed
  failure: serde_json default float parsing changed the least-significant bit of a Db value
  resolution: enabled serde_json's float_roundtrip feature for the roundtrip test suite

cargo test --workspace --locked
  final run completed successfully; 15 passed, 0 failed
  property tests: 8 properties x 256 cases = 2,048 cases

cargo clippy --workspace --all-targets --locked -- -D warnings
  final run completed successfully; 0 warnings

RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  completed successfully; public documentation generated with 0 warnings
```
