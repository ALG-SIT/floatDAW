# ADR-0098: オフライン描画前に未準備の外部プロセッサーを準備する

- Status: Accepted
- Date: 2026-10-03
- Amends: ADR-0094のoffline インスタンス pool/reset契約

## 背景

offline poolはsandboxのhealthを確認すると、wall timeより速く描画を始めていた。READY/heartbeatはhostの応答性を示すが、vendorのpreset/sample読み込み完了は示さない。保存済みMassive X Bassy Circuitは初回192000-frame プレビューが無音だったが、offline インスタンスを保持した後の描画は-17.96 LUFSだった。またVST3 resetのたびにcomponentをdeactivate/activateするとvendor資源が解放される可能性があるため、通常のprocessing履歴resetと分ける必要がある。

## 決定

直列化されたoffline poolを維持する。新しい外部プロセッサーごとに初回描画前、プロジェクト サンプル レートの無音入力 busをoffline ワーカーへ送り、最大5秒のwall-time準備時間を設ける。待機中プロセッサー間でこの予算を共有し、プロジェクト MIDI、automation、トランスポート、audio コールバックを動かさない。child main loopはmessage処理を続ける。既存のblock単位sandbox waitとhealth 期限も維持する。health wait中と準備block間の最大10ms刻みでexport cancellationを確認する。実行中blockは既存期限を使い、未完了準備を完了扱いにしない。

準備済み識別子は保持中のArc 識別情報で管理する。インスタンス ID単独や再利用され得るraw addressを使わない。同一プロセッサーは後続レンダリング、arrangement edit、stem出力でも保持する。状態・パラメーター・configuration変更でcompilerが新プロセッサーを作れば新たな準備時間を設ける。準備前にgraph-local stagingを作り直し、準備出力が選択範囲をずらさないようレンダリング履歴をresetする。

VST3通常resetはcomponent activation/stateを維持して`setProcessing(false/true)`を呼ぶ。activationを要する実際の`restartComponent`要求は従来のfull restart パスを使う。All-notes-offはsandbox resetに残す。内蔵プロセッサー reset、グラフ processing、golden audioは変更しない。

共通のvendor load-complete信号はない。無音出力、animated restart flag、状態 size安定だけで準備完了と判定しない。予算後も有効な外部プロセッサー（保持済みを含む）ごとに、プレビューのfidelity警告へ`plugin_load_readiness_unverified:<instance UUID>`を含める。書き出しでは同じ情報を`ExportProgress.readiness_notes`へ含め、出力の劣化警告と分けて表示する。読み込み状態を確認できないという情報は維持するが、それだけで成功した書き出しを毎回劣化扱いにしない。実際のバイパスなど音声の劣化を示す警告は`ExportProgress.warnings`と`degraded`に残し、プラグインが利用不可、起動失敗、状態読み込み失敗、または描画中に失敗した場合は従来どおり書き出しを止める。responsiveでも5秒を超えるloaderは無音を出し得るため、readiness noteを準備検出や回避成功として扱わない。応答しないhostは明示的に失敗させ、vendor固有のheuristicは導入しない。

### 読み込み中の子プロセスを待つ（2026-10-12）

5秒の準備時間を下限として残し、その後も子プロセスのファイル読み込みとCPU使用が続く間は待つ。実機では、Kontakt 8が状態の復元後に0.5秒あたり4〜9MBのサンプルを約13秒読み続け、5秒で描画を始めると描画が失敗した。

- **取得する値**: macOSは`proc_pid_rusage`のディスク読み込みバイト数とCPU時間（Mach時間の単位を換算する）、Linuxは`/proc/<pid>/io`の`rchar`と`/proc/<pid>/stat`のCPU時間、Windowsは`GetProcessIoCounters`の読み込みバイト数と`GetProcessTimes`のCPU時間である。
- **判定**: 0.25秒ごとに測り、どれかの子プロセスが毎秒1MiB以上読むか、1コアの50%以上を使っていれば読み込み中とみなす。全員が1.5秒続けて下回ったら描画を始める。静止時の子プロセスは1コアの3〜8%だった。
- **上限**: 読み込みが止まらない場合に備えて、待機全体を120秒で打ち切る。取り消しは従来どおり10ms刻みで確かめる。
- **値が取れない場合**: 子プロセスのない試験用チェーンや他のOSでは、従来どおり5秒だけ待つ。

この判定は読み込みの完了を証明しないので、`plugin_load_readiness_unverified`のfidelity情報は残す。書き出しではreadiness noteとして確認できる。Massive Xのように、読み込みスレッドが待機状態になった後もオフライン描画が無音のままの音源には効かない。

### 起動できないプラグインがある書き出しを止める（2026-10-12）

書き出し用のグラフで、有効なプラグインが「利用不可」「起動失敗」「状態の読み込み失敗」になった場合、またはhealthが`Crashed`・`Unavailable`の場合は、ファイルを書き始める前に書き出しを止める。そのまま書き出すと、そのトラックは再生と違う音（別の代わりの音か無音）になるためである。出力に届かないトラックと、オフにしたプラグインは対象にしない。届くかどうかはグラフと同じ規則で決める。ミュートしたトラックはBus・Masterを含めて届かない。他のトラックのソロで消音されるAudio/MIDIトラックも届かない。ただし、有効なプリフェーダーのセンドかプラグインのバスのルートを持つトラックは、ミュートやソロより前で信号を取り出すので届く。Audio/MIDIのステムは各トラックのソロに従う。Busのステムは選択したBusまでの有効なセンドとプラグイン入出力の経路、およびMaster処理に絞る。対象外のプラグインは準備の待機、reset、描画途中の失敗でもそのステムを止めない。

トラック別ステムでは、安定化と遅延の再確認が終わった専用グラフで、最初の描画前に一度だけ処理対象を選ぶ。ポストフェーダーのセンドやグループへの出力があっても、ソロ、ミュート、バスの選択を反映した経路のどれからも対象に届かないAudio/MIDIトラックは、音源生成とブロック処理を省く。たとえば同じグループのメンバーをソロにしたときは他のメンバーを省けるが、グループバス自体のステムでは入力になるメンバーを残す。プリフェーダーのセンドとプラグインの入出力経路は、ソロで直接出力が止まっても信号が通り得るため、送り元と送り先をどちらも残す。

省いたトラックの送信用バッファは初期値の無音のまま使う。前の音が残るため、描画済みのグラフでは選別しない。出力に届かない音源も遅延補正の基準になり得るため、子の起動とグラフの構築は全体で行い、加算順と先頭を切り取る位置は変えない。通常のミックスや試聴には適用しない。

- **エラー**: `EngineServiceError::ExportPluginsUnavailable`。文面は`export_plugins_unavailable: "トラック名" [インスタンスのUUID], ...`で、パスを含まない。
- **画面**: インスタンスからトラック名とプラグイン名を引き、止めた理由と対処（プラグインの再スキャン、差し替え、オフ）を表示する。
- **Agent**: `get_export_status`は、この種類のエラーだけ文面と対処をそのまま返す。ほかの書き出しのエラーはパスを含み得るので、従来どおり伏せる。

オフライン描画の途中でプラグインが落ちた場合は、従来どおり`OfflinePluginProcessingFailed`で止め、書きかけのファイルを消す。ステムは出力先と同じファイルシステムの一時フォルダに描画し、全ステムが成功してから出力先へ移す。公開前にハードリンクの対応を調べ、非対応なら既存出力を動かさず停止する。途中の失敗や取消では既存の出力を保ち、出力先への移動が失敗した場合も移動済みのファイルを元に戻す。

### オフライン用AU音源の復元順序（2026-12-24）

AU音源の中には、起動応答の数百ミリ秒後に保存状態を渡すと、復元成功を返しても初期音色のまま鳴るものがある（#210）。実機ではリセット前の読み戻しですでに初期音色で、準備時間を過ぎても変わらなかった。

オフライン描画用にAUのMusicDeviceを新規に起動するときは、起動を担当するワーカーが先に保存状態を読む。起動応答を受けたら他の子プロセスの起動を待たずに一度だけ復元する。復元を拒まれた場合は従来どおり`plugin_state_load_failed`として扱う。起動の並列数と描画前の待機条件は変えない。音源が実際に選んだ音色を共通のAPIで確認できないため、`plugin_load_readiness_unverified`も残す。

## 理由と制約

background poolはRT起動と競合し、edit/save状態のversion 検査条件とcancellationが別途必要になるうえ、準備を証明しないため延期する。無音検知による再試行は正当な無音音源を誤判定し、note/automationを繰り返すため行わない。5秒は一般的な上限付き待機であり任意libraryの保証ではない。費用は新規外部インスタンスに限る。テストと実機結果ではcold初回とwarm再試行を区別する。

CommandBus、永続スキーマ、RPC method、依存、RT コールバックは変更しない。VST3 reset変更の適用にはparentとchild双方の再buildが必要である。

## 検証

Engine テストは復元後にwall time経過で利用可能になるプロセッサーを模擬し、cold時の無音と初回音声、保持出力/identity、予算警告、cancellationを確認する。SDK AGain 状態 roundtripで複数resetを検証する。既存`golden_render_0082` gateで内蔵音声の決定性を確認する。実機cold preview/exportの測定と未解決点は内部の検証で確認した。
