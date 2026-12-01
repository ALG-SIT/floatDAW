# 再生中のグループ展開とグラフ切替

## 結論

グループの折り畳み、クリップ色、マーカー、トラック名、creative intent は、保存・Undo/Redoの対象となる表示メタデータとして扱う。これらだけの編集は、音声グラフの再構築、公開、プラグイン状態の取得を通らない。

構造編集とそのUndo/Redoは、既存のブロックサイズ変更で使う切替前検査を共用する。保持するサンドボックスの最終処理結果を検証できない場合、元のプロジェクトとグラフを保ち、ヘルパーの受付を再開してエラーを返す。音声コールバックにロックや割り当てを追加していない。

## 原因と観測

1. `service.rs:159` の分類に表示コマンドが不足していた。また、既存のメタデータ分類も厳密プロファイルでは再構築経路を避けきれなかった。現在は `service.rs:3651`、`:5232`、`:5349` で通常編集・Undo・Redoをグラフ処理より前に確定する。
2. 構造編集は、コールバックが採用できるかを検査する前に新しいグラフを公開していた。サンドボックスが `RecreateRequired` になると、`runtime.rs:1917–1935` は無音を返し続ける。保留中の公開グラフがそのまま残るため、Playを切り替えても音声と位置の更新が戻らない。今回の変更は `service.rs:3776` と履歴操作の同等箇所で、確定したプロジェクトを交換する前に検査する。
3. サンドボックスは完了番号だけでなく、最終結果の状態・epoch・render位置を検証する（`float-plugin-sandbox/src/lib.rs:2819–2868`）。Perihelionの複製では、あるAUヘルパーの最終結果が `status=2`、公開番号と完了番号がともに63だった。成功結果を要求するこの検査が `quiesce_recreate_required` を立てた。検査を緩めず、採用できない編集を制御スレッドで拒否する。

修正前の実プロジェクト診断では、公開世代2、採用世代0、`deferred_reason=RecreateRequired`、`recreate_required=true` となり、位置8960で停止した。`playing=true`、`plugin_state_capture_active=false` だった。したがって、この再現で詰まっていたのはtransportのcapture bitではなく、採用できない公開グラフとヘルパーの切替状態である。

この診断では、停止後のSaveは成功した。利用者が報告した「Saveも動かない」までを同一のGUI経路で再現したわけではない。Playに対するIPCエラーも採取していない。位置が止まったままplayingがtrueであることを、Play拒否エラーと混同しない。

## 回帰テスト

- `tests/metadata_edits.rs`：Musicプロファイルでグループ展開・折り畳みとUndo/Redoが公開世代を変えず、再生位置が進み、保存後に状態が残る。トラック名とマーカーの操作も同じ経路を検査する。
- `tests/edit_during_playback.rs`：実サブプロセスの最終結果のepochを壊し、AddTrackが確定前に拒否されることを検査する。プロジェクト・revision・公開世代の維持、再生位置の継続、次の正常な構造編集とUndo/Redo、停止後のSaveとオフライン描画、再開を検査する。
- 同ファイルのignoredテスト：Perihelionの複製でグループを折り畳み・展開し、構造編集後も位置が進み、Saveと再開が成功することを検査する。構造編集は正常な採用または安全な拒否を許可する。
- `App.destructiveBatch.test.tsx`：グループ編集の拒否後もPlayとSaveを操作できる。古いtransport表示でもバックエンドのtoggleを送る。Save自体の失敗後も再試行できる。フロントエンド本体の変更は不要だった。
- 既存の波形テストは、メタデータ操作にグラフ切替のdeclickが生じない期待値へ変更した。グラフ採用そのものを調べる2つのself-CLAPテストには、Renameの代わりに無音トラックの追加を使う。

新しい2つの制御分岐だけを一時的に外して修正前の経路を実行した。メタデータテストは「view edit rebuilt graph」（世代1→2）、最終結果破損テストは「拒否すべき編集がOkで確定」で失敗した。分岐を戻した後、同じテストは成功した。診断用変更は保存していない。

## 実行方法

リポジトリルートで、ローカルのRustツールチェーンを使う。

```sh
cargo build -p float-plugin-sandbox --bin float-plugin-host -p float-self-clap
export FLOAT_PLUGIN_HOST="$PWD/target/debug/float-plugin-host"
export FLOAT_SELF_CLAP_PATH="$PWD/target/debug/libfloat_self_clap.dylib"
cargo test -p float-engine --lib --test edit_during_playback
# metadata_edits は結合テストのスイート engine_integration に統合した
cargo test -p float-engine --test engine_integration metadata_edits::
cargo clippy -p float-engine --all-targets -- -D warnings
cargo fmt -p float-engine -- --check
(cd apps/desktop && node_modules/.bin/vitest run src/App.destructiveBatch.test.tsx src/transportToggleClient.test.ts)
```

実プロジェクトの試験は、元データを別ディレクトリへ複製してから行う。`FLOAT_EDIT_PROJECT` には、保存してよい複製のディレクトリプロジェクトを指定する。

```sh
FLOAT_EDIT_PROJECT="$DISPOSABLE_PROJECT_COPY" cargo test -p float-engine \
  --test edit_during_playback real_project_edit_keeps_transport_usable -- --ignored --nocapture
```

## 検証結果

- Engineライブラリ：584成功、46 ignored、失敗0。
- 通常の統合テスト：2成功。ネイティブプロジェクト用テストは通常実行ではignored。
- Perihelionの複製：ignoredテストを明示実行して1成功。構造編集は安全に拒否され、公開・採用世代は0のまま、位置12800→17920、保留コールバック0、`recreate_required=false`。Saveと再開も成功した。
- Vitest：2ファイル、38成功。
- `cargo clippy -p float-engine --all-targets -- -D warnings`、`cargo fmt -p float-engine -- --check`、`git diff --check`：成功。

## 検証範囲

実プロジェクトの音声コールバックは手動駆動した。GUI・実機音声出力・書き出した音声ファイル・v0.2.0との再現比較は対象外である。元プロジェクト、稼働中のアプリ、アプリの配布バンドルは変更していない。
