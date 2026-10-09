# Float DAW Phase 6.5 実装まとめ — 編集語彙と UI の完成バッチ (0067〜0071)

## 1. 背景と目的

Phase 6 で、人が使う基本の編集道具（オートメーション UI、ピアノロール、サイクル再生、多段ルーティング）が揃った。Phase 6.5 は、その「質」を**語彙のレベル**で完成させた。

Phase 6 が残した語彙の欠落を埋めた。欠落は次のとおり。トラックの gain / pan を指す AutomationTarget がないこと。カーブの形状がデータモデルにないこと。MIDI に CC / ピッチベンドがないこと。拍子が単一の値であること。これにより、「人と AI が同じ編集の言語を共有する」という設計の前提を満たした。
併せて、全 DAW で標準的な編集と計測の機能（クロスフェード、D&D インポート、GR / LUFS / スペクトラムのメーター）を加えた。

- ギャップ分析：`docs/archive/float_daw_gap_analysis_2026_07.md`
- 計画：`docs/archive/float_daw_phase6_5_plan.md`
- 語彙拡張の設計：`docs/design/0067_*.md`、`docs/design/0068_*.md`

## 2. タスクとコミット

| タスク | 内容 | コミット |
|---|---|---|
| 0067 | トラックの gain / pan オートメーション + カーブ形状 | `06e9916` |
| 0069 | クリップの重なりの自動クロスフェード（等パワー） | `a0ec071` |
| 0072 | オーディオの D&D インポート + ブラウザの試聴 | `9b09c67` |
| 0068a | MIDI CC / ピッチベンドの core + engine + synth + plugin | `f5025ad` |
| 0068b | ピアノロールの CC / PB レーン（UI） | `73cfea2` |
| 0070 | 拍子記号のメーターマップ | `9bb0185` |
| 0071a | メータリング LUFS / true-peak / GR / spectrum（engine） | `b65e609` |
| 0071b | メーターの UI（LUFS / GR / スペクトラムの表示） | `512cdbf` |

補助のコミット：計画と設計（`7c6c77a`、`3346dcf`）、`fb0d50e`、0069 の欠落テストの補完（`0f7761e`）、0072 の fmt 修正（`b23baa3`）。

## 3. 実装した機能

### 0067 gain / pan オートメーションとカーブ形状（語彙の拡張）

- `AutomationTarget` を enum にした（`Plugin` / `TrackFader` / `TrackPan`）。旧来のフラットな構造を `Plugin` として読む、独自の後方互換 Deserialize を入れた。
- `AutomationPoint.curve: CurveShape`（Linear / Hold / Bezier）。`SetAutomationCurve` は、`point_count` のプレースホルダから、実際のカーブの設定を行う実装になった。
- エンジン：RT で安全なカーブの補間（smoothstep のブレンド）。トラックごとのバインドで、ミキサーのフェーダーと pan をサンプル精度で駆動する。永続化スキーマは 4 から 5 へ、MCP スキーマは 8 から 9 へ。

### 0069 自動クロスフェード

- `SetCrossfade`（等パワーの sin / cos）。境界のサンプルが一致するためクリックは出ない。undo は1回で戻る。MCP スキーマは 9 から 10 へ。

### 0072 D&D インポートと試聴

- タイムラインへの OS のファイルのドロップによる取り込み。ブラウザの試聴パネル。Tauri のコマンド `pick_audio_file`、`import_media_to_track`、`import_media_new_track` を、facade 経由で提供する。

### 0068 MIDI CC / ピッチベンド（語彙の拡張。a は core、b は UI）

- core：`MidiEventKind`（PitchBend u16、ControlChange、ChannelPressure）、`MidiClipContent.events`、`AddMidiEvents` / `DeleteMidiEvents` / `MoveMidiEvents` / `SetMidiEventValue`。
- engine：`RtEvent` に PB / CC / pressure を加えた。クリップの再生でディスパッチする。シークとループの折り返しでは、直前の状態を再送する。これを**コントローラチェイス**と呼ぶ。
  内蔵シンセ float.synth は、PB により ±2 半音で動く（440 → 493.88 Hz で検証）。CC64 は sustain、CC1 は filter に作用する。CLAP、VST3（IMidiMapping、bridge.cpp）、AU、サンドボックスの共有メモリ（SHM）へ配送する。永続化は 5 から 6 へ、MCP は 10 から 11 へ。
- UI：ピアノロール下部の CC / PB / pressure のレーン（追加、ドラッグ、削除）。既存の command バッチを通す。

### 0070 拍子記号のメーターマップ

- 既存の TempoMap を写した `MeterMap`（origin と、位置のついた変更の列）を導入した。`SetTimeSignature` と `AddMeterChange` / `MoveMeterChange` / `SetMeterChangeValue` を加えた。
- エンジンの小節と拍のグリッド、メトロノームが、変更点で切り替わる。4/4 から 3/4 にすると、小節の長さは 72000 samples になる。永続化は 6 から 7 へ、MCP は 11 から 12 へ。UI は本バッチの対象外である。

### 0071 メータリング（a は engine、b は UI）

- engine：master の BS.1770 K-weighting LUFS（M / S / I）、4x true-peak（dBTP）、2048-point の spectrum（realfft）、内蔵 dynamics の GR。RT の callback は、固定係数の積和と ring への格納だけを行う。対数、FFT、sinc の計算は非 RT で実行する。メモリ確保は 0。facade の `MasterMeterView` と、GR / spectrum の query を加えた。既存の peak メーターは後方互換を保つ。
- UI：マスターの LUFS / true-peak の表示、GR のバー、スペクトラムアナライザ（新規の `MasterMeter.tsx`、`SpectrumAnalyzer.tsx`）。

## 4. 検証結果（main HEAD = 512cdbf 時点）

- `cargo build`、`cargo clippy --workspace -- -D warnings`、`cargo fmt --check`、`cargo test --workspace`：すべて成功。RT のメモリ確保ガードの違反は 0。
- `apps/desktop`：`npx tsc -b`、`npm run build`、`npx vitest run`（17ファイル、72テスト）がすべて成功。
- 語彙の拡張2件（0067 / 0068）と、拍子、クロスフェード、メーターは、旧プロジェクトの後方互換ロードの移行テストを含む。スキーマは、永続化が 4 から 7 へ、MCP の command スキーマが 8 から 12 へ。

## 5. 検証で見つけて是正した事項

- 0069：新規のテストファイルがコミットされていなかった（untracked）。（0069 の欠落テストの補完で是正）
- 0072：Tauri の Rust コードに fmt の漏れがあった。UI の検証項目に `fmt --check` が含まれていなかったためである。是正した。
- 0072：範囲外の `crates/` の変更が1件混ざっていた。元に戻した。

依存関係の追加：0071a が、spectrum 用に `realfft 3.5.0` を追加した（軽量で、純 Rust）。

## 6. 残課題（Phase 7 以降）

- 0070 の位置付きのメーター変更の UI（ルーラーでの編集）。
- 0067 のオートメーション書き込み（write automation）の UI トリガ。
- ループ録音、パンチイン / アウト、コンピング（作業量が大きい。Phase 7 の冒頭）。
- App.tsx の分割リファクタリング（本バッチでさらに規模が大きくなった）。
- グループ / VCA トラック、サイドチェイン、エディタのレイアウトの可変化。
- AI の実モデルの統合（stem 分離、audio-to-MIDI、CLAP embedding）。Phase 8。
- MIDI のベンドレンジの可変化、RPN / NRPN / MPE。EQ の個別バンドのスペクトラムのオーバーレイ。

## 7. 手動確認項目（未実施）

1. トラックの Volume / Pan のオートメーションの点を追加し、再生で音量と定位が時間で変わることを聴いて確認する。カーブの形状（Linear / Hold / Bezier）で挙動が変わることも確認する。
2. 重なる2つのオーディオクリップにクロスフェードをかけ、つなぎ目にクリックのノイズがないことを確認する。
3. オーディオファイルをタイムラインへ D&D し、取り込んで配置されること。ブラウザで試聴できること。
4. ピアノロールで PitchBend / CC のレーンを編集し、再生で内蔵シンセ（と外部プラグイン）に反映されることを確認する。途中の位置から再生を開始したときに、直前の PB / CC が再送されること（コントローラチェイス）。
5. 拍子を 4/4 から 3/4 などへ変更し、小節線とメトロノームが変更点で切り替わることを確認する。
6. マスターの LUFS（M / S / I）と true-peak の表示、dynamics FX の GR のバー、スペクトラムアナライザが再生に追従することを確認する。
7. 旧プロジェクト（Phase 6 以前に保存したもの）を開き、後方互換でロードでき、壊れないことを確認する。
8.（全フェーズの累積）64 トラックでの実機のサインオフ。

## 8. フェーズの状態

ソフトウェア側の受け入れ条件は満たしており、独立の再検証でもすべて通る。実機での聴感の確認（§7）は未実施である。
