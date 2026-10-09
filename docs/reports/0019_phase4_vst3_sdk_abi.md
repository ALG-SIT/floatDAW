# 0019 Phase 4 VST3 SDK ABI の報告

## 状況

部分達成である。受け入れ条件の #1〜#4 と #6 は達成し、#5 は部分達成である。

#5 が未達成である理由は、SDK 3.8 の ADelay がこのリビジョンでは `getLatencySamples()` で非ゼロを返さないことにある。HostChecker も、現在の最小ライフサイクルではレイテンシのパラメータと restart の処理を実装していないため、0 を報告する。

## 実装

- SDK を使う C++ のブリッジを `float-vst3` に追加した。バンドルの読み込み、`GetPluginFactory`、クラスの列挙、component / controller の生成、接続、アクティベート、setup、process、state の get / set を含む。
- `float-plugin-host --vst3-bundle` の子プロセスモードを、`float-plugin-sandbox/vst3-child` の feature の背後に追加した。
- ライブのグラフのテナント `vst3:dev.steinberg.again` を追加した。メインエンジンは VST3 を読み込まない。`float-plugin-host` を起動し、0017 の共有メモリ転送を使う。
- 固定の 128 サンプルの転送レイテンシの後、実際の AGain の出力が `input * gain` と一致することを、ライブの `CompiledGraph` の回帰テストで確認した。
- AGain の状態の blob を、既存の BLAKE3 の `blobs/plugin_state` を通して往復させる回帰テストを追加した。

## SDK のビルド

ソース:

- `https://github.com/steinbergmedia/vst3sdk.git`
- 確認したチェックアウト: `58f8da7`
- CMake から得た SDK のプロジェクトバージョン: `3.8.0`

使ったコマンド:

```sh
git clone --depth 1 https://github.com/steinbergmedia/vst3sdk.git external/vst3sdk
git -C external/vst3sdk submodule update --init --recursive --depth 1
cmake -S external/vst3sdk -B target/vst3sdk-xcode -G Xcode \
  -DSMTG_ENABLE_VSTGUI_SUPPORT=ON \
  -DSMTG_ENABLE_VST3_HOSTING_EXAMPLES=OFF \
  -DSMTG_ENABLE_VST3_PLUGIN_EXAMPLES=ON
cmake --build target/vst3sdk-xcode --target again again-simple adelay host-checker --config Release -j 4
```

生成したバンドル:

- `target/vst3sdk-xcode/VST3/Release/again.vst3`
- `target/vst3sdk-xcode/VST3/Release/again-simple.vst3`
- `target/vst3sdk-xcode/VST3/Release/adelay.vst3`
- `target/vst3sdk-xcode/VST3/Release/host-checker.vst3`

実行時の環境変数:

```sh
STEINBERG_VST3_SDK_DIR=$PWD/external/vst3sdk
FLOAT_PLUGIN_HOST=$PWD/target/debug/float-plugin-host
FLOAT_VST3_AGAIN_BUNDLE=$PWD/target/vst3sdk-xcode/VST3/Release/again.vst3
FLOAT_VST3_ADELAY_BUNDLE=$PWD/target/vst3sdk-xcode/VST3/Release/adelay.vst3
FLOAT_VST3_HOSTCHECKER_BUNDLE=$PWD/target/vst3sdk-xcode/VST3/Release/host-checker.vst3
```

## 受け入れの対応表

| # | 条件 | 状態 | 根拠 |
|---|---|---|---|
| 1 | Steinberg 公式 SDK 3.8 以降を CMake でビルドし、ソースから AGain と（可能なら）ADelay を得る | 達成 | Xcode 向け CMake ビルドで、`again.vst3`、`again-simple.vst3`、`adelay.vst3`、`host-checker.vst3` の4つを生成した。 |
| 2 | `float-plugin-host` が `float-vst3` 経由で AGain を読み込み、ホストプロセスは VST3 をリンク・読み込みしない | 達成 | `float-plugin-host` を `vst3-child` 付きでビルドした。エンジンは子プロセスを起動するだけで、共有メモリを使う。 |
| 3 | 実際の AGain が 0017 の共有メモリ転送を通してライブの `CompiledGraph` を処理し、出力が `input * gain` と一致する | 達成 | `cargo test -p float-engine sdk_again_runs_in_child_over_shared_memory_live_compiled_graph -- --nocapture` が合格。 |
| 4 | VST3 の状態が内容アドレス方式の blob として往復し、出力を再現する | 達成 | `float-vst3` の AGain の状態テストが、BLAKE3 の blob を保存・読み込みし、出力が一致することを確認。 |
| 5 | `getLatencySamples()` の実際の値が PDC に流れ、非ゼロの ADelay で位相を検証する | 部分達成 | 実際の問い合わせ経路はある。AGain は、グラフの PDC に `0 + 128` の転送レイテンシを与える。ADelay は 0 を報告する。HostChecker は、レイテンシ変更の処理（restart）を実装するまで 0 を報告する。 |
| 6 | Phase 0〜3 が通り、プラグインなしのゴールデンと 0017・0018 のテストが保持される | 達成 | `cargo test --workspace` が合格。サンドボックスと `builtin-test:` のテストは緑のまま。 |

## コマンドと結果

- `cmake --build target/vst3sdk-xcode --target again again-simple adelay --config Release -j 4`: 成功。
- `cmake --build target/vst3sdk-xcode --target host-checker --config Release -j 4`: 成功。
- `STEINBERG_VST3_SDK_DIR=$PWD/external/vst3sdk cargo build -p float-plugin-sandbox --features vst3-child --bin float-plugin-host`: 成功。
- `cargo test --workspace`: 成功。
- `cargo clippy --workspace --all-targets`: 警告なしで成功。
- `STEINBERG_VST3_SDK_DIR=$PWD/external/vst3sdk cargo clippy -p float-plugin-sandbox --features vst3-child --all-targets`: 成功。
- `apps/desktop npm test`: 成功。
- `apps/desktop npx tsc --noEmit`: 成功。
- `apps/desktop npm run build`: 成功。

## 既知の欠落

- 非ゼロの VST3 レイテンシの PDC は未完了である。ADelay は実際の遅延 DSP を持つが、`getLatencySamples()` をオーバーライドしていない。HostChecker はレイテンシの仕組みを持つが、非ゼロのレイテンシを有効にするには、パラメータの編集、restart、component handler の作業が必要である。これらは今回の ABI の作業に含めていない。
- `float-vst3` は、VST3 オブジェクトとモジュールの解放を子プロセスの寿命に任せている。最小ホストで SDK のサンプルを使うと、解放時のクラッシュが起きるため。
- ライブのグラフの処理に使うのは、AGain のゲインのパラメータ ID `0` のみである。

## ライセンスと商標

SDK は Steinberg 公式の GitHub リポジトリから取得する。「VST3」は、プラグイン形式の名称としてのみ使う。SDK のソースとビルド成果物は、このリポジトリに同梱しない。
