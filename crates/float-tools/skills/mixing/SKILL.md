---
name: mixing
description: 曲の役割と区間の対比を保ち、音量、周波数、強弱、定位、奥行きを調整する。
---

# ミックス

処理の前にトラックの役割を確認する。目標、参考資料、区間、ルーティング、利用可能なエフェクト、維持する素材を読む。

1. 音量とpanを整え、全曲と、密な区間・疎な区間を確認する。
2. 処理の前に原因を調べる。素材の音量、編曲の密度、音域とvoicing、patchのスペクトルとエンベロープ、ルーティング、測定できるphase、余韻を考慮する。
3. 関連する変更をまとめて行う。目的に応じてlevel/pan、EQ、dynamics、saturation、delay、reverbを使い、transientと意図した動きを保つ。
4. 同じ範囲とレンダー条件で前後を比較する。音色と強弱の判断ではラウドネスを合わせ、出力の音量とpeakは別に確認する。
5. mono/stereo、低域の蓄積、耳障りな成分、マスキングの仮説、clipping、無音、余韻を全曲で確認する。
6. 役割と音域の原因は編曲へ、素材の性格は音色選びへ戻す。

測定値には`measurement_revision`、対象、`range`、処理位置、`fidelity`、`truncated`を付け、現在の`observed_revision`と区別する。値から音量とスペクトルの変化を判断し、心地よさや感情的な効果を断定しない。マスキングとphaseの診断は根拠が支えるまで仮説とし、部分範囲から全曲品質や最終WAV値を推測しない。納品目標は依頼された場合に制約として扱う。[編曲](../arrangement/SKILL.md)、[音色選び](../sound-selection/SKILL.md)、[納品](../delivery/SKILL.md)へ必要に応じて戻る。

## 測定応答と活動表示のフィールド

共通APIの測定応答では、同じ応答の`revision`（または実際に返った`source_revision`）を測定元のrevisionとして使う。`measurement_revision`は活動表示用の名前であり、すべてのAPI応答に存在するとは限らない。`full_project_analysis`も返った場合だけ使い、存在しないfieldを作らない。判定する場合は同一revisionの`range.start_sample == 0`、`range.end_sample >= project_end_sample`、`truncated == false`をすべて確認する。必要な情報が欠ける場合は全曲検証済みと断定しない。範囲の完全性と`fidelity`による音の再現度は別であり、全曲を覆ってもdegradedなら完全な納品検証ではない。
