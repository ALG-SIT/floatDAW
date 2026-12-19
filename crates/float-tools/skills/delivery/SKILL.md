---
name: delivery
description: 保存したプロジェクトと全曲のレンダーを確認し、指定された形式と保存先へ渡す。
---

# 納品

指定された形式と保存先に従う。保存状態、レンダー、検証の根拠を同じrevisionへ結びつける。

1. revision、サンプルレート、テンポと拍子、曲の終端、メディア、音源、ルーティング、出力形式を確認する。
2. 必要なreverb/delayの余韻を含めて全曲をレンダーする。長さ、有限なサンプル、peak、ラウドネス、無音、clipping、channel、fidelityを確認する。
3. 利用可能な聴取経路で曲を聴き、転換と終端を調べる。聴取できない場合は、報告の検証範囲にまとめる。
4. 保存したプロジェクトを開き直し、意図した状態を確認する。納品時にプロジェクトとレンダーのrevisionを対応づける。
5. 納品物、検証条件、残る問題、利用できない機器・音源・人による確認を報告する。

非同期の書き出しは`get_export_status`を完了まで確認する。ファイルの存在、shellの待機、プロセス名の検索から完了を推測しない。書き出し先のファイルが見えていても、ジョブが成功した証拠にはならない。

マスターのfaderはエフェクトの後にある。limiterのceilingを設定しても、その後のfaderを上げると出力のpeakも上がる。ラウドネスを上げる場合は取得したパラメーターに従ってlimiter前のgainやcompressorを調整し、マスターfaderは基準位置に保つ。全曲の書き出しを再測定し、LUFSとtrue peakの両方で判断する。外部音源に揺らぎがある場合は、最終WAVの測定値を納品の判定に使う。

品質の問題は[評価](../evaluation/SKILL.md)から対応する前段へ戻す。数値の確認だけで音楽的な品質を決めず、保存したことだけで実スピーカーの出力を確認したとしない。範囲と制約が変わった場合は[制作全体](../production/SKILL.md)へ戻る。

各測定では`measurement_revision`、`range`、`project_end_sample`、`full_project_analysis`、`fidelity`、`truncated`を値と一緒に記録し、現在の`observed_revision`と区別する。`full_project_analysis`がfalseの場合や`truncated`がtrueの場合、全曲の品質を合格とせず、最終WAVの数値も推測しない。`get_export_status`がjob IDや出力revisionを返した場合だけ、その値を記録する。現行statusにないIDやrevisionを作らず、出力パスやPCMを活動報告へ含めない。`get_export_status`の完了結果を確認し、実際に書き出された音声を測定した場合だけ最終WAVの値として報告する。

## 測定応答と活動表示のフィールド

共通APIの測定応答では、同じ応答の`revision`（または実際に返った`source_revision`）を測定元のrevisionとして使う。`measurement_revision`は活動表示用の名前であり、すべてのAPI応答に存在するとは限らない。`full_project_analysis`も返った場合だけ使い、存在しないfieldを作らない。判定する場合は同一revisionの`range.start_sample == 0`、`range.end_sample >= project_end_sample`、`truncated == false`をすべて確認する。必要な情報が欠ける場合は全曲検証済みと断定しない。範囲の完全性と`fidelity`による音の再現度は別であり、全曲を覆ってもdegradedなら完全な納品検証ではない。

## 書き出しartifactの照合

`export_audio`が返した`request_id`を`get_export_status`へ渡して完了を確認する。完了した`artifact`のengine `job_id`、ProjectId、`render_revision`、範囲とsample rate、`durable`、`manifest_path`を記録する。request IDとengine job IDを混同しない。manifestは音声ファイルの隣ではなくアプリデータ配下の`exports/<job_id>.float-export.json`に保存される（直近200件を保持）。再起動後は`get_export_artifact`が公開されている場合だけ、記録したmanifestを渡し、保存されたfile length／hashとの一致を確認する。非公開ならschema照会を繰り返さず、回収できない検証項目を報告する。同じpathへの再exportや移動・改変で一致しなくなった場合は、古いmanifestを現在のWAVの根拠にしない。復旧・hash一致は音質や現在revisionの検証ではなく、最終WAVの測定を省略しない。指定がなければrevision等で区別できる出力名を使い、過去の成果物を不用意に上書きしない。
