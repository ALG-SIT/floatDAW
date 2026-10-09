# ADR-0054: MIDI入力にmidirを使う

- 状態: 採用
- 日付: 2026-07-12

## 背景

録音コールバックからCoreやUIを直接変更せず、固定長MIDI messageをlock-free ringへ渡す必要がある。macOS CoreMIDI、Windows、Linux ALSA/JACKをapplication layerへ公開しない移植可能な入力APIも必要である。

## 決定

`midir 0.11`を採用する。`float-engine`だけが`MidiInputConnection`を所有する。コールバックは3 byteのshort messageとサンプル換算timestampを事前確保済み`rtrb`へpushする。note対応付け、musical tick変換、Command Batch生成はService側で行う。

`midir 0.10`はLinuxで既存`cpal 0.18`と異なる`alsa-sys`をlinkし、依存解決が衝突するため採用しない。`0.11`は現行CPALと同じALSA世代に整合する。

## 理由

OSごとのMIDI APIをengine境界内に隔離し、コールバックからプロジェクト 状態を変更せずに入力をServiceへ渡す。

## 影響

- CoreはMIDI device APIに依存しない。
- 実機portの列挙・接続は`midir`に委譲する。CIでは同じring以降を合成イベントで検証できる。
- SysExはこのtaskのnote録音範囲外とし、3 byteでないmessageをクリップへ記録しない。
