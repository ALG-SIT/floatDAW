# 0043 UI Overhaul 実装レポート

## 実装結果

### Phase A: Rust バックエンド

- `CommandKind::RenameTrack` / `Command::RenameTrack { track, name }` を追加した。
- 空文字と存在しないトラックを既存の validation 経路で拒否し、適用は `CommandBus` の dry-run / commit 経路だけを通す。
- StructuredDiff は対象トラックの完全な `Track` を before / after に格納する。これにより旧名・新名に加えて変更されていない状態も監査可能で、既存の snapshot undo / redo と draft に整合する。
- published command schema、capability catalog、`CommandImpl`、構造変更判定、TypeScript `Command` union を更新した。
- compiled graph の各トラックに L/R の `AtomicU32` peak accumulator を追加した。各サンプルの effect 処理・gain・pan 後（post-fader）で絶対値の最大を CAS で記録する。
- Service / Tauri に `query_track_meters` を追加した。問い合わせは accumulator を `swap(0)` でドレインし、`track_id`, `peak_l`, `peak_r`（linear amplitude）を返す。

### Phase B: Desktop UI

- Arrangement を約 200 px のトラックヘッダ列と既存 Timeline の2列構成に変更した。両列は同一の縦スクロールコンテナ内にあり、80 px レーン高と24 pxルーラー高を共有する。
- TrackHeader に選択、色帯、種別、インラインリネーム、Gain/Pan knob、M/S、水平meter、削除メニューを実装した。末尾に Audio/MIDI track 追加ボタンを配置した。
- 決定的な共通カラーパレットを追加し、ヘッダと Timeline の clip DOM overlay に同じ track index color を適用した。
- 実際に切り替わる bottom dock（Mixer / Device Chain / Piano Roll / Clip）を実装した。従来の静的 device mock と旧 track card UI は JSX から完全に削除した。
- Mixer は track channel strip を横並びにし、bus/master を右側へ送る。strip は選択、リネーム、Pan、非線形dB fader、縦meter、M/Sを提供する。
- Device Chain は選択トラックの `effects` / parameter metadata / plugin health を使い、enable/bypass、retry、parameter commit を既存コマンドに接続した。未選択時は空状態を表示する。
- `Fader`, `Knob`, `PeakMeter`, `TrackHeader`, `dbMapping`, `trackColors` を共通コンポーネントとして追加した。
- Space（入力中を除く）で play/stop、Cmd/Ctrl+Z で undo、Cmd/Ctrl+Shift+Z で redo を追加した。Timeline 側の S split / Delete は維持した。
- フォローアップ修正で、旧 track card 専用だった effect parameter draft state と `.tracks` / `.track-card` / automation lane 等の未参照 CSS も削除した。新 TrackHeader / Mixer / Device Chain が使用する共有コマンド・state・CSS は維持した。

## 設計判断

- meter はイベント push ではなく task で許容された polling API を採用した。既存イベント配信スレッドへ30 Hz timerを追加せず、RT graph の atomics と UI の33 ms pollingだけで責務を分離できるためである。
- RT側は `f32::to_bits` を `AtomicU32` に保存し、非負peakの bit orderingを利用して最大値を更新する。ロック、heap allocation、I/O、syscallは追加していない。
- meter query時に peak をリセットし、表示側で欠落・停止時に安全に無表示となる設計にした。Tauri invoke失敗はUIで握りつぶし、編集操作を妨げない。
- Gain/Pan は操作中のみ React local draft を更新し、pointer-up / wheel / direct-entry完了時だけ `set_track_param` を commitする。ドラッグサンプルごとの履歴生成を避ける。
- Rename は `TrackParam` に文字列を混在させず独立Commandとした。command vocabulary、diff、permission、capabilityの意味を明確に保つためである。
- fader mapping は -90 dBを床、+6 dBを上限、0 dBを travel 78% とする区分関数にし、逆関数を同じモジュールに置いた。

## 既知の制限

- meter はUI polling間隔内の最大値であり、ラウドネスメーターやtrue-peakではない。停止中は新しいpeakが生成されない。
- PeakMeter の hold/clip state はUI component local stateで、projectには保存されない。
- Audio/MIDI追加は空トラックを作る。従来の「MIDI追加時に空clipも同時生成」はbottom dockの追加ボタンでは行わない。
- track reorder、send/routing、record arm、automation lane編集はtask記載どおりスコープ外。
- E2Eはnative desktop binaryとWebDriver環境を必要とするため、この実行では起動していない。TypeScript、Vitest、production buildでDOM/API整合を検証した。

## テスト結果

実行日: 2026-07-10

- `cargo fmt --all -- --check`: PASS
- `cargo check --workspace`: PASS
- `cargo test -p float-core`: PASS（unit 5、command bus 25、time/clip 11）
- `cargo test -p float-engine`: PASS（合計45 passed、3 ignored。release-only計測等の既定ignoreを含む）
- `cargo clippy -p float-core -p float-engine -p float-desktop --all-targets -- -D warnings`: PASS
- `npx tsc -b --pretty false` (`apps/desktop`): PASS
- `npm test` (`apps/desktop`): PASS（4 files、15 tests。db mappingのunity位置、往復、境界を含む）
- `npm run build` (`apps/desktop`, `tsc -b && vite build`): PASS
- `git diff --check`: PASS

リネームについては、full Track before/after diff、commit後の名称、undoで旧名復元、redoで新名再適用を専用テストで確認した。既存engine test suiteによりRT callback allocation-free、graph swap、worker pool、plugin経路の回帰がないことも確認した。
