# 起動スキャン・パネル・ループ検索の検証

## 変更した動作

起動時にプラグインカタログを更新し、既存のVST3検証キャッシュを再利用する。新規・更新バンドルだけを隔離したscannerで検証する。進捗画面は探索中と検証中を表示し、失敗・時間上限では理由と「DAWへ進む」操作を示す。以前の検証済みカタログはスキャン途中とタイムアウト後も保持する。

ブラウザーを左側へ埋め込み、Sectionsをブラウザーの4つ目のタブへまとめた。上側の重複した操作を削除した。左右と下のサイズ変更は`PanelSplitter`、3面のタブは`PanelTabs`を使う。押した場所からの移動量でパネル寸法を変え、タイムラインと詳細エディターの間を8pxにした。

ループは登録フォルダーだけをバックグラウンドで解析する。EmbeddingGemma 2のベクトルと元音声の解析を保存し、Partnerとheadlessが同じAPIで検索・取得できる。素材を追加する操作は通常のメディア取り込みを使い、CommandBus、revision検査、Undoを維持する。方式は[ADR-0113](../adr/0113-loop-library-search-and-docked-workspace.md)に示す。

## 自動チェック

| チェック | 結果 |
| --- | --- |
| `npm ci` | 成功 |
| `npm run build` | 成功。既存のdynamic importとchunk sizeの警告あり |
| `npm test` | Vitest 795件、sidecar 12件成功 |
| `CI=1 FLOAT_UI_TEST_PORT=1451 npx playwright test --workers=1` | 95件成功、最終実行の再試行0件 |
| `cargo fmt --all -- --check` | 成功 |
| `cargo test --workspace` | 成功。隔離子プロセスを含む集計1,642件、16件ignored |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `training_venv/bin/python -m pytest training` | 11件成功、1件skip |
| `python3 -m unittest scripts/test_sound_embedding_worker.py` | 7件成功 |
| `scripts/agent_accept.sh --work tmp/pr46-final-agent-accept --keep` | 成功。peak 0.5、49,152 frames、dropped 0、discontinuities 0 |
| `scripts/plugin_degrade_matrix.sh` | 15条件すべて成功 |
| `CARGO_TARGET_DIR=tmp/pr46-miri-target cargo +nightly-2026-06-11 miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 1件成功 |
| `python3 scripts/shared_production_accept.py --work tmp/pr46-shared-production --keep` | 成功。制作sessionの保存と再読み込みを確認 |
| `scripts/ui_layout_check.sh --work tmp/pr46-final-layout --keep` | 成功。Mixerとdevice chainのはみ出し0件 |
| `python3 -m unittest discover -s scripts -p test_ci_changes.py` | 6件成功 |
| `cargo check -p float-desktop -p float-tools -p float-plugin -p float-plugin-sandbox --bins` | macOSで成功 |

ブラウザーテストでは、ドラッグ開始位置のずれ、ポインターのキャンセル、幅の保存、狭い画面での上限、タブの矢印・Home・End操作と選択スタイルを確認した。初期の全体実行で要素のdetachが発生したケースは単独再実行で成功した。並列実行で一時失敗した3件も、1 workerで全95件を再実行して成功した。最終実行の再試行は0件だった。

## 実モデルによるループの取り込み

測定機はApple M4 Max、メモリー64 GiB。debugビルド、NullBackend、プロジェクト48 kHzを使った。入力は16 kHz mono、各4秒の合成WAV 3件と、壊れたWAV 1件。モデルは`google/embeddinggemma-2`、revisionは`914f7f89142e33e77833254d9c9b90c3cef7303b`。

```sh
python3 scripts/verify_loop_search.py --bin-dir target/debug --embedding-config '<config>/sound-library/embedding-runtime.json' --output tmp/loop-acceptance-20261018-4
python3 scripts/verify_loop_search.py --bin-dir target/debug --embedding-config '<config>/sound-library/embedding-runtime.json' --output tmp/loop-acceptance-20261018-5
```

| 測定 | 1回目 | 2回目 |
| --- | ---: | ---: |
| 初回起動から3件のベクトル取得まで | 10.717秒 | 15.572秒 |
| 自然言語検索の応答 | 4.730秒 | 7.512秒 |
| キャッシュを使った再起動と索引更新 | 0.104秒 | 0.073秒 |
| 取り込み後の出力peak | 0.428654 | 0.428654 |
| 出力RMS | 0.110446 | 0.111303 |
| 取りこぼしたサンプル | 0 | 0 |
| 非有限のサンプル | 0 | 0 |

検索語`deep bass sound`で音声ベクトルを使った候補を取得し、解析APIのLUFS・帯域情報を確認した。Agent APIで素材を取り込み、revision 0から1、Undoで2へ進むことと、Undoでトラック数が戻ることを確認した。マスター出力タップから1秒を取得し、両実行とも48,896 framesの非無音出力を得た。

再起動時は検証専用設定のPythonパスを存在しない場所へ変え、同じモデル空間のベクトルが変わらず再利用されることを確認した。設定はその後に復元した。時間差はこの少数の合成素材での結果であり、音色検索の一般的な精度や大規模ライブラリーの処理速度には換算しない。

## 実バックエンドに接続した画面

`float-desktop --headless --no-audio --automation-http-port 0`を独立した設定で起動し、`floatui --project P --port 1454 open`でReact UIを接続した。ブラウザーでLoopsを開き、検索語を入力して音の内容で検索した。bass、keys、drumsの3候補と解析の説明を表示し、候補の追加ボタンから取り込めた。`floatui snapshot`と`floatctl state`はいずれもrevision 2、2 tracksだった。

画像は`tmp/ux-review/real-loop-search.png`。Sections、右パネル、Mixerの共通タブを同時に写した画像は`tmp/ux-review/embedded-browser-panels.png`。実バックエンドの起動スキャン画面は`tmp/ux-review/real-startup-scan.png`。画像と生の機械ログは生成物としてGitへ含めない。

## スキャンの時間上限と環境依存の確認

新しい検証専用設定では、インストール済みプラグインの初回スキャンが既存の27秒のVST3予算を超えた。カタログ82件を保持し、未検査のVST3候補73件を示す画面からDAWへ進めた。この結果を全プラグインの検証成功として数えない。大量の新規プラグインがある初回は、設定画面から再スキャンして検証キャッシュを蓄積する。

音声出力はNullBackendで確認した。実オーディオ機器、MIDI機器、ネイティブWKWebView固有の描画とベンダー全製品の動作は、この変更の確認範囲に含めない。

## CIをローカルで代替する範囲

GitHub Actionsの[run 39111780652](https://github.com/maluyuu/floatAIDAW/actions/runs/39111780652)はアカウントの支払いまたは利用上限により、ジョブ開始前に失敗した。CIの選別テスト、Rustの書式・lint・テスト、Python、UI、Miri、headless受け入れ、実画面レイアウトをこのMacで確認した。Windows／Linux固有のネイティブビルドはこのMacでの成功へ含めない。

レイアウト検査は起動スキャンが終わるまで待ち、部分結果の画面では「DAWへ進む」を操作してから編集領域を測定する。検証用の相対パスは作業ディレクトリーが変わる前に絶対パスへ解決する。

## 検索と索引更新の回帰確認

ループ検索の回帰10件とプラグインカタログ17件が成功した。タイムアウト試験では8件の素材に対し、最初のバッチ失敗後に埋め込み呼び出しが増えないことを検査する。検索時のファイル照合をランキングにも適用し、変更済みの音声に古い解析やベクトルを返さない。検索語の推論に失敗した場合は、その構造化エラーを縮退理由へ返す。バックグラウンド推論のタイムアウトでは後続バッチを停止し、自動再試行に5分の間隔を設ける。

プラグインの部分カタログを統合するときは現在の無効化設定を再適用する。`worker_running`で表示期限と実ワーカーの終了を区別し、「DAWへ進む」の後も状態取得と終了時のカタログ更新を続ける。Vitestでは期限超過後のポーリング、Playwrightでは実際の編集画面のBrowserへ新しいプラグインが現れることを確認した。

修正後に実モデルの受け入れも再実行した（`tmp/pr46-review-loop-acceptance/report.json`）。3件のベクトル取得22.189秒、検索4.884秒、キャッシュ再利用0.054秒。取り込みとUndoが成功し、出力peak 0.428654、RMS 0.110446、dropped 0、非有限サンプル0だった。プラグイン欠如時の15条件と実バックエンドのレイアウト検査も再実行し、すべて成功した。

索引の一部が検索可能でも更新中は検索を続け、新たなループを同じクエリーへ反映する。フォルダー選択時の一覧が空でも、意味検索で得た候補を表示する。共通Agent APIとPartnerへ`refresh_loop_library_index`を公開し、モデル修復後に明示的な再試行を要求できる。

既存インデックスへの原子的な置換は`std::fs::rename`を維持し、同じパスへ連続して公開する回帰テストを追加した。[Rustの仕様](https://doc.rust-lang.org/std/fs/fn.rename.html)は宛先が存在する場合の置換を説明しており、Windows実装も置換フラグを使う。Windows固有の実機確認は未実行である。

並行した全体テストの先行実行で、VST3の隔離子プロセスが起動期限を超えたケースが1件あった。最終の全体実行ではsandboxの86件を含めて成功し、そのケースの単独再実行も成功した。期限の緩和やテストの無効化は行っていない。


## 容量上限とバックグラウンド復旧

索引の読み書きに共通の128 MiB上限を設けた。書き込みは上限付きのバッファーへ直列化し、超過した場合は最後の有効な索引を保持する。容量不足は4 KiB以下のstatus sidecarへ記録し、検索可能なベクトルが残る場合も警告を返す。診断区間はJSON化前に各256件へ制限し、元の件数と`diagnostics_truncated`を返す。容量不足の自動再試行を止め、Loopsの「フォルダー」から登録を減らして「ループを更新」で再開できる。登録解除は元の音声を削除しない。

推論環境が使えない場合、設定エラー、タイムアウトは5分後、使用中の場合は10秒後にworker自身が再試行する。失敗がない待機中は索引を読まない。検索要求は直列化し、入力が変わった場合は最後のクエリーを処理する。外部の推論要求と競合した`busy`応答も再検索する。PartnerのDraftからも検索・解析情報取得・明示更新を使える。

自動再試行の実プロセス検証は次のコマンドで再現できる。

```sh
python3 scripts/verify_loop_search.py --bin-dir target/debug --embedding-config '<config>/sound-library/embedding-runtime.json' --output tmp/pr46-automatic-retry-acceptance --verify-automatic-retry
```

存在しないPythonを指定して`not_available`を確認し、正しい設定へ戻した。検索・更新要求を送らずに待ち、修復から312.366秒で3件のベクトルを取得した。続いてAgent APIの明示更新、検索、解析情報取得、取り込み、音声出力、Undo、再起動後のキャッシュ再利用が成功した。出力は49,152 frames、peak 0.428654、RMS 0.111768、dropped 0、非有限サンプル0だった。この実行は他の検証と並行しており、待機を含む時間を前述の単独測定とは比較しない。

フォルダー管理の画面は`tmp/ux-review/loop-folder-management.png`へ保存した。1280pxと1180pxのviewportで、登録解除と追加のボタンがブラウザー領域内に収まり、通知や検索結果と重ならないことを確認した。追加ラベルは全16ロケールへ翻訳し、Vitest 795件とsidecar 12件が成功した。

## ビルド成果物の再生成

検証中にSSD上のarchive作成がI/Oエラーになり、一時的にビルドディレクトリーへのアクセスも失敗した。ソース差分をMac側へ退避し、実行中のCargoを停止してから`cargo clean -p float-desktop`で対象パッケージの生成物だけを再生成した。依存クレートのキャッシュ、ソース、プロジェクト実データは保持した。SSDの空きは約8.7 GiBから128 GiBへ回復し、その後のdesktopビルド、workspaceテスト、Clippy、headless受け入れ、実モデル検証が成功した。

## 推論と競合しない進捗確認

`get_loop_library_index_status`をTauri、headless、共通Agent API、Partnerへ公開した。更新中と再試行待ちはこの読み取りだけを行い、完了後に最新の検索語で候補を取得する。索引とstatus sidecarのサイズ・更新時刻が変わらない場合は件数を再利用する。フォルダー追加後も完了済みの検索を更新する。モデルが使えない場合は再試行の案内と名前・タグによる候補を表示し、内部エラー本文を画面に出さない。

ブラウザーの回帰9件で、索引更新中の検索推論を抑えること、再試行待ちの継続、連続した使用中応答からの復帰、フォルダー追加後の同じ検索語の更新、モデル不在時の候補と案内を確認した。プラグインカタログ18件には親子プロセスのロック試験を含み、期限超過時に古いカタログを保存しないことと、ロック取得後に他プロセスの検証済み結果を読み直すことを確認した。Python workerの7件では、不正なshape、非有限値、ゼロベクトルを`invalid_model_output`として保持し、予期しない推論例外を`inference_failed`へ変換することを確認した。


## 検索と更新の排他・重複排除

検索応答にも最新の再試行待ちを含め、候補が返る場合も索引更新を追跡する。検索と更新が同じ排他を使い、音声解析が先に実行中ならテキスト推論を省いて進捗を返す。最新の索引では検索のたびに更新を予約せず、新規・削除・ファイル変更・モデル空間の差分だけを対象にする。重複する登録フォルダーを実体パスでまとめ、フォルダー順序や別名のパスに依存しないIDを使う。不正なモデル出力とembedding件数の不一致ではバッチ分割と後続チャンクを止め、5分後に再試行する。対象20件とブラウザー88件が成功した。

実モデルで同じ索引への検索が更新や再試行を予約しないことも確認した（`tmp/pr46-round5-loop-acceptance/report.json`）。検索・解析情報取得・取り込み・Undo・再起動後のキャッシュ再利用が成功し、出力は49,408 frames、peak 0.428654、RMS 0.112760、dropped 0、非有限0だった。登録フォルダーの列挙とfile stampの照合は検索時に行うため、大規模ライブラリーでの応答時間はその所要時間も含めて測定する。


## 検索環境の復旧とフォルダー登録解除

推論失敗の期限管理を検索語と索引更新で共通化し、モデル不在・設定エラー・不正出力・使用中・時間超過を同じ規則で扱う。音声ベクトルが保存済みの状態でPythonを使えなくした場合も、検索応答に再試行待ちを返す。ループ検索21件で全terminal codeと修復後の同一検索を確認した。

Loopsの登録解除には`remove_loop_folder`を使い、専用コマンドが返す一覧と再取得した設定を画面へ反映する。実モデルの検証（`tmp/pr46-round6-loop-acceptance/report.json`）では、検索語の推論だけが失敗した際のretry状態、明示更新後の復旧、フォルダー登録解除後の再起動を確認した。再起動後の登録フォルダーとループ一覧は空で、元のWAV 4件は残った。取り込み・Undo・出力確認も成功し、48,384 frames、peak 0.428654、RMS 0.108834、dropped 0、非有限0だった。

期限超過したプラグインbundleの検証済みclassを保持する場合は、同じbundleの利用不可placeholderを追加しない。複数classの保持、未登録bundleの初回期限超過、通常の検証失敗を回帰テストで確認した。


## 一覧・非同期検索・失敗状態の統一

通常の一覧とフォルダー追加・解除の戻り値を、意味検索と同じcanonical pathの検査へ統一した。headless dispatchで外部フォルダーへのsymlinkを除外し、重複rootを1件へまとめ、一覧と検索結果のIDが一致することを確認した。walkerは既訪問ディレクトリーの最小深さとファイルを記録し、循環を防ぎながら、深い子フォルダーを個別登録した場合はそこからの深さ予算で探索する。

フォルダー操作中に入力が変わった場合は完了時の最新検索語を使い、意味検索の解除・検索語の消去・Loopsの非表示では検索を復帰させない。無効化するキューのbusy表示も解除し、フォルダー追加後の二重refreshを除いた。索引更新に失敗した場合は取得済みの候補を保ち、再試行の案内を全16言語で表示する。

バックグラウンド更新の失敗は安全な固定codeへ変換し、status sidecarを書けない場合も状態APIで取得できる。容量エラーの保護、5分後の再試行、明示更新、成功時のエラー解除を回帰テストで確認した。詳細取得で音声の変更を検出した場合も再解析を予約し、許可root外では処理を起動しない。

実モデルの最新確認は`tmp/pr46-round7-loop-acceptance/report.json`へ保存した。許可root外のsymlinkは一覧に現れず、変更済み音声のinspectだけで再解析が予約され、検索や明示更新なしで新しいstampとembeddingを取得できた。続く取り込み・出力・Undo、query-only障害のretry、キャッシュ再利用、登録解除後の再起動と元WAVの保持も成功した。出力は48,896 frames、peak 0.448656、RMS 0.111073、dropped 0、非有限0だった。変更検出の検証では合成WAVを別の合成WAVへ置き換えており、前述の固定入力による測定とは比較しない。


## 追加操作の取消とAPI自己説明

キャンセルと同じ実体フォルダーの重複選択では、設定ファイルの再保存、索引更新、現在の検索結果の破棄を行わない。UIは操作前後の最新設定を比較し、変更がある場合だけ再検索する。`describe.params`はsearchの`query`と任意の`limit`、inspectの`id`、引数なしの更新・進捗・一覧、headlessのフォルダー追加・解除の`folder`を返す。

実モデルの`tmp/pr46-round8-loop-acceptance/report.json`で自己説明の引数が一致し、重複登録後に索引の更新時刻とidle状態が変わらないことを確認した。変更済み素材の再解析、取り込み・出力・Undo、cache再利用、外部symlink除外、登録解除後の再起動も成功した。出力は48,640 frames、peak 0.448656、RMS 0.109703、dropped 0、非有限0だった。

最新ソースはworkspaceテスト（隔離子プロセスを含む集計1,642件、16件ignored）、fmt、workspace Clippy、UI build、Vitest 795件、sidecar 12件、Playwright 95件が成功した。
