# 0077: MIDI ピアノロール入力・スクロール修正

## 目的

ピアノロールのスクロールがアレンジメント全体へ伝播する問題と、MIDI ノート入力の入口が分からず実質的に入力できない問題を解消する。隣接する MIDI 編集操作も監査し、通常の打ち込みでデータ破損や意図しないクリップ操作が起きない状態にする。

## 確認した問題

1. bottom dock に確定した高さがなく、Piano Roll の巨大な鍵盤グリッドが editor pane 全体を伸ばしていた。
2. ノート作成は空白のダブルクリックだけで、ツール表示も操作説明もなかった。
3. ノート領域ではなく子要素へ focus を要求しており、MIDI 編集ショートカットが安定して受け取れなかった。
4. Delete / Backspace、Cmd/Ctrl+D が上位の timeline shortcut へ伝播し、ノート操作と同時に clip 操作を起こし得た。
5. 時間と音程を同時にドラッグした batch は、移動前の note value で transpose を要求するため Core の逐次適用で失敗し得た。
6. CC event の時刻と値を同時に変更すると、move 後の sort により index が変わって別 event の値を変更し得た。
7. clip 切替後に古い note / event selection が残り、次の編集が stale value で失敗し得た。
8. note 作成、移動、リサイズ、複製、CC 作成が clip 範囲外へ出られた。
9. 自動 UI test の起動設定が `--project` のみで、起動時の新規／既存選択を確実に回避する契約がなかった。

## 設計境界

- 既存の Core MIDI command 語彙を維持し、新しい UI 専用永続化形式を作らない。
- batch は Core が順番に適用することを前提に、後続 command の note value / event index を直前の状態に合わせる。
- Piano Roll、velocity lane、CC lane のデータ変更はすべて既存 `onApplyBatch` を通す。
- arrangement と Piano Roll は独立した明示的 scroll container とし、Piano Roll の wheel を親へ連鎖させない。
- 通常起動の新規／既存選択は維持し、E2E だけ `--project ... --new-project` で非対話起動する。

## 受け入れ条件

1. Draw tool が既定で表示され、空白を 1 click すると note が追加される。
2. Select tool でも空白の double-click で note を追加できる。
3. Piano Roll を縦に scroll しても arrangement の位置は変わらない。
4. scroll 後の位置でも表示 pitch と一致する note が追加される。
5. note の時間＋音程の同時 drag、resize、velocity、CC 時刻＋値変更が有効な batch になる。
6. Delete / duplicate / select-all / arrow move は Piano Roll 内で完結する。
7. note と event は clip 範囲外へ新規作成・移動されない。
8. clip 切替後に以前の selection を使った command を発行しない。
9. E2E 起動は project chooser を表示しない。

## 必須検証

- Piano Roll helper unit tests。
- Frontend 全 test、typecheck、production build。
- `cargo fmt --check`、desktop test、clippy `-D warnings`。
- macOS 実画面で MIDI track / clip 作成、1 click note input、内部 scroll、scroll 後 input、two-axis drag、note-only delete を確認する。

