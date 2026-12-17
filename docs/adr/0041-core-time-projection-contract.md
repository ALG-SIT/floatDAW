# ADR-0041: 時間と拍子の投影はCoreの契約に従う

- 状態: 採用
- 日付: 2026-09-07

## 背景

Desktop UIはtempo、メーター、クリップ位置を表示・編集するが、`float-core`が保存形式とCommand処理における時間モデルの権威である。TypeScriptに別のtempo/meter計算規則を持たせたり、常に4/4と仮定したりすると、Core状態と表示が食い違う。

## 決定

`float-core`が保存形式とCommandに使う`BeatTick`、`SampleTime`、テンポ、拍子の規則を管理する。Desktopの状態は、開始位置を持つテンポ・拍子区間をUIへ投影する。TypeScriptはその開始位置を使って表示とポインター位置を計算し、テンポや拍子の別の定義元を作らない。

Desktop側はCoreの次の規則に従う。

- `TICKS_PER_QUARTER`は960,000であり、言語間境界 テストで固定する。
- tempo 区間はCore提供の`start_beat`と`start_sample`を使う。変換は区分定数であり、境界の往復誤差はJSON numberが表すsample/tick精度まで許容する。
- メーター denominatorからbeat tickを`TPQ * 4 / denominator`で求め、numeratorをbarの長さに使う。
- メーター変更anchorは、直前のbar途中であっても新しいbarを開始する。
- トランスポートの小節・拍・tickは `MeterMap::bar_beat_tick_at` で求める。途中で切れた小節も一つと数え、拍番号は音価単位で数える。
- 任意の `beat_groups` は拍数を正の整数に分けた配列。グループ頭をグリッドとメトロノームで強調するが、小節の長さ、拍番号、スナップ位置は変えない。メトロノームのグループ頭は小節頭より弱くする。
- musical クリップ durationの終端は`start_beat + len`から求める。`len`を0位置から変換して終端を推定しない。
- absolute clip-local表示では、同じtempo anchorを使ってabsolute クリップ startを先に変換する。

Core Command 検証とoffline exportは、通常のCommand 検証を通さずにUI計算時刻を権威として使わない。`renderer.test.ts`に3/4、6/8、tempo境界、往復変換fixtureを置き、対応するmodel テストをCoreが持つ。新しいtempo curveや整数で割り切れないメーター divisionを追加する場合は両fixture群を同じ変更で更新する。

## 理由

時間モデルの計算をCoreに集約すれば、UIは明示されたanchorから投影でき、別実装とのずれを避けられる。

## 影響

TimelineとPiano Roll gridは`DesktopStateView`から`meter_segments`を受け取る。明示的な4/4 代替処理表示以外で「barは四分音符4つ」とするad hoc定数を使わない。UIにこの投影契約を超える精度が必要になった場合は、独立した計算式を足さず、範囲を限定したCore 問い合わせを追加する。

プロジェクト schema 15 は `time_signature.beat_groups` を保存する。旧ファイルで省略されている場合はグループなしとして読み込む。Command schema 17 の `set_meter_change_value` は同名の任意フィールドを受け取り、省略または空配列でグループを解除する。
