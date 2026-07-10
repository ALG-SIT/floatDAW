# 0044 Arrangement Editing and Fixes 実装レポート

## 実装結果

### Part 1: 描画不具合と横ズーム

- プレイヘッドを WebGL 下層から最上位の 2D overlay canvas へ移し、停止中を含めて現在位置の縦線とルーラーマーカーを常時描画するようにした。
- viewport に DPR と実テンポを明示し、canvas backing store、ルーラー高、レーン高、フォント、ヒットテストを同じ物理ピクセル座標系に統一した。RAF 内で WebGL canvas と overlay canvas の両方を CSS サイズ・DPR 変化へ追従して resize する。
- audio peak は「現在の可視ソース区間だけ」ではなくクリップが参照する source range 全体を一つの cache entry として問い合わせるようにした。ズームインで必要 bin 数が増えた場合は最大 8,192 bins まで段階的に再取得する。波形の source frame とクリップ全幅の対応は `fullX` / `fullW` から算出する。
- ツールバーへ Zoom In / Zoom Out / Fit、Snap selector、Follow toggle を追加した。Cmd/Ctrl+=、Cmd/Ctrl+-、Shift+F、Ctrl/Cmd+wheel に対応した。
- project end と表示幅を表す水平 range slider を追加し、直接水平スクロールできるようにした。

### Part 2: クリップ編集

- ドラッグ時の縦レーン差分を計算し、audio は audio、MIDI は MIDI の互換トラックに限って `move_clip.track` へ移動先を設定する。複数選択時も同じトラック差分でプレビューし、pointer-up で一つの batch に確定する。
- Cmd/Ctrl+C/X/V/D と Alt+drag を実装した。clipboard はフロントメモリ内に clip content、extent、相対配置、元トラックを保持する。audio は同じ `media_id`、MIDI は notes を deep copy し、追加時は `crypto.randomUUID()` を割り当てる。
- 右クリックメニューへ Cut / Copy / Paste / Duplicate / Split at Playhead / Delete を追加した。従来の S split、Delete/Backspace も維持した。
- ルーラーの click/drag を `{ action: "seek", sample }` に接続した。再生中にプレイヘッドが表示右端 90% を越えると左側に余白を残して追従し、Follow で無効化できる。
- 固定 120 BPM を廃止し、project の `tempo_bpm` を snap とルーラーへ渡すようにした。Off / Bar / Beat / Auto を実装し、Auto は表示上の beat 幅に応じて bar / beat / 1/4 beat を選ぶ。ルーラーは小節番号と、十分に拡大した場合は拍番号を描画する。
- selection を `Set<string>` と last-selected ID に分離した。Shift+click の追加・解除、空白 drag のラバーバンド選択、一括移動・削除・コピー・複製を実装した。Clip Inspector / Piano Roll は last-selected clip を対象にする。
- 一括操作は一つの `Batch.commands` にまとめた。delete を含む batch は既存の `confirm_destructive`、それ以外は既存の `apply_batch` を通るため、undo/redo/draft の境界を維持している。

## Part 1 の根本原因

### 再生バーが見えなかった原因

0043 で追加された HTML の `.timeline-region-layer` は `z-index: 1` で WebGL canvas より上にある一方、プレイヘッドは WebGL の quad としてクリップ本体より先に同じ下層へ描画されていた。このため特にクリップ上では HTML region 背景に覆われた。また renderer 内の `RULER_HEIGHT_PX = 24` は物理 canvas 上でも 24 のまま、Timeline 側の lane height と pointer 座標は DPR 倍されており、DPR != 1 では overlay、ルーラー、レーンの原点が一致しなかった。

修正ではプレイヘッドを DOM region より上の overlay canvas に最後に描画し、viewport の `dpr` を全 renderer 計算に適用した。resize 判定も両 canvas の backing size を検査するため、停止・再生、zoom、scroll、DPR/レイアウト変化で同じ座標になる。

### 波形が一部分しか描画されなかった原因

旧 `loadVisiblePeaks` は可視 viewport に対応する source range だけを query しながら、cache key を clip ID 一つだけにしていた。scroll、Fit、resize、zoom で必要 range が変わるたびに単一 entry が部分範囲へ置換され、描画側はその entry が表す区間だけを `peakX` / `peakW` に展開する。この「部分 range の単一キャッシュ」と viewport 変化の組み合わせにより、クリップ全体が見えても以前取得した冒頭などの一部分にしか bins が存在しない状態が発生した。CSS px と物理 px の混在は bins 数にも倍率差を加えていた。

修正では一 entry が必ず clip の全 source range を表す invariant に変更した。bin 密度だけをズームに応じて再取得し、`clipToPixels` の unclipped `fullX/fullW` へ全 source range を対応させるため、viewport のどこを表示しても波形の横方向 coverage が欠けない。

### 横ズームが実質使えなかった原因

操作経路が Ctrl/Cmd+wheel のみで、WKWebView の wheel/pinch 入力差を補う UI、keyboard route、全体表示、現在範囲の表示が存在しなかった。また pointer anchor の計算が event target の矩形と DPR を混在させていた。

修正では CSS px の pointer anchor と samples-per-CSS-pixel に統一し、button、keyboard、wheel、Fit、range slider の独立した操作経路を用意した。

## 設計判断

- Rust command/diff を変更せず、既存の `move_clip`、`add_clip`、`split_clip`、`trim_clip`、`delete_clip` と batch facade のみを使用した。
- snap、paste group 配置などは `arrangementEditing.ts` の純粋関数へ分離し、UI event から独立してテストした。
- 4/4 拍子を現行 constant-tempo project model の ruler/snap 前提とした。tempo は state の実値を使い、120 BPM の固定値は残していない。
- drag 中は project state を変更せず、ref 上の delta と派生 preview tracks のみを描画する。

## 既知の制限

- 拍子情報は project model に未提供のため ruler と Bar snap は 4/4 前提である。
- clipboard は Timeline component のメモリ内にあり、アプリ再起動や別 project には持ち越さない。
- 現行 `add_clip` payload は fades / clip gain を受け取らないため、copy/duplicate は content、extent、配置を複製するが clip gain と fades は command 側既定値になる。
- peak detail は renderer の quad 上限を守るため 1 clip あたり最大 8,192 bins である。

## テスト結果

実行日: 2026-07-10

- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `npx tsc -b --pretty false` (`apps/desktop`): PASS
- `npm test` (`apps/desktop`): PASS（5 files、18 tests）
- `npm run build` (`apps/desktop`, `tsc -b && vite build`): PASS
- `git diff --check`: PASS

追加テストでは実 tempo の beat sample 計算、Auto snap の zoom 閾値、quantize、複数 clip の paste point と相対間隔保持、および既存の viewport clipping geometry を確認した。
