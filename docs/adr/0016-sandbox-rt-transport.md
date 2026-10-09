# ADR-0016: SandboxとのRT トランスポート

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

hostのaudio コールバックでは、メモリ確保、ロック、ファイル I/O、syscallを行わない。sandboxが期限に遅れた場合や停止した場合は、コールバックを止めずにプラグインnodeを機能制限させる必要がある。

## 決定

最終構成では、固定ブロックの共有メモリリングを使う。ホスト側は待ち時間なしで読み、期限に間に合わない場合はバイパスまたは無音へ切り替える。Phase 4のtask 0016では、容量を固定し、メモリを事前確保し、パラメーターをアトミックに配送する。遅延線も固定し、異常時のバイパスを明示する`SandboxGainChain`として、ホスト側の待ち時間なしの契約を実装する。

このtaskでは、process間shared-memory ringはまだ実装しない。現行codeにはhost コールバックからのprocess pollingもchild IPCもないため、最初のグラフ接続tenantの範囲に限る。

## 理由

まずRT コールバック内で待たずに処理する契約を確認し、その後に実際のprocess間トランスポートを追加する。

## 影響

- live `CompiledGraph`は、コールバック内のメモリ確保やblockingを伴わずにsandbox tenantへaudioを渡せる。
- PDCは`latency_samples`でsandbox レイテンシーを認識する。
- process間のRT トランスポートを受け入れる前に、in-memory ブリッジを実shared メモリへ置き換える必要がある。
