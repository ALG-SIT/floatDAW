# 0061 エンジン監査修正レポート

## 実装の結果

### センドの二重レンダリングの修正

`CompiledGraph` のコンパイル時に、各トラックの、最大ブロックのフレーム数分のステレオ `AtomicU32` スクラッチを事前に確保する。RT のレンダリング中には、メモリ確保も lock も追加していない。

新しいデータフローは次のとおり。

1. Audio / MIDI トラックを一度だけレンダリングする。processors → track gain / pan / mute の後のポストフェーダー値を、スクラッチへ保存する。
2. 各センドは、ソースを再レンダリングしない。保存済みのスクラッチの値に send gain を掛け、送り先の Bus 単位で合算する。
3. Bus の合算入力を、Bus processors → Bus gain / pan / mute の順で処理する。Bus の出力をスクラッチへ保存する。
4. Audio / MIDI のドライ出力と、Bus のリターンを合算する。
5. Master があれば、Master processors → Master gain / pan / mute を適用して、最終出力とする。

ブロック処理型の保持型（retained）CLAP とサンドボックスの経路も、ソース、Bus、Master の各段で入力のブロックを作り、一度だけ process する。スクラッチは各ブロックの開始時にゼロクリアする。

### Bus のチェーン

Bus は、センドの合算の後に processors を通る。その後、`apply_mix` で gain / pan / mute とメーターを処理する。現在の Core のコマンド検証が許可するルーティングに合わせた。コンパイルの対象は、1段の Audio / MIDI → Bus だけである。Bus → Bus と Bus の循環はサポート対象外で、永続化されたデータに存在しても、コンパイル時に除外する。

### Master のトラック

Master を、通常のコンパイル済みトラックとして取り込む。指定された mixer の master（未指定のときは唯一の Master トラック）へ、すべてのドライと Bus の出力を渡す。内蔵 processor に加え、既存の保持型 CLAP とサンドボックスの経路も段階的に処理できる。volume / pan は既存の mix の ramp を通る。mute、プレビュー / 更新、processors、フェーダー後のメーターが反映される。

Master がない従来のプロジェクトは、従来どおり Audio / MIDI と Bus の合算を直接出力する。0 dB・エフェクトなしに相当する場合を含む回帰テストで、ビット一致を確認した。

### デノーマル対策

- `float-plugin` の RT ThreeBandEq の atomic な OnePole の状態を、絶対値が `1e-20` 未満のとき 0 にするように変えた。
- `float-plugin` の RT Compressor の envelope にも、同じ f64 のフラッシュを加えた。
- `float-dsp` の ThreeBandEq の OnePole の状態と、Compressor の envelope に、同じ対策を加えた。

## 変更ファイル

- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-plugin/src/lib.rs`
- `crates/float-dsp/src/lib.rs`
- `docs/reports/0061_engine_audit_fixes_report.md`

`apps/desktop` のフロントエンドのソースは変更していない。

## 追加した回帰の検証

- 1 ms の delay を挿したソースのインパルス応答が、センドの有無で同じサンプル位置と同じ状態遷移になること。
- unity の Bus のリターンのとき、センドありの出力が、センドなしの出力の厳密に2倍になること。ソースの出力を再利用していることの確認。
- センドの callback 経路が、`assert_no_alloc` を維持すること。
- Compressor のメイクアップゲインを挿した Bus のリターンへ、エフェクトが反映されること。
- Master の processors、volume、mute が、最終出力へ反映されること。
- Master のポストフェーダー値が、トラックのメーターに現れること。
- Master のない従来のプロジェクトの出力が、ビット一致すること。

## 検証の結果

実装時点（0061）の結果である。

- `cargo build`：成功
- `cargo clippy --workspace -- -D warnings`：成功
- `cargo fmt --check`：成功
- `cargo test`：成功
- `cd apps/desktop && npx tsc -b`：成功
- `cd apps/desktop && npm run build`：成功
- `cd apps/desktop && npx vitest run`：成功（14ファイル、57テスト）
- `cargo test -p float-engine`：成功（Engine の結合テストで 47 件成功、2 件が ignored）
- `git diff --check -- crates docs/reports/0061_engine_audit_fixes_report.md`：成功

補足：作業ツリー全体の `git diff --check` は、対象外の `apps/desktop/src/App.tsx` の末尾の空白で失敗する。このファイルはこの修正の対象外であり、変更していない。指定された build、TypeScript、Vitest はすべて成功している。

## 残課題

- Bus → Bus の多段ルーティングは未サポート。対応する場合は、コンパイル時のトポロジカルソートと循環の検出を加える必要がある。そのうえで、段ごとに同じスクラッチのデータフローを適用する。
- コンパイル済みスクラッチの容量は、既存のホスト型 processor の上限と同じ 4096 フレーム。RT、backend、オフラインのエクスポートは、既存のとおり、この上限以下のブロックで呼び出す前提である。
