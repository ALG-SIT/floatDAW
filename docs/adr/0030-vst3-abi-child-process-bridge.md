# ADR-0030: VST3 ABIをchild process ブリッジへ隔離する

- 状態: 採用

## 背景

VST3はC++ COM形式のABIを使う。unsafe境界をmain audio engine processに持ち込まない。

## 決定

C++ ブリッジを`float-vst3`内に実装し、`float-plugin-host`が`float-plugin-sandbox/vst3-child` featureを有効にしてbuildされた場合だけ呼び出す。

ブリッジが担当する処理は次のとおり。

- macOS bundleを`CFBundle`で読み込みし、`GetPluginFactory`を呼ぶ。
- factory classを列挙し、`IComponent`をinstantiateする。
- `IEditController`を作成し、利用可能ならcomponent/controller間を`IConnectionPoint`で接続する。
- `IAudioProcessor::setupProcessing`を`sampleRate=48000`、`maxSamplesPerBlock=128`で呼ぶ。
- `IComponent::setActive`と、`AudioBusBuffers.channelBuffers32`を使う`IAudioProcessor::process`を実行する。
- AGainのgain パラメーター ID `0`に対する最小パラメーター キューを配送する。

host processは`float-plugin-host`を起動し、既存shared-memory トランスポートでaudioを交換する。

## 理由

C++ ABIとunsafe処理をchild processだけに置くことで、main audio engineを外部SDKから隔離する。

## 影響

- workspaceの`unsafe_code = forbid` lintを上書きできるcrateは`float-vst3`だけとする。
- `float-plugin-sandbox`では`vst3-child` featureの内側にVST3 child依存を置く。
- 最小hostでSDK exampleのteardown時にcrashする問題を避けるため、現行ブリッジはVST3 object/moduleをchild processの寿命まで保持する。
