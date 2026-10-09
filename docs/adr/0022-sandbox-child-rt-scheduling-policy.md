# ADR-0022: Sandbox childのRT scheduling方針

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

child processがaudio DSPを実行するため、処理期限を守る必要がある。ただしchildのscheduler設定がhost コールバックの期限を損なってはならない。

## 決定

Task 0017では、child loopをshared-memory シーケンス counterを監視する専用audio loopとする。loop内でロックやファイル I/Oを行わない。CoreAudio/macOSとWindowsでpriority APIが異なるため、OS固有のRT priority引き上げは実機検証まで延期する。host側の契約はchildのschedule成功に依存させず、遅れたchildは固定レイテンシーの出力確認と無音代替処理で隔離する。

### Windows追補（2026-10-02）

Windowsのsandbox processing ワーカーは、`AvSetMmThreadCharacteristicsW`でMMCSSの`Pro Audio` taskへ参加し、`AVRT_PRIORITY_HIGH`を要求する。この設定はpolling/processing loopの開始前に一度だけ行い、loop内にメモリ確保、ロック、ファイル I/O、logging、scheduling callを追加しない。ワーカー所有のguardは終了時に`AvRevertMmThreadCharacteristics`を呼ぶ。

MMCSSは最適化であり、プラグインの利用条件ではない。task参加またはpriority設定に失敗しても、ワーカーは従来のpriorityで処理を続ける。親process側の固定レイテンシー underrun隔離は維持する。AU ワーカーも同じguardを使い、Windows以外では何もしない。deterministic sandbox audio tenantも同じ方針に従う。

## 理由

OSのpriority機能は期限内処理を助けるが、期限を保証しない。期限の最終的な隔離はhost コールバック側で行う。

## 影響

- WindowsでMMCSS登録が成功しても、process隔離と期限 containmentを最終保証とする。
- 実機sign-offではコールバック時間とunderrunを記録する。MMCSS成功だけで期限保証とはしない。
- macOS固有のscheduling設定はこの決定では延期する。
