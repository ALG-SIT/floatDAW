# ADR-0029: VST3 SDK exampleをCMakeでbuildする

- 状態: 採用

## 背景

Task 0019ではSteinberg SDKのソースを使い、SDKを利用するVST3を再現可能な方法で検証する必要がある。メインのエンジンプロセスはVST3コードをリンクも読み込みもしない。

## 決定

公式Steinberg `vst3sdk` checkoutとsubmoduleを使い、Rust workspace外のmacOS用`target/vst3sdk-xcode`へbuildする。

```sh
git clone --depth 1 https://github.com/steinbergmedia/vst3sdk.git external/vst3sdk
git -C external/vst3sdk submodule update --init --recursive --depth 1
cmake -S external/vst3sdk -B target/vst3sdk-xcode -G Xcode \
  -DSMTG_ENABLE_VSTGUI_SUPPORT=ON \
  -DSMTG_ENABLE_VST3_HOSTING_EXAMPLES=OFF \
  -DSMTG_ENABLE_VST3_PLUGIN_EXAMPLES=ON
cmake --build target/vst3sdk-xcode --target again again-simple adelay host-checker --config Release -j 4
```

生成したbundleは、次の環境変数を明示して検出する。

- `FLOAT_VST3_AGAIN_BUNDLE`
- `FLOAT_VST3_ADELAY_BUNDLE`
- `FLOAT_VST3_HOSTCHECKER_BUNDLE`

Rust ブリッジ buildは`STEINBERG_VST3_SDK_DIR`からheaderを検出する。SDKがない場合、`float-vst3`はunavailable stubとしてbuildする。

## 理由

SDKのソースとビルド成果物をリポジトリへ取り込まず、通常のワークスペーステストと分離した再現可能な検証経路を設ける。

## 影響

- SDKのソースとビルド出力をリポジトリへ含めない。
- このSDK revisionでmacOS版AGainをbuildするにはVSTGUIとXcode generatorが必要である。
- 通常のworkspace テストと独立したbuild手順を文書化する。
