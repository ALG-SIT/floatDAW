# 実曲制作による Float DAW 検証 — 2026-09-07

対象 commit: `6d5afb661114efb3bbe7f191a29c5a6069ee4a6a`。実装変更なし。

## 制作物と検証条件

「Night Float」: 120 BPM、4/4、16小節、Am7 → Fmaj7 → Cmaj7 → G7 のインスト。
コード64音、ベース56音、メロディー72音の計192 MIDIノートを内蔵シンセで演奏。
固定seedで自作したドラムWAVを取り込み、2小節のイントロ後にリズム、4小節後にメロディーを追加。
メロディーに内蔵リバーブと終盤のフェーダーオートメーション、4つの構成マーカーを設定。

- プロジェクト: `artifacts/song-audit-20260907/NightFloat.floatproj`
- 完成音声: `artifacts/song-audit-20260907/Night Float final.wav`
- 全記録: `artifacts/song-audit-20260907/`（git管理対象外）
- macOS、debugビルド、48 kHz、256 frames、NullBackend、独立した `FLOAT_CONFIG_DIR`。
- `floatctl` の実バックエンドと CommandBus で制作。`floatui` の実React UI＋ChromiumでSolo、Fit、トラック／クリップ／ノート選択を操作。
- 実オーディオ機器、ネイティブWKWebView、外部プラグイン、主観的な試聴は未検証。

## 確認した問題

### 1. 音声処理の予算超過をステータスバーの「No warnings」で把握できない（中）

制作中にバックエンドが `Xrun` を1件記録した。ブロック予算5.333333 msに対し5.983709 ms。
`after-playback.json` と `before-reload.json` に残るが、画面下部は「No warnings」、UI snapshotの `notices` は空だった。

再現・確認手順:

1. 曲を制作して再生・書き出し・UIを操作する。
2. `floatctl … state` の `backend.events` に Xrun があることを確認する。
3. 同時点のUIステータスバーと比較する。画像 `arrangement.png` / `final-ui.png` を参照。

`apps/desktop/src/App.tsx:4123` の警告件数は `media_issues` だけを数えている。
「No warnings」は音声処理の履歴を含まないため、利用者が音声状態も問題ないと解釈しやすい。
メディア警告と音声処理の警告を明示的に区別し、xrun履歴への導線を設けるとよい。

**限界:** 単発のdebug環境の観測であり、再現頻度やrelease性能不良は断定しない。
今回のキャプチャ欠落は0で、実機の音切れを確認したという意味ではない。

### 2. 構成マーカーの名前が画面上に表示されない（中・制作上の使い勝手）

Intro / Groove / Theme / Final phrase を追加して Fit を押しても、4つとも同じ橙色の点になる。
DOMでは各 `.timeline-marker` の `textContent` が空、幅10 px。名前は `title` のみ。

再現手順:

1. 異なる位置に名前付きマーカーを複数作成する。
2. 全曲表示にして構成を確認する。
3. ホバーしないとどの点がどのセクションか分からない。

`apps/desktop/src/Timeline.tsx:1019` の要素はテキストを持たない自己終了div。
画像 `piano-clicked.png` / `final-ui.png` に4つの点が写っている。
マーカー名を常時表示し、重なり時だけ省略すれば、アレンジの見通しがよくなる。
データ消失ではなく、UI上の制約として分類する。

### 3. floatui の通常のCSS指定が二重引用符で失敗する（中・自動制作／検証経路）

実際のSolo操作で再現:

```bash
node apps/desktop/scripts/floatui.mjs --project "$P" click 'button[aria-label="Night melody, Solo"]'
```

結果: `SyntaxError`。渡したCSS全体を未エスケープで `[data-testid="…"]` に埋め込み、
その試行時点で落ちるため、本来のCSSを試すところまで進まない。
`apps/desktop/scripts/floatui.mjs:348`。`type` にも同じ構造がある（実動確認はclickのみ）。

単一引用符に変えた次の指定では、同じボタンのSoloオン／オフが成功し、バックエンドでも確認できた。

```bash
node apps/desktop/scripts/floatui.mjs --project "$P" click "button[aria-label='Night melody, Solo']"
```

公式ガイドにある `button:has-text('…')` 以外の通常のCSSも受けられるよう、
test-id照合を文字列安全にする必要がある。

## 不具合と断定しなかった制作上の注意

- ベースクリップのピアノロールは最初「56 notes」なのに空に見えた。先頭2小節が休符で、初期水平表示にノートが入らないため。ベース開始位置までスクロールすると表示・選択できた。データは保持されている。「ノートにフィット」操作があると迷いを減らせる。
- 120→100 BPMの試行では、MIDIはmusical extent、取り込んだドラムはsamples extentのまま。オーディオの自動テンポ追従を期待すると拍がずれるが、絶対時間クリップのモデルと整合しており、バグとは扱わない。今回はUndoして120 BPMに戻した。
- 最初のUI起動失敗は、検証環境で再起動前の接続情報を持つViteを再利用したことが原因。UIをclose/openして解消。製品の起動不能としては数えない。
- 非同期書き出しの完了前に検証スクリプトがshutdownした比較は無効として除外し、WAVサイズとRIFFヘッダーの確定を待って再実行した。

## 成功した検証と数値

- `cargo build -p float-desktop -p float-tools --bins` 成功。
- MIDI作成、192ノート追加、ドラムimport、音量調整、リバーブ挿入、3点のフェーダーautomation、4マーカー、保存に成功。
- Pan `0 → 0.35 → Undo 0 → Redo 0.35`、再Undo、テンポ変更とUndoに成功。
- UIからメロディーSoloをオン／オフでき、backendのsolo値も一致。
- 最終保存時 revision 24、4トラック、4クリップ。再読込で tracks（notes/effects/automationを含む）、markers、tempo_changes、meter_segments、sends、sample_rate が完全一致。media_issuesなし、未保存変更なし。
- RT録音: 481,280 frames、peak 0.416224、RMS 0.0679724、dropped_samples 0、non_finite 0。
- ループ範囲 `[384000, 576000)` samples。10回の位置観測がすべて範囲内、折り返しを2回観測。496,640 frames、peak 0.401712、RMS 0.0808828、dropped_samples 0、non_finite 0。
- 完成WAV: stereo PCM24、48 kHz、1,632,000 frames、34秒（32秒＋tail 2秒）。peak 0.424661、RMS 0.0755133、true peak −7.5625 dBTP、integrated −23.7077 LUFS、non_finite 0、discontinuities 0。
- 再読込後の完成WAVは保存前とバイト単位で一致。SHA-256: `84d0004b4ab061c0f08476c187950ee63a4260ac65e9f5880a2c932cc8523db3`。`render-comparison.json` に記録。
- UI取得時 `errors == []`。Solo後のrevisionはUI/バックエンドとも19。最終UI snapshotとbackendはとも24。

再現の主要スクリプトは `compose.py`、`finish.py`、全RPCリクエスト／レスポンスは `operations.jsonl`。
`compose.py` は新しい空の検証プロジェクトを前提とする。`verify.py` は途中の誤ったseek引数が残る作業記録であり、そのまま完走用ではない。正しく実行した最終手順は `operations.jsonl` を正とする。

本タスクは探索・報告で実装変更をしていないため、workspace全体のfmt/clippy/test、npm ci/build/test、GitHub Actionsは実行していない。上記は制作シナリオの結果であり、全機能の合格を示さない。
