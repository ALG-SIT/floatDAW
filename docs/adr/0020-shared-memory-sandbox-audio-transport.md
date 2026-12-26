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

## 追補: VST3のepoch切り替えとMIDI回復（2026-10-29）

音声ブロックのretireとMIDIイベントの配送完了は区別する。VST3の停止epochで処理を中断し、main threadでcomponentを再起動する場合、音声のsequenceとは別に配送済みイベントのsequenceを保持する。deactivate/reactivateだけでは、プラグインの保持音やsustainが必ず解放されるとは限らない。

再起動後は、retire済みでも同じgenerationが残っている入力からMIDIを既存の固定容量collectorへ回復し、新しいイベントより先に配送する。Empty slotはCASでReadingとして取得し、上書き済みgenerationは読み取らない。回復範囲を失った場合は既存のfail-closed方針で保持中の音とsustainを明示的に解放する。この異常系ではlive音も解放され得るが、通常の停止ではtimeline以外の音を一律に切らない。

明示的なstate load/resetが回復に割り込んだ場合は古いイベントの再生を打ち切り、既に配送した音とsustainの解放を次の新しい音より先に積む。retire済みのparameter変更を新しいstateへ再適用しない。共有メモリのlayout、Command、保存schemaは変更せず、新しいunsafe、RTの割り当て、ロック、I/Oも追加しない。

WindowsのMassive Xで停止後の持続音を修正前に再現し、同じプロジェクトの同じ停止位置で修正後のrelease減衰を数値確認した。条件と検証限界は内部の検証記録による。

## 追補: AU音源のシーク先の先頭ブロック

親は移動先で保持中のノートを最初のブロックに一度だけ載せる。MIDIを受けるAU音源では、子がそのブロックを所有したまま `AudioUnitReset` を実行する。リリース音を残す音源には全チャンネルに All Sound Off（CC120）を送り、非対応でも従来のノートとペダルの解放は省かない。移動前の未配送イベントは追いかけず、解放の後に移動先のイベントを処理する。先頭でオフセット0に連続するノートオフとペダル解放は、CLAP音源と同じく親の分を使い、子は不足分だけを先に補う（ADR-0143）。重複を除いても入力枠を超えると、AUは落としたイベント数を記録して処理を続けるため、一部のオンが届かないことがある。

音声入力を持つエフェクトの破棄バリア、書き出し準備のリセット、プログラムチェンジの方針（ADR-0102）は変更しない。音源を作り直さないので、CC120やリセットの効き方は音源に依存する。
