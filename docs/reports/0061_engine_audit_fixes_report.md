# 0061 エンジン監査修正レポート

## 実装結果

### センド二重レンダリング修正

`CompiledGraph` のコンパイル時に、各トラック×最大ブロックフレーム分のステレオ `AtomicU32` スクラッチを事前確保した。RT レンダリング中の allocation / lock は追加していない。

新しいデータフローは次のとおり。

1. Audio/MIDI トラックを1回だけレンダーし、processors → track gain/pan/mute 後のポストフェーダー値をスクラッチへ保存する。
2. 各センドはソースを再レンダーせず、保存済みスクラッチ値に send gain を掛けて destination Bus 単位で合算する。
3. Bus 合算入力を Bus processors → Bus gain/pan/mute の順で処理し、Bus 出力をスクラッチへ保存する。
4. Audio/MIDI のドライ出力と Bus リターンを合算する。
5. Master があれば Master processors → Master gain/pan/mute を適用して最終出力とする。

ブロック処理型の retained CLAP / sandbox 経路も、ソース、Bus、Master の各段で入力ブロックを作ってから一度だけ process する。スクラッチは各ブロック開始時にゼロクリアする。

### Bus チェーン

Bus はセンド合算後に processors を通り、その後 `apply_mix` で gain/pan/mute とメーターを処理する。現在のコアコマンド検証が許可するルーティングに合わせ、コンパイル対象は1段の Audio/MIDI → Bus のみとした。Bus → Bus と循環ルーティングはサポート対象外で、persisted data に存在してもコンパイル時に除外する。

### Master トラック

Master を通常の compiled track として取り込み、指定された mixer master（未指定時は唯一の Master track）へ全ドライ/Bus出力を渡すようにした。builtin に加え、既存の retained CLAP / sandbox 経路も段階処理できる。volume/pan は既存の mix ramp を通り、mute、preview/update、processors、post-fader meter が反映される。

Master がない従来プロジェクトは従来どおり Audio/MIDI と Bus の合算を直接出力する。0 dB・エフェクトなし相当を含む回帰テストでビット一致を確認した。

### デノーマル対策

- `float-plugin` の RT ThreeBandEq atomic OnePole state を、絶対値 `1e-20` 未満でゼロ化するよう変更。
- `float-plugin` の RT Compressor envelope に同じ f64 フラッシュを追加。
- `float-dsp` の ThreeBandEq OnePole state と Compressor envelope に同じ対策を追加。

## 変更ファイル

- `crates/float-engine/src/graph.rs`
- `crates/float-engine/tests/playback_phase0.rs`
- `crates/float-plugin/src/lib.rs`
- `crates/float-dsp/src/lib.rs`
- `docs/reports/0061_engine_audit_fixes_report.md`

`apps/desktop` のフロントエンドソースは変更していない。作業開始前から存在した他エージェントの変更も保持した。

## 追加した回帰検証

- 1 ms delay を挿した送信元のインパルス応答が、センド有無で同じサンプル位置・同じ状態遷移になること。
- unity Bus リターン時に、センドあり出力がセンドなし出力の厳密な2倍になり、ソース出力を再利用していること。
- send callback 経路が `assert_no_alloc` を維持すること。
- Compressor makeup gain を挿した Bus のリターンへ FX が反映されること。
- Master processors、volume、mute が最終出力へ反映されること。
- Master の post-fader 値が track meter に現れること。
- Master なしの従来プロジェクト出力がビット一致すること。

## 検証結果

- `cargo build`: PASS
- `cargo clippy --workspace -- -D warnings`: PASS
- `cargo fmt --check`: PASS
- `cargo test`: PASS
- `cd apps/desktop && npx tsc -b`: PASS
- `cd apps/desktop && npm run build`: PASS
- `cd apps/desktop && npx vitest run`: PASS（14 files / 57 tests）
- `cargo test -p float-engine`: PASS（Engine integration 47 passed / 2 ignored を含む）
- `git diff --check -- crates docs/reports/0061_engine_audit_fixes_report.md`: PASS

補足: ワークツリー全体の `git diff --check` は、並行編集中の `apps/desktop/src/App.tsx` にある末尾空白で失敗する。このファイルは本タスクの対象外であり、変更していない。指定された build / TypeScript / Vitest はすべて PASS している。

## 残課題

- Bus → Bus の多段ルーティングは未サポート。将来対応する場合は、compile 時のトポロジカルソートと循環検出を追加し、段ごとに同じスクラッチデータフローを適用する必要がある。
- compiled scratch capacity は既存 hosted processor 上限と同じ 4096 frames。RT/backend と offline export は既存どおりこの上限以下のブロックで呼び出す前提である。

git commit は作成していない。
