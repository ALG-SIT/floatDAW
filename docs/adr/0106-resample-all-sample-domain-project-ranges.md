# ADR-0106: レート変換時に音声の参照範囲と絶対時間を更新する

Status: Accepted (2026-10-04)

## 背景

48 kHzのデモを96 kHzで開いた際、proxyとtimeline extentは新rateへ変換されたが、AudioClipContentのsource_start/source_lenが旧rateのまま残った。約193.8秒のSTEMのsource_len=9,303,009を96 kHzで読むと約96.9秒で停止する。波形も同じ短いsource範囲をクリップ全幅へ描くため、音と表示がずれる。ADR-0105はファイル参照とmmap安全性を修正したが、このsample-domain変換不足は扱っていなかった。

## 決定

`Project::resample`でsource_startとsource_lenをproxyの変換倍率と同じ倍率で丸める。AudioClipContentのstretch/pitch/loop、clip flags、IDsを維持する。timeline placement/extent/fadesとsource範囲はそれぞれの意味を保持したまま変換し、source_lenをtimeline_lenへ強制一致させない。

同じProject snapshotに属する絶対サンプル位置のmarker、AbsoluteSample automation point、Creative IntentのSection sample rangeも変換する。musical tick、MIDIのbeat-domain内容、automation値/curve/target、intentの他scopeは維持する。時間変換はCore内に集約し、UIやengineへ別実装を追加しない。project loopとtempoの既存変換を維持する。

変換はi128/u128の整数比で計算し、半端は0から遠い側へ丸める。i64/u64へのchecked conversionが表現不能なら既存のArithmeticOverflow errorを返し、f64の大きな値での精度損失や範囲外castを避ける。

## 影響と検証

schema変更はない。48 kHzの保存済みprojectは読み込み時に正しく変換され、96 kHzで保存した場合もsource範囲が新rateで保存される。すでに旧実装で96 kHzへ保存した不正なsource範囲は、合法的なtrimと識別できないため推測で伸長しない。

前半だけのRT captureや、96 kHz起動後に48 kHzで再openしてから行うPCM比較では、この不具合を検出できない。新rate graphのまま全曲を書き出し、後半・曲末尾、保存再open、waveform source coverageを確認する。[検証レポート](../reports/2026-10-04-resample-source-window.md)を参照。
