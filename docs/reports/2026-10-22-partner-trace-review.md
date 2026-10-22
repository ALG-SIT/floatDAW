# Partner制作記録の点検

2026-10-22のPartner制作記録4件を読み、失敗したツール呼び出しを原因ごとに分けた。4件とも`end_turn`で終わり、接続や実行の打ち切りはない。曲名、依頼文、プロジェクトデータは転記しない。

表1に、修正した問題と原因を示す。

表1　制作記録で見つかった問題

| 問題 | 回数 | 原因 | 修正 |
| --- | --- | --- | --- |
| `get_plugin_editor_snapshot`が約2秒で失敗する | 3件で12回 | 開発実行は素の`float-plugin-host`を起動する。replaydはバンドルのない実行ファイルをパスで識別するため、2つ目のホストプロセスの撮影要求に応答しない。以後は最初のプロセスの撮影も止まる | `prepare-dev.mjs`が`target/<profile>/FloatPluginHost.app`を作り、配布版と同じentitlementsで署名する。ホスト探索は、元のバイナリとハッシュが一致するこのバンドルを選ぶ |
| 無関係なプラグインの取得失敗でプリセット保存が止まる | 2件で9回 | 保存結果は「どれか1つの取得に失敗した」というboolだけを返し、保存処理は対象と関係なく拒否していた | `EngineSaveResult`に`plugin_state_capture_failed_instances`を加える。`save_plugin_preset`は対象インスタンス、`save_track_preset`はプリセットに含まれる外部プラグインだけを確認する |
| 完全なIDを渡した`add_effect`が「2件に一致」で失敗する | 1回 | 目録をページごとに読む間に目録が更新されると、同じIDが二重に入る | `SoundCatalog`の組み立てでIDの重複を除く |
| 記録の`mimeType`とスナップショットのエラー文が`[redacted local path]`になる | すべての撮影 | パスの判定が`image/png`や「1903+/11」を相対パスと見なす | 主要なMIMEタイプを例外に加え、エラー文と`input_hint`から斜線を除く |

## 撮影失敗の再現

Neutron 4 EqualizerとCLA-76を別々のホストプロセスで開き、交互に撮影した。素のバイナリでは、1つ目の画面は撮影でき、2つ目の画面を開いた後は両方の撮影が待ち時間を12秒に延ばしても返らない。replaydのログには`using identifier from executablePath`が出る。

表2に、起動方法ごとの結果を示す。

表2　ホストの起動方法と撮影結果

| 起動方法 | 結果 |
| --- | --- |
| 同じ素のバイナリ | 2つ目以降が失敗する |
| 同じファイルへのハードリンク | 2つ目以降が失敗する |
| Info.plistを埋め込んだ素のバイナリ | 2つ目以降が失敗する |
| 別々にコピーした素のバイナリ | すべて成功する |
| 同じ`FloatPluginHost.app` | すべて成功する |

`prepare-dev.mjs`で作り、hardened runtimeで署名したバンドルでも、2つのプラグインを6回撮影して6回とも成功した。配布版はもともと`Helpers/FloatPluginHost.app`から起動するため、この問題は開発実行だけで起きる。cargoでホストだけを再ビルドするとバンドルのハッシュが合わなくなり、探索は素のバイナリへ戻る。`tauri dev`を起動し直すとバンドルも作り直される。

## 原因を特定できなかった失敗

プロジェクト保存そのものが2回失敗した（`persistence_failed`）。ツールの応答は元のエラーを含まず、端末の出力も残っていなかったため、原因はこの記録からは分からない。

次の失敗は、エージェントの引数の誤りや製品の仕様による拒否で、エラー文と`hint`が正しい対応を返している。

- 未作成のMasterの参照、Masterのトラックプリセット保存
- `track_id`と`track`、`end_sample`と`range`など引数名の誤り
- 外部プラグインのオフラインレンダリング失敗による`analyze_project`の拒否

## 検証

- `cargo test -p float-desktop`: 成功。
- `cargo test -p float-engine`: 成功。
- `cargo clippy --workspace --all-targets -- -D warnings`: 成功。
- `cargo fmt --all -- --check`: 成功。
- `node --test scripts/prepare-sidecars.test.mjs scripts/prepare-dev.test.mjs`: 24件成功。
- 目録の重複除去のテストは、修正を外すと失敗する。

アプリを起動してPartnerから撮影する確認は行っていない。プロジェクトのCommand、schema、RT処理への変更はない。
