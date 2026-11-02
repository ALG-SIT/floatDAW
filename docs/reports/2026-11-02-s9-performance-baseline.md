# S9 検証結果と優先度

## P1候補: AI制作操作が不完全な保存を成功扱いする
`apps/desktop/src-tauri/src/agent_music_operations/mod.rs:341` は `save_project_result().is_ok()` だけで `outcome: committed` を返す。`EngineSaveResult` はプラグイン状態の incomplete/deferred を別途返すため、不完全な保存を正常完了と区別できない。実プロジェクトでは `save_project` が revision 103 を返した一方、直後の `query_state` は `plugin_state_capture_incomplete=true`、`has_unsaved_changes=true`（2回）。未利用プラグイン8、利用可能11。AI制作操作自体を通した再現は未実施で、コードから到達可能性を確認した候補。保存結果の不完全・延期を操作結果に伝え、回帰テストを追加する必要がある。通常UIには不完全状態を示す表示がある。

## P1候補: NullBackendで受け入れ録音の長さ不足
`scripts/agent_accept.sh --bin-dir target/release ...` は2回とも失敗し、1秒のcaptureは35328、32000 frames（必要40000以上）。最初はdegrade matrixと並走、2回目は並走なし。ただし同一ホスト上の他ワークツリーの負荷を排除できない。peakやdroppedの生値は `accept*/capture.json` に記録。原因未特定、実デバイスでは未確認。閾値を緩和せず、CPU負荷とcallback timingを隔離して再測定する。

## P2: 直後の再起動でsession lockが解放前
referenceのshutdown応答直後の再起動は `acquire session lock ... operation would block` で失敗。8秒待つと再起動できた。shutdownは非同期応答であり、現時点では仕様か不具合か未判定。ログは `reference.log`。

## 負荷実測（baseline、release、NullBackend、48 kHz / 256 frames）
`measure_host_load.py`、合成MIDIと内蔵音源、5秒、各3回。別ビルドやreference起動が並走したため性能比較用の安定した基準ではない。xrunは測定区間の差分、dropはcapture結果。

| tracks | CPU平均 %（3回） | RSS最大 KiB（3回） | xrun差分 | dropped |
|---|---|---|---|---|
| 8 | 6.8 / 7.8 / 8.2 | 61072 / 60592 / 59216 | 0 / 0 / 13 | 0 / 0 / 0 |
| 32 | 30.8 / 29.7 / 30.4 | 109632 / 104064 / 96336 | 43 / 1 / 0 | 0 / 0 / 0 |

原本APFS clone（2.1 GB、17 tracks）open: 8.48 / 4.53 / 30.92秒、save: 0.27 / 0.55 / 0.60秒。プラグイン状態取得不完全のため完全保存の時間ではない。開始時 history.jsonl 138343 bytes、project.json 1720850 bytes。明示的な編集による増加量は未測定。

## ゲートと残り
- release build PASS、frontend build PASS、Vitest 109 files / 1188 tests PASS。
- `plugin_degrade_matrix.sh` 15条件 PASS。
- `agent_accept.sh` FAIL 2回。上記参照。
- `verify_installed_headless.py` はrelease binariesに配布版のLAMEリソースがないため検査開始前に停止。インストール版の結果ではない。
- 実プラグインの正常復元、first-audio latency、64 tracks、音声付き合成プロジェクト、操作別遅延、autosave増幅、WAV/FLAC/MP3書き出しと実時間比、機器使用時のxrun、修正前後比較は未実施。

## Round 2 追補（未完了）

- P1 / S9: 音楽制作APIは保存が `Ok` でもプラグインcaptureが不完全・延期なら `committed_save_failed` を返すよう修正。編集は既に確定しているため再実行ではなく停止後の保存再試行を案内し、失敗instance IDを返す。実runtimeで存在しないVST3を挿入し、`set_track_mix` による再現を確認。RED: 従来 `committed`、GREEN: 1 test PASS。音色preset API等の別経路は未修正。ADR-0095上、失敗instanceは最後のblobを保持し、最新vendor変更は保存保証されない。reference cloneの個別失敗instanceおよびreloadの実測は未実施で、データ保全を保証できない。
- P1 / S9: `agent_accept.sh` は `capture --seconds 1` でwall clock sleep後に停止する。追加試行はload average 26.65で38656 frames、drop 0、FAIL。NullBackendの実時間追従不能を示唆するが、低負荷比較およびmain比較は未実施のため原因確定不可。閾値は変更しない。
- P1 / S9: 64 MIDI tracks、内蔵音源、release、NullBackend、48 kHz/256、5秒、3回。開始時load 28.50 / 30.37 / 34.62、CPU中央値 66.1 / 18.7 / 56.1%、RSS最大 164656 / 179904 / 179984 KiB、xrun差 11 / 151 / 207、capture drop 0、frames 247296 / 71936 / 166144。いずれもtiming gate FAIL、capture signal gate PASS。並列負荷が大きく安定基準とは見なせない。各report.jsonとruntime.logは `_fixtures/logs/s9-verify-perf/load-64-{1,2,3}/`。
- 検証: `cargo fmt --all -- --check` PASS、個別回帰1件 PASS、`cargo clippy -p float-desktop --all-targets -- -D warnings` PASS。runtime 2件一括は長いTMPDIRのUnix socket長制限で2件FAIL、別の回では個別テストPASS。解消再実行未完。Round 1 frontend 109 files / 1188 PASS、build PASS（今回のRust差分前）。
- 未実施: 低負荷/main比較、実referenceの失敗instance・再起動確認、WAV/FLAC/MP3各3回、編集遅延・autosave/history増幅、測定に基づく高速化とbefore/after。担当S9、継続必要。
