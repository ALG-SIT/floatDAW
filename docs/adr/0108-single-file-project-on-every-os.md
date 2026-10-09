# ADR-0108: 新規プロジェクトは全OSで単一ファイルの`.floatproj`にする

- 状態: 採用
- 日付: 2026-10-05

本ADRは、ADR-0107が定めた「macOSでは新規プロジェクトをpackage ディレクトリにする」platform差を更新する。

## 背景

ADR-0107はWindows/Linuxの新規プロジェクトを単一ファイル containerにし、macOSではrepack費用を避けるためpackage ディレクトリを維持した。その結果、新規プロジェクトの形式がOSによって異なっていた。

Macで作ったプロジェクトをAirDrop、USB、cloud drive、git、emailで渡す場合、ディレクトリであるためZIP化、同期漏れ、permission/resource fork由来の破損が起きやすい。Cloud driveはpackageを通常folderとして扱うことがある。Windows/Linuxで作ったファイルはMacでdouble-clickして開けるが、Macで作ったプロジェクトは一つのファイルとして渡せなかった。

## 決定

### 正規形式

- 新規プロジェクトは全OSで、単一ファイルの`.floatproj` container（ADR-0107の`.floatcontainer.json` marker付きZIP）にする。UIの新規作成、テンプレートからの作成、startup hubはOSで分岐しない。`NEW_PROJECTS_ARE_CONTAINERS`は廃止する。
- 旧macOS packageを含むディレクトリ形式はlegacyとして開き、そのまま保存できる。保存先を移動せず、自動的にファイルへ変換しない。

### Legacy ディレクトリの変換

Open中のディレクトリ形式プロジェクトを、別の単一ファイル コピーとして書き出す操作を追加する。Command paletteの「単一ファイル形式のコピーを保存…」に表示し、ディレクトリ形式プロジェクトを開いているときだけ使える。

- 現在のプロジェクトを保存してから、隣へ`<name> (single file).floatproj`をpackする。保存dialogで名前を変えられる。
- 元ディレクトリは変更せず、利用者はそのまま編集を続けられる。既存ファイルへの上書きとプロジェクト内部への書き出しを拒否する。
- 完了通知で、新しいファイルを開けば単一ファイル形式で編集を続けられると案内する。
- 自動変換ではなくコピーを書き出す。Open時または各保存時に元ディレクトリを移動・置換すると、複数machineで共有中のfolderを壊す可能性がある。コピーなら元を保ち、利用者が任意の時点で移行できる。失敗しても元へ影響しない。Modalで操作を遮らずHomeに導線を増やさない。

Tauri Commandは`get_project_storage`（`single_file`または`directory`を返す）と`convert_project_to_single_file`を追加する。Automation RPCは同名methodを使い、`path`を必須とする（dialogは表示しない）。

### CLI

`float-desktop --project P --new-project`と`floatctl launch`は、存在しないパスに従来どおりディレクトリを作る。自動化・検証script（`agent_accept.sh`、`floatctl` discovery、MCP stdio）がディレクトリを前提としており、既存手順を壊さないためである。これらは開発・自動化向けであり、利用者向けの新規作成経路ではない。既存ファイルを指定した場合はcontainerとして開く。

利用者向け経路（UI、テンプレート、hub）だけは全OSでcontainerを新規作成する。自動化で単一ファイルを新規作成する場合は、空ファイルを先に作り`--new-project`に予約済みcontainerとして扱わせるか、`convert_project_to_single_file`を使う。

### macOS document type（UTI）

`tauri.conf.json`の`com.floatdaw.project`適合型を`["com.apple.package", "public.composite-content"]`から`["public.data", "public.composite-content"]`へ変更する。

- `com.apple.package`型はFinderで内容を展開しない一つの書類として扱われる。実体がflat ZIP ファイルの場合、この型を宣言すると表示、Quick Look、共有時の扱いが合わないおそれがある。Flat ファイルのdocumentは、Appleの通常の型付けでは`public.data`と`public.composite-content`（または`public.content`）に適合する。
- `public.zip-archive`には適合させない。これによりSafariの「download後に安全なファイルを開く」やArchive Utilityが`.floatproj`を自動展開する可能性を避ける。Containerはmarkerで識別するため、ZIP型は必要ない。
- Legacy package ディレクトリはFinderで通常folderとして表示され、double-clickでは開かない。Float DAWのOpen dialogで`project.json`を選ぶか、Homeのrecent プロジェクトから開く。ADR-0107のとおり`project.json`選択はfolder形式として開く。既にinstall済みのMacでFinder associationを更新するには、reinstallまたは`lsregister`によるLaunch Services cache更新が必要である。
- Finder表示、double-click起動、AirDrop、旧packageの表示は、この決定時点でMac実機確認をしていない。

### 保存時の費用

全OSで明示保存時にプロジェクト全量（mediaを含む）に比例するrepack費用が発生する。macOSで新規作成するプロジェクトも同じである。自動保存は作業コピーだけに書き込み、repackしない（ADR-0107）。

直近のpack済みプロジェクト revisionと同じで、保存時に新たに取り込むプラグイン 状態（保留または未完了）がない場合はrepackを省略する。差分ZIPは実装しない。

## 理由

OS間で受け渡し方と新規作成形式を統一し、ディレクトリのpackage扱いに依存しないportableな一ファイル形式を用意する。Legacy プロジェクトをコピー変換に限定し、共有folderの移動・置換を避ける。

## 影響

- macOSでも作業コピー分のdisk容量を追加で使い、起動時にcontainerを展開する。
- 既存macOS package プロジェクトはFinder上でfolderとして見える。変換するまで、そのMacでの編集は従来どおりディレクトリ上で行う。
- 明示保存はプロジェクト容量に応じたrepackを伴う。変更のないrevisionではrepackを省略する。

## 検討した代替案

- **macOSだけpackageを維持する（ADR-0107）:** OS間で形式が異なり、Macから一ファイルで持ち運べない。
- **全OSでpackage ディレクトリを使う:** Windows/Linuxの共有、double-click、cloud同期の問題が残る。
- **Legacy プロジェクトをopenまたは保存時に自動変換する:** 元ディレクトリを移動・置換し、共同利用中のfolderを利用者に知らせず変更するため採用しない。

## 検証

- `float-desktop` libの`startup_tests`で、OSにかかわらず新規予約が`cfg`なしのファイルになることを確認する。
- `float-desktop`の`tests/boot_non_interactive.rs`で、legacy ディレクトリをその場でopen、close、保存してもファイル化しないこと、ディレクトリから別の単一ファイルへ変換でき元が変わらないことを確認する。既存ファイル、プロジェクト内部への出力、拡張子違い、単一ファイル間変換を拒否すること、変更のない保存ではrepackしないことも確認する。
- `float-desktop`の`tests/document_type.rs`でUTIが`com.apple.package`と`public.zip-archive`に適合しないことを確認する。
- `tests/automation_contract.rs`と`tests/capability_lint.rs`で追加Commandのdispatch、`METHODS`登録、権限を確認する。
- macOS Finder、Windows Explorer、AirDrop/cloud経由の実機確認はこのADR作成時点で未実施である。
