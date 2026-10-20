# ACPによる制作操作の検証

## 編集と記録

一回のBatchの上限64件と、依頼全体のUndo履歴の上限4,096件を分けた。65回の小さな編集でエージェントが停止する問題を回帰テストで再現し、共通Tool APIとGUIのUndo／Redoで元の状態へ戻ることを確認した。一回の65件のBatchは全件拒否し、部分適用を残さない。

内蔵PartnerとACPは共通のJSONL記録を使う。ツールの引数、実際の結果、前後のrevision、モデル設定、ツール定義のhashを記録し、認証情報とメディア本文を除く。非同期取り込みと書き出しは、要求の受理とジョブの完了を別に記録する。詳細は[ADR-0116](../adr/0116-agent-production-library-and-traces.md)に定める。

## 実モデルから見つかった問題

| 操作 | 観測した問題 | 修正 |
| --- | --- | --- |
| schema取得 | `method`を`operation`と間違えると権限エラーになった | 引数エラーと正しい呼び出し例を返す |
| 引数の修正 | 秘匿処理が不足フィールドの説明も消していた | 秘匿済みの`field`と`argument_error`だけを渡す |
| 外部音色の読み込み | 音楽操作の短い表示IDをUUID引数へ渡した | 楽器・FXの作成結果に完全なインスタンスUUIDを添える |
| 次の編集 | プラグイン状態保存後のrevisionを取り違えた | 観測したrevisionを結果へ添え、再取得を案内する。古いrevisionの拒否は維持する |
| ループの同時取り込み | 二つのジョブが同じrevisionを使い、一方が拒否された | 取り込み完了を待って次の編集を始める手順を制作コンテキストへ加える |
| 音色の検索 | テキスト検索が同じループ一覧を二度走査した | semanticとlexicalを統合する既存検索を一回だけ使う |
| セッション復元 | `session/resume`だけを広告する接続先に対応しなかった | `session/load`を優先し、resumeのみの場合は履歴再送を期待せず復元する |
| 外部FXの調整 | 内蔵FX専用の名前指定へ外部FXのパラメーターを渡した | ライブmetadataのIDと範囲を検査する`set_plugin_parameter`を共通APIへ加える |
| マスターの音量 | limiter後のfaderを上げてtrue peakを超えた | faderの位置をschemaと納品skillへ明記し、最後のWAVを再測定する |
| 外部FXの探索 | 全インスタンスのパラメーターが大量に返り、エージェントが別ファイルで解析した | `get_parameter_metadata`にインスタンスUUIDによる絞り込みを加える |
| 書き出し完了の判定 | shellでファイルやプロセスを待ち、自己一致するプロセス検索でタイムアウトした | ジョブ状態を唯一の完了判定に使う指示をACPコンテキストと納品skillへ加える |

## 実制作の条件

Claude Agent 0.93.0が広告した「Haiku 5.5」を選択し、応答のモデル識別子`claude-haiku-5-5`を記録した。既存の利用者プロジェクトと分離した設定・プロジェクトで、制作、Mix、マスタリングの三工程を依頼した。エージェントの返答だけでは合格にせず、ツール結果、保存データ、レンダー音声を照合する。

制作条件は100 BPM、48小節、約115.2秒、48 kHz、外部音源、二種類以上のループ、SENDバス、マスター処理である。48小節の条件に合わせ、書き出し時間の下限は115.2秒で判定する。主観的な楽曲評価はこの機械判定に含めない。

検証用のプロジェクト、音声、機械ログはGit管理対象外の`tmp/acp-production-20261019/`に保存する。リポジトリに個別楽曲の制作記録は保存しない。

Massive Xを使うトラックのオフライン測定で発音を確認した。例としてリード区間19.2秒の測定値は−18.98 LUFS、−9.90 dBTPである。ループのテキスト検索と音声検索はいずれも同じEmbeddingGemma 2空間を使用し、metadata検索への縮退はなかった。約9,923件の一覧で観測した初回の処理時間はテキスト7,064 ms、音声6,087 msである。

三工程で成功したツール操作は151件、拒否された操作は18件だった。制作435.881秒、Mix 322.652秒、マスタリング292.614秒で終了した。失敗には古いrevision、推測した引数、存在しないマスターへの操作が含まれる。拒否後に状態やschemaを読み、修正して続行した。

保存したrevision 66の受け入れ結果は次のとおりである。判定器は全項目を通過し、プラグインstateとメディアの参照hashも一致した。

| 項目 | 測定・確認結果 |
| --- | --- |
| 構成 | 9トラック、48小節、外部音源4トラック、異なる音声メディア2件 |
| ミックス | SEND接続4本、マスターFX 2個 |
| 出力 | 48 kHz、24 bit、ステレオ、119.2秒（4秒のtailを含む） |
| 全体ラウドネス | −14.1179 LUFS |
| true peak | −1.4915 dBTP |
| sample peak / RMS | 0.841395 / 0.145150 |
| 非有限サンプル | 0件 |

`floatui console`はバックエンドと同じrevision 66のReact描画を記録した。画面は`tmp/acp-production-20261019/ui-final.png`、機械判定は`run-2/acceptance.json`、モデル操作の記録は`run-2/report.json`に保存した。制作途中のID・エラー説明を改善したAPIの追加検証は、このプロジェクトのコピーを使う。

## 修正後のAPIと検索時間

修正後の実行ファイルで同じHaikuを接続し、ライブmetadataから得た外部AUパラメーターを`set_plugin_parameter`で変更した。コミットのrevision 67と、状態保存後に観測したrevision 68を別々に返し、エージェントは次の読み込みに68を使って成功した。保存したMassive X・EQ・SEND構成は、新しいトラックと新しいSENDバスへ復元できた。検証用トラックにはクリップを加えずmuteし、元の楽曲を維持した。

追加検証は28件のツール操作が成功し、引数不足の2件は詳細エラーを読んで修正した。271.37秒で終了した。revision 71、11トラックのプロジェクトと119.2秒のWAVは再び機械判定を通過した。全体は−14.1363 LUFS、true peak −1.4922 dBTP、非有限サンプル0件だった。`floatui snapshot`もrevision 71、11トラックを表示し、`uiHealth.unhandledErrors`と`errors`はいずれも空だった。`run-3/acceptance.json`と`ui-final-source.png`に結果を保存した。

最後に追加したインスタンス別の取得は、契約テストと最終ビルドの`floatctl`で確認した。全13,010パラメーターのうち対象AUの27件だけを返し、全件取得から同じUUIDを抽出した結果と完全に一致した。この読み取りの前後でrevision 71は変わらなかった。`parameter-filter-smoke.json`に結果を保存した。

Reactの実UIからClaude Agentへ接続し、Haiku 5.5、Mode、Effort、会話の切り替え、新しい会話の操作欄を確認した。`/`で100件の候補が表示され、ArrowDownとTabで候補を入力できた。入力の補完では依頼を送信していない。幅325pxのパネルで選択欄が潰れる問題を修正し、三つの選択欄はそれぞれ205px、新しい会話ボタンの高さは34pxになった。要素はすべてパネル内に収まった。`ui-acp-slash-final.png`と`ui-acp-layout-check.json`に結果を保存した。

検索時間は同じMac、debug実行ファイル、同じ約9,923件のループ索引、同じ`warm mellow analog pad`、limit 5で比較した。`floatctl agent_call`のプロセス起動から応答までを計時した。48 kHz、buffer 256、9トラックの隔離プロジェクトを使い、オーディオ出力は無効にした。

| 条件 | 1回目 | 2回目 | 3回目 |
| --- | ---: | ---: | ---: |
| 修正前 | 11.204秒 | 7.383秒 | 7.931秒 |
| 修正後 | 14.879秒 | 0.877秒 | 0.865秒 |

起動後の初回応答と、2回目以降の検索時間を分ける。修正後の2回目以降は約0.87秒だった。初回応答は短縮できていない。生データは`search-before.json`と`search-after.json`に保存した。

## 再実行

既存の隔離済みプロジェクトに対し、`scripts/acp_production_accept.py`で実エージェントを接続する。`--prompt`は制作、Mix、マスタリングの順で複数指定できる。モデル名は接続先が広告した選択肢と照合する。実行ファイルのSHA-256、工程前後の状態、ツールの失敗を`report.json`へ保存する。承認要求を自動承認しない。

結果は`scripts/check_acp_production.py --project P --report R --wav W --audio-lab target/debug/float-audio-lab --min-seconds 115.2 --out O`で判定する。プロジェクトの参照整合、外部音源、メディア、SEND、マスターFX、長さ、書き出しの有限値、全体ラウドネスとtrue peakを検査する。

参照hashの照合には、この実行に使うPythonへ`blake3`を導入する。今回の判定には`training_venv/bin/python`を使い、参照する全stateとメディアで`hash_verified: true`を確認した。実行ファイルのSHA-256は各実エージェントrunの`report.json`に記録する。

## プラグイン画面と実機の範囲

エディターを開く要求はACP接続のイベントからGUIへ渡す。接続先がcomputer useを持つ場合に、その機能で音色を選び、選択後の状態を保存する。

今回のClaude Agent環境にはネイティブアプリを操作するcomputer useが構成されていない。Kontaktで初めて音色を選ぶ操作の実機試験には、その機能を備えた接続先が必要である。今回の発音確認は外部音源の状態読み込みとオフラインレンダーを使い、物理オーディオ／MIDI機器の受け入れ試験は含まない。

トラックプリセットの意味検索では、構成中の保存済みプラグイン音色を検索用の代理に使う。FXを通した全チェーンの試聴音ではなく、結果の`preview_scope`で区別する。状態を保存しただけで、試聴音や検索ベクトルまで準備できたとは扱わない。

## 品質ゲート

| コマンド・経路 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test --workspace` | 成功。desktopの単体テストは519件成功、LM Studioの実サービスを要する1件を除外 |
| `cargo test -p float-tools --test shared_production_contract` | 12件成功。65編集のUndo／Redo、metadataの絞り込み、値・revision・権限の拒否を含む |
| `cargo build -p float-desktop --bin float-desktop --bin floatctl` | 成功。`e2e` featureは無効 |
| `apps/desktop`の`npm ci`、`npm run build`、`npm test` | 成功。Vitest 90ファイル・882件、sidecar 19件 |
| `training_venv/bin/python -m pytest training` | 11件成功、1件skip。ローカルPythonは3.13.5 |
| `python3 -m unittest discover -s scripts -p test_check_acp_production.py` | 5件成功 |
| `scripts/agent_accept.sh --bin-dir B --work W --keep` | 成功。peak 0.5、48,896 frames、discontinuities 0 |
| `scripts/plugin_degrade_matrix.sh --bin-dir B --work W --keep` | 欠如バックエンドと対象形式の15組すべて成功 |
| 実Haikuの制作と修正後APIの検証 | 外部音源・ループ・SEND・マスター・再利用・最終WAVの判定に成功 |

`B`には`tmp/acp-production-20261019/bin-final`、`W`には同じ配下の専用ディレクトリを使った。最後のmetadata絞り込みには`bin-final-2`を使った。結果は`tmp/acp-final-workspace-tests-7.log`、`tmp/acp-final-clippy-7.log`、`tmp/acp-frontend-final-tests.log`などに保存した。検証用に起動したheadlessランタイム、Chromium、Vite、ACP接続は終了した。

実サービスや専用機器を前提とするignoredテストは、その前提がないものを実行していない。GitHub Actions、Windows／Linux、ネイティブWKWebViewのE2Eは実行していない。
