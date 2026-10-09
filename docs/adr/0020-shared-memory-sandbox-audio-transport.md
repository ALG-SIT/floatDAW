# ADR-0020: Shared メモリによるSandbox audio トランスポート

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

Task 0016で確認したのは、process内の決定的sandbox-gain ブリッジだけである。Phase 4では、hostのaudio コールバックでメモリ確保、ロック、ファイル I/O、syscallを行わずに、process境界を越えてaudioを受け渡す必要がある。

## 決定

各sandbox tenantに固定サイズのmemory-mapped トランスポートを一つ用意する。hostは再生前にfile-backed マッピングを作成し、そのパスをchildへ渡す。マッピングは固定block ringとして扱う。

- block size: 128 stereo frames
- ring depth: 8 blocks
- header: 入力シーケンス、出力シーケンス、フレーム数、ヘルスフラグ、ゲイン値、子プロセスの遅延サンプル数をまとめた状態
- payload: `f32`のビット列を保持する入力・出力サンプルリング

ホストコールバックは次のブロックを書き込み、`input_sequence`をアトミックに進めて入力を公開する。子プロセスの応答は待たない。`output_sequence`が固定の目標シーケンスに達した場合だけ出力を使い、それ以外は待たずに代替処理する。

現行実装では`memmap2`を使って移植可能なfile-backed mmapを作る。マッピングの作成・openとchild processの起動はRT外で行う。unsafeなmmap pointer変換は`float-plugin-sandbox`に隔離し、RT側APIには安全なmethodだけを公開する。

## 理由

固定長の共有メモリリングなら、プロセス間で音声を受け渡しながら、コールバック内の処理をアトミックな読み書きと固定範囲の走査に制限できる。

## 影響

- 決定的sandbox-gain トランスポート テストで、host/child process境界を実際にaudioが通過する。
- ホストのRT処理はアトミックな読み書きと固定範囲の走査に制限される。
- file-backed マッピングはmacOSとWindowsで使える。将来named shared-memory handleへ置き換えてもRT契約は変えない。
