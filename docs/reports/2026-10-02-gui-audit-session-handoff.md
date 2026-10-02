# GUI監査の引き継ぎ（2026年10月2日）

保存・Undo、停止後の音残り、プラグインの開閉、プロジェクト切り替えの競合を修正し、ローカルの品質ゲートを完了した。実GUIで確認した範囲と、ベンダー画面や保存確認の未確認項目は分けて扱う。

ユーザーは作業の継続に加え、push・PR作成を明示的に指示した。また、レポートをjapanese-tech-writingに沿って修正するよう指示した。以前の「停止する」「公開は未承認」という記録は、現在の指示ではない。

## 現在の作業対象

| 対象 | 場所・状態 |
| --- | --- |
| ブランチ | `codex/gui-plugin-performance-ux` |
| 主報告 | [GUI制作監査](2026-10-02-gui-production-audit.md) |
| 前日報告 | [10月1日の監査](2026-10-01-gui-plugin-performance-ux.md) |
| 設計 | [ADR-0094](../adr/0094-plugin-production-lifecycle.md)、[ADR-0095](../adr/0095-plugin-state-capture-and-undo.md) |
| 証拠 | `tmp/gui-audit-20261002/`。画像、JSON、ログ、WAVはコミットしない |
| 検証用プロジェクト | 同ディレクトリの`loaded.floatproj`。元の制作プロジェクトは変更しない |
| 設定 | 同ディレクトリの`config/` |

再開時は必ずGitの実状態を確認する。コミット・push・PR・Actionsの最新状態は、GitとGitHubを正とする。

## 最終ビルドと終了状態

最終のfull production buildはv40で、ソースのSHA-256は次の値である。4バイナリのハッシュは`source-fingerprint-v40.json`に記録した。v番号は検証試行の識別子で、製品のバージョン番号ではない。

```text
63c26681f90241545a28f63c73bb7a8f23f1cfdd444f34b4416eddf2dae51fee
```

v42は同じ成果物を鮮度検証して、新しいgenerationへ梱包した。GUIからBPMを128へ戻して保存し、revision 323、20トラック、124クリップ、22外部プラグイン、Saved、取得延期・未完了なしを確認した。正規shutdown後に本体・helperの退出、automation discoveryの消失、ランチャーのexit 0を確認した。

ランチャーは起動ごとのgenerationを使う。古い固定bundleやmtimeだけを鮮度の根拠にしない。閉じたCUA app bindingを再利用すると、引数なしのStartup Hubを起動する場合がある。shutdownの応答後もsession lockの解放が遅れた試行があるため、再起動前に実退出を確認する。

## 完了した確認

| 項目 | 最終結果 |
| --- | --- |
| Rust | fmt、workspace strict Clippy、workspace test 945件成功・13件ignored |
| フロントエンド | npm ci・build成功、Vitest 516件・Node 9件成功 |
| Chromium | 同じ最終UIソースで操作テスト45件成功 |
| headless受け入れ | 最終releaseのagent_accept成功、plugin degrade 15組合せ成功 |
| 保存・Undo | 音量変更後の保存、GUI Undo・Redo、Undo後の保存とRedo保持を確認 |
| 再生停止 | Stringsの80秒位置からGUI SpaceでPlay・Stop。出力末尾3秒のpeak・RMSは0 |
| 再生中の削除 | 検証用Stringsの11クリップ削除後に音が停止。GUI Undoで124クリップへ復元 |
| 故障復旧 | Vital子プロセスだけを停止。本体が継続し、警告からGUI Retry、保存・再読込で22台復旧 |
| Timeline | 固定ルーラー、目盛りとmarkerの分離、seek、marker右クリックを実GUIで確認 |
| 汎用パラメーター | Nextで1→2ページ、Voice検索9/2983件、effect切り替えで検索・ページ初期化 |
| 内蔵音源制作 | GUIから新規作成、C4描画、Pad、Transpose、Undo、Play・Stop、保存・再読込 |

CoreAudioの約75秒計測では、project 48 kHz、device 96 kHz、実callback 1,024フレームだった。query_stateのp50は15.60 ms、p99は17.23 ms、最大は18.30 msで、xrun・プラグインunderrunの増分は0、出力のdropped・非有限値も0だった。callback p99は呼出し間隔で、処理時間ではない。単一条件の結果を全機器・全bufferの保証へ広げない。

停止中の自動保存では、revisionと履歴を変えずに15インスタンスの状態参照が更新された。通常の保存より復旧データが新しい場合、同じrevisionのUnsaved表示は正当である。revisionだけを見てSavedへ変更しない。

## 残る確認と進め方

### 保存確認の3択

プロジェクト切り替えの入口、編集受付の停止、Unsaved Changesの実表示までは確認した。Save・Don't Save・Cancelの実操作は未確認である。単体テストのCancel成功を、実ダイアログの成功として記載しない。

保存確認はUserNotificationCenterのwindow 433に表示された。CUAはこのsystem appを安全上の理由で操作できなかった。別の入力技術で制限を迂回しない。Floatのセッションは終了済みだが、確認windowが残っており、手動Cancelで閉じる必要がある。証拠は`native-v40-warm-system-alert.png`にある。

### ベンダー画面と実機条件

Vital画面のopen・closeとSaveは確認したが、Accessory helperの操作面をCUAから取得できなかった。ノブ、プリセット、resizeの実操作は未確認である。metadataの既定値とCoreのoverrideを、SDKの現在値の独立証明として扱わない。

実デバイス録音、実MIDI入力、loop操作、クラッシュ後のGUI復旧、他VST3の非表示メモリー負荷も残る。ユーザーのクラッシュ報告に対応する本体の原因は未特定であり、修正したscanner・Vital・Viteの問題と一括りにしない。

### 独立レビュー

Gemini、Muse、Lunaと、途中版のClaude Opus・Sonnetレビューを実施した。最終追加のOpus・Sonnet CLIはsession limitで実行できなかった。レビューを再実行する場合は、`opus-v36-static-prompt.txt`の対象ソースと条件を最新に直す。

Workerの再利用を前提にしない。委譲する場合はWorkerであること、PKBを直接編集しないこと、残すべき知識をKnowledge Deltaで返すことを明示する。GUIの入力、再起動、ビルドを複数の担当で同時に行わない。

## GitHubへの反映

ソース・回帰テスト・ADR・開発レポートをレビュー可能な単位でコミットし、既存ブランチをpushしてmain向けPRを作成する。生成物と制作データは含めない。未確認の実機項目をPRに明記し、Actionsの結果を確認する。CIの失敗はログから原因を調べ、修正後に対応する品質ゲートを再実行する。
