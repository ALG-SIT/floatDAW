# トラック並列処理の採用条件

設計日: 2026-06-12。128 framesの単一スレッド処理で測定したcallback p99は750 nsだった。追加の同期処理を導入する必要がなく、トラックの静的並列処理は採用しなかった。[ADR-0011](adr/0011-defer-static-track-parallelism.md)に判断を記録する。

## ジョブの分割

並列化する場合は、連続するAudioトラックを独立したジョブへ分割する。各ジョブは事前確保したstereo scratch bufferへ出力し、callbackがトラック順を保って加算する。Bus、send、sidechain、共有plugin instanceは分割の境界にする。

## 通知とメモリ

Serviceはseqlockで世代番号と事前確保したjob descriptorを公開する。workerは世代を読み、割り当てられた範囲を処理して完了counterを更新する。callbackではメモリ確保、ロック、OSの待機、動的なジョブ登録を行わない。期限に間に合わない場合は前回完了したbufferを使い、xrunを記録する。

グラフ構築時に固定長のjob descriptor配列、最大callback frames分のworker別stereo buffer、世代と完了のatomic counterを用意する。callback内にVec、channel、mutex、ファイル操作を置かない。

## 再評価の条件

callbackの処理予算を継続的に圧迫するbenchmarkが、並列化の採用条件である。導入時も単一スレッドの決定的な処理を代替経路として維持する。
