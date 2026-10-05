# ADR-0108: 新規プロジェクトは全OSで単一ファイルの`.floatproj`にする

Status: Accepted (2026-10-05)。[ADR-0107](0107-single-file-project-container.md)の「プラットフォームと互換性」のうち、macOSだけ新規作成をpackageディレクトリにする部分を置き換える。

## 背景

ADR-0107はWindows/Linuxの新規プロジェクトを単一ファイルのコンテナにした。一方macOSは、再パックの費用を避けるためpackageディレクトリのままにした。その結果、OSごとに新規プロジェクトの形式が異なる。

- Macで作ったプロジェクトをAirDrop、USB、クラウドドライブ、git、メールで渡すと、ディレクトリのためZIP化・同期の取りこぼし・パーミッション/リソースフォーク由来の破損が起きやすい。クラウドドライブはpackageを普通のフォルダとして扱うことがある。
- Windows/Linuxで作ったファイルはMacでもダブルクリックで開けるが、逆は1ファイルで渡せない。

## 決定

### 正規形式

- **新規プロジェクトの正規形式は、全OSで単一ファイルの`.floatproj`コンテナ（`.floatcontainer.json`マーカー付きZIP、ADR-0107）とする。** UIの新規作成、テンプレートからの作成、スタートアップハブの経路はOSで分岐しない。`NEW_PROJECTS_ARE_CONTAINERS`は廃止した。
- ディレクトリ形式（旧macOS package、フォルダ形式）は「レガシー形式」として引き続き開き、その場で保存できる。保存先は移動しないし、自動でファイルへ変換もしない。

### レガシーディレクトリの変換

- 開いているディレクトリ形式プロジェクトを、**別の単一ファイルのコピーとして書き出す**操作を追加した。コマンドパレットの「単一ファイル形式のコピーを保存…」で、ディレクトリ形式のプロジェクトを開いているときだけ表示する。
  - 現在のプロジェクトを保存してから、隣に`<名前> (single file).floatproj`（保存ダイアログで変更可）をパックする。
  - 元のディレクトリは変更せず、開いたまま編集を続けられる。既存のファイルは上書きしない。プロジェクト内部への書き出しも拒否する。
  - 完了時の通知で、新しいファイルを開けば単一ファイル形式で続けられることを案内する。
- 選んだ理由: 保存のたびに変換する、または開いた時点で移行する方式は、元データの移動・置換を伴い、複数マシンで共有しているフォルダを壊しうる。コピーなら元を残したまま利用者が自分のタイミングで乗り換えられ、失敗しても元に影響しない。モーダルで遮らず、ホームの操作を増やさない。
- 追加したTauriコマンド: `get_project_storage`（`single_file`/`directory`を返す）と`convert_project_to_single_file`。Automation RPCは同名メソッドで、`path`必須（ダイアログなし）。

### CLI

- `float-desktop --project P --new-project`および`floatctl launch`は、**従来どおり存在しないパスにはディレクトリを作る**。理由は、自動化・検証スクリプト（`agent_accept.sh`、`floatctl`のdiscovery、MCP stdio）がディレクトリを前提にしていて、既存の手順を壊さないため。これらは開発・自動化向けの経路で、利用者向けの新規作成ではない。既存のファイルのパスを渡せばコンテナとして開く点も変わらない。利用者向けの経路（UI、テンプレート、ハブ）だけが全OSでコンテナになる。
- 単一ファイルとして新規作成したい自動化は、空のファイルを先に作っておくか（`--new-project`は空ファイルを予約済みのコンテナとして扱う）、`convert_project_to_single_file`を使う。

### macOSの文書タイプ（UTI）

`tauri.conf.json`の`com.floatdaw.project`は、`["com.apple.package", "public.composite-content"]`から`["public.data", "public.composite-content"]`へ変更した。

- `com.apple.package`に適合した型は、Finderが「中身を見られない1つの書類」として扱う。実体が平らなZIPファイルのとき、この型を宣言すると表示やQuick Look、共有時の扱いがずれる恐れがある。平らなファイルの書類は`public.data`＋`public.composite-content`（または`public.content`）に適合するのがAppleの通常の型付けである。
- `public.zip-archive`は意図的に含めない。適合させるとSafariの「ダウンロード後に安全なファイルを開く」やArchive Utilityが、ダウンロードした`.floatproj`を自動展開する可能性がある。マーカーで識別するため、ZIPとしての扱いは不要。
- トレードオフ: レガシーのpackageディレクトリは、Finder上で普通のフォルダとして表示される。ダブルクリックでは開けない。Float DAWの「開く」ダイアログで`project.json`を選ぶか、ホームの最近のプロジェクトから開く（ADR-0107のとおり`project.json`を選ぶとフォルダ形式として開く）。Finderの関連付けは、すでにインストール済みのMacではLaunch Servicesのキャッシュ更新（再インストールまたは`lsregister`）後に切り替わる。
- Finder上の表示、ダブルクリック起動、AirDropの扱い、旧packageの表示は**実機のMacで未確認**。

### 保存の費用

- 全OSで、明示保存は再パックの費用（メディアを含むプロジェクト総量に比例）を払う。macOSの新規プロジェクトも同じ。autosaveは作業コピーへの書き込みだけで、再パックしない（ADR-0107のとおり）。
- 軽減策: 直近にパックしたプロジェクトrevisionと同じで、保存で新たに取り込む状態（プラグインstateの保留・不完全）もなければ、再パックを省略する。差分ZIPは実装しない。

## 却下した案

- **macOSだけpackageのままにする（ADR-0107）**: OS間で形式が違い、1ファイルで持ち運べない。
- **全OSをpackageディレクトリに統一する**: Windows/Linuxの共有・ダブルクリック・クラウド同期の問題が残る。
- **レガシーを開いた時点、または保存時に自動変換する**: 元の移動・置換を伴い、共同利用中のフォルダを黙って変えるため。

## 影響

- macOSでも作業コピー分のディスクを追加で使い、起動時に展開する。
- 既存のmacOS packageプロジェクトは、Finderでフォルダとして見える。変換するまで、そのMacでの作業は従来どおり。

## 検証

- `float-desktop` lib `startup_tests`: 新規予約がOSを問わずファイル（`cfg`なし）。
- `float-desktop` `tests/boot_non_interactive.rs`: レガシーディレクトリがその場で開閉保存でき、ファイルに変わらない。ディレクトリから別の単一ファイルへ変換でき、元は変更されず、既存ファイル・内部への書き出し・拡張子違い・単一ファイル同士の変換を拒否する。変更のない保存で再パックしない。
- `float-desktop` `tests/document_type.rs`: UTIが`com.apple.package`/`public.zip-archive`に適合しない。
- `tests/automation_contract.rs`と`tests/capability_lint.rs`: 追加コマンドのdispatch、`METHODS`、権限。
- macOS Finder、Windows Explorer、AirDrop・クラウド経由の持ち運びは実機未確認。
