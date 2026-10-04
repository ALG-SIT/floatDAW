# デモの48→96 kHz起動失敗とproxy修復

## 発生条件と原因

2026-10-04、同梱「万華鏡キャラバン」から作成した48 kHzのプロジェクトを、UR22C / sample_rate=96000 / buffer_size=512設定で開いた。起動時に`media ... has sample rate 96000, expected 48000`が表示された。

その前のクラッシュ記録はmacOS EXC_BAD_ACCESS/SIGBUS、fault threadは`float-offline-render`、`CompiledClip::render_sample`からのmmap読み取りだった。保存済みprojectは48 kHz、15音声proxyのうち14は正常48 kHz、Accordionのproxyだけ96 kHz / 0 framesに切り詰められていた。元AACは残っていた。

rate変更時の参照更新が`-{old_rate}.wav`形式に限られ、テンプレートのUUID名proxyを更新しなかった。Serviceがその参照先を直接truncate/writeしたため、保存済みprojectのrateとの不一致と、並行するmmap読者のSIGBUSが生じた。以前の完成デモ検証はsample_rate=None / default device / callback1024に限定され、この明示的96 kHz起動条件を確認していなかった。

## 修正

[ADR-0105](../adr/0105-immutable-rate-scoped-playback-proxies.md)に従い、すべてのrate変更に別proxy参照を生成する。全buffer/graphの準備後、同一ディレクトリのtempfileからatomic renameで公開し、その後にCommandBusとgraphを更新する。既存mmapは旧inodeを読める。

起動時にproxyのrate、正のframe数、RIFF/data extentを検証し、存在する不正proxyだけ、hash一致するoriginalから再生成する。Float32 streamingとPCM resident読み込みを維持し、JUNK metadataを含むWAVも検査する。originalなし・hash不一致を無音の成功に置き換えない。欠損proxyに対する既存のplaceholder処理は維持する。

## 実行した受け入れ

生成物・安全な数値レポートはignored `tmp/demo-rate-audit-20261004/`に保管し、discovery tokenを文書に含めない。

- 修正前releaseで100 ms / 48 kHzのWAVをimport→user template保存→template作成し、96 kHz設定で開いた。disk projectは48 kHz・JSON hash不変のままUUID proxyが96 kHzとなり、再openに失敗した (`before-fix-repro.json`)。
- 修正版で同じfixtureを開くと旧proxyを48 kHzへ修復した。未保存の96 kHz起動・終了・再openで旧48 kHzproxyを保持した。96 kHzを保存すると別rate-scoped proxyを参照し、保存後の再openも成功した (`after-fix-repro.json`)。
- 実際の破損プロジェクトを開き、Accordionのproxyを48 kHz / 9,303,009 framesに復旧。15 originalsと14正常proxyのSHA256、project.jsonを保持した。検証のAudio Export監査記録のみhistoryへ追加された。曲全体のPCM24 / 48 kHz / tail4秒を書き出し、完成済みKaleido masterと全PCMが完全一致した (`user-repair-acceptance.json`)。
- 新規factory templateを5曲すべて作成し、明示的sample_rate=96000 / buffer_size=512 / foreign backends disabledで開いた。未保存の48 kHz JSONと旧proxy hashを保持し、48 kHzへ再openした全曲のfull exportが完成masterと全PCM完全一致した (`five-96-acceptance.json`)。
- 更新した`/Applications/Float DAW.app`から問題の実プロジェクトを開いた。ネイティブWKWebViewに19トラック・メディア警告なし、Native 96000 Hz output active / observed callback512を確認し、約21秒再生して停止した。通常終了→アプリ再起動→同じprojectを再openしても正常だった。起動エラー・クラッシュなし (`native-open-96k.png`, `native-open-96k-ax.txt`, `native-reopen-96k.png`, `native-reopen-96k-ax.txt`)。

- 同じUR22C / 96 kHz /512設定を隔離configへ読み取りコピーし、新release runtimeのRT master tapを10.016秒収録した。graph/deviceとも96 kHz、actual callback512。961,536 frames、peak0.841395、RMS0.138610、nonfinite/zero/clipped frames、xrun delta、capture dropsはすべて0。完成48 kHz masterとの100ms RMS envelope相関0.988018、RMSE0.269202 dB、平均RMS差+0.022409 dB。レート変換とDSP差を含むためPCM完全一致とは扱わない (`ur22c-96k-512-acceptance.json`, `ur22c-envelope-comparison.json`)。
- 新署名済みbundleのfactory資源70/70 hash一致、5件のtemplate列挙・作成・再open・全master PCM24/48k比較5/5完全一致。codesign deep/strict、DMG checksum VALID (`package/verification-summary.json`)。installed appのbinary hashはbundleと一致し、旧installed appはbackupとして保持した。

## 品質ゲート

- 対象Core/Media/Engine/Toolsの回帰テストとall-targets strict ClippyはPASS。UUID legacy参照、旧mmap保持、I/O failure rollback、破損回復、hash不一致拒否、PCM16+JUNK compatibilityを含む。
- `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`はPASS。
- `cargo build --release -p float-desktop -p float-tools -p float-plugin-sandbox -p float-plugin --bins`と`APPLE_SIGNING_IDENTITY=- npm run bundle`はPASS。frontend production buildを含み、e2e featureは無効。
- `npm test`: 55 files /560 Vitest testsと9 sidecar tests PASS。
- `scripts/agent_accept.sh --bin-dir target/release --work tmp/demo-rate-audit-20261004/agent-accept --keep`: peak0.5、48,128 frames、discontinuities0でPASS。
- `scripts/plugin_degrade_matrix.sh --bin-dir target/release --work tmp/demo-rate-audit-20261004/degrade --keep`: 15組合せすべてPASS。
- `cargo test --workspace`: 全non-ignored unit/integration/doc tests PASS。前提を満たさないignored vendor/GUI/live-service/benchmark gateを成功扱いしない。
- `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`: 1/1 PASS。
- `git diff --check`: PASS。公開CIは未実行。

## 制約

旧アプリと壊れたproxyは復旧用に保管した。端末の既存UR22C/96 kHz/512設定は維持する。originalが存在しない／変更された破損proxyは自動修復できない。複数proxy公開途中のI/O failureでは、未参照cacheが残る可能性があるが、live/diskの旧参照は保持される。公開CI、Windows/Linux、notarization/Gatekeeperはこのローカル検証とは別の受け入れ条件である。

## 追加判明したsource範囲変換の不足

上記の96 kHz native収録は前半10秒、5曲のfull PCM比較は48 kHzで再openしたgraphだったため、96 kHz graphの約97秒以降の欠落を見落とした。proxy安全性の修正とは別にCoreのsource_start/source_len変換不足があり、波形と音もずれていた。新rate graphのまま全曲をrenderし、実機全曲も収録する条件で修正・再検証した結果は[専用レポート](2026-10-04-resample-source-window.md)に記録する。
