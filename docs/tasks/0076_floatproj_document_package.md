> 注記: 本タスクのmacOS package前提（`com.apple.package`のUTI、directory-form）は、[ADR-0107](../adr/0107-single-file-project-container.md)と[ADR-0108](../adr/0108-single-file-project-on-every-os.md)により、新規プロジェクトは全OSで単一ファイルのコンテナ、UTIは`public.data`/`public.composite-content`に置き換えられた。以下は当時の記録。

# 0076: `.floatproj` を単一プロジェクト書類として見せる

## 目的

現在の directory-form project の安全性と media/proxy の性能を維持したまま、利用者には `.floatproj` という1つのプロジェクト書類として見せる。起動時の「任意フォルダを選ぶ」導線を廃止し、「新規プロジェクトを作成」「既存プロジェクトを開く」という書類ベースの導線へ変更する。

## 非ゴール

- project 全体を ZIP / SQLite 等の単一巨大ファイルへ直列化しない。
- media proxy を毎回展開・再圧縮しない。
- project 内部の `project.json`, `manifests/`, `media/`, `autosave/`, `history.jsonl` の責務を変更しない。
- project schema version を変更しない。
- 開いている project を同一 process 内で hot swap する multi-document 実装は行わない。

## 設計判断

- macOS では `.floatproj` directory を Document Package として登録する。Finder は directory を単一書類として表示する。
- Tauri `bundle.fileAssociations` で `floatproj` を Float DAW の custom document type として登録し、Apple の exported UTI は `com.apple.package` に conform させる。
- 現在の Tauri 2.11 CLI が生成する `CFBundleDocumentTypes` / `UTExportedTypeDeclarations` を正とする。まず `fileAssociations.exportedType` だけで bundle を生成して実値と Finder 挙動を確認し、不足が実証された場合のみ merge 用 `Info.plist` を追加する。`build.rs` にこの環境に存在しない API を仮定しない。
- Windows / Linux では directory-form の完全な「単一ファイル表示」は OS shell extension なしでは保証できない。今回の変更は `.floatproj` 拡張子、関連付け、作成・open 導線を共通化し、macOS Finder の document package 表示を正式受け入れ対象とする。portable single-file archive は別の export/import 機能として将来検討する。
- 既存の拡張子なし project directory を破壊しない。CLI `--project` は互換経路として維持する。

## 実装要件

### A. Project path 規約

- 新規作成 UI で選ばれた名前に `.floatproj` がなければ自動補完する。
- `.floatproj` path 自体を directory として作成する。
- `.floatproj` path が既に存在し、空でない場合は上書きしない。
- 既存 project open は `.floatproj` package を選択する file dialog を使い、任意フォルダ選択を標準導線にしない。
- path 検証を純関数へ分離し、extension、既存 file、既存 non-project directory、内部 `project.json` の有無をテストする。
- `--project <path>` は legacy 互換のため拡張子を問わず directory path を受け入れる。extension 補完・強制は native new/open UI にだけ適用する。

### B. Startup UX

- 引数なし起動では、worker thread 上の `YesNoCancelCustom` native dialog で「新規プロジェクト」「既存プロジェクトを開く」「キャンセル」を提示する。
- 新規は save dialog で書類名を選び、`.floatproj` package directory を作成して `CreateNew` で開く。
- 既存は `.floatproj` file/package picker で選び、通常の load plan / recovery approval を通す。
- dialog cancel は session lock を作る前に clean exit する。
- `--project <path>` と `--new-project` の開発・E2E 経路は維持する。`--new-project` の一時 path も `.floatproj` suffix を持つ。
- `--project <path> --new-project` の組合せは指定 path を CreateNew で開く現行挙動を維持する。CLI 引数がある場合は Opened event 待ちを完全に skip する。
- `--new-project` の temp path 名変更に依存する E2E がないか確認し、必要なら更新する。
- 既存の startup dialog deadlock 対策を維持し、blocking dialog を main thread から呼ばない。

### C. File association / double-click

- `tauri.conf.json` の production bundle で file association を有効化する。bundle 全体を常時 active にする必要がある場合、開発 build / E2E への影響を確認する。
- custom type identifier は `com.floatdaw.project` とし、name は `Float DAW Project`、role は `Editor`、rank は `Owner` とする。
- macOS exported type は `com.apple.package` と `public.composite-content` に conform させる。
- Tauri `RunEvent::Opened { urls }` を扱い、cold start で Finder から渡された `file://.../*.floatproj` を startup selection に届ける。
- setup 直後に project picker が先に開く race を防ぐ。`RunEvent::Opened` は `.setup()` 完了後の event loop から届くため、startup worker は CLI 引数がない場合だけ最大 **800ms**、mutex + condvar の一回限り handoff を待つ。event-before-wait / wait-before-event の両方を扱う。
- handoff state は `.build()` より前に確保し、setup/startup worker と `.run()` callback が同じ state を共有する。`RunEvent::Opened` callback 自身は blocking dialog を表示しない。
- 優先順位: `--project` / `--new-project` > cold-start Opened `.floatproj` > native startup choice。
- Opened URL は file URL のみを受け入れ、extension と path を検証する。複数 URL は先頭の有効な `.floatproj` だけを採用し、曖昧な複数 project を同時に開かない。
- 既に runtime が open 済みの warm `Opened` は project hot swap を行わない。安全な通知またはログを残し、将来の multi-document 対応事項として報告する。
- worker が session guard を取得した後に失敗・cancel するすべての経路は、runtime manage 前でも guard を明示 close する。Opened 待ちと startup choice cancel は guard 取得前に行う。

### D. Bundle 検証

- macOS app bundle の生成後 `Info.plist` を `plutil` で検査し、次を実証する:
  - `CFBundleDocumentTypes` が `floatproj` / Editor / Owner を含む。
  - `UTExportedTypeDeclarations` が `com.floatdaw.project` を含む。
  - `UTTypeConformsTo` が `com.apple.package` を含む。
- 実際に作成した `Example.floatproj` が Finder で単一書類として見え、Show Package Contents でのみ内部が見えることを手動確認する。
- Finder から cold double-click し、追加の folder picker を出さず対象 project が開くことを確認する。
- `plutil -lint` と必要 key の抽出確認は再実行可能な検証手順または script にし、報告書へ実出力を残す。

## 受け入れ条件

1. 新規作成で `Song.floatproj` が作られ、Finder 上で1つの書類として見える。
2. package 内部は従来と同じ directory-form project で、save / autosave / proxy playback が動く。
3. 既存 `.floatproj` を標準 open dialog から開ける。
4. Finder double-click の cold start で対象 project を開き、別の folder picker を表示しない。
5. CLI `--project` と E2E `--new-project` が後方互換で動く。
6. 普通の既存 directory project を削除・変換・移動しない。
7. cancel / error path が crash lock を残さない。
8. production app bundle の Info.plist 検査が合格する。
9. 起動済みアプリへ別の `.floatproj` を open しても crash・project hot swap が起きず、診断ログが残る。
10. startup choice の cancel は正常終了し、session lock を残さない。

## 必須テスト

- startup path parsing / extension normalization / existing target rejection の Rust unit tests。
- Opened URL handoff の race test: event before wait、wait before event、800ms timeout/dialog fallback、CLI priority、複数 URL の先頭有効 path、非 file URL rejection、warm Opened ignore。
- `cargo test -p float-desktop`
- `cargo clippy -p float-desktop --all-targets -- -D warnings`
- `cargo fmt --all --check`
- `apps/desktop: npm test`
- `apps/desktop: npm run build`
- macOS debug bundle build と `plutil` 検証。
- macOS 実機で new/open/cancel/double-click を確認。

## 報告書

`docs/reports/0076_floatproj_document_package_report.md` に設計判断、実差分、Info.plist 実値、実機確認、Windows/Linux の制約と将来案を記録する。

## 作業上の注意

- startup は高リスク領域であるため、実装前に独立レビューを受ける。
- 既存 `float-desktop-startup` worker thread と `wait_until_ready` の規律を崩さない。
- 既存ユーザー変更を上書きしない。
- commit / push は行わない。
