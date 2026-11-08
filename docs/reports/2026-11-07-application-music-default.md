# 通常アプリのMusic既定と旧projectの初期化

GUI、project hub、新規作成、既存project、headlessのproduction bootは共通の`boot_runtime`からMusicを選ぶ。

| `FLOAT_MUSIC_MAKING_ENGINE` | 起動時の動作 |
| --- | --- |
| 未指定 | Music |
| `1` | Music。既存の明示opt-inも維持する |
| `0` | 診断用Legacy。起動時に診断選択をログへ記録する |
| その他、空文字、非Unicode値 | 起動前に設定エラーを返す |

Musicがprojectを拒否した場合、エラーにその理由とLegacyへ再試行していないことを表示する。診断Legacyの起動成功はMusicの移行確認から分ける。`settings.json`にはengine選択項目がなく、不正な設定ファイルは起動エラーにする。Mac/Windows共通のpolicyは`OsStr`で値を比較するため、Unicodeへのlossy変換やOS別の文字列解釈を挟まない。

既存の`EngineService::new`とstandalone tools openerのprofileは維持する。`floatctl launch`はdesktopのheadless production bootへ入り、独立したtools openerとは異なる。`--no-audio`と明示`1`によるbuiltin-only catalogの既存挙動も維持する。catalogのscan抑制はengineの既定選択と独立している。

## 旧projectのMaster

Music openerは、mixerのMaster参照を持たない旧snapshotをメモリ内で初期化する。既存のMaster trackがあればそのIDを使い、無ければunity Masterを追加する。追加IDはproject IDを用いて決めるため、Save前に再openしても同じIDになる。衝突したIDは採用しない。

初期化では既存track全体をcloneし、project metadata、schema、revision、media、markers、creative intents、loop、groups、sendを引き継ぐ。processorやautomationの削除、代替音源の挿入は行わず、Music compilerへ元の状態を渡す。対応外のprojectはそのまま拒否する。

現在世代を初期化した場合は`LoadedCurrentInitialized`を返し、アプリは未保存として扱う。通常Saveが追加Masterを永続化する。初期化だけで`project.json`やmanifestを書き換えず、revisionや既存の監査履歴も作り直さない。historyの破損suffix修復とstartup GCはengine admissionの成功後に実行する。

## 検証

`engine_policy.rs`はproduction bootが直接呼ぶ純粋関数である。この同じファイルをstandalone `rustc --test`で実行し、未指定のMusic選択と無効値の拒否をREDからGREENへ確認した。4 testsが成功した。`cargo fmt --all -- --check`も成功した。

追加したnative testは`application_engine_default`と`float-tools`の`new_music_project_tests`である。新規、再open、旧Master初期化、ID/revision/schemaの保持、Save後のdirty解除、明示override、無効設定、unsupported processorを含むprojectの拒否を検査する。既存の`boot_non_interactive`は明示Masterを含む期待値へ更新した。

Native compile/test、GUI/実device、Windows実行、Clippyとworkspace gateは統合担当のtarget leaseで実行する。本変更のstandalone policy試験とsource確認は、それらの代わりには数えない。一般preview/touch、空MIDI編集、外部pluginやautomationの互換性はengine側の受入条件と合わせて同campaignで確認する。
