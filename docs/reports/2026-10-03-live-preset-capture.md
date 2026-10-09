# Windows でのライブ VST3 のプリセット取得（2026-10-03）

## 再現と原因

統合済みの capture recovery、UI 接続のプロキシ、instrument role の変更を含む作業ツリーで検証した。条件は次のとおり。

- スタンドアロンのデバッグ版のカスタムプロトコル GUI。プロジェクトごとに独立した設定を使う。
- 48 kHz ステレオ、256フレームのペース制御つきの Null バックエンド。120 BPM、MIDI トラック1本。
- 2小節の保持したコード（MIDI 48／55／60、ベロシティ110）。
- 物理オーディオデバイスは使わない。ネイティブのウィンドウは、この作業ツリーのものだけを操作した。

Massive X のベンダーのブラウザで Bassy Circuit を選ぶと音は鳴った。しかし保存すると `state_ref: null` になった。capture は不完全なままで、コールバック由来の override も残った。

- ベースラインの RT は、195,072 frames、peak 0.389434904、RMS 0.126618415、dropped 0、non-finite 0。
- その後の state の問い合わせは revision 61 で、まだ不完全だった。capture の診断は `active=2 uncertain=false pending=true close=false published=878 read=874 restores=0`。
- close は `plugin editor could not be closed` を返した。

原因は次のとおり。

- 未完了の2つのジェスチャは、パラメータ20・21（Morpher X／Y）だった。どちらも automatable フラグは1。Massive X の Animator は、明示的な Begin と連続した Perform を出したが、End を出さなかった。
- 以前の orphan や bare-value の回復処理は、これらをベンダーの状態として分類しなかった。そのため consumer は、アニメーションを未完了のユーザー操作とみなした。capture はジェスチャの確定を永遠に待った。
- sidecar は editor_close の成功を 9.520 ms で記録していた。一方、親の close batch は dropped=2 と、保留中の close 境界を報告した。
- 旧 supervisor の早期の overflow-recovery の分岐は、WindowClosed を飛ばしていた。そのため、外部からの応答では close 境界を確定できなかった。ホストは、ベンダーのビューが閉じていても close の失敗と報告した。
- 保護された rollback とエラーの経路は確認した。ただし、override の不足による rollback が、このベースラインの close の原因だとは独立には確認できていない。
- 窓が突然消える現象は、この実行では再現しなかった。危険な supervisor の分岐を確認し、強制 close しないテストで対応を確認した。

修正後の診断では、最後の新規プロジェクトの実行で、ベンダーの通知が最大165件／秒だった。その再オープンの実行では159件／秒。永続的な再起動マスクは20（SDK のパラメータの値とタイトル）。上位のホストのハンドシェイクのビットは、SDK の解釈から除外した。保存が成功した後も、ベンダーの活動は続いた。診断の出力は任意で、親の制御側で実行する。

## 変更と契約

変更の決定は ADR-0095 の2026-10-03の追補に記録している。新しい ADR 番号は割り当てていない。

- Windows のネイティブ入力の dispatch と、フォアグラウンドで保持された UI 入力を、保護されたユーザー操作として扱う。
- ベンダーの再起動は、プリセットのブラウザの入力の世代を区切る。そのクリックから始まったアニメーションは、外部のものとして残る。
- その後の入力で、アニメーションされたパラメータを新しい保護されたジェスチャへ昇格させられる。
- 既に保護された Begin は、End が commit または rollback されるまで、再起動をまたいで保護されたままである。
- 他のプラットフォームは、従来の入力の帰属を保つ。

サンドボックスには、ベンダー専用と保護済みの、別々のシーケンスと、アクティブなユーザー操作のカウンタを加えた。

- ベンダーだけのコールバックは、getState が完全な blob を採取する間も続いてよい。
- 保護されたコールバック、restore、確認されていないユーザーの値、不正なユーザー境界は capture を止める。
- ベンダーだけのリングの欠落は、追跡中のユーザー操作やその End を捨てない。
- WindowClosed の後のベンダーのコールバックは、close を壊さない。

失敗した旧 supervisor は、再オープンのたびに古いエラーを返さないよう回収する。ただし、証明されていない状態の不確かさは、引き続き保護する。

既存の CommandBus の maintenance transaction は、権威ある blob を保存し、置き換えられた override を原子的に消し、履歴の封じ込めを保つ。取得済みのベンダーのシーケンスは確認応答を返すので、安定したストリームが override の削除を要求し続けることはない。スキーマ、RPC、依存関係、オーディオのコールバックは変えていない。

固定のマッピングが24バイト増えるため、親と sidecar の両方をリビルドする必要がある。Windows の FFI のガードはスレッドに束縛する。既存の許可された adapter に SAFETY コメントを付けた。Windows の入力 API は、controller の UI スレッドでのみ実行する。

## 実際のプラグインの結果

すべての起動は、Start-Process によってツールのプロセスのコンテキストを引き継いだ。保存と再オープンの間は、分離した `FLOAT_CONFIG_DIR` を一貫して使った。Explorer を親にした起動や breakaway の起動はしていない。Native Access の設定も編集していない。

以前の調査で見つかった、パッケージの LOCALAPPDATA の再指定は、ここでは独立には再測定していない。この結果を、別の親のプロセスに一般化してはならない。

| 測定項目 | Massive X（Bassy Circuit） | Kontakt 8（Grand Piano） |
| --- | ---: | ---: |
| 修正後の初回の RT peak／RMS | 0.390638441／0.133185416 | 0.551615655／0.057531826 |
| 初回の RT frames／dropped／non-finite | 195840／0／0 | 195072／0／0 |
| 保存の所要時間／revision | 0.16 s／2 | 0.16 s／2 |
| state_ref／capture incomplete／overrides | non-null／false／empty | non-null／false／empty |
| 再オープン後の RT peak／RMS | 0.387462884／0.116948105 | 0.551615655／0.057419341 |
| 再オープン後の frames／dropped／non-finite | 195840／0／0 | 195840／0／0 |
| close／その後の open | 0.06 s／0.03 s | 0.06 s／0.05 s |

- Massive X の revision 2 の保存ハッシュは `335cfd84b55a18e5614b50faabf953db205875b1ab8891d3f89e6f9c7156d622`。
- 再オープンしたエディタには `Bassy Circuit*` と表示され、Animator はオンのままだった。
- 新しいバイナリで Bassy を選び直した場合も、0.14 s で保存された。capture incomplete は false、overrides は空、revision 13 で blob は non-null。
- 以降のアニメーションや自動保存は、blob と revision を変える。アスタリスクは、ベンダーによって変更された状態を示す。既定のプリセットへの fallback ではない。
- この保存時点のセッションのランタイムの指標は、xrun_count 0、NullBackend 48 kHz／256、保存された状態のサンプル時点でのプラグインの underrun 5。

Kontakt は、Kontakt Factory Library 2 の factory の Grand Piano（`Band / 2 - Acoustic Pianos / Grand Piano.nki`）をブラウザから読み込んだ。

- 保存と再オープン後のハッシュは `e53088f0c41b2abefbfc6304274b9c57c8967ab490216cae0744ddc4c8fb81fb`。両方のスクリーンショットは Grand Piano を示す。
- オフラインのレンダリング（192000 frames）は -22.054177 と -21.998290 LUFS。どちらも -5.477934 dBTP で、無音の区間の報告はない。
- Kontakt の初回の読み込みはコンパイルと重なり、plugin underrun が431件積もった。再オープン後の状態では0だった。これらは capture の dropped=0 とは別の指標である。性能の認定や、改善前後の比較ではない。

修正後のバイナリを、atomic な再起動の fence のレビューの後に、もう一度確認した。

- Massive X は Bassy Circuit* を復元し、revision 15 を 0.16 s で保存した。blob は non-null、overrides は空、capture incomplete は false。その後、195072 の RT frames を得た。peak 0.480681002、RMS 0.136617422、dropped 0、non-finite 0、xrun 0。
- Kontakt は Grand Piano を復元し、revision 3 を 0.17 s で保存した。195584 frames を得た。peak 0.551615655、RMS 0.057456475、dropped 0、non-finite 0。そのプレビューは -22.054177 LUFS、-5.477934 dBTP で、無音の区間はなかった。
- 両方の最終セッションは、close、open、close（0.06〜0.08 s）を通過し、シャットダウンした。

**Massive X の最終のプレビューは完全に無音だった。** このため、その受け入れ条件は満たしていない。最終のスクリーンショットは、各実行のディレクトリの `final-restored-editor.png`。最後の明示的な保存の後のアニメーションによる変更は、テストのシャットダウン時に破棄された（シャットダウンの RPC の報告による）。保存済みの blob と、以前の自動保存の成果物は残っている。

## 証拠と再現手順

ローカルの成果物（Git 管理外）は `tmp/livecap/{before,verified-mx,final-mx,kontakt}` にある。主なスクリーンショットは、`final-mx/saved-editor.png`、`final-mx/latest-saved-editor.png`、`kontakt/saved-editor.png`、`kontakt/restored-editor.png`。波形と数値の JSON は隣に置いた。プロジェクトのデータ、画像、ログはコミットしていない。

検証の駆動スクリプトは `tmp/livecap/drive.py` にある。この作業ツリーの floatctl を、FLOAT_BIN 経由で使う。add_track、insert_effect、add_clip を1つの Batch で適用し、2小節のコードを置く。同等の手順は次のとおり。

```powershell
# Set SDK, reference bundles, FLOAT_REQUIRE_VST3_SDK=1 and own FLOAT_PLUGIN_HOST.
# Build frontend and custom-protocol desktop/host; isolate FLOAT_CONFIG_DIR.
# Start-Process float-desktop.exe --project P --new-project --no-audio
#   --non-interactive --automation --automation-http-port 0
#   (redirect stdout/stderr to files; omit --new-project on reopen).
floatctl --project P start_plugin_scan '{}'
floatctl --project P get_plugin_scan_status '{}'
floatctl --project P apply_batch '<held-chord batch>'
floatctl --project P open_plugin_editor '<instance_id>'
# Select the preset with real input in this instance's vendor window.
floatctl --project P capture_start '<path and sample_rate:48000>'
floatctl --project P transport_control '<seek 0, then play>'
# Stop after four seconds, capture_stop; read peak/rms/dropped/non_finite.
floatctl --project P save_project '{}'
floatctl --project P state
floatctl --project P close_plugin_editor '<instance_id>'
floatctl --project P shutdown '{}'
# Reopen, inspect preset name, repeat capture and render_preview 0..192000.
```

## 検証と残りの制約

回帰テストのカバー範囲は次のとおり。

- SDK のハンドラを通した、5000回のベンダーの Begin／Perform／End の遷移
- 3000フレームの bare なアニメーション
- エディタを開いたまま行う再起動
- ベンダーのストリーミング中のユーザー操作
- 同じパラメータへの昇格
- commit の ack のリング溢れ
- close と reopen
- 権威ある blob の commit、override の消去、再読み込み

最初の2つのストリームと、保護されたジェスチャのテストは、修正の前に失敗していた。

最終のローカルのゲートは、`STEINBERG_VST3_SDK_DIR`、SDK の4つの参照バンドル変数、`FLOAT_REQUIRE_VST3_SDK=1`、およびこの作業ツリーのデバッグ版の sidecar を使って通過した。

| ゲート | 結果／ローカルのログ |
| --- | --- |
| cargo fmt --all -- --check | 合格（`tmp/livecap/fmt-check.log`） |
| cargo clippy --workspace --all-targets -- -D warnings | 合格（`tmp/livecap/final-clippy.log`） |
| cargo test --workspace -- --test-threads=1 | doctest を含めて合格（`tmp/livecap/verified-workspace-tests.log`） |
| Desktop、engine、sandbox のライブラリテスト | 128、101、65 件合格。ハードウェア依存の1件の sandbox テストは ignore |
| VST3 ライブラリと gesture-contract のテスト | SDK を必須にして 17、3 件合格。gesture probe には burst と stream のケースを含む |
| cargo +nightly miri test -p float-engine --target-dir target/livecap-miri --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact | 1件合格（`tmp/livecap/miri.log`） |
| npm ci、npm run build、npm test（apps/desktop） | 合格。Vitest 525件と bundle テスト9件（`tmp/livecap/npm-{build,test}.log`） |
| custom-protocol の desktop、float-plugin、sandbox のバイナリ | 合格（`tmp/livecap/reviewed-build.log`） |

学習用の依存関係は、この作業ツリーの `training_venv` にインストールし、PATH に通した。ワークスペースの ONNX fixture のテストに使う。

最初のワークスペースの実行では、別の Cargo のビルドが動いている最中に、doctest で E0463（依存解決の失敗）が出た。直列に再実行すると、最終のソースを含めて合格した。通常の MSVC のリンクのビルドでは、既存のローカライズされたリンカの標準出力の警告が出た。Clippy は `-D warnings` で合格した。フロントエンドのビルドは、既存の大きな chunk の警告を残している。

lint の抑制や、テストのしきい値は追加していない。ignore されたテストは、成功としては数えていない。

**Massive X のオフラインの準備は未解決である。** 最終の実行で保存し、再オープンした192000 frames のプレビューは、RT が無音でなかったにもかかわらず、完全に無音だった（-120 dBTP）。それより前の、修正後に保持したインスタンスで再試行したプレビューは、最初の無音の後に -17.960799 LUFS、-8.946477 dBTP を得た。したがって、権威あるプリセットの復元は検証済みだが、コールドのオフラインでの発音は**検証されていない**。この結果を、成功した温かい再試行の報告だけで隠してはならない。

実際のマクロのドラッグによる試行では、保護されたコールバックと Undo のトランザクションを独立には確認できなかった。この contract の根拠は、決定的な SDK、sandbox、service のテストである。ホストが入力を観測していないベンダーの非同期やアクセシビリティの変更は、パラメータの Undo 項目を約束しない不透明な状態のままである。getState には、既存の90秒のベンダーの期限がある。Windows の共有セルの Miri のゲートは通過した。

物理デバイス、リリースビルド、macOS の WKWebView、長時間の実行、ホストされた Actions による検証は行っていない。
