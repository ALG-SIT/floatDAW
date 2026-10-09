# オーディオ警告・構成マーカー・floatuiの検証 — 2026-09-07

対象commitは `6d5afb661114efb3bbe7f191a29c5a6069ee4a6a`。検証環境は、macOS、debug、48 kHz、256 frames、NullBackend。`FLOAT_CONFIG_DIR` は独立させた。4トラック、4クリップ、192 MIDIノートの検証用プロジェクトを、実バックエンドのCommandBusとReact UI（Chromium）から操作した。修正結果は[制作監査の修正と検証](2026-09-07_song-audit-fixes.md)を参照する。

## 確認した問題

### 1. 音声処理の予算超過がステータスバーに出ない（中）

制作中にバックエンドが `Xrun` を1件記録した。ブロック予算は5.333333 msで、実測は5.983709 msだった。
`after-playback.json` と `before-reload.json` には記録が残っている。しかし画面下部は「No warnings」と表示し、UI snapshotの `notices` は空だった。

再現と確認の手順は次のとおり。

1. 曲を制作し、再生・書き出し・UIを操作する。
2. `floatctl … state` の `backend.events` にXrunがあることを確認する。
3. 同じ時点のUIのステータスバーと比べる。画像は `arrangement.png` と `final-ui.png`。

原因は `apps/desktop/src/App.tsx:4123` にある。警告件数は `media_issues` だけを数えており、音声処理の履歴は含まれない。そのため「No warnings」は、音声状態にも問題がないという解釈を招きやすい。
メディア警告と音声処理の警告を区別し、Xrun履歴へ辿れる導線を設けるとよい。

観測条件: debug環境での単発の観測。再現頻度とrelease時の性能は測定していない。今回のキャプチャ欠落は0だったが、実機での音切れは確認していない。

### 2. 構成マーカーの名前が画面に出ない（中・制作上の使い勝手）

Intro、Groove、Theme、Final phraseを追加してFitを押すと、4つとも同じ橙色の点になる。
DOMでは、各 `.timeline-marker` の `textContent` が空で、幅は10 pxである。名前は `title` 属性にしかない。

再現の手順は次のとおり。

1. 異なる位置に名前付きマーカーを複数作る。
2. 全曲表示にして構成を確認する。
3. ホバーしないと、どの点がどのセクションか分からない。

原因は `apps/desktop/src/Timeline.tsx:1019` の要素にテキストがないことである。自己終了のdivになっている。画像 `piano-clicked.png` と `final-ui.png` にも、4つの点が写っている。
マーカー名を常時表示し、重なるときだけ省略すれば、アレンジの見通しがよくなる。データは失われていない。UIの制約として扱う。

### 3. floatuiの通常のCSS指定が二重引用符で失敗する（中・自動制作と検証の経路）

実際のSolo操作で再現した。

```bash
node apps/desktop/scripts/floatui.mjs --project "$P" click 'button[aria-label="Night melody, Solo"]'
```

結果は `SyntaxError`。渡したCSS全体を未エスケープのまま `[data-testid="…"]` に埋め込むため、本来のCSSを試す前に失敗する。
該当箇所は `apps/desktop/scripts/floatui.mjs:348`。`type` にも同じ構造がある（動作を確認したのは `click` のみ）。

単一引用符に変えると、同じボタンのSoloのオン・オフが成功し、バックエンドでも値が一致した。

```bash
node apps/desktop/scripts/floatui.mjs --project "$P" click "button[aria-label='Night melody, Solo']"
```

公式ガイドの `button:has-text('…')` 以外に、通常のCSSも受け付けるようにする必要がある。そのためには、test-id照合を文字列として安全に扱う必要がある。

## 再現条件と除外した原因

- ベースクリップのピアノロールは「56 notes」なのに空に見えた。先頭2小節が休符で、初期の水平表示にノートが入らないためである。ベース開始位置までスクロールすると表示と選択ができた。データは保持されている。「ノートにフィット」を使うと、ノートの位置を迷わず確認できる。
- 120→100 BPMの試行では、MIDIはmusical extent、取り込んだドラムはsamples extentのままだった。オーディオの自動テンポ追従を期待すると拍がずれる。これは絶対時間クリップのモデルと整合しており、バグとは扱わない。
- 最初のUI起動失敗は、再起動前の接続情報を持つViteを検証環境で再利用したことが原因だった。UIを閉じて開き直すと解消した。製品の起動不能には数えない。
- 非同期書き出しの完了前に検証スクリプトがshutdownした比較は無効として除外する。WAVサイズとRIFFヘッダーの確定を待って再実行した結果を用いる。

## 保存・再生・UIの検証結果

- `cargo build -p float-desktop -p float-tools --bins`：成功。
- MIDI作成、192ノート追加、ドラムのimport、音量調整、リバーブ挿入、3点のフェーダーautomation、4マーカー、保存に成功。
- Pan `0 → 0.35 → Undo 0 → Redo 0.35`、再Undo、テンポ変更とUndoに成功。
- UIからメロディーのSoloをオン・オフでき、backendのsolo値も一致した。
- 最終保存時はrevision 24、4トラック、4クリップ。再読込でtracks（notes / effects / automationを含む）、markers、tempo_changes、meter_segments、sends、sample_rateが完全に一致した。media_issuesはなく、未保存の変更もない。
- RT録音：481,280 frames、peak 0.416224、RMS 0.0679724、dropped_samples 0、non_finite 0。
- ループ範囲は `[384000, 576000)` samples。10回の位置観測がすべて範囲内で、折り返しを2回観測した。496,640 frames、peak 0.401712、RMS 0.0808828、dropped_samples 0、non_finite 0。
- 完成WAV：stereo PCM24、48 kHz、1,632,000 frames、34秒（32秒＋tail 2秒）。peak 0.424661、RMS 0.0755133、true peak −7.5625 dBTP、integrated −23.7077 LUFS、non_finite 0、discontinuities 0。
- 再読込後の完成WAVは、保存前とバイト単位で一致した。SHA-256は `84d0004b4ab061c0f08476c187950ee63a4260ac65e9f5880a2c932cc8523db3`。`render-comparison.json` に記録している。
- UI取得時の `errors == []`。Solo後のrevisionは、UIとバックエンドの両方で19。最終のUI snapshotとバックエンドは、どちらも24。

再現の主要スクリプトは `compose.py` と `finish.py`。全RPCのリクエストとレスポンスは `operations.jsonl` にある。`compose.py` は新しい空の検証プロジェクトを前提とする。
`verify.py` は誤ったseek引数が残っており、そのままでは完走しない。手順は `operations.jsonl` を正とする。

検証範囲：NullBackendとChromium。実オーディオ機器、WKWebView、外部プラグイン、聴取評価は対象外。workspace全体の品質ゲートは、修正レポートに記録している。
