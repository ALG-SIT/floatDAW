# Transport・物理モデル音源の最終結合検証

## 結論

`f93ec3a8`の実製品バックエンドでは、7音源の作成、再生中の編集、停止、保存・再起動、mixと全stemのWAV書き出しが成功した。結合による製品の退行は確認しなかった。製品コードとテストは変更していない。

**全ゲート合格ではない。** desktopの古い2つのカタログ期待値が失敗する。同じ2件は物理モデル側の親でも再現し、transport側の親では成功した。結合前からの失敗として保持し、今回の修正範囲に含めなかった。

## 品質ゲート

macOS 27.3、Rust/Cargo 1.97.0、Bun 1.4.4。`zsh -lic`、worktree内の`target`、`CARGO_INCREMENTAL=0`を使った。成功数は各test targetの最後のサマリーを集計し、子プロセスの入れ子出力を二重計上していない。

| コマンド | exit | 成功 / 失敗 / ignored |
| --- | ---: | --- |
| `cargo fmt --all -- --check` | 0 | pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | 0 | pass |
| `cargo test -p float-dsp` | 0 | 149 / 0 / 7 |
| `cargo test -p float-plugin` | 0 | 47 / 0 / 0 |
| `cargo test -p float-plugin-sandbox` | 0 | 309 / 0 / 11 |
| `cargo test -p float-core` | 0 | 167 / 0 / 0 |
| `cargo test -p float-tools --no-fail-fast` | 0 | 171 / 0 / 3 |
| `cargo test -p float-engine --lib` | 0 | 594 / 0 / 46 |
| `cargo test -p float-engine --tests` | 0 | 835 / 0 / 77 |
| `cargo test -p float-desktop --no-fail-fast` | 101 | 885 / 2 / 9 |
| `bun install --frozen-lockfile` | 0 | pass |
| `bun run test`（apps/desktop） | 0 | Vitest 124ファイル・1377成功、Node 28成功 |
| `node_modules/.bin/tsc -b` | 0 | pass |
| `bun run build` | 0 | pass |

`--tests`にはlibも含まれる。フロントエンドの既存chunk-size／dynamic-import警告は残る。通常のignoredケースは実行していない。

### 失敗の分類

1. `agent_music_operations::tests::create_midi_part_rejects_notes_outside_bars_and_unknown_sounds`は、実装済みの`Float Piano`を未知の音源として拒否することを要求する。`list_sounds_filters_and_pages`は内蔵音源がSynth・Drums・Samplerの3つだけであることを要求する。両方とも現在の実装と食い違うテスト期待値である。
   - 物理モデル側の親 `eaa8916732461da33274a95ce711877e731fc665`: `cargo test -p float-desktop --lib agent_music_operations::tests -- --nocapture`、38成功・2失敗、exit 101。
   - transport側の親 `ca924e4e44f8a0bb86674bbea63fbaee49678639`: 同じコマンド、40成功・0失敗、exit 0。
   - 比較用ソースはこのworktree内の`tmp/final/*-parent`へ`git archive`し、同じtoolchainと所有targetでコンパイルした。他のcheckoutは変更していない。
2. 最初の`cargo test -p float-tools`はMCP stdioの初期応答がEOFとなりexit 101。直接のstderr確認で`required adjacent floatctl runtime binary is unavailable`を得た。テストとlauncherは両親・結合版で同一blobである。同一worktreeのbundle内`floatctl`／`float-desktop`を`FLOATCTL_BINARY`／`FLOAT_DESKTOP_BINARY`へ明示し、training venvをPATHへ設定した全体再実行はexit 0。初回失敗ログを保持した。
3. 親比較で共用したdebug targetにtransport親のDSP成果物が残り、結合版desktopの追加実行が`unresolved import float_dsp::physical`でexit 101となった。DSPのfingerprintだけを証拠ディレクトリへ退避して結合版を再コンパイルした。全desktop targetの実行を完了し、上記の既存2件だけが失敗した。比較用targetの混用による検証環境の問題として分類した。release bundleには影響しない。

## 配布ビルド

`apps/desktop`で`FLOAT_ALLOW_STUB_VST3=1 bun run bundle --bundles app`を実行しexit 0。ad-hoc署名、非e2eのreleaseビルドであり、`codesign --verify --deep --strict`もexit 0。

- app: `/Volumes/FastSSD02/dev/floatAIDAW-worktrees/tp-final/target/release/bundle/macos/Float DAW.app`
- `CFBundleShortVersionString` / `CFBundleVersion`: `0.3.0` / `0.3.0`
- scanner: `vst3_sdk_bridge:false`。開発用stubの明示許可を使ったため、外部VST3の配布能力を示すビルドではない。
- 同じbundleの本体をネイティブ起動し、PID 51273のRPCから7 MIDI tracksとNullBackendを確認した。private HOME/config/work/cacheと`--no-audio --non-interactive --automation`を使用し、RPC shutdown後の実プロセスexitは0。未保存変更の破棄はfalse。
- `/Applications/Float DAW.app`の入れ替え、インストール、pushは行っていない。

## 実バックエンドのE2E

bundle内の`floatctl`と`float-desktop`、同じworktreeのhostを使用した。48 kHz、256 frames、実時間ペースのNullBackendである。

1. `agent_call(create_midi_part)`で各IDにつき1 MIDI trackを作った。7 clips・33 notes、120 BPM・4/4・4小節。鍵盤の和音／シンコペーション、撥弦の分散和音、弦・管の持続と連結、マレットの高音フレーズを配置した。プロジェクトJSONの直接編集は行っていない。
2. Play中のcapture: RMS 0.025324539、peak 0.093804345、49,920 frames、dropped samples 0。
3. `create_track_group`で7 tracksのbusを作り、再生中にcollapse／expandした。位置は108288→116480、117248→126208と前進した。
4. 再生中に各音源の`model`を0→1とし、さらに2パラメータを`agent_call(set_effect_params)`で変更した。7回すべてでtransportはplayingかつ位置が前進し、各値を`inspect_track`で読み戻した。
5. 全音源のノートが鳴る位置へseekしてStop。post-Stop captureの最後の非ゼロframeは31,342。frame 31,343（capture開始から0.652979167秒）以降、左右とも残りの全sampleが厳密な0。全長484,864 frames、dropped samples 0。Stop ACK後のcapture制御・解析の総overhead 0.236553秒を全量加えても、ACK後0.889532秒以内に無音へ達する。
6. Save、所有runtimeの終了待ち、ディスクからの再起動を行った。変更した21値、7 clipsのnotesを再取得して一致をassertした。値は成果物のINDEXに列挙した。
7. 購読ACK後に`export_audio`を呼び、同じjob IDの終端done・errorなし、durable artifact、manifestとfilesを読み戻した。最終mixは0.384691秒、8 stems（7 instruments＋group bus）は1.695236秒で完了した。

全ファイルは48 kHz stereo PCM24、480,000 frames・10.000秒（選択8秒＋tail 2秒）。MIDIの最初の発音位置は24,000 frames・0.500秒。全stemでその前は厳密な無音、発音後の自然なattackによる差は最大592 framesである。

| 出力 | peak | RMS | 最初の非ゼロframe |
| --- | ---: | ---: | ---: |
| `mix-final.wav` | 0.095630407 | 0.014811771 | 24000 |
| `final_Physical_piano_0.wav` | 0.037024498 | 0.002536991 | 24101 |
| `final_Physical_epiano_1.wav` | 0.041492105 | 0.004652791 | 24592 |
| `final_Physical_pluck_2.wav` | 0.022193551 | 0.001011891 | 24362 |
| `final_Physical_strings_3.wav` | 0.042494178 | 0.007461614 | 24161 |
| `final_Physical_winds_4.wav` | 0.023555994 | 0.008175945 | 24001 |
| `final_Physical_brass_5.wav` | 0.027129292 | 0.007550273 | 24000 |
| `final_Physical_mallets_6.wav` | 0.023698211 | 0.002843729 | 24316 |
| `final_Physical_Ensemble_7.wav` | 0.095630407 | 0.014811771 | 24000 |

全WAVを独立にデコードし、有限、非無音、非クリップ、正確な長さと発音開始をassertした。初回mix、最終mix、group-bus stemのSHA-256は一致した。元のmixを含む10 WAVを成果物INDEXに記載した。

## カタログと文書

`get_plugin_catalog`と共通Agent APIの`list_sounds`は7 IDを利用可能なinstrumentとして返し、レジストリの英語名と一致した。`inspect_track`と`get_parameter_metadata`もモデル範囲・各パラメータを返した。UIの物理モデルエディターのja/en名称はlocale表とVitestの契約で確認した。APIカタログ自体は英語名を返し、日本語名フィールドは持たない。

`docs/ai/shared_production_guide.md`に7 ID、英日名、全23モデルの内訳、パラメータ取得・編集方法を追記した。`docs/current_implementation_status.md`に欠けていたPluckと明示IDを補った。

## 証拠と保護範囲

- プロジェクト・WAV・INDEX: `/Users/maluyuu/.hermes/projects/float-daw/transport-physical-20261111/final/`
- ignored証拠: `tmp/final/gates*.json`、各`.log`／`.exit`、`product/results.json`、RPC readbacks、capture WAV、native receipts、source/binary manifests。
- exportハーネス初回は単数`artifact`を複数`artifacts`として読み、次の実行ではstemの総render framesを1ファイル分として扱って失敗した。native確認の初回はrelative socketのcwd、2回目はCLI aliasの`state`をraw RPCへ渡して失敗した。いずれもrunnerのみを修正し、未変更の製品バイナリで後続確認に成功した。元の失敗・所有PIDのcleanup結果を保持した。
- canonical checkout、他worktree、ユーザーの既存project/config、インストール済みアプリ、起動済みの他人のFloat DAWは変更していない。
- 未確認: GUIの物理クリック、実オーディオデバイス、外部VST3 SDKを使う配布能力、Windows、Miri。
