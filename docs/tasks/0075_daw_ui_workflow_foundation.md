# 0075: DAW UI 基本ワークフロー監査・修正

## 目的

実装済みの編集機能へ人間が到達できない、または長時間処理の状態が分からない問題を解消する。
本タスクでは、DAW の基本制作ループを妨げる P0/P1 の UI 問題だけを修正し、追加の P2 項目は報告書へロードマップとして残す。

## 確認済みの問題

1. MIDI トラックは追加できるが、空の MIDI クリップを新規作成する UI がない。
2. ピアノロールは既存 MIDI クリップ選択時しか開かず、空状態から先へ進めない。
3. オーディオ import 中は全体の `busy` が立つだけで、ファイル名、件数、処理継続中であることが表示されない。
4. 複数ファイル import は直列処理だが、何件目か分からない。
5. タイムラインへの D&D に配置先の視覚表示がない。
6. topbar は revision に関係なく常に「保存済み」と表示する。
7. エラーバナーを利用者が閉じられない。
8. コマンドパレットは表示されるが、項目のボタンに実行処理がない。
9. ブラウザ検索と Plugins / Presets タブは操作可能に見えるが、処理がない。
10. 0 トラック時と MIDI 未選択時の空状態に、次の操作を行う CTA がない。
11. 再同期失敗バナーだけが日本語に固定されている。

## 製品・設計境界

- すべてのプロジェクト変更は既存 `Command` / `CommandBus` を通す。
- MIDI クリップ作成に AI 専用・UI 専用の新しい編集語彙を作らない。Core の `AddClip` を使う。
- UI からの使いやすい入口として Tauri facade command を追加してよいが、その実装は Core の tempo map / meter map で時刻と長さを解決し、最終的に通常の `Batch` を適用する薄いラッパーに限定する。
- **sample ↔ beat 変換を TypeScript 側で新規実装・拡張しない。** MIDI クリップの musical placement は Rust の正規 `TempoMap::sample_to_beat` で決める。
- import の進捗率を推測で表示しない。バックエンドが実バイト進捗を通知しない限り、indeterminate 表示と `current / total`、ファイル名、実際の処理説明を使う。
- import のキャンセルは、中間生成物の rollback / cleanup が設計されるまで追加しない。今回は「処理中であること」と「どのファイルか」を正確に伝える。
- global `busy` を import 表示そのものとして使わない。操作種別を持つ `ImportActivity` を UI 状態として分離する。
- 保存状態は単なる固定文言にしない。現在 revision と最後に明示保存された revision の関係をバックエンドが保持し、`query_state` に `has_unsaved_changes` として公開する。backup / autosave recovery を「保存済み」と誤表示しない。
- 無効な見せかけ UI は残さない。今回実装しないタブは `disabled` / `aria-disabled` と理由の tooltip を付け、ブラウザ検索は最低限 Project tracks と recent media を実際に絞り込む。
- i18n は en / ja / ko / de のキー集合を一致させる。
- 既存の transport 即時応答、UI resync、単一 RAF、WebContent suspension 対策を壊さない。

## 実装要件

### A. MIDI クリップ作成

- `create_midi_clip` Tauri command を追加する。
- 入力: `track_id`, caller allocated `clip_id`, `start_sample`, `bars`（既定 UI は 4）。
- facade は現在スナップショットから track を検証し、MIDI track 以外を拒否する。
- `start_sample` は Rust の tempo map で BeatTick へ変換する。
- clip は `Musical` placement / `Musical` extent / empty `MidiClipContent` とする。
- 4 bars の長さは現在の meter map を使い、拍子変更を跨いでも 4 本の小節境界を進めた長さになるよう Core 側で計算する。ゼロ長を作らない。
- facade は `Batch("Create MIDI clip", [Command::AddClip(...)])` を通常の safe apply 経路へ渡す。
- command を Tauri handler、明示 ACL permission、main capability の3箇所すべてへ登録する。
- Timeline の空白 MIDI lane の右クリックに「MIDIクリップを作成」を追加する。menu state はクリック位置の track id / sample を明示的に保持する。
- 選択中 MIDI track + playhead 位置から作る、常時見える CTA を arrangement 操作列または Piano Roll 空状態へ追加する。
- 作成成功後は新 clip を選択し、bottom dock を Piano Roll へ切り替える。
- MIDI track 追加直後はその track を選択する。
- 空白 MIDI lane のダブルクリック作成は、既存選択・marker double-click と衝突せずテストできる場合のみ追加する。右クリックと明示 CTA は必須。

### B. オーディオ import フィードバック

- Topbar / browser の import は `pick_audio_file` と path 指定 import を組み合わせ、UI が対象ファイル名を知れる経路へ統一する。
- drag/drop と picker import は同じ `importPaths(paths, target)` ヘルパーへ集約する。
- `ImportActivity` は少なくとも `fileName`, `current`, `total`, `phase: "preparing" | "finalizing"` を持つ。
- topbar 下または status bar 上に `role="status"`, `aria-live="polite"` の non-modal import banner を表示する。
- indeterminate progress indicator と「{name} を読み込み中（{current}/{total}）」「コピー・デコード・波形を準備しています」を表示する。
- import 完了後は refresh が完了して clip が画面に現れるまで表示を消さない。
- エラー時は対象ファイル名を含むメッセージを残し、banner を閉じられる。
- 複数ファイルは current / total を更新する。成功した分を recent files に追加する。
- import 中の二重開始を防ぐ。

### C. D&D と空状態

- drag enter / over で対象 track lane をハイライトし、空白部分なら「新しいオーディオトラックへ読み込み」を表示する。
- drag leave / drop / unmount でハイライトを確実に消す。
- audio file を MIDI / bus / master track へ落とそうとした場合、既存 facade のエラー待ちではなく、UI が不適合を示して new audio track へ明示的に fallback するか drop を拒否する。挙動を報告書に記す。
- 0 track の arrangement に「オーディオを読み込む」「MIDIトラックを作成」の CTA を表示する。
- Piano Roll の MIDI 未選択表示に、選択中 MIDI track があれば「再生位置に MIDI クリップを作成」を表示する。

### D. 保存状態とエラー

- `DesktopFacade` は最後に明示保存した revision を共有状態として保持する。
- 新規作成 / current load は現在 revision を保存済みとして初期化する。
- backup / autosave recovery は保存状態を正しく反映し、少なくとも誤って「保存済み」にしない。
- `save_project` 成功時だけ保存済み revision を更新する。失敗時は dirty のまま。
- `query_state` に `has_unsaved_changes: bool` を追加する。
- topbar は `保存中… / 未保存 / 保存済み` を正確に表示する。保存ボタンと Cmd/Ctrl+S は共通 save helper を使う。
- error banner に close button と `role="alert"` を付ける。

### E. 見せかけ操作の解消

- コマンドパレットの少なくとも次を実際に動作させる: Import audio, Add audio track, Add MIDI track, Create MIDI clip（選択 MIDI track がある場合）, Save project。
- palette item は disabled reason を表示でき、クリック後に閉じる。
- Browser search は project tracks と recent media を case-insensitive に絞り込む。
- Plugins / Presets tab を今回実装しない場合は disabled にして未実装であることを title / aria で示す。
- sync stale 文言を i18n 化する。

## 受け入れ条件

1. 新規 project で MIDI track を追加し、2操作以内に空 MIDI clip を作成して Piano Roll を開ける。
2. MIDI clip 作成は Rust の正規時間変換を使い、tempo / meter change がある project でも有効な musical clip になる。
3. MIDI clip 作成と note 追加が別々に undo できる。
4. 大きな WAV または複数 WAV の import 中、ファイル名、件数、処理継続中が常に見える。
5. import banner は clip が UI に現れる前に消えない。
6. D&D 中に配置先 lane が見え、drop 後に highlight が残らない。
7. 編集後は「未保存」、保存成功後は「保存済み」、保存失敗時は「未保存」のままになる。
8. 表示される command palette item は実行でき、未実装 browser tab は操作可能に見えない。
9. en / ja / ko / de で追加文言が欠けない。
10. production ACL で追加 command が許可され、実機 invoke 時に command not found / not allowed が発生しない。

## 必須テスト

- Rust facade test: audio track への MIDI clip 作成拒否、MIDI track への作成成功、tempo change、meter change、4 bars、caller clip id。
- command registration / ACL の静的テストまたは既存方式での検証。
- React/Vitest: MIDI CTA、empty context menu、作成後選択と Piano tab、import activity lifecycle、multi-file current/total、エラー close、dirty indicator、palette action、browser filter、D&D highlight cleanup。
- `cargo fmt --all --check`
- `cargo test -p float-desktop`
- `cargo clippy -p float-desktop --all-targets -- -D warnings`
- `apps/desktop: npm test`
- `apps/desktop: npm run build`
- 可能なら既存 desktop E2E の対象ケースを追加し、少なくとも production build で実起動確認する。

## 報告書

`docs/reports/0075_daw_ui_workflow_foundation_report.md` に実差分、テスト結果、手動確認、未修正 P2 ロードマップを記録する。

## 作業上の注意

- 既存のユーザー変更を上書きしない。
- 関係のないリファクタリングを行わない。
- 完了報告を証拠とみなさず、実差分とテストログを確認する。
- commit / push は行わない。
