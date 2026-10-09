# ADR-0107: Windows/Linuxで`.floatproj`を単一ファイル形式にする

- 状態: 採用（2026-10-05。新規作成形式はADR-0108により更新）

ADR-0108は、新規作成時にmacOSだけpackage ディレクトリを使う部分を置き換え、全OSで単一ファイル containerにした。このADRのcontainer形式、作業コピー、保存、安全性に関する決定は維持する。

## 背景

従来の`.floatproj`はフォルダ形式のプロジェクトだった。macOSではdocument package（`com.apple.package`）としてFinder上で一つの書類に見える。一方、Windows ExplorerやLinuxのファイル管理画面では通常のフォルダとして見える。そのため、一つのファイルとして移動・コピー・ダブルクリックできず、ファイル関連付けもフォルダには適用できない。

[Task 0076](../archive/0076_floatproj_document_package.md)は、プロジェクトをZIP/SQLiteなどの巨大な単一ファイルへ直列化しないことを対象外とし、持ち運べる単一ファイル形式を将来課題にしていた。このADRではWindows/Linux向けにその判断を改めた。

## 決定

### Container形式

- 単一ファイルの`.floatproj`は、圧縮を限定したZIPとする。内容は従来のフォルダ形式プロジェクトの確定済みスナップショットである。JSON/JSONLだけをdeflateし、mediaはStoredで格納する。4 GiB以上のentryはZIP64を使う。
- 先頭entryの`.floatcontainer.json`でcontainerを識別する。`format = "float-project-container"`、`version = 1`とし、書き込みごとに新しい`pack_id`を生成する。識別用マーカーのないZIPをプロジェクトとして扱わない。
- 編集時はフォルダ形式を維持する。保存 トランザクション、自動保存、復旧、GC、履歴、media/proxyのmmapは従来どおりフォルダ上で動かし、`schema_version`を変えない。

### 作業コピー

Containerを開くと、端末内の作業領域`<path hash>/<filename>/`へ展開する。ランタイムが編集・保存・session ロックするのは展開先のフォルダである。

- Windows: `%LOCALAPPDATA%\com.floatdaw.desktop\working`
- macOS: `~/Library/Application Support/com.floatdaw.desktop/working`
- Linux: `$XDG_DATA_HOME`または`~/.local/share`配下
- `FLOAT_WORK_DIR`で上書き可能

`origin.json`に展開元パスと`pack_id`を記録する。同じ`pack_id`の作業コピーが残っていれば再利用し、crash後の自動保存 復旧を維持する。

Containerが外部で差し替えられていた場合、古い作業コピーは次のように扱う。

- clean close済みなら削除する。
- uncleanなら`orphaned-<uuid>`へ退避し、未保存作業を保持する。
- sessionがロック中なら`InUse`として開かない。

展開時は`..`、絶対パスを含むentry、symlinkを拒否する（zip-slip対策）。

### 保存

明示保存（`DesktopFacade::save_project_result`）は、通常の保存 トランザクションで作業コピーへコミットする。その後、同じフォルダの一時ファイルへ再packし、`atomic_replace`（Windowsでは`ReplaceFileW`）でcontainerを置き換える。保存 ロックで明示保存を直列化し、一つのcontainerが一回分のコミットだけを含むようにする。

自動保存世代、`staging/`、`recovery/`（session ロック）、`cache/`、`.floatdaw/`、`*.tmp`はpack対象外とする。再packに失敗した場合、変更は作業コピーだけに保存された状態となる。Sessionを未保存のまま維持し、次回保存で再packする。

Pack済み状態でclean 終了処理した場合だけ作業コピーを削除する。Warm-open 引き継ぎでsessionを引き継いだランタイムは削除しない。

### Platformと互換性

- ADR-0108により、新規作成プロジェクトは全OSでcontainerとする（以前の規則ではWindows/Linuxがcontainer、macOSはpackage ディレクトリだった）。`NEW_PROJECTS_ARE_CONTAINERS`は廃止した。
- どのOSでもcontainerと従来のフォルダ形式を開く。既存プロジェクトは変換・移動しない。Windows/LinuxのOpen dialogで`project.json`を選ぶとフォルダ形式として開く。
- Windows/Linuxのファイル associationから文書パスを位置引数で受けた場合、`.floatproj`で終わるパスを`--project`として扱う。明示的な`--project`があればそちらを優先する。
- CLIの`--project`/`--new-project`は、存在しないパスに従来どおりフォルダを作る。既存ファイルはcontainerとして開く。`floatctl --project <file>`は作業コピー内のdiscoveryを読む。

## 理由

Windows/Linuxではdocument packageに相当するfile-manager表示がないため、portableな単一ファイル形式が必要だった。一方、編集時にディレクトリを使えば、既存の保存、復旧、GC、mmapの仕組みを維持できる。Containerは受け渡し形式とし、ランタイムは作業コピーで編集する。

## 影響

- 明示保存の時間とI/Oは、mediaを含むプロジェクト総量に比例する。Open中は作業コピー分のdisk容量も必要となる。
- `pack_id`でcontainerを識別し、同じパスへ別containerを置いても古い作業コピーを誤って再利用しない。
- 当時のMCP stdio（`float-tools`の`--mcp-stdio --project`）はフォルダ形式だけを受け付けた。

## 検討した代替案

- **SQLiteの単一ファイル:** 差分保存はできるが、`float-persist`と復旧仕様を大きく書き換える必要がある。Engineはパスでmediaを読む（mmapを含む）ため、cache展開も必要となる。
- **プロジェクト ファイルと隣接media ディレクトリ:** 変更は小さいが、単一ファイルで扱いたい要求を満たさない。

## 検証

- `float-persist`の`container::tests`でround trip、session-only状態の除外、作業コピー再利用、差し替え時の削除/退避、zip-slip拒否、非container判定を確認する。
- `float-desktop`の`tests/boot_non_interactive.rs`で、新規作成から保存、clean 終了処理後の作業コピー削除、再open時の復元を確認する。Crash後の自動保存 復旧、保存前にcontainer ファイルが変わらないこと、新規作成失敗時に予約名が解放されることも確認する。
- `float-desktop`の`startup_tests`で、platform別の新規予約形式、container、空ファイルを区別する。
- Windows実機のExplorer表示、double-click起動、ネイティブ dialogは当時未確認だった。
