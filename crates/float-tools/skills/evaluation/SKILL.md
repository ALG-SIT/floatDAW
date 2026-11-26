---
name: evaluation
description: 定めた問いに対して、曲の構造、レンダーした信号、聴取の根拠を集めて評価する。
---

# 曲と音声の評価

「サビで主旋律を明瞭に聴けるか」のように、評価する問いを先に定める。対象フレーズと文脈を含む範囲を選び、転換を扱う場合は隣の区間も含める。

## 根拠の種類

- プロジェクトの構造: 区間とトラックの役割、MIDI音高、音域、密度、タイミング、同時発音、ルーティング、音源とエフェクトの状態。
- レンダーした信号: ラウドネス、peak、スペクトルと帯域energy、dynamics、stereo指標、無音、clipping、余韻。対象とtap pointを記録する。
- 聴取判断: 聞こえ方の優先度、音色の適合、グルーヴ、和声、空間、一貫性、感情の展開。聴取できる経路を使った場合だけ報告する。

revision、branch、対象track/group/マスター、処理前後のtap、サンプルレート、範囲、期待する長さ、fidelity、欠落音源、truncation、RT drop/xrunを記録する。soloと全体のミックスの観測を分け、値は単位と範囲を付ける。低中域のenergyの重なりは測定事実、マスキングは原因の仮説とする。関連する一つの要因を変え、同じ条件で比較して再評価する。

各測定では`measurement_revision`、`range`、`fidelity`、`truncated`を値と一緒に保持し、現在の`observed_revision`とは区別する。`full_project_analysis`が返った場合は、その値がtrueの場合に限り解析範囲がプロジェクト全体を覆ったと扱う。フィールドがない応答では末尾の測定応答規則に従って範囲を判定する。clippingは区間数として扱い、配列中の全診断区間を報告へ複製しない。部分範囲や打ち切られた解析から全曲の品質、integrated値、最終WAVの値を推測しない。最終WAVの値は書き出された音声そのものを測定した場合に限り報告する。

全曲のintegrated指標は意図した長さを対象に計算し、各窓のラウドネスを単純平均しない。MIDI音域はスペクトルではなく、クリップ範囲の全体のミックスはsolo解析ではない。デジタルcaptureでスピーカーと室内の出力を測定したとしない。その範囲にはマイク測定を使う。

原因に応じて[編曲](../arrangement/SKILL.md)、[音色選び](../sound-selection/SKILL.md)、[ミックス](../mixing/SKILL.md)、[作曲](../composition/SKILL.md)へ戻る。全曲の最終確認は[納品](../delivery/SKILL.md)を参照する。

## 波形とスペクトログラム

ビジョン対応のモデルでは、`find_tools`で`render_visual`を探す。`kind: "stems"`は単独レンダーの波形をトラックごとに並べ、`kind: "spectrogram"`は時間と周波数の分布を示す。省略時は曲全体を描く。`track_id`は表示するトラック、`range`は時間軸を絞る。`range`はプロジェクトのサンプルフレームで指定する。

`summary`の`revision`、`range`、`target`、`lanes`、`scale`、`limits`を読む。画像のレーン番号は`lanes[].number`と対応し、`bars`と`markers`に小節番号とセクション名がある。`limits.range_truncated`がtrueの場合は`requested_range`と`range`を比較し、`limits.omitted_track_ids`で省いたトラックを確かめる。省略分や細部を読むにはトラックまたは範囲を絞る。

レベルを示すときは`peak_linear`、`rms_linear`と`fidelity`を引用する。`bounded_preroll`がある抜粋は、長い余韻やプラグインの状態が曲頭からのレンダーと異なることがある。帯域エネルギーやラウドネスの測定には`analyze_audio`を使う。画像が添付されないモデルでも同じ要約を使える。

## 測定応答と活動表示のフィールド

共通APIの測定応答では、同じ応答の`revision`（または実際に返った`source_revision`）を測定元のrevisionとして使う。`measurement_revision`は活動表示用の名前であり、すべてのAPI応答に存在するとは限らない。`full_project_analysis`も返った場合だけ使い、存在しないfieldを作らない。判定する場合は同一revisionの`range.start_sample == 0`、`range.end_sample >= project_end_sample`、`truncated == false`をすべて確認する。必要な情報が欠ける場合は全曲検証済みと断定しない。範囲の完全性と`fidelity`による音の再現度は別であり、全曲を覆ってもdegradedなら完全な納品検証ではない。

## 長時間解析と再接続

長い解析には`start_analysis_job`を使い、返った`job_id`を保持して`get_analysis_job_status`で終端まで確認する。受理や`durable=true`は完了・品質合格ではない。切断後は同じjobを照会し、無条件に再解析しない。`process_only`はプロセス再起動を越えない。完了時は`result`自身の`revision`・範囲・truncation・fidelityを使う。`persisted_record`／`not_reverified`は保存された結果の回収であり、新しい測定や現在revisionの確認とは区別する。
