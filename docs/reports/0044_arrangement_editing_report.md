# Arrangement の編集と不具合修正 実装レポート

## 実装結果

### 第 1 部: 描画の不具合と横ズーム

- プレイヘッドを WebGL の下層から、最上位の 2D overlay canvas へ移した。停止中も含めて、現在位置の縦線とルーラーのマーカーを常に描画する。
- viewport に DPR と実際のテンポを明示した。canvas の backing store、ルーラーの高さ、レーンの高さ、フォント、ヒットテストを同じ物理ピクセルの座標系に揃えた。RAF の中で、WebGL canvas と overlay canvas の両方を、CSS サイズと DPR の変化に合わせてリサイズする。
- audio の peak は、表示中の区間だけではなく、クリップが参照する source range 全体を一つのキャッシュの単位として問い合わせる。ズームインで必要な bin 数が増えた場合は、最大 8,192 bins まで段階的に再取得する。波形の source frame とクリップ全幅の対応は、`fullX` と `fullW` から算出する。
- ツールバーに Zoom In、Zoom Out、Fit、Snap の選択、Follow の切り替えを追加した。Cmd/Ctrl+=、Cmd/Ctrl+-、Shift+F、Ctrl/Cmd+wheel に対応する。
- プロジェクトの終端と表示幅を表す水平の range slider を追加し、直接水平にスクロールできるようにした。

### 第 2 部: クリップの編集

- ドラッグ中は縦のレーンの差分を計算する。audio は audio のトラックへ、MIDI は MIDI のトラックへ、互換のあるトラックにだけ移動先を `move_clip.track` で設定する。複数選択でも同じトラックの差分でプレビューし、pointer-up で一つの batch として確定する。
- Cmd/Ctrl+C、X、V、D と Alt+drag を実装した。clipboard はフロントエンドのメモリ内に、clip の content、extent、相対配置、元のトラックを保持する。audio は同じ `media_id` を使い、MIDI は notes を deep copy する。貼り付けの際は `crypto.randomUUID()` で新しい ID を割り当てる。
- 右クリックメニューに Cut、Copy、Paste、Duplicate、Split at Playhead、Delete を追加した。従来の S による split と Delete/Backspace も維持する。
- ルーラーのクリックとドラッグを `{ action: "seek", sample }` に接続した。再生中にプレイヘッドが表示範囲の右端 90% を越えると、左側に余白を残して追従する。Follow を切ると追従しない。
- 固定の 120 BPM を廃止した。プロジェクトの `tempo_bpm` を snap とルーラーに渡す。Off、Bar、Beat、Auto を実装した。Auto は、表示上の beat の幅に応じて bar、beat、1/4 beat を選ぶ。ルーラーは小節番号を描画し、十分に拡大したときは拍番号も描画する。
- 選択の状態を `Set<string>` と、最後に選択したクリップの ID に分けた。Shift+click で追加と解除、空白のドラッグでラバーバンド選択、一括の移動、削除、コピー、複製を実装した。Clip Inspector と Piano Roll は最後に選択したクリップを対象にする。
- 一括操作は一つの `Batch.commands` にまとめる。削除を含む batch は既存の `confirm_destructive` を通し、それ以外は既存の `apply_batch` を通す。そのため、undo、redo、draft の境界を保つ。

## 第 1 部の不具合の原因

### 再生バーが見えなかった原因

前回の変更（0043）で追加された HTML の `.timeline-region-layer` は `z-index: 1` で、WebGL canvas より上にあった。一方、プレイヘッドは WebGL の quad としてクリップ本体より先に、同じ下層へ描画されていた。そのため、特にクリップの上では HTML の region の背景に覆われて見えなかった。
また、renderer 内の `RULER_HEIGHT_PX = 24` は物理 canvas の上でも 24 のままだった。一方、Timeline 側のレーンの高さと pointer の座標は DPR 倍されていた。そのため DPR が 1 でない場合、overlay、ルーラー、レーンの原点が一致しなかった。

修正では、プレイヘッドを DOM の region より上の overlay canvas に最後に描画する。viewport の `dpr` を、すべての renderer の計算に適用した。リサイズの判定も、両方の canvas の backing size を検査するようにした。これにより、停止と再生、zoom、スクロール、DPR とレイアウトの変化のいずれでも、同じ座標になる。

### 波形が一部分しか描画されなかった原因

旧 `loadVisiblePeaks` は、可視の viewport に対応する source range だけを問い合わせていた。また、キャッシュのキーはクリップの ID 一つだけだった。そのため、スクロール、Fit、リサイズ、zoom で必要な range が変わるたびに、単一のエントリが部分的な範囲に置き換わった。描画側は、そのエントリが表す区間だけを `peakX` と `peakW` に展開する。
この「部分的な range の単一キャッシュ」と、viewport の変化が組み合わさった結果、クリップ全体が見えていても、以前に取得した冒頭などの一部分にしか bins が存在しない状態が生じた。また、CSS px と物理 px が混在していたため、bins の数にも倍率の差が加わっていた。

修正では、一つのエントリが必ずクリップの全 source range を表す、という不変条件に変えた。ズームに応じて bin の密度だけを再取得する。`clipToPixels` の unclipped な `fullX` と `fullW` に、全 source range を対応させる。これにより、viewport のどこを表示しても、波形の横方向の被覆が欠けない。

### 横ズームが実質的に使えなかった原因

操作の経路が Ctrl/Cmd+wheel だけだった。WKWebView の wheel と pinch の入力の差を補う UI、keyboard の経路、全体表示、現在の表示範囲の表示が、いずれも存在しなかった。また、pointer の anchor の計算では、event target の矩形と DPR が混在していた。

修正では、pointer の anchor を CSS px と samples-per-CSS-pixel に統一した。そのうえで、button、keyboard、wheel、Fit、range slider の、それぞれ独立した操作経路を用意した。

## 設計判断

- Rust の command と diff は変更せず、既存の `move_clip`、`add_clip`、`split_clip`、`trim_clip`、`delete_clip` と batch の入口だけを使う。
- snap や paste の group 配置などは、`arrangementEditing.ts` の純粋関数に分離した。UI のイベントとは独立してテストする。
- 4/4 拍子を、現行の定テンポのプロジェクトモデルにおけるルーラーと snap の前提とした。テンポは state の実値を使い、120 BPM の固定値は残していない。
- ドラッグ中はプロジェクトの state を変更しない。ref 上の差分と、そこから導いたプレビュー用のトラックだけを描画する。

## 既知の制限

- 拍子の情報はプロジェクトモデルに含まれないため、ルーラーと Bar の snap は 4/4 を前提とする。
- clipboard は Timeline コンポーネントのメモリ内にあるため、アプリを再起動すると消える。別のプロジェクトへは持ち越さない。
- 現行の `add_clip` の payload は fades と clip gain を受け取らない。そのため、copy と duplicate は content、extent、配置を複製するが、clip gain と fades は command 側の既定値になる。
- peak の詳細は、renderer の quad の上限を守るため、クリップあたり最大 8,192 bins に制限する。

## テスト結果

- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `npx tsc -b --pretty false`（`apps/desktop`）: PASS
- `npm test`（`apps/desktop`）: PASS（5 files、18 tests）
- `npm run build`（`apps/desktop`、`tsc -b && vite build`）: PASS
- `git diff --check`: PASS

追加したテストでは、実際のテンポによる beat の sample 計算、Auto snap の zoom の閾値、quantize、複数クリップの貼り付け位置と相対間隔の保持、既存の viewport のクリッピングの幾何を確認した。
