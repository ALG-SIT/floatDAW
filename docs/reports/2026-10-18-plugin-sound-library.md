# 音色ライブラリの実音検証（2026-10-18）

## 状態の保存とヘッドレス復元

Vital、Apple AUSampler、Kontakt 8で、状態からの試聴音生成、分析、EmbeddingGemma 2のベクトル保存、テキスト検索、数値範囲による絞り込み、別インスタンスへの復元と発音を確認した。試聴音は48 kHz、2 channels、576,000 framesである。登録処理はプロジェクトにトラックを追加せず、保存後のrevisionも変更しなかった。古いrevisionによる読み込みは拒否し、正常な読み込みの返答revisionは現在のプロジェクトと一致した。

| 音源 | 試聴音peak | 試聴音RMS | 別インスタンスRMS | 検索cosine |
| --- | ---: | ---: | ---: | ---: |
| Vital | 0.94461 | 0.12353 | 0.07259 | 0.60870 |
| AUSampler | 0.51289 | 0.12805 | 0.06056 | 0.62419 |
| Kontakt 8 / 40 Soft Keys | 0.12958 | 0.01876 | 0.01373 | 0.61508 |

各行の検索は独立したライブラリで行った。cosineは検索が同じベクトル空間で実行されたことの確認に用い、検索精度の評価には用いない。別インスタンスでは元のトラックを鳴らさず、新しいMIDIトラックだけを鳴らした。非有限のサンプルはなかった。

Kontakt 8の状態は、画面からインストール済み「40s Very Own - Keys」の「40 Soft Keys」を選んで取得した343,928 bytesのopaque blobである。別プロセスの画面にも同じ音源名とプリセット名が現れた。さらに、その状態をVST3プリセット経由で独立したheadlessプロジェクトへ読み込み、自動登録と音声検索を行った。音源選択後のheadless検証では画面を開いていない。

Kontaktの試聴用childは全サンプルを出力した後の終了処理が完了しなかった。音声の取得成功と終了処理を分け、previewを保持し、測定条件へ`shutdown.graceful=false`と`forced_cleanup`を記録する。終了処理の問題を理由に、取得済みの音声を捨てない。

受け入れスクリプトは`scripts/verify_sound_library.py`である。`--state-file`にはUIから取得したVST3状態を指定できる。結果と使用バイナリのSHA-256は以下の各`report.json`にある。

- `/private/tmp/float-sound-library-20261018-final-vital/`
- `/private/tmp/float-sound-library-20261018-final-au/`
- `/private/tmp/float-sound-library-20261018-final-kontakt-v2/`

## 複数音色の検索

Flow Motion StereoとMassive Xの5プリセットを読み込み、同じ音色バンクへ集約して検索した。各プリセットで状態の読み込み、自動登録、MIDI preview、数値分析、768次元ベクトルの生成に成功した。保存時に状態bytesが変わるプリセットがあり、合計8件のmanifestになった。

| プリセット | 種類 | 対象sound IDの順位 | cosine |
| --- | --- | ---: | ---: |
| Flow Motion / 1975 Mini | Bass | 1 | 0.624 |
| Flow Motion / Dark Woods | Synth Pad | 1 | 0.561 |
| Massive X / Big Snap | Bass | 1 | 0.676 |
| Massive X / Agonic Drone | Synth Pad | 2 | 0.582 |
| Massive X / Blurry Silhouettes | Piano/Keys | 8 | 0.600 |

Agonic Droneの1位は、同じプリセットから保存された別のstate-hash variantだった。Piano/Keys系は他の候補より下に並んだ。Partnerは類似度を品質や確信度として使わず、分析値と測定条件を確認し、読み込み後にruntime healthと実音を確かめる。候補間の数値比較と試聴を、テキスト検索に続く操作として扱う。

全クエリと候補の順位、sound ID、測定値、バイナリhashは`/private/tmp/float-nks-sound-learning-20261018-v2/report.json`にある。異なる音色でも短い試聴フレーズが似る場合があるため、この5例から一般的な検索精度は算出しない。

## 起動時の再利用

保存済みAUSamplerプロジェクトと音色ライブラリを別の検証用ディレクトリへコピーし、Pythonを存在しないパスへ設定して再起動した。同じモデル空間のベクトルがある場合は登録が1件完了し、`embedding_unavailable=0`だった。モデルrevisionを変えた場合は再推論を試み、設定どおりPythonを起動できず`embedding_unavailable=1`となった。これにより、既存ベクトルを再利用する場合と、古いベクトルを再利用しない場合を区別した。機械結果は`/private/tmp/float-sound-cache-20261018-v2/report.json`にある。

この起動検証で、headless起動時にはカタログの復元がUI要求まで遅れるため、自動登録対象を選べない問題も再現した。boot内で音色workerを構築する前にカタログを復元し、UI操作なしでも保存済み楽器を登録する。

カタログとscan cacheを含まない新規configでも、保存済みAUSamplerプロジェクトを開き、スキャン後に自動登録できた。起動直後の登録件数は0、カタログ更新後は1で、failureとembedding unavailableは0だった。状態blobは元の保存内容と一致し、12秒の試聴音、数値分析、768次元ベクトルを保持した。プロジェクトrevisionは5のままで、保存操作は行っていない。結果は `/private/tmp/float-sound-cold-catalog-20261018-v10/report.json` にある。このスキャンは196件を公開し、SDKの1候補を検査できず最終phaseはfailedだった。音色登録は利用可能な楽器の公開を契機とし、スキャン全体の成功とは分けて判定した。

## UIを閉じたときの自動登録

専用の一時プロジェクトへVitalを挿入し、実際のエディタを開いて画面を確認した。close後に `get_plugin_sound_capture_status` が `completed: 1`、`pending: 0`、`failed: 0`、`embedding_unavailable: 0` を返した。新規configにsound manifest、12秒のpreview audio、768次元のEmbeddingGemma 2 vectorが作成された。manifestのprobe状態は `ready` で、previewは48 kHz・stereo・576,000 framesである。

この検証専用configにはplugin catalog、VST3 scan cache、`embedding-runtime.json`だけをコピーし、captured soundは含めなかった。Vitalのcapture stateは178,859 bytesで、sound IDは `8032ff2cf77fae153d89821f507830f4ac588e93780f633276c0006fa17625d6` になった。画面は `/private/tmp/float-plugin-audit-20261018-ui/vital-auto-capture-v3/vital-cleanconfig-open.png`、manifestは `/private/tmp/float-plugin-audit-20261018-ui/vital-auto-capture-v3/config-clean/sound-library/captured/8032ff2cf77fae153d89821f507830f4ac588e93780f633276c0006fa17625d6/manifest.json` にある。

プロジェクトrevisionはVital挿入直後の1を維持し、close後も1だった。capture処理はプロジェクトを保存せずにconfig側へ音色を記録し、projectの `has_unsaved_changes` はtrue、effectの `state_ref` はnullのままだった。Desktopは一時bundle ID `com.floatdaw.desktop.audit.v3` の署名済みwrapperからfrozen v3 executableを起動し、helperには `com.apple.security.cs.allow-unsigned-executable-memory` を含むhelper専用entitlementを適用した。

同じ受け入れをfrozen v6で再実行した。新規config・新規プロジェクトでVitalのnative editorを開き、CUAで実際の描画を確認してから閉じた。close後の `get_plugin_sound_capture_status` は `completed: 1`、`failed: 0`、`pending: 0`、`embedding_unavailable: 0` を返した。manifestはreadyで、stateは178,859 bytes、previewは48 kHz stereo・576,000 frames、EmbeddingGemma 2の `google/embeddinggemma-2` revision `914f7f89142e33e77833254d9c9b90c3cef7303b` による768次元ベクトルを含む。analysisはpeak `0.9446106`、RMS `0.1235314`。Vital挿入後とcapture後のproject revisionはともに1で、`has_unsaved_changes=true`、effectの `state_ref=null` のままだった。手動保存は行わず、検証後に専用プロジェクトをshutdownした。

v6のopen画面は `/private/tmp/float-plugin-audit-20261018-ui/vital-auto-capture-v6/vital-v6-open.png`、close後のDAW画面は `/private/tmp/float-plugin-audit-20261018-ui/vital-auto-capture-v6/vital-v6-after-close.png` にある。manifestは `/private/tmp/float-plugin-audit-20261018-ui/vital-auto-capture-v6/config/sound-library/captured/8032ff2cf77fae153d89821f507830f4ac588e93780f633276c0006fa17625d6/manifest.json`、そのstateとpreviewも同じディレクトリに保存した。v6のDesktop/helper executable SHA-256はそれぞれ `fa6d4be1542a571d129af07c520df6521ed8fa2a7745acbe0532c63271b2eb83` と `bec30ee3c842f852067e4019e40894115f348c76afaf0dee250131dd9d8131c9`。この一時wrapperでの起動は `open` 経由で待機したため、同じ引数のexecutableをshellから直接起動して受け入れを行った。volumeアクセス許可ダイアログは表示されなかった。

別途、frozen v6でのheadless受け入れも成功した。機械結果は `/private/tmp/float-sound-library-20261018-latest-vital/report.json`（SHA-256 `6bd82533604020c7259647c285d4cdd2face334ed85a93e2afb49bc59e485b3b`）にある。登録・初期読み込み・新規instance復元の各段階でcapture completionは1、1、2、いずれもfailureとembedding unavailableは0だった。fresh instanceの192,000 samplesはfiniteで、peak `0.3583395`、RMS `0.0725926`。使用したfloatctl、Desktop、plugin host、VST3 scannerのSHA-256は同reportに記録されている。

## ローカル推論

専用venvとキャッシュ済み`google/embeddinggemma-2`を使い、モデルrevisionを`914f7f89142e33e77833254d9c9b90c3cef7303b`に固定した。音声とテキストは同じ`float-sound-search-v1` profile、768次元、L2正規化で比較した。モデル不在、異なるベクトル空間、無音、壊れたstate／WAV、実行権限、状態だけを保存した音色の明示検索は回帰テストで扱う。

導入方法は[ローカル検索の準備](../embeddinggemma2-local-setup.md)、保存・検索の契約は[ADR-0112](../adr/0112-captured-plugin-sound-search.md)に示す。

## 最終チェック

カタログ通知、推論元WAVのhash検査、状態だけの検索候補の検査、ファイル同期を修正したビルドでも、AUSamplerの全受け入れ経路が成功した。登録はcompleted 1、failed 0、embedding unavailable 0で、別インスタンスの192,000 samplesはfinite、peak 0.17125、RMS 0.06056だった。結果とbinary hashは `/private/tmp/float-sound-library-20261018-v10-au/report.json` にある。

基準ビルドのローカル品質ゲートは以下のとおりである。Rustゲートのログは `/private/tmp/float-final-gates-final6/` に保存した。追加レビュー修正後のソースとは分けて記録する。

| チェック | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | 成功 |
| `cargo test --workspace --offline -- --test-threads=1` | 1,575 passed、0 failed、16 ignored |
| `npm ci`、`npm run build`、`npm test` | 成功。Vitest 784件、Node 12件 |
| training pytest | 11 passed、1 skipped |
| Python embedding／matrix／host protocol tests | 23 passed |
| `scripts/agent_accept.sh` | 成功。peak 0.5、49,152 frames、discontinuities 0 |
| `scripts/plugin_degrade_matrix.sh` | 15組み合わせ成功。peak 0.5、drop 0、nonfinite 0 |

workspaceの並列テストではML worker supervisorの起動期限を越える失敗が発生した。単独直列で21/21、workspace直列でも全件成功した。並列実行の結果は成功に含めない。実機やlive serviceを前提とするignored testは実行対象から分けた。


名前付きプリセットを使うv12のVital受け入れでは、登録名が`Imported sound acceptance`と一致し、768次元の意味検索、数値filter、古いrevisionの拒否、新規インスタンスへの復元が成功した。復元音は192,000 samples、peak 0.35833946、RMS 0.07259263で全てfiniteだった。結果は `/private/tmp/float-sound-library-20261018-v12-vital-named/report.json` にある。

同じruntime内で推論環境を復旧する検証では、Python不在でも状態と試聴音が残り、通常保存で再試行して768次元ベクトルを登録できた。互換ベクトルのないメタデータ検索は0.066秒で返り、Pythonを起動しなかった。結果は `/private/tmp/float-sound-recovery-20261018-v12/report.json` にある。モデル不在の名前検索でも同じ音色名を返し、プロジェクトrevisionを変更しなかった（`/private/tmp/float-named-metadata-20261018-v12/report.json`）。
