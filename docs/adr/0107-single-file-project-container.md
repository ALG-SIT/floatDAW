# ADR-0107: Windows/Linuxでは`.floatproj`を単一ファイルのコンテナにする

Status: Accepted (2026-10-05)。「プラットフォームと互換性」の新規作成形式（macOSはpackageディレクトリ）は[ADR-0108](0108-single-file-project-on-every-os.md)で置き換えられ、全OSで単一ファイルになった。
## 背景

`.floatproj`はディレクトリ形式のプロジェクトで、macOSではdocument package（`com.apple.package`）としてFinderに1つの書類に見える。一方、Windows ExplorerやLinuxのファイルマネージャには同じ仕組みがなく、普通のフォルダとして見える。そのためエクスプローラー上で1ファイルとして移動・コピー・ダブルクリックできない。ファイル関連付けもフォルダには効かない。

[タスク0076](../tasks/0076_floatproj_document_package.md)は「projectをZIP/SQLite等の単一巨大ファイルへ直列化しない」を非ゴールとし、portable single-file archiveを将来課題としていた。本ADRはWindows/Linuxについてこの判断を改める。

## 決定

### 形式

- 単一ファイルの`.floatproj`は無圧縮中心のZIPとする。中身は従来のディレクトリ形式プロジェクトのコミット済みスナップショットである。JSON / JSONLだけをdeflateし、メディアはStoredで格納する。4 GiB以上のエントリはZIP64にする。
- 先頭エントリ`.floatcontainer.json`（`format = "float-project-container"`, `version = 1`, 書き込みごとに新しい`pack_id`）でコンテナを識別する。ZIPであってもマーカーのないファイルはプロジェクトとして扱わない。
- 編集形式はディレクトリのまま変えない。保存トランザクション、autosave、recovery、GC、history、メディア/proxyのmmapはすべて従来どおりディレクトリ上で動く。`schema_version`は変更しない。

### 作業コピー

- コンテナを開くと、マシンローカルの作業領域（Windows: `%LOCALAPPDATA%\com.floatdaw.desktop\working`、macOS: `~/Library/Application Support/com.floatdaw.desktop/working`、Linux: `$XDG_DATA_HOME`または`~/.local/share`配下。`FLOAT_WORK_DIR`で上書き可能）の`<パスのハッシュ>/<ファイル名>/`へ展開する。ランタイムが編集・保存・session lockするのはこのディレクトリである。
- `origin.json`に展開元のパスと`pack_id`を記録する。同じ`pack_id`の作業コピーが残っていれば再利用するため、クラッシュ後のautosave復旧は従来どおり動く。
- コンテナが外部で差し替えられていた場合、古い作業コピーの扱いは次のとおり。
  - cleanに閉じていれば削除する。
  - uncleanなら`orphaned-<uuid>`へ退避して未保存の作業を消さない。
  - 生きたsessionがlockしていれば`InUse`で開かない。
- 展開時は`..`や絶対パスを含むエントリとsymlinkを拒否する（zip-slip対策）。

### 保存

- 明示保存（`DesktopFacade::save_project_result`）は、通常の保存トランザクションで作業コピーへコミットする。続けて同じディレクトリの一時ファイルへ再パックし、`atomic_replace`（Windowsは`ReplaceFileW`）でコンテナを置き換える。保存ロックで明示保存を直列化し、1つのコンテナが1回分のコミットだけを含むようにする。
- autosave世代、`staging/`、`recovery/`（session lock）、`cache/`、`.floatdaw/`、`*.tmp`はパックしない。
- 再パックに失敗した場合、変更は作業コピーにだけ保存された状態になる。セッションは未保存扱いのまま残り、次の保存で再パックする。
- 全変更がパック済みの状態でclean shutdownした場合だけ、作業コピーを削除する。warm-open handoffでsessionを手放したランタイムは削除しない。

### プラットフォームと互換性

- （ADR-0108で置換）UIから新規作成するプロジェクトはWindows/Linuxではコンテナ、macOSでは従来どおりpackageディレクトリとしていた（`NEW_PROJECTS_ARE_CONTAINERS`、廃止）。現在は全OSでコンテナ。
- どのOSでも両形式を開ける。既存のフォルダ形式プロジェクトは変換・移動しない。Windows/Linuxの「開く」ダイアログでは`project.json`を選ぶとフォルダ形式のプロジェクトとして開く。
- Windows/Linuxのファイル関連付けは文書パスを位置引数で渡すため、`.floatproj`で終わる位置引数を`--project`として扱う（`--project`が明示されていればそちらを優先する）。
- CLI `--project`／`--new-project`は存在しないパスに対して従来どおりディレクトリを作る。既存のファイルを渡すとコンテナとして開く。`floatctl --project <file>`は作業コピーのdiscoveryを読む。

## 却下した案

- **SQLite単一ファイル**: 差分保存はできる。しかしfloat-persistと復旧仕様の全面書き換えが必要になる。エンジンはパスでメディアを読む（mmap含む）ため、結局キャッシュ展開も必要になる。
- **プロジェクトファイル＋隣接素材フォルダ**: 変更は小さいが、1ファイルで扱いたいという要求を満たさない。

## 影響

- 明示保存の時間とI/Oは、メディアを含むプロジェクト総量に比例する。開いている間は作業コピーの分だけディスクを追加で使う。
- `pack_id`による一致判定のため、同じパスに別のコンテナを置いた場合も古い作業コピーを誤って再利用しない。
- MCP stdio（`float-tools`の`--mcp-stdio --project`）はまだディレクトリ形式だけを受け付ける。

## 検証

- `float-persist` `container::tests`: round trip、session-only状態の除外、再利用、差し替え時の削除・退避、zip-slip拒否、非コンテナの判定。
- `float-desktop` `tests/boot_non_interactive.rs`: 新規作成→保存→clean shutdownで作業コピーが消え、再オープンで保存内容が戻ること。クラッシュ後にautosave復旧でき、ファイル自体は保存まで変わらないこと。新規作成が失敗したときに予約した名前を解放すること。
- `float-desktop` lib `startup_tests`: プラットフォームごとの新規予約形式、コンテナと空ファイルの判定。
- Windows実機のExplorer表示、ダブルクリック起動、ネイティブダイアログは未確認。
