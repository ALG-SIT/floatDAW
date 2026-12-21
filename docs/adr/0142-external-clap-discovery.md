# ADR-0142: 外部CLAPの検出

- 状態: 採用
- 日付: 2026-12-22
- 関連: [ADR-0012](0012-isolate-clap-dynamic-loading-unsafe-boundary.md)、[ADR-0015](0015-foreign-plugin-sandbox-process-model.md)、[ADR-0140](0140-plugin-support-levels.md)、Issue #111、#127、#128

## 背景

[ADR-0140](0140-plugin-support-levels.md)は、内蔵DSPをCLAPと偽って載せていた旧カタログを廃止し、外部CLAPの検出を後続の変更に残した。この変更でそれを実装する。外部CLAPをエンジンで処理する実装は#128の範囲であり、この変更では扱わない。

descriptorを読むには、プラグインのバイナリを読み込んで`clap_entry.init()`とプラグインfactoryを実行する必要がある。これは第三者のコードの実行であり、クラッシュやハングが起こりうる。

## 決定

### 検索パス

CLAP仕様（`clap/entry.h`）に従う。OSごとの標準パスは次のとおり。

| OS | 標準パス |
| --- | --- |
| macOS | `~/Library/Audio/Plug-Ins/CLAP`、`/Library/Audio/Plug-Ins/CLAP` |
| Windows | `%LOCALAPPDATA%\Programs\Common\CLAP`、`%COMMONPROGRAMFILES%\CLAP` |
| Linux | `~/.clap`、`/usr/lib/clap` |

環境変数`CLAP_PATH`の各ディレクトリ（Unixは`:`、Windowsは`;`区切り）を、標準パスに追加して探す。検索順は、呼び出し側が渡す追加ディレクトリ、`CLAP_PATH`、標準パスである。同じディレクトリは最初の位置だけを残す。

各ディレクトリはサブディレクトリを含めて再帰的に探す。対象は拡張子`.clap`（大文字小文字を区別しない）のファイルで、macOSでは`.clap`バンドル（ディレクトリ）も対象にする。ディレクトリは名前順に辿るため、結果の順序はファイルシステムに依存しない。存在しない、空、読めないディレクトリは、エラーではなく空として扱う。深さは12段までとし、循環するリンクは訪問済みの実パスで止める。

### 隔離

descriptorの読み取りは、UIやエンジンのプロセスでは行わない。VST3と同じ別プロセスの`float-vst3-scanner`に`--clap`を足して使う。新しいバイナリを足すと、同梱の一覧を3 OSで変えることになるためである。ファイル1件を1回の要求とし、5秒のタイムアウトを置く。子プロセスも、親と同じく拡張子の大文字小文字を区別せずに比べる（`X.CLAP`を黙って捨てて、空の成功としてキャッシュしないため）。VST3側の比較は変えていない。クラッシュ、ハング、壊れたファイル、init失敗は、そのファイルだけの失敗として記録し、ほかのファイルの結果は返す。クラッシュしたファイルは、VST3と同じ指紋で次回以降のスキャンから外す。

ライブラリの読み込みは`float-clap-host-adapter`の`scan_clap_binary`だけが行う。[ADR-0012](0012-isolate-clap-dynamic-loading-unsafe-boundary.md)が定めた「単一のロード関数」は、エンジンのホスト用と、この検出用の2つになった。検出用はプラグインのインスタンスを作らず、子プロセスからだけ呼ぶ。`float-plugin`はunsafeを持たないままで、子プロセスの中でだけこれを呼ぶ。この関数はdescriptorを読んで複製し、すぐに`deinit()`まで進める。プラグインのインスタンスは作らない。子プロセスの応答には、固定のカテゴリ文字列（`not_loadable`など）だけを載せ、パスやベンダーの文章は載せない。

### ID、種別、重複

- プラグインIDは`clap:<descriptor id>`とする。1つの`.clap`に複数のdescriptorがあれば、すべて別の項目にする。
- descriptor IDは厳密なUTF-8で読む。置換文字を含む複製からは元のIDを再現できず、後続のホスト処理がfactoryのIDをバイト一致で探せなくなるためである。IDがないもの、空白だけのもの、UTF-8でないものは、そのdescriptorだけを失敗として記録し、同じファイルのほかのdescriptorは返す。名前は表示用なので置換を許す。一部のdescriptorを拒否したファイルは、毎回の検出で失敗が出るように、スキャンキャッシュに残さない。
- 種別はfeaturesで決める。`instrument`があれば音源、なければ`note-effect`でMIDIエフェクト、どちらでもなければエフェクトとする。VST3の分類（音源が優先、MIDIのみはMIDIエフェクト、それ以外はエフェクト）に合わせた。featuresを持たないものもエフェクトになる。
- 同じファイルに別の経路（symlink、標準パスと`CLAP_PATH`の重複）で届いたときは、実パスで1回だけ数え、最初に届いたパスを残す。
- 別のファイルが同じdescriptor IDを持つときは、検索順で最初のファイルを採る。採択は`clap_discovery::select_clap_descriptors`の1か所で行う。スキャン直後でもキャッシュから復元した場合でも同じ（ID、`bundle_path`、名前、種別）の行がここに入るため、同じファイルが選ばれる。検索順と辞書順が逆の2ファイルでこれをテストする。

### キャッシュ

VST3のスキャンキャッシュとクラッシュのブラックリストを、同じ仕組みのままCLAP用のディレクトリ（VST3のキャッシュディレクトリの下の`clap-scan`）で使う。形式を分けるのは、VST3側の検索が`.clap`のパスを見ないようにするためである。CLAP専用の新しいキャッシュ機構は作らない。

### 製品カタログ

- 検出した外部CLAPは、カタログで`support`を`experimental`のまま`available: false`とし、`availability_reason`に固定文（外部CLAPの音声処理にまだ対応していない旨）を付ける。スキャン直後とキャッシュ復元で同じ結果にする。利用者の`enabled`では代用しない。
- `dev.floatdaw.self-eq`、`dev.floatdaw.self-comp`、旧`float.eq`、`float.comp`は製品カタログに載せない（[ADR-0140](0140-plugin-support-levels.md)）。スキャン直後とキャッシュ復元の両方で取り除く。scannerと`clap_discovery`の層はこれらを除外せず、そのまま返す。自動テストが`FloatDSP.clap`で検出を確かめるためである。
- 読み込めないファイルは、無効な項目としてカタログに並べ、失敗の理由を示す。
- CLAPの検出が予算（`CLAP_SCAN_BUDGET`）で打ち切られ、`timed_out`または`uninspected`が残ったときは、VST3と同じ見せ方にする。フェーズは`TimedOut`、`remaining_bundles`は未検査のCLAP候補数をVST3の残りに足した値、`stop_reason`は検索自体が時間切れなら`DiscoveryTimeout`、候補が残ったなら`NoProgress`、エラー文は「partial plugin catalog: N CLAP candidates were not inspected before the scan deadline」（検索の時間切れは「CLAP bundle discovery exceeded the scan deadline」）とする。VST3の継続ループにはCLAPを載せず、1回の検出で打ち切る。

### 挿入の拒否

エンジンは外部CLAPをまだ処理できない。そのためカタログに載せても、チェーンに入れると素通りになる。これを防ぐため、`InsertEffect`と`ReplacePluginChain`が自己CLAP以外の`clap:`IDを含むBatchは、`EngineServiceError::ClapPluginNotHosted`で拒否する。何もコミットしない。dry-run（`propose_batch`）も`apply_batch`と同じ条件で拒否する。dry-runだけが通って実行で初めて失敗する、という食い違いを作らないためである。Tool APIでは`ToolErrorCode::NotAvailable`に対応付け、detailに`plugin_id`と`reason: "clap_plugin_not_hosted"`、hintを付ける。カタログの`available: false`だけでは生のCommandを防げないため、両方を置く。既存のプロジェクトに外部CLAPが入っている場合の読み込みは従来どおりで、`plugin_instantiate_failed`の警告を付けて素通りする。この変更では変えない。トラックを複製すると、そのCLAPも複製され、警告付きの素通りのままである。予約ID（`dev.floatdaw.self-eq`、`self-comp`）は、IDだけで許可している。`FloatDSP.clap`を持たない製品に生のCommandで入れると素通りになる。これは既存の挙動であり、#128の自作IDの分離で扱う。

`scripts/plugin_degrade_matrix.sh`のCLAPの行は、従来と同じく、CLAPを無効にしたときに音が素通りし、healthが`unavailable`を返すことを確かめる。`InsertEffect`は拒否されるため、外部CLAP（`clap:org.floatdaw.degrade-probe`）をすでに含むプロジェクト（`scripts/fixtures/plugin_degrade_clap_{content,master}.floatproj`）を開いてから測る。挿入の拒否は、行列の外に1ケースだけ置いて確かめる。

#128で外部CLAPをエンジンが処理するようになったときに外すのは、次の2か所だけである。行列の外の拒否ケースも、同じ変更で外す。

1. `plugin_catalog.rs`の`EXTERNAL_CLAP_UNAVAILABLE_REASON`による`available: false`の設定。
2. `float-engine`の`refuse_unhosted_clap_insertion`。

## 影響

- 外部CLAPがカタログに出る。#128までは、挿入できず、音も出ない。
- 検出は読み込みを伴うため、初回のスキャンはファイル数に比例して遅くなる。2回目以降は指紋が一致するファイルを読み込まない。
