# 0077 MIDI ピアノロール入力・スクロール修正報告

## 結論

ピアノロールを arrangement から独立した固定 dock / scroll container に変更し、Draw tool の 1 click で MIDI note を入力できるようにした。入力、選択、移動、リサイズ、velocity、CC、keyboard shortcut の隣接不具合も修正した。

## 主な修正

- editor pane を固定 flex layout にし、timeline と bottom dock が viewport を分け合う構造へ変更した。
- Piano Roll workspace に確定した内部領域、`overscroll-behavior: contain`、wheel propagation 停止を追加した。
- Draw / Select tool を可視化し、Draw を既定にした。Draw は 1 click、Select は double-click で note を作れる。
- note 作成位置・pitch・length、drag、resize、duplicate、CC event を clip 範囲内へ制限した。
- Piano Roll workspace 自身へ focus を移し、Delete、Cmd/Ctrl+A、Cmd/Ctrl+D、矢印、Escape を同領域内で消費するようにした。
- Core の逐次 batch 適用に合わせ、two-axis note drag は time move 後の note value で transpose するよう修正した。
- CC の value update を time move より先に行い、sort 後の index ずれを防いだ。
- clip / backend state 更新時に stale note / event selection を破棄・照合するようにした。
- velocity lane は bar 付近の click で対象 note を選んで編集できるようにした。
- E2E の両 launch provider に `--new-project` を追加し、起動時 chooser を回避する回帰 test を追加した。

## 実画面確認

- 非対話引数で新規 `.floatproj` を起動。
- MIDI track と 4 小節 MIDI clip を作成。
- Draw tool の 1 click で C4 note が作成され、`1 notes (1 selected)` になることを確認。
- Piano Roll を下へ scroll し、arrangement の track / clip が同じ位置のまま鍵盤 pitch だけ変わることを確認。
- scroll 後の click で G#3 note が作成されることを確認。
- note を時間・音程方向へ同時 drag し、G#3 から A3 へ更新されることを確認。
- Backspace で note が 0 件になり、MIDI clip は残ることを確認。

## 検証結果

- Frontend unit tests: 19 files / 97 tests pass。
- Frontend typecheck + production build: pass。
- Rust desktop tests: 23 tests pass（unit 3、capability 1、facade 9、release purity 6、startup 4）。
- `cargo fmt --check`: pass。
- `cargo clippy -p float-desktop --all-targets -- -D warnings`: pass。
- macOS debug app bundle build: pass。
- macOS 実画面 smoke test: pass。

## 継続改善候補

- Piano keyboard click / external MIDI input の audition feedback。
- velocity / CC lane の表示・非表示と高さ resize。
- note copy / cut / paste と paste cursor の標準化。
- structural value identity ではなく安定した note ID を Core model に導入する長期移行。

