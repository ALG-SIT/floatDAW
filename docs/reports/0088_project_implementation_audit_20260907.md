# Float DAW 計画・実装横断監査（2026-09-07）

> [!IMPORTANT]
> これは修正前commitを対象にした時点監査である。現在の是正状況、回帰テスト、未対応の
> 製品ロードマップ／外部実機gateは
> [`0088_remediation_20260907.md`](0088_remediation_20260907.md)を正とする。

対象: `/Volumes/FastSSD02/dev/floatAIDAW`、`main` / `61cfa2504168601595da0181910d4487ab5ebb14`。開始時の追跡ファイル変更なし。

**結論: 基盤と多くの機能は実装されているが、保存・SR変更の原子性、実データ訓練、Keychain、MIDI録音、計測、OS対応に重大な穴がある。現状を「毎日使う制作環境として受入れ完了」と判定できない。**

今回60件を列挙。優先度内訳: {'P1': 20, 'P2': 39, 'P3': 1}。証拠種別内訳: {'CI確認': 1, '再現': 10, '文書': 3, '計画残': 6, '静的': 40}。
これは60件の独立した再現済みバグという意味ではない。実証済みの不具合、静的に確認した欠陥/条件付きリスク、計画残、文書負債を区別した。件数を稼ぐために同一の可変拍子UI欠落を各画面へ重複計上してはいない。GC各項目は異なる安全条件なので個別に記したが、修正は一体として扱う。

P1=データ保持・原子性・主要機能・信頼境界・リリース判断を先に止めて確認する項目。P2=明確な機能欠落/条件付き故障/品質gate/維持管理。P3=手順の修正。P1は無条件の緊急exploitや全ユーザーへの即時発生を意味しない。

## 調査方法と制約

v3→v3.1→v3.2→v3.3、Phase4/5/6/6.5計画、ADR・報告、Core/engine/persist/tools/media/plugin境界、desktop React/Tauri、training、CIを照合。主に現在ソースを根拠にし、旧gap分析は再判定した。コード修正・commit・push・外部サービスへのメッセージ送信は実施していない。成果物は本報告と隔離したtmpのprobe/logのみ。エージェント委任は使っていない。

全コードを形式検証した網羅性や、不具合がこれで尽きることは保証しない。実機audio/MIDI、市販plugin、Windows build、Gemini実account、native WKWebView E2Eは今回未実施。クラウドへ音声・projectは送信していない。大量メモリ確保や実ファイル削除を伴う破壊的負荷試験は行わず、GC削除probeは今回作成した使い捨てsentinelのみに限定した。

## 今回の検証結果

|チェック|結果/範囲|
|---|---|
|`cargo test --workspace`|445 passed / 0 failed / 7 ignored。ignoredの前提は満たしていないため実行しない。|
|`cargo clippy --workspace --all-targets -- -D warnings`|成功|
|`cargo fmt --all -- --check`|成功|
|`npm test`|30 files / 203 passed|
|`npm run build`|成功。既存lock/依存を使用。監査ではnpm ciによる再インストールは実施していない。|
|`training_venv/bin/python -m pytest training`|2 passed（環境Python3.13.5、CI指定3.12とは異なる）|
|`cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact`|1 passed|
|`cargo build -p float-desktop -p float-tools --bins`|成功。以下のheadless検証用に当workspaceで再build。|
|`scripts/agent_accept.sh --work "$PWD/tmp/audit-20260907/accept" --keep`|成功: 48kHz stereo / peak=0.5 / rms=0.35354897 / frames=48,384 / dropped_samples=0 / non_finite=0 / discontinuities=0|
|`scripts/plugin_degrade_matrix.sh --work "$PWD/tmp/audit-20260907/degrade" --keep`|15組合せ成功|
|`scripts/ui_layout_check.sh --work "$PWD/tmp/audit-20260907/layout" --keep`|実React/Chromiumの指定領域overflow違反0。PNGも閲覧。全面UI受入れや全interaction試験の代替とはしない。|
|現在HEADのGitHub Actions|**failure**。Linuxのcallback継続性テストxruns=2、期待0。Miri/agent-acceptance jobsはsuccess。|

[現在HEADのActions](https://github.com/ALG-SIT/floatAIDAW/actions/runs/33968864821) / [失敗test job](https://github.com/ALG-SIT/floatAIDAW/actions/runs/33968864821/job/101313694412)。`gh run view --log-failed`は本文を取得できず、job logs APIから失敗箇所を取得した。失敗を単なるflakyとして解決済みにはしていない。

## 最優先で対処する順番

1. session排他・autosave世代・SR失敗rollbackを修正し、制作データを守る。
2. Keychain backendとRust→Python実データcontractを修正する。現状の成功表示は実機能の成功を保証しない。
3. MIDI controller録音、export終端/degrade、true peak観測を閉じ、表示・保存・実音を一致させる。
4. GCはfail-closed、path境界、全live参照、commit世代確認を一体で修正してから運用を拡大する。
5. Linux CI失敗を原因特定し、Windows/macOS・Pythonのgateを追加。Phase7/8機能追加の前に完了定義を更新する。

## 全指摘

### 保存・復旧

**F01 [P1 / 再現] 同一プロジェクトを二重に開ける**

SessionGuard::acquireは既存lockのPID・生存・所有権を確認せず上書きする。2個目のacquireが成功し、先に開いたguardをcloseすると、後のguardが生きていてもCleanになることを再現。複数プロセスによるproject.json・manifest・historyの競合保存を防げない。

根拠: [crates/float-persist/src/session.rs:48](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/session.rs:48)。

受け入れ条件: 別プロセスで二重openを拒否し、所有者だけがlockを解放する。crashした所有者からの回復も検査。

**F02 [P1 / 再現] 再起動後の最新autosaveが即座にpruneされる**

autosaveのsequenceは起動ごとに0へ戻り、ファイル名のsequence順で新旧を判定する。旧sequence10/11、revision10/11を残し、再起動相当のsequence1・revision12を書くと、最新ファイルが削除され、復旧候補はrevision11だった。通常の10世代保持でも、旧世代が揃うと同じ構造で再現する。

根拠: [apps/desktop/src-tauri/src/lib.rs:928](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/lib.rs:928), [crates/float-persist/src/autosave.rs:46](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/autosave.rs:46)。

受け入れ条件: 再起動を跨ぐ単調な世代IDにし、直近の正常書込みが必ず最新候補かつ保持対象になること。

**F03 [P1 / 再現] GCがmanifest破損時にも削除を続ける**

live_referencesはmanifestの読込み・JSON失敗を無視して空集合にする。破損manifestとledgerでrun_gcを実行し、対象ファイルが削除されることを確認。GC呼出しは現在主に公開ライブラリAPIとテストであり、通常起動で自動発生するとまでは確認していない。

根拠: [crates/float-persist/src/gc.rs:168](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/gc.rs:168)。

受け入れ条件: 正の参照集合を確定できなければGCはエラーで停止し、ファイルを一切削除しない。

**F04 [P1 / 再現] GCの参照パスがプロジェクト外へ脱出できる**

ledger.referenceをproject_dir.joinしてそのままremove_fileする。隔離した使い捨てsentinelで../sentinelの削除を再現した。絶対パス・親ディレクトリ・中間symlinkの境界がない。外部MCPから直接GCを呼べるとは主張しない。

根拠: [crates/float-persist/src/gc.rs:145](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/gc.rs:145)。

受け入れ条件: 削除対象を許可されたasset配下へ限定し、絶対パス・..・symlink脱出を拒否する。

**F05 [P2 / 再現] GCが「退役後の成功save」を確認しない**

GcEntry.retired_revisionをrun_gcは使用しない。retired_revision=999で、その後の成功saveが存在しない状態でも猶予期間だけで削除された。ファイル冒頭の設計契約と一致しない。

根拠: [crates/float-persist/src/gc.rs:121](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/gc.rs:121)。

受け入れ条件: 現manifestのcommit世代が退役条件を満たす場合だけ削除する。

**F06 [P2 / 静的] GCがbackupとUndo参照を保護しない**

live集合はcurrent manifestとautosaveのmediaのみ。project.json.bakとUndoのbefore/after参照は収集しない。猶予7日を越える長期セッションや長く保持したbackupの復旧可能性を保証できない。

根拠: [crates/float-persist/src/gc.rs:168](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/gc.rs:168)。

受け入れ条件: backup・保持対象履歴・進行中save/draftの必要参照を定義し、復元可能と表示する世代のassetを保護する。

**F07 [P2 / 静的] plugin blobのGC参照が実保存パスと一致しない**

manifest.required_blobsはhash単体だが、実blobはblobs/plugin_state/<hash>。GCはproject/<hash>を削除対象にするため、正常な退役blobを回収できずNotFoundを削除済みとして処理する。

根拠: [crates/float-persist/src/lib.rs:455](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/lib.rs:455), [crates/float-persist/src/gc.rs:145](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/gc.rs:145)。

受け入れ条件: 実blobを作成・退役・GCし、実ファイルが正しく回収されledgerとの対応が保たれること。

**F08 [P2 / 静的] autosaveが参照するplugin stateをGCが収集しない**

autosave読込み後はpoolのproxy_refのみ追加し、effect.state_refを追加しない。現在は前項のパス不整合がblob削除を妨げるが、それだけを直すとautosave専用blobを消せる潜在不具合が表面化する。

根拠: [crates/float-persist/src/gc.rs:184](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/gc.rs:184)。

受け入れ条件: blobパス修正と同時にautosaveのstate blob保持テストを追加する。

**F09 [P1 / 静的] save/autosaveがlive plugin stateを回収していない**

保存経路はbus.project()の直列化で、全instanceのsave_stateを呼ぶ経路がない。保存済みstate_refの再利用と、ネイティブeditor等で変わった現在stateの取得は別。v3の「save時に全instanceのstate blob保存」を満たす統合証拠がない。

根拠: [crates/float-engine/src/service.rs:1073](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/service.rs:1073), [crates/float-plugin/src/lib.rs:169](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-plugin/src/lib.rs:169)。

受け入れ条件: パラメータ表だけでは表せないplugin stateを変更→保存→新規processでreloadし同音・同stateになること。

### AI・権限・IPC

**F10 [P1 / 再現] Keychain保存がmockへ接続され、次の読取りで消える**

keyring="3"にOS backend feature指定がない。cargo treeと実際に解決したkeyring 3.6.3のcfgを確認し、macOSでmockが選ばれていた。同じEntryでsave/readは成功するが、同じservice/keyで作り直したEntryはNoEntry。実装は毎回Entryを作り直すため、非session保存は再起動を待たずに読めない。実API keyは使わずダミー値で確認。

根拠: [apps/desktop/src-tauri/Cargo.toml:70](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/Cargo.toml:70), [apps/desktop/src-tauri/src/secrets.rs:95](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/secrets.rs:95)。

受け入れ条件: OS別backendを明示し、save→別Entry→別processでread→deleteを検証する。mockはテストでのみ使用。

**F11 [P2 / 静的] 認証情報削除失敗を成功扱いする**

session_onlyへの切替およびdelete_secretでKeychain側の削除エラーをlet _で破棄する。OS backend修正後、OS側の拒否や障害で永続credentialが残ってもUIへ成功を返す。

根拠: [apps/desktop/src-tauri/src/secrets.rs:161](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/secrets.rs:161)。

受け入れ条件: 削除失敗を構造化して返し、session-only移行後に永続secretが残らないことを障害注入で確認。

**F12 [P2 / 静的] 同一AI request ID再利用でcancel対象を失う**

registerは旧tokenをcancelして同じIDに新tokenを入れるが、unregisterはIDだけでremoveする。旧requestの終了処理が後着すると新requestの登録まで消せる。通常UIのUUID運用では起きにくいが、公開registryの競合条件が未保護。

根拠: [apps/desktop/src-tauri/src/ai_provider.rs:660](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/ai_provider.rs:660)。

受け入れ条件: request IDと世代/token identityを一致確認してunregisterし、旧終了後も新requestをcancelできること。

**F13 [P1 / 静的] 匿名化exportに生のCommand識別子・文字列が残る**

Hash/Dropはmetadataへ適用されるが、MeasurementsPlusBatch/FullTrajectoryのcommand_batchは丸ごとcloneされる。Batch内のtrack/clip UUID、label、renameの名前、media参照を匿名化しない。opt-inゲートはあるが、選択した匿名化範囲の説明と出力が食い違う。

根拠: [crates/float-persist/src/export.rs:289](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-persist/src/export.rs:289), [crates/float-datafactory/src/dataset.rs:363](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-datafactory/src/dataset.rs:363)。

受け入れ条件: 匿名化済みexportを再帰走査し、元の識別子・人名を含むlabel・pathが残らないこと。必要な関係は一貫した置換で保つ。

**F14 [P1 / 静的] 外部preview範囲にメモリ・時間上限がない**

validate_rangeはstart<endだけ。render_projectは指定全長のstereo Vecを一括確保してService上で描画する。承認済みProposeOnly接続でも過大rangeでメモリ枯渇・長時間Service占有を起こせる構造。OOMを伴う実行は行っていない。

根拠: [crates/float-tools/src/api.rs:3457](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools/src/api.rs:3457), [crates/float-engine/src/service.rs:573](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/service.rs:573)。

受け入れ条件: 上限frames/bytes、並行数、cancel/deadlineをAPI境界で検査し、拒否後も操作・再生を維持する。

**F15 [P2 / 静的] ローカルsocketの入力長・接続数・read待機が無制限**

接続ごとにthreadをspawnし、改行まで無制限にread_line/linesする。token確認は全文受信後。Unix socketの0600保護はあるが、同一ユーザーの壊れたclientで資源を使い切れる。

根拠: [apps/desktop/src-tauri/src/automation.rs:1153](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/automation.rs:1153), [crates/float-tools/src/bridge.rs:631](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-tools/src/bridge.rs:631)。

受け入れ条件: 最大line長、read timeout、接続数上限を設け、改行なし・低速・大量接続で資源が有界なこと。

**F16 [P2 / 静的] 低速イベント購読者へのqueueが無制限**

EventBroadcasterはstd::mpsc::channelをsubscriberごとに作り、イベントpayloadをcloneして送信する。遅いsocket/SSE consumerが生存している間はqueueが伸び続ける。

根拠: [apps/desktop/src-tauri/src/events.rs:98](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/events.rs:98)。

受け入れ条件: bounded queue、最新値の集約、event loss→resyncの規約を追加し、低速consumerのメモリ上限を検証。

**F17 [P2 / 静的] async HTTP handlerが同期dispatchでruntime threadを占有する**

http_invokeはdispatchを直接呼ぶ。wait_revisionのsleepやServiceのrecv、AI用block_on等も同じ経路。長い要求を複数流すとHTTPイベント配信・取消の応答性を損なう。

根拠: [apps/desktop/src-tauri/src/automation.rs:1021](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/automation.rs:1021)。

受け入れ条件: 同期処理を適切なworkerへ分離し、同時長時間request中のquery/cancel応答を上限付きで測る。

### プラットフォーム

**F18 [P1 / 静的] Windows向けdesktopが無条件Unix importでビルドできない**

automation moduleが無条件公開され、std::os::unix::netとunix::fs APIを無条件に使用する。Windows側で型が存在しない。MCP named-pipe bridgeもPhase 0/1延期のまま。Windows実行確認ではなく、ソース上のcompile阻害を特定したもの。

根拠: [apps/desktop/src-tauri/src/automation.rs:20](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/automation.rs:20), [apps/desktop/src-tauri/src/lib.rs:11](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/lib.rs:11)。

受け入れ条件: Windowsでdesktop/floatctlをcheck/buildし、OS別transportまたは明示的な機能制限で起動・保存・IPCを成立させる。

### 録音・MIDI

**F19 [P1 / 再現] MIDI録音でCC・pitch bend・channel pressureが消える**

入力eventにはstatus/dataがあるが、録音確定はnote on/offだけ処理しevents:Vec::new()を返す。CC64・pitch bend・channel pressureを3件入力し、保存controller数0を再現。編集/再生対応済みというPhase 6.5の見え方と録音語彙が一致しない。

根拠: [crates/float-engine/src/recording.rs:444](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/recording.rs:444)。

受け入れ条件: 3種類をmidi-injectで録音→save/load→再生し、時刻・値が保持されること。

**F20 [P2 / 静的] 同音の連続note-onで前のnote-onを上書きする**

activeは(channel,key)→単一(on,velocity)のHashMap。note-off前の同key note-onは前の発音開始を消す。入力の重複/重なりに対する明示的なペアリング規約がない。

根拠: [crates/float-engine/src/recording.rs:456](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/recording.rs:456)。

受け入れ条件: on,on,off,offを含め発音数・長さの規約を定め、記録された先行音が黙って消えないようにする。

**F21 [P2 / 静的] 録音時のMIDI channel情報を保存できない**

ペアリングではchannelを区別するが、生成するNoteはstart/len/key/velocityのみ。異なるchannelの同keyが保存後に区別できない。マルチティンバーやMPEを扱えるMIDI録音とは言えない。

根拠: [crates/float-engine/src/recording.rs:510](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/recording.rs:510)。

受け入れ条件: 単一channel製品仕様なら入口で明示し、対応するならchannelをschema・編集・配送へ通す。

**F22 [P1 / 静的] audio録音overflowが時間を詰め、channel位相も崩し得る**

ringへsample単位でpushし、溢れたsampleは時刻情報なしで落とす。writerは受け取れた値だけ連続して書くため欠落後が前詰めになる。consumerが並行して空きを作るとstereoの片sampleのみ落ちる可能性もあり、以降のL/R対応が崩れる。

根拠: [crates/float-engine/src/recording.rs:100](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/recording.rs:100), [crates/float-engine/src/recording.rs:203](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/recording.rs:203)。

受け入れ条件: frame単位の原子的受渡しと欠落区間の明示/補填を行い、強制overflowでも元の時間軸とchannel対応を保つ。

**F23 [P1 / 静的] 録音stopの途中失敗後に再試行できる状態を失う**

active.take()後にstream stop、writer join、import、Command commitが失敗し得る。status.recording=falseは最後だけなので、activeなし・表示recording=trueに残る経路がある。削除された録音先trackへのcommit失敗なども対象。

根拠: [apps/desktop/src-tauri/src/facade.rs:827](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/facade.rs:827)。

受け入れ条件: 各失敗段へ注入し、takeを回収可能な状態で保持、録音状態を整合、再保存/別trackへ採用可能にする。

**F24 [P2 / 静的] count-inが現在位置のtempo/meterを使わない**

time_signature()と原点からbeat_to_sample(ticks)で長さを計算し、現在位置のtempo/meter変更を考慮しない。開始点近くはseekを0にclampする一方、input gateは全count-in長を落とすため、原点付近の同期も要検証。

根拠: [apps/desktop/src-tauri/src/facade.rs:682](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/facade.rs:682), [crates/float-engine/src/recording.rs:534](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/recording.rs:534)。

受け入れ条件: tempo/meter変更後および原点付近で、clickの拍数・入力開始・clip placementをsample単位で照合。

### 書出し・エンジン

**F25 [P1 / 静的] tempo変更後のmusical clipでexport終端が誤る**

musical extentの長さをbeat_to_sample(len)で原点から計算し、clip startへ足す。正しくはstartのbeat位置を含めて終端を変換する必要がある。例:原点120 BPM、4拍以降60 BPM、4拍地点から4拍のclipは実終端6秒だが式は4秒を返し末尾を切る。

根拠: [crates/float-engine/src/service.rs:635](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/service.rs:635)。

受け入れ条件: 途中tempo変更とabsolute-placement/musical-extent双方で、export frame数がCoreの終端と一致すること。

**F26 [P2 / 静的] 通常exportが最終clipで終わりeffect tailを切る**

全体exportはclipの最大終端まで。reverb/delay release用のtail延長・無音閾値・ユーザー指定がExportConfigにない。エンジンのtail保持とは別に、完成WAVの末尾が切れる。

根拠: [crates/float-engine/src/service.rs:632](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/service.rs:632)。

受け入れ条件: 既知の残響長を持つfixtureで末尾エネルギーを検証し、tailの自動/指定延長を提供。

**F27 [P1 / 静的] plugin degrade付きexportが警告なしに完了し得る**

通常render_projectはgraph.warningsを返すが、export_audioはcompileしたgraphのwarningsを読まずWAVとdone=trueを返す。plugin欠如によるdry/bypassを、意図した完成音と誤認させる。

根拠: [crates/float-engine/src/service.rs:754](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/service.rs:754)。

受け入れ条件: 欠如pluginを含むexportで、fidelity/degradeと対象instanceを結果・UIへ出し、通常成功と区別する。

**F28 [P2 / 静的] exportが全曲一括確保し128frameごとにprogressを送る**

長さに比例するstereo f32 Vecを作り、48kHzなら約375回/秒のprogressをemitする。1時間でPCMだけ約1.38 GB、resample等はさらに増える。cancel handleもない。preview範囲制限とは別に、正常な長尺exportでも重い。

根拠: [crates/float-engine/src/service.rs:753](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/service.rs:753)。

受け入れ条件: streaming write、bounded buffer、progress集約、cancelを導入し、長尺のメモリ上限・取消所要時間を測る。

**F29 [P1 / 再現] SR変更失敗でprojectだけcommit済みになる**

update_sample_rateはbus.resampleを先に行い、mediaは旧SRのままcompileする。実headlessで48kHz音声import後44.1kHzを適用するとエラー、しかしprojectは44.1kHz/revision1→2、backendは48kHzのまま。拒否時のatomicityが破れている。

根拠: [crates/float-engine/src/service.rs:556](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/service.rs:556), [crates/float-engine/src/graph.rs:655](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/graph.rs:655)。

受け入れ条件: media再生成・project変換・graph compileをdraft側で済ませて一括publish。失敗時はrevision/SR/再生を全て維持。

**F30 [P2 / 静的] SR変更がUndo履歴と同じ編集言語に入っていない**

resampleはproject置換とrevision増加のみでHistoryEntryを作らず、既存snapshot/inverseのSR整合も更新しない。SR変更前のUndoが古いtimebaseやsnapshotを持つ。媒体変換のatomicity修正だけでは履歴を救えない。

根拠: [crates/float-core/src/command_bus.rs:412](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-core/src/command_bus.rs:412)。

受け入れ条件: SR変更をCommand/履歴として定義するか、履歴の移行・境界を明示し、変更前後のUndo/Redoで同じ時間位置を保つ。

**F31 [P1 / 静的] preference更新がrevisionを進めず保存対象判定から漏れる**

record_preferenceはproject内のpreference_logを直接変えるがrevision/historyを増やさない。reject/refine経路から呼ばれる。最後のautosave以降これだけ変わった場合、revision比較でautosaveをskipし、UI dirty/resyncとproject状態が一致しない。journalの別保存があってもproject内の正の状態管理は別問題。

根拠: [crates/float-core/src/command_bus.rs:420](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-core/src/command_bus.rs:420), [apps/desktop/src-tauri/src/lib.rs:936](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/lib.rs:936)。

受け入れ条件: preferenceをCommand化または独立した永続revisionへ分離し、rejectだけした後の再起動で欠落しないこと。

**F32 [P1 / 静的] 実デバイスcallbackがMutex try_lockを使う**

CPAL callbackは共有RtProcessorをtry_lockし、失敗するとoutputをゼロにする。待機しない点はlock()より軽いが、AGENTSのcallbackでlock禁止には一致しない。失敗分岐はrt.process内部のcaptureにも入らないため、内部tapだけでは実デバイスに渡った全gapを証明できない。

根拠: [apps/desktop/src-tauri/src/runtime.rs:450](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/runtime.rs:450)。

受け入れ条件: RTがprocessorを専有する設計へ寄せ、制御操作と同時のcallbackを計測。失敗分岐を含む最終出力の観測を保証。

### 計測

**F33 [P1 / 静的] true peakがpoll間のピークを取り逃す**

true_peak_dbは直近2048frameだけから算出。48kHzでは42.7msで、UIは処理時間に加えて100ms待つ。保持最大値がないのでpoll間の短いpeakを測れない。画面がclipなしでも過去100msが安全だったとは言えない。

根拠: [crates/float-engine/src/metering.rs:12](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/metering.rs:12), [crates/float-engine/src/metering.rs:235](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/metering.rs:235), [apps/desktop/src/App.tsx:1981](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/App.tsx:1981)。

受け入れ条件: poll直後に短いoverを入れ、次pollで必ず検出する。peak holdとresetの意味論を定義。

**F34 [P2 / 静的] integrated loudnessが読取り頻度に依存する**

energy ringは1024×100ms=102.4秒。refresh_energiesは古い未読を飛ばす。長くqueryしないheadless利用やUI停止後、飛ばした区間を含むintegrated値は復元できない。

根拠: [crates/float-engine/src/metering.rs:291](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/metering.rs:291)。

受け入れ条件: 連続queryと長時間無queryで同じ素材のLUFS-Iが同一になるか、明示的な測定欠落状態を返す。

**F35 [P2 / 静的] 構造編集がintegrated loudnessの履歴をリセットする**

MasterMeterはCompiledGraph生成ごとにnewされる。track/effect追加等の構造編集で測定窓が途切れるが、UIに測定開始世代やreset理由がない。通常のLUFS-Iを継続計測しているように見える。

根拠: [crates/float-engine/src/graph.rs:891](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/graph.rs:891)。

受け入れ条件: graph差替えとmeter寿命を分離するか、resetと測定範囲をUI/APIへ公開。

**F36 [P2 / 静的] 長時間セッションでmeter計算量とheap使用が増え続ける**

energies_100msはappendのみ。snapshotごとに全windowsを走査し複数Vecを新規確保するため、連続使用時間に比例してService側負荷が増える。RT lockの問題とは区別される非RT性能問題。

根拠: [crates/float-engine/src/metering.rs:295](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/metering.rs:295), [crates/float-engine/src/metering.rs:336](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/src/metering.rs:336)。

受け入れ条件: 1時間/8時間の同条件でsnapshot時間とメモリを測定し、集約統計・bounded履歴・明示resetを設計。

### UI・編集

**F37 [P2 / 静的] absolute配置のMIDI clipでpiano-roll playheadがずれる**

absolute placementのclipStartTicksを0としてprojectTickから引く。例えば2秒地点のclipを開始するとclip内0ではなくproject原点からの位置へplayhead/followが飛ぶ。0087でも追跡課題だったが現在残存。

根拠: [apps/desktop/src/PianoRoll.tsx:353](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/PianoRoll.tsx:353)。

受け入れ条件: 非ゼロabsolute開始・tempo変更下で、再生開始のclip内playheadが0になること。

**F38 [P2 / 静的] 可変拍子のCoreに対しUIの小節gridが4/4固定**

bar snapは4四分音符、timelineの小節番号もbeatIndex/4、piano-rollはbeat%4。3/4・6/8や途中meter変更を保存・再生できても、編集位置と表示の小節が一致しない。複数表示箇所に現れる同じmeterモデル欠落を1件に集約。

根拠: [apps/desktop/src/Timeline.tsx:256](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/Timeline.tsx:256), [apps/desktop/src/WebGL2Renderer.ts:353](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/WebGL2Renderer.ts:353), [apps/desktop/src/PianoRoll.tsx:1048](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/PianoRoll.tsx:1048)。

受け入れ条件: 3/4・6/8・途中拍子変更のラベル/小節snap/clip作成をCoreのmeter mapと一致させる。

**F39 [P2 / 静的] 波形cache identityにmedia ID/内容世代がない**

cache判定はclipId・source範囲・binsのみ。同じclipIdでmediaを置換/relinkし範囲が同じなら既存波形を再利用できてしまう。音と波形の不一致が残る。

根拠: [apps/desktop/src/peakCache.ts:3](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/peakCache.ts:3), [apps/desktop/src/Timeline.tsx:319](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/Timeline.tsx:319)。

受け入れ条件: media identity/内容世代をcache keyへ含め、同長の異なる波形へrelinkして表示が更新されること。

**F40 [P2 / 静的] 遅れた波形responseが削除済cacheを復活させる**

GCはpendingを除去するが、既に走ったthenはclipの生存・世代を検査せずcacheとGPUへ書く。delete/unmount後やUndoによる同ID復帰時の競合が残る。0087の未解決項目を現在コードでも確認。

根拠: [apps/desktop/src/Timeline.tsx:330](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/Timeline.tsx:330)。

受け入れ条件: 応答順逆転、delete→Undo、unmount後応答をテストし、現在世代だけがGPU/cacheへ書けること。

**F41 [P2 / 静的] 波形query失敗がunhandled rejectionになる**

invoke(...).then(...).finally(...)にcatchがない。missing mediaやIPC切断時にpromise拒否が処理されず、ユーザー向け復旧状態も設定されない。

根拠: [apps/desktop/src/Timeline.tsx:329](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/Timeline.tsx:329)。

受け入れ条件: IPC rejectを注入してconsole/unhandled rejectionなし、エラー表示と再試行/再同期が成立すること。

**F42 [P2 / 静的] stereo波形がchannel 0だけで表示される**

peak取得をchannel:0に固定している。右だけに音があるstereo素材を視覚的な無音と誤認できる。単なる左右分離UIの未実装だけでなく、編集判断に使う表示代表値の問題。

根拠: [apps/desktop/src/Timeline.tsx:330](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/Timeline.tsx:330)。

受け入れ条件: 右channelのみのfixtureで波形が見えること。L/R分離または明記したcombined表示を提供。

**F43 [P2 / 静的] 時間変換の正がRustとTypeScriptに二重化している**

TSにtempo積分・tick/sample変換・定数・snap計算がある。AGENTSのCore変換API利用原則に対して別実装が育っており、今回のexport/拍子不整合も同系統のリスク。即座に全UIをIPC化する提案ではなく、共有contractが不足している。

根拠: [apps/desktop/src/renderer.ts:1](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/renderer.ts:1), [apps/desktop/src/arrangementEditing.ts:33](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/arrangementEditing.ts:33)。

受け入れ条件: Rust生成の境界fixtureでTSとsample/tick単位の双方向一致を検査し、共通化または正式なprojection契約をADR化。

**F44 [P2 / 静的] Appの責務分割延期で保守範囲が拡大している**

現在App.tsx4371行、PianoRoll1707、Timeline1375、facade2350、Tool API4455。行数自体をバグとはしないが、設定・録音・AI・history・非同期状態をまたぐ修正とレビューの影響範囲が大きい。Phase 7冒頭の分割計画が現状へ追随していない。

根拠: [apps/desktop/src/App.tsx:1](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src/App.tsx:1), [docs/float_daw_phase6_5_plan.md:48](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase6_5_plan.md:48)。

受け入れ条件: 非同期request所有権と状態遷移を境界に分割し、失敗/取消/再同期テストを各責務へ移す。

### 訓練・モデル

**F45 [P1 / 再現] Rust出力Commandを訓練loaderが読み違え教師値をゼロ化**

実RustのSetClipGain(-6)をserializeして両Python loaderへ投入。期待clip_gain_db=-6に対し5出力全部0。_command_variantがkindを見てもpayloadを取り出さずcommand全体を返す。Python synthetic fixtureは外部tag形式でこの欠陥を回避してしまう。単なるモデル品質不足でなく現実データ経路の破損。

根拠: [training/data.py:129](/Volumes/FastSSD02/dev/floatAIDAW/training/data.py:129), [training/refine_data.py:176](/Volumes/FastSSD02/dev/floatAIDAW/training/refine_data.py:176), [crates/float-core/src/command.rs:1230](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-core/src/command.rs:1230)。

受け入れ条件: Rust data-factory/journal→JSONL→Python→非ゼロ教師値→ONNXの契約テストを通す。未知形式を黙って0にしない。

**F46 [P2 / 静的] 学習品質の数値がtraining set上の誤差だけ**

train後に同じdataset.featuresをpredictしてMAEを表示する。独立holdout、project/seed単位split、実データ評価がこの経路にない。smokeはshape/finiteのみで、上の教師値ゼロ化も検出しない。

根拠: [training/train.py:30](/Volumes/FastSSD02/dev/floatAIDAW/training/train.py:30), [training/refine_train.py:30](/Volumes/FastSSD02/dev/floatAIDAW/training/refine_train.py:30), [training/test_smoke.py:13](/Volumes/FastSSD02/dev/floatAIDAW/training/test_smoke.py:13)。

受け入れ条件: seed/projectで分けたholdout、baseline比較、非ゼロtarget contract、採用/棄却を含む実軌跡評価を追加。

**F47 [P2 / 計画残] 実audio embedding・stem分離・audio-to-MIDIの製品品質gateが未完**

Phase4/5は機構の完了と実モデル品質を明確に分けている。Phase8へ送られた実モデルの品質・ライセンス・配布サイズ・worker不在時UXを閉じる現行受け入れ一覧がない。ローカルLLM接続は0080で進んでおり、AI全体が未実装とは判定しない。

根拠: [docs/float_daw_phase4_summary.md:93](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase4_summary.md:93), [docs/float_daw_phase5_summary.md:82](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase5_summary.md:82), [docs/float_daw_phase6_plan.md:20](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase6_plan.md:20)。

受け入れ条件: 機能別に実モデル/軽量DSP/fallbackを表示し、評価corpusと品質・速度・メモリ・権利の閾値を設定。

### DAW機能・計画

**F48 [P2 / 計画残] ループ録音・punch・takes/compingが未完**

Phase6→6.5候補→Phase7へ移され、現在のActiveRecordingも単一take確定中心。録音し直しながら制作する一連のworkflowを閉じていない。既にあるloop playbackとは区別。

根拠: [docs/float_daw_phase6_5_plan.md:45](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase6_5_plan.md:45), [docs/reports/0054_recording_report.md:106](/Volumes/FastSSD02/dev/floatAIDAW/docs/reports/0054_recording_report.md:106)。

受け入れ条件: 録音→周回→take保持→範囲採用→Undo→reloadの縦断acceptanceを作る。

**F49 [P2 / 計画残] Group/Folder/VCAの編集・制御語彙がない**

TrackKindはAudio/Midi/Bus/Master。Bus routingは実装済みだが、階層整理やVCA連動と同じではない。多track案件の管理をPhase7予定のまま残す。

根拠: [crates/float-core/src/project.rs:749](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-core/src/project.rs:749), [docs/float_daw_phase6_plan.md:18](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase6_plan.md:18)。

受け入れ条件: 階層と音声routingを混同せず、group mute/solo、VCA追従、AI scope、Undoを定義。

**F50 [P2 / 計画残] 外部sidechain入力を共通Commandで表現できない**

send/pre-post/bus routingはあるが、外部キー入力のport接続を扱う語彙・UIが見当たらない。compressorの存在をsidechain対応と数えられない。

根拠: [crates/float-core/src/command.rs:1231](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-core/src/command.rs:1231), [docs/float_daw_phase6_plan.md:19](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase6_plan.md:19)。

受け入れ条件: port/channel/routing cycle/PDCを含むCommandと、kick→compressorの音声fixtureを用意。

**F51 [P2 / 計画残] 実用import形式がWAV中心に限定される**

Symphoniaはpcm/wavのみ、file pickerはwav/wave、通常importはimport_wav。MP3/AAC/FLAC/AIFFを含む素材持込みworkflowは閉じていない。現在UIのWAV表記自体は正直。

根拠: [Cargo.toml:58](/Volumes/FastSSD02/dev/floatAIDAW/Cargo.toml:58), [apps/desktop/src-tauri/src/commands.rs:147](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/commands.rs:147)。

受け入れ条件: 対応形式を明示し、優先codecのdecode→proxy→save/load・破損ファイル拒否を追加。

### 検証・開発運用

**F52 [P1 / CI確認] 現在mainのGitHub Actionsが失敗している**

HEAD61cfa25のrun33968864821はfailure。test jobでtrack_param_commits_keep_playing_callbacks_continuousがxruns=2、期待0で失敗。discontinuities=0、max_delta=0.0004999、graph_swaps=0。今回はmacOSで445 tests成功したが、Linux失敗の原因がschedulerか実装回帰かは未確定。

根拠: [.github/workflows/ci.yml:46](/Volumes/FastSSD02/dev/floatAIDAW/.github/workflows/ci.yml:46), [crates/float-engine/tests/playback_phase0.rs:675](/Volumes/FastSSD02/dev/floatAIDAW/crates/float-engine/tests/playback_phase0.rs:675)。

受け入れ条件: 同じLinux条件で再現・計測し、RT予算超過の根本原因を特定。閾値緩和だけで閉じない。

**F53 [P2 / 静的] CIでPythonのpytestを実行していない**

requirementsは入れるがpython -m pytest trainingのstepがない。Rust側ONNX fixture生成とPython訓練ロジックの検証は代替関係にない。

根拠: [.github/workflows/ci.yml:26](/Volumes/FastSSD02/dev/floatAIDAW/.github/workflows/ci.yml:26)。

受け入れ条件: 専用pytest job/stepを追加し、Rustが生成した実形式のtraining contractもCIへ載せる。

**F54 [P2 / 静的] CIがLinuxのみでOS固有コードを保護しない**

test/miri/acceptanceは全てubuntu。macOS Keychain/AU/ネイティブwindow、Windows compile/save/transportを検査しないため、Windows無条件Unix importやKeychain feature欠落を通してしまう。

根拠: [.github/workflows/ci.yml:14](/Volumes/FastSSD02/dev/floatAIDAW/.github/workflows/ci.yml:14)。

受け入れ条件: 少なくともmacOS/Windows buildとOS依存境界のテストを必須化し、実機必要ケースは別gateへ明示。

**F55 [P2 / 計画残] SDKなしdegrade成功と実plugin対応完了の間にgapがある**

今回degrade15条件は成功したが、市販plugin・実AU・VST3 editor/クロスprocess GUIの動作保証ではない。Phase4はGUI合成を研究課題とし、累積hardware signoffが残る。

根拠: [docs/reports/phase3_hardware_signoff_checklist.md:1](/Volumes/FastSSD02/dev/floatAIDAW/docs/reports/phase3_hardware_signoff_checklist.md:1), [docs/float_daw_phase4_summary.md:93](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase4_summary.md:93)。

受け入れ条件: plugin名/version/OS/SR/bufferごとのscan→GUI→state→crash→reload→PDCを記録し、未確認を製品support表に反映。

**F56 [P2 / 文書] 計画の残項目と後続完了報告が同期していない**

Phase6.5計画は0068/70/71/72を残として記す一方、後続reportと実装が存在する。7月gap分析には現在あるautomation UI、loop playback、D&Dも未実装として残る。歴史資料として正しいが現在進捗の入口としては誤誘導する。

根拠: [docs/float_daw_phase6_5_plan.md:97](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase6_5_plan.md:97), [docs/float_daw_gap_analysis_2026_07.md:1](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_gap_analysis_2026_07.md:1)。

受け入れ条件: 現在HEADに対する要件→実装→テスト→証拠→残課題の単一indexを作り、旧文書へ基準commitと後継を記す。

**F57 [P2 / 文書] 「完了」表示の検証範囲が製品受入れと混ざりやすい**

UI監査表は完了だが同文書末尾ではbrowser視覚検証未実施、Phase5はsoftware完了だが実モデル品質等は別枠。留保自体は記載済みなので虚偽完了とはしない。ただし全体の完了率として集計できる定義がない。

根拠: [docs/ui-ux/current-state-audit.md:10](/Volumes/FastSSD02/dev/floatAIDAW/docs/ui-ux/current-state-audit.md:10), [docs/float_daw_phase5_summary.md:7](/Volumes/FastSSD02/dev/floatAIDAW/docs/float_daw_phase5_summary.md:7)。

受け入れ条件: implemented/automated verified/native verified/model-quality verified/release-readyを別状態にする。

**F58 [P3 / 文書] agent検証guideが現在のAI RPC対応を否定している**

guideはlist_ai_models/chat_ai/test_ai_provider/cancel_ai_requestがRPC非対応と記すが、現在dispatchにはAI処理が実装されている。エージェントが可能な無人検証を避ける原因になる。

根拠: [docs/ai/agent_verification_guide.md:61](/Volumes/FastSSD02/dev/floatAIDAW/docs/ai/agent_verification_guide.md:61), [apps/desktop/src-tauri/src/automation.rs:722](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/automation.rs:722)。

受け入れ条件: describe/METHODSとguideのsupported表を同期し、実RPCの最小手順を掲載。

### 設定・整合性

**F59 [P2 / 再現] audio設定が適用失敗前に永続化される**

set_app_settingsはsave_settings後にaudio_host.reconfigureする。前述SR probeでも適用失敗後settingsは要求SRのまま。project/backendの不整合とは別に、再起動設定まで失敗要求を持ち越す。

根拠: [apps/desktop/src-tauri/src/automation.rs:631](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/automation.rs:631), [apps/desktop/src-tauri/src/commands.rs:655](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/commands.rs:655)。

受け入れ条件: 検証・適用・永続化をtransaction化するか、requested/applied状態と失敗rollbackを明確にする。

### 検証終了処理

**F60 [P2 / 静的] layout gateのcleanupが正常shutdownを待たずkillする**

`floatctl shutdown`の返答直後にdiscoveryがあればPIDへkillする。headless本体は最大50ms間隔でshutdown要求を確認するため、正常終了処理と競合する。今回layout gateは合格したがdiscovery/session markerが残りPIDは消滅していた。kill raceはソースで確認、今回の全残存物の原因がそれだけとは断定しない。

根拠: [scripts/ui_layout_check.sh:47](/Volumes/FastSSD02/dev/floatAIDAW/scripts/ui_layout_check.sh:47)、[apps/desktop/src-tauri/src/headless.rs:78](/Volumes/FastSSD02/dev/floatAIDAW/apps/desktop/src-tauri/src/headless.rs:78)。

受け入れ条件: shutdown後に期限付きでprocess/discovery消失を待ち、期限超過だけ強制終了する。複数回のgate実行で正常終了markerと自分の残留processがないことを検証。

## 計画と現在状態の読み替え

|領域|現在の判定|
|---|---|
|CommandBus、Batch、提案採用、Undo、persist基本経路|実装あり、関連既存テスト成功。ただしSR/preferenceが通常transactionから外れる。|
|automation UI、piano-roll編集、loop playback、note chase、bus多段/pre-post send|実装あり。7月gap分析の「ない」を現在の未実装と数えない。|
|gain/pan automation、CC/PB編集、crossfade、meter map、GR/LUFS UI、D&D|実装あり。録音controller・小節grid・測定範囲の縦断整合は未完。|
|effect tail保持、param preview single-flight、meter IPC重複防止、effect layout|0086/0087で実装された改善。旧不具合を未修正として再列挙しない。automation/stateを伴う構造再生成でtailが失われる既知tradeoffは0087を参照。|
|Ollama/LM Studio/Gemini provider、外部MCP ProposeOnly|接続・提案経路あり。Keychain永続保存と実モデル品質を別途閉じる必要あり。|
|訓練→ONNX→worker|smoke経路あり。実Rust JSON教師値contractが壊れているため、実軌跡による自己改善まで成立と評価しない。|
|Loop recording/comping、Group/VCA、sidechain、実audio ML|計画残。Core/UIの基礎実装成功をこれらの機能完了へ一般化しない。|

## 再現証跡と引継ぎ

隔離先は `tmp/audit-20260907/`（gitignore対象）。本報告は証跡が消えても判断できるよう結果・条件を転記した。恒久回帰テストへの移植は未実施であり、修正担当のタスクに含める。

- `probe.rs` / `probe.log`: 当workspaceの既存crateへリンクした小さなRustプログラム。二重SessionGuard、旧sequence10/11→新sequence1のautosave、GCの使い捨てsentinel、manifest破損、MIDI controller消失、Rust Command serializeを実行。
- `training-probe.log`: Rust生成SetClipGain(-6)がtraining/refineの両loaderで[0,0,0,0,0]になる結果。
- `keyring-probe.rs` / `keyring-probe.log`: 非秘密ダミー値による同Entry/read成功、新Entry/read=NoEntry。`cargo tree -e features -i keyring`でOS backend未有効を確認。
- `reconfigure-probe.py` / `reconfigure-probe.json`: 独立project/configでfloatctl launch→import_media_new_track→wait_revision→state→get_app_settings→set_app_settings(apply_audio=true)→state→shutdown。48kHz素材あり、revision1→2、project44.1kHz/backend48kHz、reconfigureエラーを確認。
- `ci-job.log`: Linux失敗の測定値とassert行。`actions.json`に対象commit/run状態。
- `accept/capture.wav`、`accept/capture.json`、`accept/analyze.json`: floatctl capture→float-audio-lab analyzeによる今回のRT出力証跡。
- `layout/layout-mixer.png`、`layout/layout-device.png`、`layout/layout-device-scrolled.png`: 実Chromium描画。汎用layout gate対象範囲のみ。

新規probeのビルドではtarget内に異なるrustcで作ったrlibが共存しており、初回rustcリンクが互換性エラーになった。互換rlibを選択して実行した結果だけを採用した。既存テストの成功や現在buildの証拠を、他worktreeのバイナリで代替していない。

調査の次段階は、上の指摘をデータ保持、AI実データcontract、録音/計測、UI timebase、platform gateの小さなPRへ分割し、各項目の受け入れ条件を先に失敗テストへすること。単に機能件数やテスト総数を増やすだけでは、今回見つかった層間不整合は閉じない。

終了後点検: 今回起動したheadless processが残っていないことを確認した。layout/reconfigureの2個の一時projectにはdiscoveryが残存し、記載PIDは生存していなかった。layout成功をclean shutdown成功の証拠にはしない。通常acceptanceではdiscovery除去まで成功。残存metadataは今回の使い捨てprojectに限定して片付けた。layout側にはF60のcleanup raceがある。reconfigure probe側の残存原因は未切分けであり、独立した再現済み不具合には数えていない。
