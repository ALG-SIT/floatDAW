# デモの48→96 kHz起動失敗とproxy修復

## 発生条件と原因

2026-10-04、同梱「万華鏡キャラバン」から作成した48 kHzのプロジェクトを、UR22C / sample_rate=96000 / buffer_size=512の設定で開いた。起動時に `media ... has sample rate 96000, expected 48000` が表示された。

同じ操作で、macOSのEXC_BAD_ACCESS/SIGBUSのクラッシュが記録された。障害を起こしたスレッドは `float-offline-render` で、`CompiledClip::render_sample` からのmmap読み取りだった。保存済みプロジェクトは48 kHzである。15本の音声proxyのうち14本は正常な48 kHzだった。Accordionのproxyだけが96 kHz / 0フレームに切り詰められていた。元のAACは残っていた。

rate変更時の参照更新は `-{old_rate}.wav` 形式に限られ、テンプレートのUUID名のproxyを更新しなかった。サービスがその参照先を直接切り詰め（truncate）て書き込んだため、保存済みプロジェクトのrateとの不一致が生じた。並行して読んでいるmmapの読み手はSIGBUSになった。

以前のデモの完成検証は、sample_rate=None / 既定のデバイス / callback 1024に限られていた。明示的な96 kHzの起動条件は確認していなかった。

## 修正

[ADR-0105](../adr/0105-immutable-rate-scoped-playback-proxies.md)に従い、すべてのrate変更で別のproxy参照を生成する。全バッファとグラフの準備が終わった後、同じディレクトリの一時ファイルからatomic renameで公開する。その後にCommandBusとグラフを更新する。既存のmmapは旧inodeを読み続けられる。

起動時に、proxyのrate、正のフレーム数、RIFF/dataの範囲を検証する。不正なproxyが存在する場合だけ、hashが一致する元のファイルから再生成する。Float32のストリーミングとPCMの常駐読み込みは維持する。JUNKメタデータを含むWAVも検査する。元のファイルがない場合やhashが一致しない場合は、無音で成功させない。欠損proxyに対する既存のplaceholder処理は維持する。

## 検証結果

生成物と数値の安全なレポートは、ignoredの `tmp/demo-rate-audit-20261004/` に保管する。

- 修正前のreleaseビルドで、100 ms / 48 kHzのWAVをimportし、ユーザーテンプレートとして保存してテンプレートを作成し、96 kHz設定で開いた。ディスク上のプロジェクトは48 kHzのままで、JSONのhashも変わらなかった。一方でUUID proxyは96 kHzになり、再openに失敗した（`before-fix-repro.json`）。
- 修正版で同じfixtureを開くと、旧proxyを48 kHzへ修復した。未保存の96 kHz起動・終了・再openでは、旧48 kHzのproxyを保持した。96 kHzで保存すると、別のrate別proxyを参照し、保存後の再openも成功した（`after-fix-repro.json`）。
- 実際に破損したプロジェクトを開き、Accordionのproxyを48 kHz / 9,303,009フレームに復旧した。15個の元ファイルと14個の正常なproxyのSHA256、project.jsonは変わらなかった。Audio Exportの監査記録だけが履歴に追加された。曲全体をPCM24 / 48 kHz / 末尾4秒で書き出すと、完成済みのKaleido masterと全PCMが完全一致した（`user-repair-acceptance.json`）。
- 新規のfactoryテンプレート5曲をすべて作成し、sample_rate=96000 / buffer_size=512を明示し、外部バックエンドを無効にして開いた。未保存の48 kHzのJSONと旧proxyのhashは保持された。48 kHzへ再openした全曲のフルexportは、完成masterと全PCMが完全一致した（`five-96-acceptance.json`）。
- 更新した `/Applications/Float DAW.app` から問題の実プロジェクトを開いた。ネイティブWKWebViewに19トラックが表示され、メディアの警告はなかった。Native 96000 Hz outputがアクティブで、観測されたcallbackは512だった。約21秒再生して停止した。通常終了後にアプリを再起動し、同じプロジェクトを再openしても正常に動いた。起動エラーとクラッシュはなかった（`native-open-96k.png`、`native-open-96k-ax.txt`、`native-reopen-96k.png`、`native-reopen-96k-ax.txt`）。
- 同じUR22C / 96 kHz / 512の設定を、隔離した設定へ読み取り専用でコピーして、新しいreleaseランタイムのRTマスタータップを10.016秒収録した。グラフとデバイスはどちらも96 kHz、実際のcallbackは512だった。収録は961,536フレームで、ピークは0.841395、RMSは0.138610だった。nonfinite/zero/clippedフレーム、xrunの増分、キャプチャ落ちはすべて0だった。完成した48 kHzのマスターとの100 msのRMS包絡線の相関は0.988018、RMSEは0.269202 dB、平均RMS差は+0.022409 dBだった。レート変換とDSPの差を含むため、PCMの完全一致とはみなさない（`ur22c-96k-512-acceptance.json`、`ur22c-envelope-comparison.json`）。
- 新しく署名したbundleで、factory資源の70/70がhash一致した。5件のテンプレートの列挙・作成・再open・全マスターのPCM24/48k比較は5/5が完全一致した。codesign deep/strictとDMGのchecksumは有効だった（`package/verification-summary.json`）。インストール済みappのbinary hashはbundleと一致した。旧インストール版のappはバックアップとして保持した。

## 品質ゲートの結果

- 対象のCore/Media/Engine/Toolsの回帰テストと、all-targetsの厳密なClippyは成功した。UUIDの旧参照、旧mmapの保持、I/O失敗時のrollback、破損からの回復、hash不一致の拒否、PCM16+JUNKの互換性を含む。
- `cargo fmt --all -- --check` と `cargo clippy --workspace --all-targets -- -D warnings` は成功した。
- `cargo build --release -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins` と `APPLE_SIGNING_IDENTITY=- npm run bundle` は成功した。frontendのproduction buildを含み、e2e featureは無効にした。
- `npm test`：55ファイル / 560件のVitestテストと、9件のsidecarテストが成功した。
- `scripts/agent_accept.sh --bin-dir target/release --work tmp/demo-rate-audit-20261004/agent-accept --keep`：peak 0.5、48,128フレーム、discontinuities 0で成功した。
- `scripts/plugin_degrade_matrix.sh --bin-dir target/release --work tmp/demo-rate-audit-20261004/degrade --keep`：15組み合わせすべてが成功した。
- `cargo test --workspace`：ignoredではないunit/integration/docテストがすべて成功した。前提を満たさずignoredになっているvendor/GUI/live-service/benchmarkのゲートは、成功に含めない。
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`：1/1が成功した。
- `git diff --check`：成功した。公開CIは実行していない。

## 制約

- 旧アプリと壊れたproxyは、復旧用に保管した。
- 端末の既存のUR22C / 96 kHz / 512の設定は維持する。
- 元のファイルが存在しない、または変更されている破損proxyは、自動修復できない。
- 複数のproxyを公開している途中でI/O失敗が起きた場合、参照されていないcacheが残ることがある。ただし、liveとディスク上の旧参照は保持される。
- 公開CI、Windows/Linux、notarization/Gatekeeperは、このローカル検証とは別の受け入れ条件である。

## 追加で判明したsource範囲変換の不足

上記の96 kHzのnative収録は前半10秒だけだった。5曲のフルPCM比較は、48 kHzで再openしたグラフで行った。そのため、96 kHzグラフの約97秒以降の欠落を見落としていた。proxyの安全性の修正とは別に、Coreのsource_start/source_len変換が不足していた。その結果、波形と音もずれていた。新しいrateのグラフのまま全曲をrenderし、実機で全曲を収録する条件で修正し、再検証した。その結果は[専用レポート](2026-10-04-resample-source-window.md)に記録する。
