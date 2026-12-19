# ADR-0119: 切断後の解析結果と書き出しartifactの由来を回収する

- 日付: 2026-10-23
- 状態: 採用。Draft PR #50で検証中。配布完了を意味しない。
- 関連: [ADR-0118](0118-partner-observation-provenance-and-long-running-tools.md)

## 背景

MCPの同一接続内でprogress通知と最終応答を返しても、接続が切れると呼出し側は結果を受け取れない。再実行は二重renderにつながり、現在revisionの測定とも限らない。また、WAVの存在や最新export statusだけでは、どのproject snapshotから作った音声か判定できない。

## 決定

### project単位の解析ジョブ

`start_analysis_job`は受理したjob UUIDを返し、`get_analysis_job_status`で結果を回収する。ワーカーは既存`analyze_project`を使う。結果の`revision`・実際の`range`・`project_end_sample`・`truncated`・`fidelity`を保持し、開始時点や現在のrevisionを測定元と偽らない。長すぎる要求が共通解析上限で切られる場合も、正当な結果として保存する。

保存先はproject内の`.floatdaw-analysis-jobs/`。canonical pathと実際のProjectIdで分離する。ProjectIdを取得できなければ未バインドとして開始を拒否し、nil IDを作らない。保存先がないAPIは`process_only`と明示する。

project単位のOS排他leaseを保持する。別の生存runtimeは保存済み状態を再読込してpollできるが、新規開始は拒否する。owner leaseを取得できた場合だけ、残ったPending/RunningをInterruptedにする。切断後もワーカーがstore参照を保持する。記録数、active数、各記録と走査量を制限し、退避削除の失敗や永続化障害を成功にしない。atomic file置換と必要な同期は非RTで実行し、Windowsでdirectoryを通常Fileとして開かない。

最大32件に達したら、終了済み記録のうち挿入連番が最小のものを削除する。同じ連番はUUID順で決め、Pending/Runningは削除しない。連番は記録に保存し、再起動後も引き継ぐ。連番を持たない旧記録は0として読み、新しい記録より先にUUID順で削除する。旧記録の実際の作成順は復元しない。

ACPの閉じた公開一覧にも`start_analysis_job`と`get_analysis_job_status`を含め、既存の読み取り権限で実行する。活動表示はCompletedの`result`から測定条件を取得し、回収した記録の出典を保持する。未完了のjobを測定済みとして表示しない。開始応答はCompletedでも結果を含まないため、jobの受理として表示する。Pending/Runningは処理中、Failed/Interruptedは失敗・中断として表示し、状態取得でCompletedの測定結果が返った場合だけ測定済みとする。

保存された記録は暗号学的な測定証明ではない。schemaとProjectId、状態・範囲・結果の整合性を検査し、再読込結果を`recovered=true`、`result_source=persisted_record`、`result_verification=not_reverified`と示す。コピー・編集可能なローカル記録を新しい測定や現在状態の検証済みと扱わない。

`.floatproj`の同一pack再起動は既存の安定したworking directoryを使う。別環境へ持ち出す場合は、解析完了後の記録を含めてprojectを保存・packする必要がある。新しいpackへの置換やworking copyの破棄を超える無期限保存サービスは作らない。

### exportごとのimmutable manifest

実際にrenderするService snapshotからProjectId、revision、project/output sample rate、要求bit depth、sample範囲とtail、fidelityに関するwarning/readinessを記録する。engine job UUIDとadapterのrequest_idは別の識別子であり、混同しない。

音声を出力先と同じfilesystemのjob専用stageへrenderし、閉じたstage bytesのBLAKE3とbyte lengthを計算してから公開する。置換された最終パスをこのjobのrenderとしてhashしない。manifestは音声の隣ではなくアプリデータフォルダ配下の`exports/<job_id>.float-export.json`（未指定時はOS一時フォルダ配下の`float-daw-exports/<job_id>.float-export.json`）へno-clobberで保存し、直近200件だけ保持する。同じ出力先へ再exportしてもmanifestは上書きしないが、古いmanifestの音声パスは置換され得る。

公開失敗時は以前の音声をrollbackする。rollback自体に失敗した場合は明示的に失敗を返し、唯一のbackupを含むrecovery directoryを保持する。別writerの置換ファイルを削除しない。writerとreaderに共通の上限を適用し、最大256出力・1 MiB manifestを超える場合は公開前に拒否する。

manifestの公開後はUnixで親directoryを同期し、Windowsではdirectoryを通常Fileとして開かない。音声とmanifest自身のファイル同期、no-clobber公開、失敗時のrollbackは維持する。

回収時のproject_mixは、設定したoutput_pathと一致するtrack IDなしの1ファイルに限る。stem exportのwriterはAudio/Midi/Busの対象trackが0件なら、jobの受理前に同期エラーを返す。track_stemsは1ファイル以上とし、各ファイルに異なるtrack IDと異なる絶対パスを要求する。どちらも0 byteの出力を拒否し、同じ出力directory、実ファイル、byte length、BLAKE3の検査を通す。

`get_export_status`は任意のrequest_idで古い応答を拒否できる。terminal callbackより前にexport_activeを解除し、古いworkerが次のjobのflagを消さない。再起動後は明示した一件のmanifestを`get_export_artifact`で回収し、ProjectId、schema、path、file count、byte length、BLAKE3を検証する。結果はsaved bytesの一致であり、音質や現在revisionの合格ではない。artifactの絶対パスは明示APIへ限定し、一般progress broadcastから除く。

## 制約

解析ジョブはproject_mixであり、isolated track/clipの測定を代用しない。vendor AUの認識、音色復元、実際の聴取の検証は別gateである。manifestが残っていても音声が移動・置換・改変された場合は回収を拒否する。開始受理、ファイル存在、保存済み記録の読出し、hash一致を、楽曲の品質の証明へ読み替えない。
