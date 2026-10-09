> 現在のプロジェクト形式は[システムの構成](../design/system-overview.md)を参照。以下は当時の計画である。

# 0076: `.floatproj` を単一プロジェクト書類として見せる

## 目的

当時のディレクトリ形式プロジェクトの安全性とmedia/proxyの性能を維持し、利用者には`.floatproj`という1つのプロジェクト書類として表示する。起動時に任意のフォルダを選ぶ導線を廃止し、「新規プロジェクトを作成」「既存プロジェクトを開く」という書類ベースの導線に変更する。

## 対象外

- プロジェクト全体をZIPやSQLiteなどの単一巨大ファイルへ直列化しない。
- media proxy を毎回展開・再圧縮しない。
- プロジェクト内部の `project.json`、`manifests/`、`media/`、`autosave/`、`history.jsonl`の責務を変更しない。
- プロジェクトschema versionを変更しない。
- 開いているプロジェクトを同一プロセス内で切り替える複数書類対応は行わない。

## 設計判断

- macOSでは`.floatproj`ディレクトリをDocument Packageとして登録し、Finder上で単一書類として表示する。
- Tauriの`bundle.fileAssociations`で`floatproj`をFloat DAWの書類形式として登録し、Appleのexported UTIを`com.apple.package`に準拠させる。
- Tauri 2.11 CLIが生成する`CFBundleDocumentTypes`と`UTExportedTypeDeclarations`を正とする。まず`fileAssociations.exportedType`だけを設定してbundleを生成し、実際の値とFinderの動作を確認する。不足が確認された場合だけ、統合用`Info.plist`を追加する。`build.rs`では、この環境に存在しないAPIを仮定しない。
- WindowsとLinuxでは、OS shell extensionなしにディレクトリ形式を単一ファイルのように表示することは保証できない。この変更では`.floatproj`拡張子、関連付け、新規作成・読込の導線を共通化し、macOS FinderでのDocument Package表示を受け入れ対象とする。持ち運び可能な単一ファイル形式は、この時点では別のexport/import機能として将来に検討する。
- 拡張子のない既存プロジェクトディレクトリを変更しない。CLIの`--project`は互換経路として維持する。

## 実装要件

### A. プロジェクトのパス規約

- 新規作成 UI で選ばれた名前に `.floatproj` がなければ自動補完する。
- `.floatproj`のパス自体をディレクトリとして作成する。
- `.floatproj`のパスが既に存在し、中身がある場合は上書きしない。
- 既存プロジェクトを開く操作では`.floatproj`パッケージを選ぶファイル選択ダイアログを使い、任意フォルダ選択を標準導線にしない。
- パス検証を純関数へ分離し、拡張子、既存ファイル、既存の非プロジェクトディレクトリ、内部`project.json`の有無をテストする。
- `--project <path>`は旧形式との互換性のため拡張子を問わずディレクトリのパスを受け入れる。拡張子の補完と強制は、OS標準の新規作成・読込UIだけに適用する。

### B. 起動時の操作

- 引数なしで起動した場合は、worker thread上の`YesNoCancelCustom`ネイティブダイアログで「新規プロジェクト」「既存プロジェクトを開く」「キャンセル」を提示する。
- 新規作成ではsave dialogで書類名を選び、`.floatproj`パッケージディレクトリを作成して`CreateNew`で開く。
- 既存プロジェクトは`.floatproj`ファイル／パッケージの選択画面で選び、通常の読込計画と復旧承認を通す。
- dialogをキャンセルした場合はsession lockを作らず、正常終了する。
- `--project <path>`と`--new-project`による開発・E2E経路を維持する。`--new-project`の一時パスにも`.floatproj`を付ける。
- `--project <path> --new-project`の組み合わせは、指定パスを`CreateNew`で開く既存の動作を維持する。CLI引数がある場合はOpened eventを待たない。
- `--new-project`の一時パス名に依存するE2Eがあれば、合わせて更新する。
- 既存の起動ダイアログのdeadlock対策を維持し、main threadからblocking dialogを呼び出さない。

### C. ファイル関連付けとダブルクリック起動

- `tauri.conf.json`のproduction bundleでファイル関連付けを有効にする。bundle全体を常時有効にする必要がある場合は、開発buildとE2Eへの影響を確認する。
- custom type identifier は `com.floatdaw.project` とし、name は `Float DAW Project`、role は `Editor`、rank は `Owner` とする。
- macOS exported type は `com.apple.package` と `public.composite-content` に conform させる。
- Tauriの`RunEvent::Opened { urls }`を扱い、Finderからcold start時に渡された`file://.../*.floatproj`を起動時の選択処理へ渡す。
- setup直後にプロジェクト選択画面が先に開く競合を防ぐ。`RunEvent::Opened`は`.setup()`完了後のevent loopから届くため、CLI引数がない場合に限り、startup workerはmutexとcondvarによる一回限りの受け渡しを最大**800ms**待つ。イベントが待機より先に届く場合と、待機がイベントより先に始まる場合の両方を扱う。
- 受け渡し状態は`.build()`より前に確保し、setup/startup workerと`.run()` callbackで共有する。`RunEvent::Opened` callback自体はblocking dialogを表示しない。
- 優先順位: `--project` / `--new-project` > cold-start Opened `.floatproj` > native startup choice。
- Opened URLはfile URLだけを受け入れ、拡張子とパスを検証する。複数URLが渡された場合は、先頭の有効な`.floatproj`だけを採用する。
- runtimeが既に起動した後に届いたwarm `Opened`ではプロジェクトを切り替えない。通知またはログを残し、複数書類対応の課題として記録する。
- worker が session guard を取得した後に失敗・cancel するすべての経路は、runtime manage 前でも guard を明示 close する。Opened 待ちと startup choice cancel は guard 取得前に行う。

### D. アプリbundleの検証

- macOS app bundle の生成後 `Info.plist` を `plutil` で検査し、次を実証する:
  - `CFBundleDocumentTypes` が `floatproj` / Editor / Owner を含む。
  - `UTExportedTypeDeclarations` が `com.floatdaw.project` を含む。
  - `UTTypeConformsTo` が `com.apple.package` を含む。
- 作成した`Example.floatproj`がFinderで単一書類として表示され、「パッケージの内容を表示」から内部を確認できることを手動で確認する。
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

- 起動パスの解析、拡張子の正規化、既存対象の拒否を確認するRust unit test。
- Opened URLの受け渡し競合試験: 待機前に届くイベント、待機後に届くイベント、800ms経過後のダイアログ表示、CLI引数の優先、複数URLの先頭有効パス、file URL以外の拒否、起動後に届くOpenedの無視。
- `cargo test -p float-desktop`
- `cargo clippy -p float-desktop --all-targets -- -D warnings`
- `cargo fmt --all --check`
- `apps/desktop: npm test`
- `apps/desktop: npm run build`
- macOSのdebug版bundleを生成し、`plutil`で検証する。
- macOS実機で新規作成、読込、キャンセル、ダブルクリック起動を確認する。
