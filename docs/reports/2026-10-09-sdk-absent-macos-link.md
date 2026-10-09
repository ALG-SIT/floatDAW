# SDK不在のmacOSでsandboxのテストをリンクできない

## 再現条件

macOS（Darwin 27.2.0）、arm64、VST3 SDKなし。`external/vst3sdk`が存在しない環境で、既定featureのworkspaceテストとsandboxのlibテストを実行した。

```sh
PATH="$PWD/training_venv/bin:$PATH" PYTHON="$PWD/training_venv/bin/python" cargo test --workspace
cargo test -p float-plugin-sandbox --lib
```

両方がリンク時に失敗する。

```text
Undefined symbols for architecture arm64:
  _float_vst3_view_on_size
error: could not compile float-plugin-sandbox (lib test)
```

## 参照と定義の条件

`crates/float-plugin-sandbox/src/lib.rs`は、macOSまたはWindowsで`vst3-child`が有効な場合に`float_vst3_view_on_size`を参照する。定義は`crates/float-vst3/src/bridge.cpp`にあり、このC++ブリッジはSDKがある場合に`crates/float-vst3/build.rs`がビルドする。SDKがない構成では、その定義がリンク対象に含まれない。

文書整理の差分はこれらのコードとfeatureを変更していない。SDK不在時のlibテストは、この条件でもリンクできることが必要である。Clippyは実行ファイルをリンクしないため、Clippyの成功とこのテストの成功を区別する。

## 検証結果

| 検証 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test -p float-tools --test shared_production_contract` | 9件成功 |
| `cargo test --workspace` | sandbox lib testのリンクで失敗 |
| `cargo test -p float-plugin-sandbox --lib` | 同じsymbolのリンクで失敗 |

対象範囲はSDK不在のmacOS構成である。SDKを導入した構成とWindowsのリンクは、この検証に含めない。
