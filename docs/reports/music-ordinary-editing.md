# Musicの通常編集：空MIDI trackとdrag操作

## 利用できる操作

Musicでは、`AddTrack(Midi)`を単独のBatchで確定できる。音源を選ぶ前にノートを置き、保存・再読込してから`InsertEffect`でSynthを先頭へ挿入すると、同じtrackとclipから実際のPCMを生成する。track ID、mixer、route、schema、CommandBusの履歴は通常の編集として保持する。

空のMIDI chainは明示的な無音として扱う。semantic IRにはtrackのevent sourceと独立した`Silence(track)`を残し、audio mixへはsilenceだけを接続する。Musicの実行側でも旧preview用の合成音を抑止する。音源の自動追加やtrackの削除、Legacyへの再試行は行わない。音源より前にFXだけを挿すchainは、引き続きBatch全体を拒否する。

trackのgain/panと、既存BuiltInのlatencyを変えないparameterは、通常のService previewで試聴できる。取消は保存済みの値を同じpreview APIへ戻す。確定は既存の`SetTrackParam`または`SetEffectParam`をCommandBusへ送り、Music graphを再構築する。Undo/Redoも同じ確定経路を使う。

active automation laneのtouch/endは、track fader、track pan、およびMusicが受け入れるBuiltIn automationへ接続する。本報告の通常編集単位ではAudio上のCompressor `makeup_gain_db`を検証し、その後の[MasterとBuiltIn parameterの拡張](music-essential-automation.md)で対象を広げた。Touchは一時的なmanual値を使い、TouchEndは元のcontent-time programへ戻す。touch自体はproject、revision、履歴へ点を追加しない。録音中の状態も維持する。

## 実装の境界

Serviceはproject上の対象とcatalogの値域を検査する。Music automationのpublicationはさらにcompiled graph上のactive lane、BuiltIn instance、parameterのlatency安全性を検査してから、既存のbounded RT queueへ送る。callbackはgraphの採用後にも同じ条件を検査する。公開raw event senderに対するsemantic profileの拒否は維持する。

previewとtouchは既存のatomic parameter／automation stateを更新する。semantic topology、遅延計画、保存用metadataは変更しない。graphの構築と破棄、CommandBusと履歴の更新はService側に残す。確定時はpreview済みのprocessorを無条件に再利用せず、既存のpool規則に従う。

latencyを変えるpreview、catalog外の値、NaN、不明なparameter、存在しないautomation laneは拒否する。latency parameterのautomationを含む混合Batchも、project、revision、履歴、公開graphを変更せずに拒否する。古いstatic semantic profileのpreview/touch拒否はそのまま維持する。

## 検証結果

公開`EngineService`を使った回帰テストを追加した。修正前のREDは、空MIDI trackの単独追加、gain preview、pan preview、BuiltIn EQ preview、fader touchを別々に確認した。その後、ノートを置いた音源未選択trackがcallbackで旧合成音を出す失敗を確認し、Music側の無音処理を追加した。

GREENでは以下を確認した。

- 空MIDI追加、ノート追加、無音のRT/offline再生、保存・再読込、後からのSynth挿入、Undo/Redo。
- event sourceからaudio mixへの接続がなく、独立したsilence sourceがあること。
- gain、pan、Compressor makeupのpreviewでcallback PCMが変化し、取消で元に戻り、確定とUndo/Redoで対応するPCMになること。
- fader、pan、Compressor makeupのTouch/TouchEndでRT write stateが`0 → 1 → 0`となり、録音状態、revision、履歴を維持すること。
- fader automationの37/149 content-frameの変化が、448-frameの出力遅延を経て再開すること。
- preview、touch/end、graphの採用、Undo/Redoを含むcallbackでallocation/free違反数が0であること。
- 危険なpreviewとlatency automationを含むBatchを、状態と履歴を変えずに拒否すること。

実行したコマンドと結果：

| コマンド | 結果 |
| --- | --- |
| `cargo test -p float-engine --lib` | 521 passed、40 ignored |
| `cargo test -p float-core` | 165 passed、0 ignored |
| `cargo test -p float-engine --test playback_phase0` | 90 passed、3 ignored |
| `cargo test --manifest-path crates/float-engine/tests/semantic_graph_ir_harness/Cargo.toml --locked` | 16 passed、0 ignored |
| `cargo clippy -p float-engine --all-targets -- -D warnings` | exit 0 |
| `cargo fmt --all -- --check` | exit 0 |

raw log、各exit code、source freezeはcampaignの`engine/ordinary-editing/`へ保存する。テストは指定されたleased target、2 build jobs、incremental無効で実行した。既存のplugin-host/self-CLAP fixtureは実在を確認して指定したが、この単位ではignored testを実行していない。stateful EQのseek後のtailとparameterの取消を区別するため、PCMの往復検証には低レベル入力のCompressorを使用した。

## 統合と残るcore項目

この単位は通常編集のService/compiler/runtimeを対象とする。application defaultの変更は別担当の統合とnative起動検証へ引き継ぐ。GUI操作、native desktop build、実deviceによる制作手順の認定は本結果に含めない。

既存projectの全面的な互換性には、AU/CLAP、native/vendor plugin automation、plugin port routeなど、現行Music profileが拒否する機能への対応が残る。Master automationとBuiltIn scalar parameter laneは[後続のautomation単位](music-essential-automation.md)で対応した。BuiltIn cycleとVST3 bypassは並行担当の変更と統合する。外部音源・FXを含むcycleは別のvariable-block/context検証を要する。これらの拒否をLegacyの成功で置き換える扱いは採らない。
