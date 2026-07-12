# ADR 0054: MIDI 入力に midir を採用する

- Status: Accepted
- Date: 2026-07-12

## Context

録音コールバックから Core や UI を直接変更せず、固定サイズの MIDI メッセージをロックフリーリングへ渡す必要がある。macOS CoreMIDI、Windows、Linux ALSA/JACK をアプリ層へ露出させない移植可能な入力 API も必要である。

## Decision

`midir 0.11` を採用する。`float-engine` 内だけで `MidiInputConnection` を所有し、コールバックは 3 byte の short message とサンプル換算タイムスタンプを事前確保済み `rtrb` へ push する。ノートの対応付け、musical tick 変換、Command バッチ生成は Service 側で行う。

`0.10` は Linux で既存 `cpal 0.18` と異なる `alsa-sys` をリンクし依存解決が衝突するため不採用とした。`0.11` は現行 CPAL と同じ ALSA 世代に整合する。

## Consequences

- Core は MIDI デバイス API に依存しない。
- 実機ポートの列挙・接続は `midir` に委譲し、CI は同じリング以降を合成イベントで検証できる。
- SysEx は本タスクのノート録音範囲外であり、3 byte 未満/以外のメッセージはクリップ化しない。
