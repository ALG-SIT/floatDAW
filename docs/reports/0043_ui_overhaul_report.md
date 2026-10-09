# UI オーバーホール 実装レポート

## 実装結果

### Rust バックエンド

- `CommandKind::RenameTrack` と `Command::RenameTrack { track, name }` を追加した。
- 空文字と存在しないトラックは、既存の validation 経路で拒否する。適用は `CommandBus` の dry-run と commit の経路だけを通す。
- StructuredDiff は、対象トラックの完全な `Track` を before と after に格納する。旧名と新名に加えて、変更されていない状態も監査できる。既存の snapshot の undo と redo、および draft と整合する。
- 公開する command schema、capability catalog、`CommandImpl`、構造変更の判定、TypeScript の `Command` union を更新した。
- compiled graph の各トラックに、L と R の `AtomicU32` の peak accumulator を追加した。各サンプルの effect 処理、gain、pan の後（post-fader）で絶対値の最大を CAS で記録する。
- Service と Tauri に `query_track_meters` を追加した。問い合わせは accumulator を `swap(0)` で取り出し（ドレイン）、`track_id`、`peak_l`、`peak_r`（linear amplitude）を返す。

### Desktop UI

- Arrangement は、約 200 px のトラックヘッダ列と既存の Timeline の 2 列構成にした。両列は同じ縦スクロールのコンテナ内にあり、80 px のレーン高と 24 px のルーラー高を共有する。
- TrackHeader には、選択、色帯、種別、インラインのリネーム、Gain と Pan の knob、M と S、水平の meter、削除メニューを実装した。末尾に Audio と MIDI のトラック追加ボタンを置いた。
- 決定的な共通のカラーパレットを追加した。ヘッダと Timeline の clip の DOM overlay に、同じトラックの index 色を適用する。
- 実際に切り替わる下部ドック（Mixer、Device Chain、Piano Roll、Clip）を実装した。静的な device のモックと旧 track card の UI は、JSX から削除した。
- Mixer は、トラックのチャンネルストリップを横に並べ、bus と master は右側に置く。ストリップは、選択、リネーム、Pan、非線形の dB フェーダー、縦の meter、M と S を提供する。
- Device Chain は、選択中のトラックの `effects`、パラメータのメタデータ、プラグインの状態を使う。enable と bypass、retry、パラメータの commit を既存のコマンドに接続した。トラックが未選択のときは空の状態を表示する。
- `Fader`、`Knob`、`PeakMeter`、`TrackHeader`、`dbMapping`、`trackColors` を共通コンポーネントとして追加した。
- キーボード操作を追加した。入力中を除き、Space で再生と停止、Cmd/Ctrl+Z で undo、Cmd/Ctrl+Shift+Z で redo を行う。Timeline の S（split）と Delete は維持する。
- 旧 track card 専用だった effect パラメータの draft state と、`.tracks`、`.track-card`、automation lane などの未参照の CSS を削除した。新しい TrackHeader、Mixer、Device Chain が使う共有のコマンド、state、CSS は残した。

## 設計判断

- meter は push のイベントではなく、polling API で値を取得する。既存のイベント配信スレッドに 30 Hz のタイマーを追加せず、RT graph の atomics と UI の 33 ms の polling だけで責務を分けられるためである。
- RT 側は `f32::to_bits` の値を `AtomicU32` に保存する。非負の peak は bit の順序がそのまま大小になるため、その性質を使って最大値を更新する。ロック、heap の確保、I/O、syscall は追加していない。
- meter の問い合わせのたびに peak をリセットする。表示側は、値が欠けたり停止したりしたときに、安全に無表示にする。Tauri の invoke が失敗しても UI では握りつぶし、編集操作を妨げない。
- Gain と Pan は、操作中だけ React のローカル draft を更新する。pointer-up、wheel、直接入力の完了時にだけ `set_track_param` を commit する。ドラッグのサンプルごとに履歴を作ることを避けるためである。
- Rename は `TrackParam` に文字列を混ぜず、独立したコマンドとした。command vocabulary、diff、permission、capability の意味を明確に保つためである。
- フェーダーのマッピングは、-90 dB を下限、+6 dB を上限、0 dB を travel の 78% とする区分関数とした。逆関数も同じモジュールに置く。

## 既知の制限

- meter は、UI の polling 間隔の中での最大値である。ラウドネスメーターや true-peak ではない。停止中は新しい peak が生じない。
- PeakMeter の hold と clip の状態は UI コンポーネントのローカル state であり、プロジェクトには保存されない。
- Audio と MIDI の追加では、空のトラックを作る。従来の「MIDI の追加時に空の clip も同時に作る」動作は、下部ドックの追加ボタンでは行わない。
- トラックの並べ替え、send と routing、record arm、automation lane の編集は、要件どおり対象外である。
- E2E は、native desktop の binary と WebDriver の環境が必要なため、今回は実行していない。DOM と API の整合は、TypeScript、Vitest、production build で検証した。

## テスト結果

- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo test -p float-core`: PASS（unit 5、command bus 25、time/clip 11）
- `cargo test -p float-engine`: PASS（合計 45 件成功、3 件 ignored。release-only の計測などの既定の ignore を含む）
- `cargo clippy -p float-core -p float-engine -p float-desktop --all-targets -- -D warnings`: PASS
- `npx tsc -b --pretty false`（`apps/desktop`）: PASS
- `npm test`（`apps/desktop`）: PASS（4 files、15 tests。db mapping の unity 位置、往復、境界を含む）
- `npm run build`（`apps/desktop`、`tsc -b && vite build`）: PASS
- `git diff --check`: PASS

リネームについては、トラック全体の before と after の diff、commit 後の名前、undo による旧名の復元、redo による新名の再適用を、専用のテストで確認した。既存の engine のテストスイートにより、RT callback の allocation-free、graph の swap、worker pool、plugin の経路に回帰がないことも確認した。
