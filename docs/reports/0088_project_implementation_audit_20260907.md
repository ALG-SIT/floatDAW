# Float DAW 計画・実装横断監査（2026-09-07）

> [!IMPORTANT]
> 監査対象は 2026-09-07 時点の `main`（`61cfa2504168601595da0181910d4487ab5ebb14`）。指摘と検証結果はこのコミットを基準とする。是正後の内容は [`0088_remediation_20260907.md`](0088_remediation_20260907.md) を参照する。

**結論: 基盤と多くの機能は実装されているが、保存と SR 変更の原子性、実データの訓練、Keychain、MIDI 録音、計測、OS 対応に重大な穴がある。対象コミットは「毎日使う制作環境として受け入れ完了」とは判定できない。**

指摘は 60 件である。優先度の内訳は P1 が 20 件、P2 が 39 件、P3 が 1 件。証拠種別の内訳は、CI 確認 1 件、再現 10 件、文書 3 件、計画残 6 件、静的 40 件である。

これは 60 件の独立して再現されたバグという意味ではない。実証済みの不具合、静的に確認した欠陥や条件付きのリスク、計画上の残件、文書の負債を区別して記す。件数を増やすため、同じ可変拍子の UI 欠落を画面ごとに重複計上してはいない。GC の各項目は異なる安全条件なので個別に記したが、修正は一体として扱う。

- P1: データ保持、原子性、主要機能、信頼境界、リリース判断に関わる項目。先に止めて確認する。
- P2: 明確な機能欠落、条件付きの故障、品質 gate、保守に関わる項目。
- P3: 手順の修正。

P1 は、無条件に悪用されうる緊急の脆弱性や、全ユーザーに即時に起きる不具合を意味しない。

## 調査方法と制約

v3 → v3.1 → v3.2 → v3.3、Phase 4/5/6/6.5 の計画、ADR と報告、Core、engine、persist、tools、media、plugin の境界、desktop の React と Tauri、training、CI を照合した。主に監査対象コミットのソースを根拠にし、旧版の gap 分析は再判定した。

全コードを形式検証したわけではなく、不具合がこれで尽きることは保証しない。次の項目は未実施である。実機の audio と MIDI、市販 plugin、Windows の build、Gemini の実アカウント、native WKWebView の E2E。クラウドへ音声やプロジェクトは送信していない。大量のメモリ確保や実ファイルの削除を伴う破壊的な負荷試験は行わず、GC の削除 probe は使い捨ての sentinel に限定した。

## 検証結果

| チェック | 結果・範囲 |
|---|---|
| `cargo test --workspace` | 445 passed / 0 failed / 7 ignored。ignored のテストは前提を満たさないため実行しない。 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo fmt --all -- --check` | 成功 |
| `npm test` | 30 files / 203 passed |
| `npm run build` | 成功。既存の lock と依存を使用した。npm ci による再インストールはしていない。 |
| `training_venv/bin/python -m pytest training` | 2 passed（実行環境の Python は 3.13.5 で、CI の指定 3.12 とは異なる） |
| `cargo +nightly miri test -p float-engine --test basedrop_adoption_gate shared_cell_miri_smoke -- --exact` | 1 passed |
| `cargo build -p float-desktop -p float-tools --bins` | 成功。以下のヘッドレス検証用に、このワークスペースで再ビルドした。 |
| `scripts/agent_accept.sh --work "$PWD/tmp/audit-20260907/accept" --keep` | 成功: 48 kHz stereo / peak=0.5 / rms=0.35354897 / frames=48,384 / dropped_samples=0 / non_finite=0 / discontinuities=0 |
| `scripts/plugin_degrade_matrix.sh --work "$PWD/tmp/audit-20260907/degrade" --keep` | 15 組み合わせ成功 |
| `scripts/ui_layout_check.sh --work "$PWD/tmp/audit-20260907/layout" --keep` | 実際の React と Chromium で、指定領域の overflow 違反は 0 件。PNG も確認した。全面的な UI の受け入れや、全 interaction の試験の代わりにはしない。 |
| 対象コミット `61cfa25` の GitHub Actions | **failure**。Linux のコールバック継続性テストで xruns=2、期待値 0。Miri と agent-acceptance の job は success。 |

対象コミット `61cfa25` の Actions 実行結果は [こちら](https://github.com/maluyuu/floatAIDAW/actions/runs/33968864821)、失敗した test job は [こちら](https://github.com/maluyuu/floatAIDAW/actions/runs/33968864821/job/101313694412) を参照する。`gh run view --log-failed` では本文を取得できなかったため、job logs API から失敗箇所を取得した。この失敗は単なる flaky として解決済みとは扱わない。

## 最優先で対処する順番

1. session の排他制御、autosave の世代、SR 失敗時の rollback を修正し、制作データを守る。
2. Keychain の backend と、Rust から Python の実データの contract を修正する。対象コミットでの成功表示は、実際の機能の成功を保証しない。
3. MIDI controller の録音、export の終端と degrade、true peak の観測を閉じ、表示・保存・実音を一致させる。
4. GC は fail-closed にし、path の境界、全ライブ参照、commit 世代の確認を一体で修正してから運用を広げる。
5. Linux の CI 失敗を原因特定し、Windows と macOS、Python の gate を追加する。Phase 7 と 8 の機能追加の前に、完了の定義を更新する。

## 全指摘

### 保存・復旧

**F01 [P1 / 再現] 同一プロジェクトを二重に開ける**

`SessionGuard::acquire` は既存の lock の PID、生存、所有権を確認せずに上書きする。2 個目の acquire が成功し、先に開いた guard を close すると、後の guard が生きていても Clean になることを再現した。複数プロセスによる project.json、manifest、history の競合保存を防げない。

根拠: [crates/float-persist/src/session.rs:48](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/session.rs#L48)。

受け入れ条件: 別プロセスでの二重オープンを拒否し、所有者だけが lock を解放すること。クラッシュした所有者からの回復も検査すること。

**F02 [P1 / 再現] 再起動後の最新 autosave が即座に prune される**

autosave の sequence は起動ごとに 0 へ戻り、ファイル名の sequence の順で新旧を判定する。旧 sequence 10 / 11、revision 10 / 11 を残し、再起動に相当する sequence 1、revision 12 を書くと、最新のファイルが削除され、復旧候補は revision 11 になった。通常の 10 世代保持でも、旧世代が揃うと同じ構造で再現する。

根拠: [apps/desktop/src-tauri/src/lib.rs:928](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/lib.rs#L928)、[crates/float-persist/src/autosave.rs:46](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/autosave.rs#L46)。

受け入れ条件: 再起動をまたいで単調に増える世代 ID にし、直近の正常な書き込みが必ず最新の候補かつ保持対象になること。

**F03 [P1 / 再現] GC が manifest の破損時にも削除を続ける**

`live_references` は、manifest の読み込みと JSON のパースの失敗を無視して空集合にする。破損した manifest と ledger で `run_gc` を実行すると、対象ファイルが削除されることを確認した。GC の呼び出しは現在、主に公開ライブラリ API とテストから行われる。通常起動で自動的に発生することまでは確認していない。

根拠: [crates/float-persist/src/gc.rs:168](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/gc.rs#L168)。

受け入れ条件: 参照集合を確定できない場合、GC はエラーで停止し、ファイルを一切削除しないこと。

**F04 [P1 / 再現] GC の参照パスがプロジェクトの外へ出られる**

`ledger.reference` を `project_dir.join` し、そのまま `remove_file` している。隔離した使い捨ての sentinel で、`../sentinel` の削除を再現した。絶対パス、親ディレクトリ、中間の symlink の境界チェックがない。外部 MCP から直接 GC を呼べるとは主張しない。

根拠: [crates/float-persist/src/gc.rs:145](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/gc.rs#L145)。

受け入れ条件: 削除対象を、許可された asset の配下に限定すること。絶対パス、`..`、symlink による脱出を拒否すること。

**F05 [P2 / 再現] GC が「退役後の成功した save」を確認しない**

`GcEntry.retired_revision` を `run_gc` は使用しない。`retired_revision=999` で、その後の成功した save が存在しない状態でも、猶予期間だけで削除された。ファイル冒頭の設計契約と一致しない。

根拠: [crates/float-persist/src/gc.rs:121](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/gc.rs#L121)。

受け入れ条件: 現在の manifest の commit 世代が退役の条件を満たす場合だけ削除すること。

**F06 [P2 / 静的] GC が backup と Undo の参照を保護しない**

ライブ集合は、現在の manifest と autosave の media だけである。`project.json.bak` と、Undo の before / after の参照は収集されない。猶予の 7 日を超える長期セッションや、長く保持した backup の復旧可能性は保証できない。

根拠: [crates/float-persist/src/gc.rs:168](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/gc.rs#L168)。

受け入れ条件: backup、保持対象の履歴、進行中の save と draft に必要な参照を定義する。復元可能と表示する世代の asset を保護すること。

**F07 [P2 / 静的] plugin blob の GC 参照が実際の保存パスと一致しない**

`manifest.required_blobs` は hash だけを持つが、実際の blob は `blobs/plugin_state/<hash>` にある。GC は `project/<hash>` を削除対象にするため、正常に退役した blob を回収できず、`NotFound` を削除済みとして処理する。

根拠: [crates/float-persist/src/lib.rs:455](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/lib.rs#L455)、[crates/float-persist/src/gc.rs:145](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/gc.rs#L145)。

受け入れ条件: 実際の blob を作成、退役、GC し、実ファイルが正しく回収され、ledger との対応が保たれることを確認すること。

**F08 [P2 / 静的] autosave が参照する plugin state を GC が収集しない**

autosave の読み込み後は pool の `proxy_ref` だけを追加し、`effect.state_ref` は追加しない。現在は前項のパスの不整合のために blob の削除が妨げられているが、それだけを直すと、autosave 専用の blob を消してしまう潜在的な不具合が表面化する。

根拠: [crates/float-persist/src/gc.rs:184](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/gc.rs#L184)。

受け入れ条件: blob パスの修正と同時に、autosave の state blob が保持されるテストを追加すること。

**F09 [P1 / 静的] save と autosave がライブの plugin state を回収していない**

保存の経路は `bus.project()` の直列化であり、全 instance の `save_state` を呼ぶ経路がない。保存済みの `state_ref` を再利用することと、ネイティブ editor などで変わった現在の state を取得することは別である。v3 の「save 時に全 instance の state blob を保存する」を満たす統合の証拠がない。

根拠: [crates/float-engine/src/service.rs:1073](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/service.rs#L1073)、[crates/float-plugin/src/lib.rs:169](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-plugin/src/lib.rs#L169)。

受け入れ条件: パラメータ表だけでは表せない plugin state を、変更、保存、新規 process での reload の順に行い、同じ音と同じ state になることを確認すること。

### AI・権限・IPC

**F10 [P1 / 再現] Keychain への保存が mock に接続され、次の読み取りで消える**

`keyring="3"` に OS backend の feature 指定がない。`cargo tree` と、実際に解決された keyring 3.6.3 の cfg を確認した。macOS では mock が選ばれていた。同じ Entry で save と read は成功するが、同じ service と key で作り直した Entry は `NoEntry` になる。実装は毎回 Entry を作り直すため、session 以外の保存は、再起動を待たずに読めない。実際の API キーは使わず、ダミー値で確認した。

根拠: [apps/desktop/src-tauri/Cargo.toml:70](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/Cargo.toml#L70)、[apps/desktop/src-tauri/src/secrets.rs:95](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/secrets.rs#L95)。

受け入れ条件: OS ごとの backend を明示する。save、別の Entry、別 process での read、delete を検証すること。mock はテストでのみ使うこと。

**F11 [P2 / 静的] 認証情報の削除の失敗を成功として扱う**

session_only への切り替えと `delete_secret` で、Keychain 側の削除エラーを `let _` で捨てている。OS の backend を修正した後でも、OS 側の拒否や障害で永続的な認証情報が残ったときに、UI へは成功を返す。

根拠: [apps/desktop/src-tauri/src/secrets.rs:161](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/secrets.rs#L161)。

受け入れ条件: 削除の失敗を構造化して返すこと。障害を注入して、session のみへの移行の後に永続的な secret が残らないことを確認すること。

**F12 [P2 / 静的] 同一の AI request ID の再利用で、cancel の対象を失う**

`register` は、旧 token を cancel してから同じ ID に新しい token を入れる。一方、`unregister` は ID だけで remove する。旧 request の終了処理が後から届くと、新 request の登録まで消せる。通常の UI は UUID を使うため起きにくいが、公開 registry の競合条件が保護されていない。

根拠: [apps/desktop/src-tauri/src/ai_provider.rs:660](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/ai_provider.rs#L660)。

受け入れ条件: request ID と、世代または token の identity を一致させて確認してから unregister すること。旧 request が終了した後も、新 request を cancel できること。

**F13 [P1 / 静的] 匿名化した export に、生の Command の識別子と文字列が残る**

Hash と Drop は metadata には適用されるが、`MeasurementsPlusBatch` と `FullTrajectory` の `command_batch` は丸ごと clone される。Batch の中の track と clip の UUID、label、rename の名前、media 参照は匿名化されない。opt-in の gate はあるが、選択した匿名化の範囲の説明と出力が食い違う。

根拠: [crates/float-persist/src/export.rs:289](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-persist/src/export.rs#L289)、[crates/float-datafactory/src/dataset.rs:363](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-datafactory/src/dataset.rs#L363)。

受け入れ条件: 匿名化した export を再帰的に走査し、元の識別子、人名を含む label、path が残らないことを確認すること。必要な関係は、一貫した置換で保つこと。

**F14 [P1 / 静的] 外部 preview の範囲に、メモリと時間の上限がない**

`validate_range` は `start < end` だけを確認する。`render_project` は指定された全長の stereo Vec を一括で確保して、Service 上で描画する。承認済みの ProposeOnly 接続でも、過大な範囲によってメモリが枯渇し、Service が長時間占有される構造である。OOM を伴う実行は行っていない。

根拠: [crates/float-tools/src/api.rs:3457](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-tools/src/api.rs#L3457)、[crates/float-engine/src/service.rs:573](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/service.rs#L573)。

受け入れ条件: API の境界で、frames と bytes の上限、並行数、cancel と deadline を検査すること。拒否した後も、操作と再生を維持すること。

**F15 [P2 / 静的] ローカル socket の入力長、接続数、read の待機が無制限**

接続ごとに thread を spawn し、改行まで無制限に `read_line` と `lines` を行う。token の確認は全文を受信した後である。Unix socket は 0600 で保護されているが、同じユーザーの壊れた client が資源を使い尽くしうる。

根拠: [apps/desktop/src-tauri/src/automation.rs:1153](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/automation.rs#L1153)、[crates/float-tools/src/bridge.rs:631](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-tools/src/bridge.rs#L631)。

受け入れ条件: 1 行の最大長、read の timeout、接続数の上限を設けること。改行がない場合、低速の場合、大量接続の場合のいずれでも、資源が有界であること。

**F16 [P2 / 静的] 低速なイベント購読者への queue が無制限**

`EventBroadcaster` は、subscriber ごとに `std::mpsc::channel` を作り、イベントの payload を clone して送信する。遅い socket や SSE の consumer が生きている間は、queue が伸び続ける。

根拠: [apps/desktop/src-tauri/src/events.rs:98](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/events.rs#L98)。

受け入れ条件: bounded queue、最新値の集約、イベントの欠落から resync への規約を追加すること。低速な consumer のメモリ上限を検証すること。

**F17 [P2 / 静的] async の HTTP handler が、同期の dispatch で runtime の thread を占有する**

`http_invoke` は dispatch を直接呼ぶ。`wait_revision` の sleep、Service の recv、AI 用の `block_on` なども同じ経路を通る。長い要求を複数同時に流すと、HTTP のイベント配信と cancel の応答性が損なわれる。

根拠: [apps/desktop/src-tauri/src/automation.rs:1021](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/automation.rs#L1021)。

受け入れ条件: 同期処理を適切な worker へ分離すること。同時に長時間の request が走っている間の query と cancel の応答を、上限付きで測ること。

### プラットフォーム

**F18 [P1 / 静的] Windows 向けの desktop が、無条件の Unix import のためビルドできない**

automation モジュールが無条件に公開され、`std::os::unix::net` と `unix::fs` の API を無条件に使っている。Windows 側では、これらの型が存在しない。MCP の named-pipe bridge は Phase 0 / 1 で延期されたままである。Windows での実行確認ではなく、ソース上のコンパイルを妨げる箇所を特定したものである。

根拠: [apps/desktop/src-tauri/src/automation.rs:20](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/automation.rs#L20)、[apps/desktop/src-tauri/src/lib.rs:11](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/lib.rs#L11)。

受け入れ条件: Windows で desktop と floatctl の check と build を行うこと。OS ごとの transport、または明示的な機能制限によって、起動、保存、IPC を成立させること。

### 録音・MIDI

**F19 [P1 / 再現] MIDI 録音で CC、pitch bend、channel pressure が消える**

入力イベントには status と data があるが、録音の確定は note on と note off だけを処理し、`events: Vec::new()` を返す。CC64、pitch bend、channel pressure の 3 件を入力し、保存された controller の数が 0 になることを再現した。編集と再生に対応済みとする Phase 6.5 の見え方と、録音の語彙が一致しない。

根拠: [crates/float-engine/src/recording.rs:444](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/recording.rs#L444)。

受け入れ条件: 3 種類を midi-inject で録音し、save、load、再生を行い、時刻と値が保持されること。

**F20 [P2 / 静的] 同じ音の連続した note on が、前の note on を上書きする**

`active` は `(channel, key)` から単一の `(on, velocity)` への HashMap である。note off の前に同じ key の note on が来ると、前の発音の開始が消える。入力の重複や重なりに対する、明示的なペアリングの規約がない。

根拠: [crates/float-engine/src/recording.rs:456](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/recording.rs#L456)。

受け入れ条件: on, on, off, off を含めて、発音の数と長さの規約を定める。記録された先行の音が黙って消えないようにすること。

**F21 [P2 / 静的] 録音時の MIDI channel の情報を保存できない**

ペアリングでは channel を区別するが、生成する Note は start、len、key、velocity だけを持つ。異なる channel の同じ key は、保存後に区別できない。マルチティンバーや MPE を扱える MIDI 録音とはいえない。

根拠: [crates/float-engine/src/recording.rs:510](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/recording.rs#L510)。

受け入れ条件: 単一 channel を製品の仕様とするなら、入口で明示すること。対応するなら、channel を schema、編集、配送に通すこと。

**F22 [P1 / 静的] audio 録音の overflow が時間を詰め、channel の位相も崩しうる**

ring へ sample 単位で push し、溢れた sample は時刻の情報なしで落とす。writer は受け取れた値だけを連続して書くため、欠落の後が前へ詰められる。consumer が並行して空きを作ると、stereo の片方の sample だけが落ちることもあり、以降の L/R の対応が崩れる。

根拠: [crates/float-engine/src/recording.rs:100](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/recording.rs#L100)、[crates/float-engine/src/recording.rs:203](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/recording.rs#L203)。

受け入れ条件: frame 単位の原子的な受け渡しを行い、欠落区間を明示するか補填すること。強制的に overflow させても、元の時間軸と channel の対応を保つこと。

**F23 [P1 / 静的] 録音の stop の途中で失敗した後に、再試行できる状態を失う**

`active.take()` の後で、stream の stop、writer の join、import、Command の commit が失敗しうる。`status.recording=false` にするのは最後だけなので、active がなく、表示上は recording=true のままになる経路がある。削除された録音先の track への commit 失敗なども対象である。

根拠: [apps/desktop/src-tauri/src/facade.rs:827](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/facade.rs#L827)。

受け入れ条件: 各失敗の段に失敗を注入すること。`take` の結果を回収可能な状態で保持し、録音の状態を整合させること。再保存または別の track への採用を可能にすること。

**F24 [P2 / 静的] count-in が現在位置の tempo と meter を使わない**

`time_signature()` と原点から `beat_to_sample(ticks)` で長さを計算しており、現在位置の tempo と meter の変更を考慮していない。開始点の近くでは seek を 0 へ clamp する一方、input gate は count-in の全長を落とす。そのため、原点付近の同期も検証が必要である。

根拠: [apps/desktop/src-tauri/src/facade.rs:682](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/facade.rs#L682)、[crates/float-engine/src/recording.rs:534](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/recording.rs#L534)。

受け入れ条件: tempo と meter の変更後、および原点付近で、click の拍数、入力の開始、clip の配置を sample 単位で照合すること。

### 書き出し・エンジン

**F25 [P1 / 静的] tempo を変えた後の musical clip で、export の終端が誤る**

musical extent の長さを `beat_to_sample(len)` で原点から計算し、clip の start に足している。正しくは、start の拍位置を含めて終端を変換する必要がある。例えば、原点が 120 BPM、4 拍以降が 60 BPM で、4 拍の地点から 4 拍の clip がある場合、実際の終端は 6 秒だが、式は 4 秒を返し、末尾が切れる。

根拠: [crates/float-engine/src/service.rs:635](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/service.rs#L635)。

受け入れ条件: tempo の途中変更と、absolute placement と musical extent の両方で、export の frame 数が Core の終端と一致すること。

**F26 [P2 / 静的] 通常の export が最後の clip で終わり、effect の tail を切る**

全体の export は clip の最大終端までである。reverb と delay の release のための tail 延長、無音の閾値、ユーザーの指定が ExportConfig にない。エンジンの tail 保持とは別に、完成した WAV の末尾が切れる。

根拠: [crates/float-engine/src/service.rs:632](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/service.rs#L632)。

受け入れ条件: 既知の残響長を持つ fixture で、末尾のエネルギーを検証すること。tail の自動延長と指定延長を提供すること。

**F27 [P1 / 静的] plugin の degrade を含む export が、警告なしに完了しうる**

通常の `render_project` は `graph.warnings` を返すが、`export_audio` はコンパイルした graph の warnings を読まず、WAV と `done=true` を返す。plugin がないために dry または bypass になった音を、意図した完成音と誤認させる。

根拠: [crates/float-engine/src/service.rs:754](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/service.rs#L754)。

受け入れ条件: 欠けている plugin を含む export で、fidelity と degrade の状態、対象 instance を結果と UI に出し、通常の成功と区別すること。

**F28 [P2 / 静的] export が全曲分を一括で確保し、128 frame ごとに progress を送る**

長さに比例する stereo f32 の Vec を作る。48 kHz では約 375 回/秒の progress を emit する。1 時間では PCM だけで約 1.38 GB になり、resample などでさらに増える。cancel の handle もない。preview の範囲制限とは別に、正常な長尺の export でも重い。

根拠: [crates/float-engine/src/service.rs:753](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/service.rs#L753)。

受け入れ条件: streaming の書き込み、bounded buffer、progress の集約、cancel を導入すること。長尺のメモリ上限と、取り消しまでの所要時間を測ること。

**F29 [P1 / 再現] SR 変更に失敗すると、project だけが commit される**

`update_sample_rate` は `bus.resample` を先に行い、media は旧 SR のままコンパイルする。headless の実環境で 48 kHz の音声を import した後に 44.1 kHz を適用すると、エラーになる。しかし project は 44.1 kHz、revision 1 → 2 に進み、backend は 48 kHz のままになる。拒否時の atomicity が破れている。

根拠: [crates/float-engine/src/service.rs:556](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/service.rs#L556)、[crates/float-engine/src/graph.rs:655](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/graph.rs#L655)。

受け入れ条件: media の再生成、project の変換、graph のコンパイルを draft 側で済ませてから一括で publish すること。失敗したときは、revision、SR、再生をすべて維持すること。

**F30 [P2 / 静的] SR の変更が Undo の履歴と同じ編集の体系に入っていない**

resample は project の置換と revision の増加だけを行い、`HistoryEntry` を作らない。既存の snapshot と inverse の SR の整合も更新しない。そのため、SR 変更の前に行った Undo が、古い timebase や snapshot を持つ。媒体変換の atomicity を直しただけでは、履歴は救えない。

根拠: [crates/float-core/src/command_bus.rs:412](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-core/src/command_bus.rs#L412)。

受け入れ条件: SR の変更を Command と履歴として定義するか、履歴の移行と境界を明示すること。変更の前後の Undo と Redo で、同じ時間位置を保つこと。

**F31 [P1 / 静的] preference の更新が revision を進めず、保存対象の判定から漏れる**

`record_preference` は project 内の `preference_log` を直接変えるが、revision と history を増やさない。reject と refine の経路から呼ばれる。最後の autosave の後にこれだけが変わった場合、revision の比較で autosave がスキップされ、UI の dirty と resync が project の状態と一致しない。journal に別の保存があっても、project 内の正の状態管理は別の問題である。

根拠: [crates/float-core/src/command_bus.rs:420](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-core/src/command_bus.rs#L420)、[apps/desktop/src-tauri/src/lib.rs:936](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/lib.rs#L936)。

受け入れ条件: preference を Command にするか、独立した永続的な revision に分離すること。reject だけを行った後で再起動しても、値が欠落しないこと。

**F32 [P1 / 静的] 実デバイスの callback が、Mutex の try_lock を使う**

CPAL の callback は共有の `RtProcessor` を `try_lock` し、失敗すると output をゼロにする。待機しない点は `lock()` より軽いが、AGENTS.md の「callback で lock を使わない」には一致しない。失敗の分岐は `rt.process` 内部の capture にも入らないため、内部の tap だけでは、実デバイスに渡ったすべての gap を証明できない。

根拠: [apps/desktop/src-tauri/src/runtime.rs:450](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/runtime.rs#L450)。

受け入れ条件: RT が processor を専有する設計に寄せること。制御操作と同時に走る callback を計測すること。失敗の分岐を含め、最終的な出力の観測を保証すること。

### 計測

**F33 [P1 / 静的] true peak が、poll の間のピークを取り逃す**

`true_peak_db` は直近 2048 frame だけから算出する。48 kHz では 42.7 ms で、UI は処理時間に加えて 100 ms 待つ。保持する最大値がないため、poll の間の短いピークを測れない。画面に clip が表示されなくても、過去 100 ms が安全だったとはいえない。

根拠: [crates/float-engine/src/metering.rs:12](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/metering.rs#L12)、[crates/float-engine/src/metering.rs:235](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/metering.rs#L235)、[apps/desktop/src/App.tsx:1981](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/App.tsx#L1981)。

受け入れ条件: poll の直後に短い over を入れ、次の poll で必ず検出すること。peak hold と reset の意味を定義すること。

**F34 [P2 / 静的] integrated loudness が、読み取りの頻度に依存する**

energy ring は 1024 × 100 ms = 102.4 秒である。`refresh_energies` は古い未読を飛ばす。長くクエリしないヘッドレスの利用や、UI の停止の後では、飛ばした区間を含む integrated の値は復元できない。

根拠: [crates/float-engine/src/metering.rs:291](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/metering.rs#L291)。

受け入れ条件: 連続してクエリした場合と、長時間クエリしなかった場合で、同じ素材の LUFS-I が同じになること。または、明示的な測定の欠落の状態を返すこと。

**F35 [P2 / 静的] 構造編集が integrated loudness の履歴をリセットする**

`MasterMeter` は CompiledGraph の生成ごとに new される。track や effect の追加などの構造編集で測定の窓が途切れるが、UI には測定の開始世代や reset の理由がない。そのため、通常の LUFS-I を継続して計測しているように見える。

根拠: [crates/float-engine/src/graph.rs:891](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/graph.rs#L891)。

受け入れ条件: graph の差し替えと meter の寿命を分離するか、reset と測定範囲を UI と API へ公開すること。

**F36 [P2 / 静的] 長時間のセッションで、meter の計算量と heap の使用量が増え続ける**

`energies_100ms` は append のみである。snapshot ごとに全 windows を走査し、複数の Vec を新しく確保するため、連続使用の時間に比例して Service 側の負荷が増える。RT の lock の問題とは区別される、非 RT の性能の問題である。

根拠: [crates/float-engine/src/metering.rs:295](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/metering.rs#L295)、[crates/float-engine/src/metering.rs:336](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/src/metering.rs#L336)。

受け入れ条件: 1 時間と 8 時間の同じ条件で、snapshot の時間とメモリを測定すること。集約統計、bounded な履歴、明示的な reset を設計すること。

### UI・編集

**F37 [P2 / 静的] absolute 配置の MIDI clip で、piano-roll の playhead がずれる**

absolute placement の `clipStartTicks` を 0 として扱い、`projectTick` から引いている。例えば 2 秒の地点から始まる clip を開くと、clip 内の 0 ではなく、project の原点からの位置へ playhead と follow が飛ぶ。0087 でも追跡課題だったが、現在も残っている。

根拠: [apps/desktop/src/PianoRoll.tsx:353](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/PianoRoll.tsx#L353)。

受け入れ条件: 0 以外の absolute 開始と、tempo の変更がある状態で、再生開始時の clip 内の playhead が 0 になること。

**F38 [P2 / 静的] 可変拍子の Core に対し、UI の小節 grid が 4/4 に固定されている**

bar の snap は 4 分音符、timeline の小節番号は `beatIndex/4`、piano-roll は `beat%4` である。3/4 や 6/8、途中で meter を変えたものを保存、再生できても、編集の位置と表示の小節が一致しない。複数の表示箇所に現れる、同じ meter モデルの欠落を 1 件に集約した。

根拠: [apps/desktop/src/Timeline.tsx:256](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/Timeline.tsx#L256)、[apps/desktop/src/WebGL2Renderer.ts:353](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/WebGL2Renderer.ts#L353)、[apps/desktop/src/PianoRoll.tsx:1048](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/PianoRoll.tsx#L1048)。

受け入れ条件: 3/4、6/8、途中の拍子変更でのラベル、小節の snap、clip の作成を、Core の meter map と一致させること。

**F39 [P2 / 静的] 波形 cache の identity に、media ID と内容の世代がない**

cache の判定は `clipId`、source の範囲、bins だけで行う。同じ `clipId` で media を置換、または relink し、範囲が同じなら、既存の波形を再利用してしまう。音と波形の不一致が残る。

根拠: [apps/desktop/src/peakCache.ts:3](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/peakCache.ts#L3)、[apps/desktop/src/Timeline.tsx:319](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/Timeline.tsx#L319)。

受け入れ条件: media の identity と内容の世代を cache の key に含めること。同じ長さの異なる波形へ relink し、表示が更新されることを確認すること。

**F40 [P2 / 静的] 遅れて届いた波形の応答が、削除済みの cache を復活させる**

GC は pending を除去するが、既に走っていた `then` は、clip の生存と世代を確認せずに cache と GPU へ書き込む。delete や unmount の後、または Undo による同じ ID の復帰のときに、競合が残る。0087 の未解決項目を、現在のコードでも確認した。

根拠: [apps/desktop/src/Timeline.tsx:330](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/Timeline.tsx#L330)。

受け入れ条件: 応答の順序が逆転する場合、delete の後に Undo する場合、unmount の後に応答が届く場合をテストすること。現在の世代だけが GPU と cache へ書き込めること。

**F41 [P2 / 静的] 波形の query の失敗が、unhandled rejection になる**

`invoke(...).then(...).finally(...)` に catch がない。media がない場合や IPC が切断された場合、promise の拒否が処理されず、ユーザー向けの復旧の状態も設定されない。

根拠: [apps/desktop/src/Timeline.tsx:329](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/Timeline.tsx#L329)。

受け入れ条件: IPC の reject を注入し、console と unhandled rejection が出ないこと。エラーを表示し、再試行と再同期が成立すること。

**F42 [P2 / 静的] stereo の波形が channel 0 だけで表示される**

peak の取得を `channel:0` に固定している。右だけに音がある stereo の素材を、視覚的な無音と誤認しうる。単なる左右の分離 UI の未実装ではなく、編集の判断に使う表示の代表値の問題である。

根拠: [apps/desktop/src/Timeline.tsx:330](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/Timeline.tsx#L330)。

受け入れ条件: 右の channel だけに音がある fixture で、波形が見えること。L/R の分離、または明記した combined 表示を提供すること。

**F43 [P2 / 静的] 時間変換の正が、Rust と TypeScript に二重化している**

TypeScript には、tempo の積分、tick と sample の変換、定数、snap の計算がある。AGENTS.md の「Core の変換 API を利用する」という原則に対して、別の実装が育っている。今回の export と拍子の不整合も、同じ系統のリスクである。全 UI を直ちに IPC 化する提案ではなく、共有の contract が不足していることを指摘する。

根拠: [apps/desktop/src/renderer.ts:1](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/renderer.ts#L1)、[apps/desktop/src/arrangementEditing.ts:33](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/arrangementEditing.ts#L33)。

受け入れ条件: Rust が生成する境界の fixture で、TypeScript と sample と tick の単位の双方向の一致を検査すること。共通化するか、正式な projection の contract を ADR にすること。

**F44 [P2 / 静的] App の責務分割が延期され、保守範囲が広がっている**

現在の `App.tsx` は 4371 行、PianoRoll が 1707 行、Timeline が 1375 行、facade が 2350 行、Tool API が 4455 行である。行数そのものはバグとはしない。しかし、設定、録音、AI、history、非同期の状態をまたぐ修正は、レビューの影響範囲が大きい。Phase 7 冒頭の分割計画が、現状に追いついていない。

根拠: [apps/desktop/src/App.tsx:1](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src/App.tsx#L1)、[docs/archive/float_daw_phase6_5_plan.md:48](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase6_5_plan.md#L48)。

受け入れ条件: 非同期の request の所有権と状態遷移を境界として分割すること。失敗、取り消し、再同期のテストを、各責務へ移すこと。

### 訓練・モデル

**F45 [P1 / 再現] Rust の出力 Command を訓練の loader が読み違え、教師値がゼロになる**

実際の Rust の `SetClipGain(-6)` を serialize して、両方の Python loader に投入した。期待値は `clip_gain_db=-6` だが、5 つの出力がすべて 0 になった。`_command_variant` は kind を見ても payload を取り出さず、command 全体を返す。Python の synthetic fixture は外部の tag 形式を使うため、この欠陥を回避してしまう。モデルの品質が足りないのではなく、実データの経路が壊れている。

根拠: [training/data.py:129](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/training/data.py#L129)、[training/refine_data.py:176](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/training/refine_data.py#L176)、[crates/float-core/src/command.rs:1230](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-core/src/command.rs#L1230)。

受け入れ条件: Rust の data-factory と journal から JSONL、Python、非ゼロの教師値、ONNX までの contract テストを通すこと。未知の形式を黙って 0 にしないこと。

**F46 [P2 / 静的] 学習の品質の数値が、training set 上の誤差だけである**

train の後に、同じ `dataset.features` を predict して MAE を表示する。独立した holdout、project または seed 単位の split、実データの評価が、この経路にない。smoke は shape と finite だけを確認する。上の教師値のゼロ化も検出しない。

根拠: [training/train.py:30](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/training/train.py#L30)、[training/refine_train.py:30](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/training/refine_train.py#L30)、[training/test_smoke.py:13](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/training/test_smoke.py#L13)。

受け入れ条件: seed と project で分けた holdout、baseline との比較、非ゼロの target の contract、採用と棄却を含む実際の軌跡による評価を追加すること。

**F47 [P2 / 計画残] 実 audio の embedding、stem 分離、audio-to-MIDI の製品品質の gate が未完**

Phase 4 と 5 は、機構の完了と実モデルの品質を明確に分けている。Phase 8 へ送られた実モデルの品質、ライセンス、配布サイズ、worker が不在のときの UX を閉じる、現行の受け入れ一覧がない。ローカル LLM の接続は 0080 で進んでおり、AI 全体が未実装とは判定しない。

根拠: [docs/archive/float_daw_phase4_summary.md:93](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase4_summary.md#L93)、[docs/archive/float_daw_phase5_summary.md:82](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase5_summary.md#L82)、[docs/archive/float_daw_phase6_plan.md:20](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase6_plan.md#L20)。

受け入れ条件: 機能ごとに、実モデル、軽量 DSP、fallback を表示すること。評価 corpus と、品質、速度、メモリ、権利の閾値を設定すること。

### DAW 機能・計画

**F48 [P2 / 計画残] ループ録音、punch、takes と comping が未完**

Phase 6 から 6.5 の候補、Phase 7 へ移されており、現在の ActiveRecording も単一の take の確定が中心である。録音し直しながら制作する一連の workflow は閉じていない。既にあるループ再生とは区別する。

根拠: [docs/archive/float_daw_phase6_5_plan.md:45](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase6_5_plan.md#L45)、[docs/reports/0054_recording_report.md:106](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/reports/0054_recording_report.md#L106)。

受け入れ条件: 録音、周回、take の保持、範囲の採用、Undo、reload の縦断的な acceptance を作ること。

**F49 [P2 / 計画残] Group、Folder、VCA の編集と制御の語彙がない**

TrackKind は Audio、Midi、Bus、Master である。Bus のルーティングは実装済みだが、階層の整理や VCA の連動と同じではない。多 track の案件の管理は、Phase 7 の予定のまま残っている。

根拠: [crates/float-core/src/project.rs:749](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-core/src/project.rs#L749)、[docs/archive/float_daw_phase6_plan.md:18](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase6_plan.md#L18)。

受け入れ条件: 階層と音声のルーティングを混同しないこと。group の mute と solo、VCA の追従、AI の範囲、Undo を定義すること。

**F50 [P2 / 計画残] 外部の sidechain 入力を、共通の Command で表現できない**

send、pre と post、bus のルーティングはあるが、外部のキー入力の port 接続を扱う語彙と UI が見当たらない。compressor が存在することを、sidechain 対応の数に数えられない。

根拠: [crates/float-core/src/command.rs:1231](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-core/src/command.rs#L1231)、[docs/archive/float_daw_phase6_plan.md:19](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase6_plan.md#L19)。

受け入れ条件: port、channel、routing の cycle、PDC を含む Command を定義すること。kick から compressor へ送る音声の fixture を用意すること。

**F51 [P2 / 計画残] 実用的な import の形式が、WAV 中心に限定されている**

Symphonia は pcm と wav だけを扱う。file picker は wav と wave だけで、通常の import は `import_wav` を使う。MP3、AAC、FLAC、AIFF を含む素材の持ち込みの workflow は閉じていない。現在の UI の WAV の表記は、実態に即している。

根拠: [Cargo.toml:58](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/Cargo.toml#L58)、[apps/desktop/src-tauri/src/commands.rs:147](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/commands.rs#L147)。

受け入れ条件: 対応する形式を明示すること。優先する codec について、decode、proxy、save と load、破損ファイルの拒否を追加すること。

### 検証・開発運用

**F52 [P1 / CI 確認] 現在の main の GitHub Actions が失敗している**

HEAD `61cfa25` の run `33968864821` は failure である。test job で `track_param_commits_keep_playing_callbacks_continuous` が、xruns=2（期待値は 0）で失敗した。discontinuities=0、max_delta=0.0004999、graph_swaps=0 である。今回は macOS で 445 件のテストが成功したが、Linux の失敗の原因が scheduler か実装の回帰かは未確定である。

根拠: [.github/workflows/ci.yml:46](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/.github/workflows/ci.yml#L46)、[crates/float-engine/tests/playback_phase0.rs:675](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/crates/float-engine/tests/playback_phase0.rs#L675)。

受け入れ条件: 同じ Linux の条件で再現と計測を行い、RT の予算超過の根本原因を特定すること。閾値を緩めるだけで閉じないこと。

**F53 [P2 / 静的] CI で Python の pytest を実行していない**

requirements はインストールするが、`python -m pytest training` の step がない。Rust 側で生成する ONNX の fixture と、Python の訓練ロジックの検証は、互いに代替できない。

根拠: [.github/workflows/ci.yml:26](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/.github/workflows/ci.yml#L26)。

受け入れ条件: 専用の pytest の job または step を追加すること。Rust が生成する実際の形式の training contract も CI に載せること。

**F54 [P2 / 静的] CI が Linux だけで、OS 固有のコードを保護していない**

test、miri、acceptance は全て ubuntu で動く。macOS の Keychain、AU、ネイティブの window、Windows の compile、save、transport を検査しない。そのため、Windows の無条件の Unix import や、Keychain の feature の欠落を通してしまう。

根拠: [.github/workflows/ci.yml:14](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/.github/workflows/ci.yml#L14)。

受け入れ条件: 少なくとも macOS と Windows の build と、OS に依存する境界のテストを必須にすること。実機が必要なケースは、別の gate として明示すること。

**F55 [P2 / 計画残] SDK なしの degrade の成功と、実際の plugin 対応の完了の間に隔たりがある**

今回の degrade の 15 条件は成功したが、市販 plugin、実際の AU と VST3 の editor、クロス process の GUI の動作を保証するものではない。Phase 4 は GUI の合成を研究課題とし、累積的なハードウェアの signoff が残っている。

根拠: [docs/reports/phase3_hardware_signoff_checklist.md:1](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/reports/phase3_hardware_signoff_checklist.md#L1)、[docs/archive/float_daw_phase4_summary.md:93](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase4_summary.md#L93)。

受け入れ条件: plugin の名前、version、OS、SR、buffer ごとに、scan、GUI、state、crash、reload、PDC を記録すること。未確認の項目を、製品の support 表に反映すること。

**F56 [P2 / 文書] 計画の残項目と、後続の完了報告が同期していない**

Phase 6.5 の計画は 0068、0070、0071、0072 を残として記す。一方、後続の報告と実装は存在する。7 月の gap 分析には、監査対象時点ですでにある automation UI、ループ再生、D&D も未実装として残っている。歴史資料としては正しいが、監査対象時点の進捗を確認する入口としては誤った案内になる。

根拠: [docs/archive/float_daw_phase6_5_plan.md:97](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase6_5_plan.md#L97)、[docs/archive/float_daw_gap_analysis_2026_07.md:1](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_gap_analysis_2026_07.md#L1)。

受け入れ条件: 監査対象コミットに対する、要件、実装、テスト、証拠、残課題の単一の index を作ること。旧文書には、基準の commit と後継を記すこと。

**F57 [P2 / 文書] 「完了」表示の検証範囲が、製品の受け入れと混ざりやすい**

UI 監査表は完了となっているが、同文書の末尾では browser の視覚検証は未実施である。Phase 5 はソフトウェアとしては完了だが、実モデルの品質などは別の枠である。留保はすでに記載されているため、虚偽の完了とはいえない。ただし、全体の完了率を集計できる定義がない。

根拠: [docs/ui-ux/current-state-audit.md:10](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/ui-ux/current-state-audit.md#L10)、[docs/archive/float_daw_phase5_summary.md:7](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/docs/float_daw_phase5_summary.md#L7)。

受け入れ条件: implemented、automated verified、native verified、model-quality verified、release-ready を、別々の状態として扱うこと。

**F58 [P3 / 文書] エージェント向けの検証ガイドが、対象コミット時点の AI RPC 対応を否定している**

ガイドは `list_ai_models`、`chat_ai`、`test_ai_provider`、`cancel_ai_request` が RPC 非対応と記している。しかし対象コミットの dispatch には AI の処理が実装されている。そのため、エージェントが可能な無人の検証を避ける原因になる。

根拠: [apps/desktop/src-tauri/src/automation.rs:722](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/automation.rs#L722)。

受け入れ条件: describe と METHODS の対応表と、ガイドの supported 表を同期すること。実際の RPC の最小手順を掲載すること。

### 設定・整合性

**F59 [P2 / 再現] audio 設定が、適用に失敗する前に永続化される**

`set_app_settings` は `save_settings` の後に `audio_host.reconfigure` を呼ぶ。前述の SR の probe でも、適用に失敗した後の settings は要求された SR のままだった。project と backend の不整合とは別に、再起動後の設定まで、失敗した要求を持ち越す。

根拠: [apps/desktop/src-tauri/src/automation.rs:631](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/automation.rs#L631)、[apps/desktop/src-tauri/src/commands.rs:655](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/commands.rs#L655)。

受け入れ条件: 検証、適用、永続化を transaction として扱うか、requested と applied の状態、および失敗時の rollback を明確にすること。

### 検証の終了処理

**F60 [P2 / 静的] layout gate の cleanup が、正常な shutdown を待たずに kill する**

`floatctl shutdown` の返答の直後に discovery があれば、その PID を kill する。ヘッドレス本体は最大 50 ms 間隔で shutdown 要求を確認するため、正常な終了処理と競合する。今回、layout gate は合格したが、discovery と session marker が残り、PID は消滅していた。kill の競合はソースで確認した。ただし、今回の全ての残存物の原因がそれだけだとは断定しない。

根拠: [scripts/ui_layout_check.sh:47](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/scripts/ui_layout_check.sh#L47)、[apps/desktop/src-tauri/src/headless.rs:78](https://github.com/maluyuu/floatAIDAW/blob/61cfa2504168601595da0181910d4487ab5ebb14/apps/desktop/src-tauri/src/headless.rs#L78)。

受け入れ条件: shutdown の後に、期限付きで process と discovery が消えるまで待つこと。期限を超えたときだけ強制終了すること。gate を複数回実行し、正常終了の marker と、自分の残留 process がないことを検証すること。

## 計画と監査対象時点の状態

| 領域 | 対象時点の判定 |
|---|---|
| CommandBus、Batch、提案の採用、Undo、persist の基本経路 | 実装あり。関連する既存テストは成功。ただし、SR と preference は通常の transaction から外れている。 |
| automation UI、piano-roll 編集、ループ再生、note chase、bus の多段と pre/post send | 対象コミットで実装あり。7 月の gap 分析の「ない」を、対象時点の未実装として数えない。 |
| gain と pan の automation、CC と PB の編集、crossfade、meter map、GR と LUFS の UI、D&D | 実装あり。録音の controller、小節 grid、測定範囲の縦断的な整合は未完。 |
| effect の tail 保持、param preview の single-flight、meter IPC の重複防止、effect の layout | 0086 と 0087 で実装された改善。旧不具合を未修正として再列挙しない。automation や state を伴う構造の再生成で tail が失われる既知のトレードオフは 0087 を参照。 |
| Ollama、LM Studio、Gemini の provider、外部 MCP の ProposeOnly | 接続と提案の経路はある。Keychain の永続保存と、実モデルの品質は、別途閉じる必要がある。 |
| 訓練から ONNX、worker まで | smoke の経路はある。実際の Rust の JSON の教師値の contract が壊れているため、実際の軌跡による自己改善まで成立しているとは評価しない。 |
| ループ録音と comping、Group と VCA、sidechain、実 audio の ML | 計画残。Core と UI の基礎実装が成功していることを、これらの機能の完了へ一般化しない。 |

## 再現証跡と引き継ぎ

証跡は `tmp/audit-20260907/` に隔離した（gitignore 対象）。証跡が消えても判断できるよう、本報告に結果と条件を転記した。恒久的な回帰テストへの移植は未実施であり、修正の担当のタスクに含める。

- `probe.rs` と `probe.log`: 当ワークスペースの既存 crate へリンクした小さな Rust プログラム。二重の SessionGuard、旧 sequence 10 / 11 から新 sequence 1 への autosave、GC の使い捨て sentinel、manifest の破損、MIDI controller の消失、Rust Command の serialize を実行した。
- `training-probe.log`: Rust が生成した `SetClipGain(-6)` が、training と refine の両方の loader で `[0,0,0,0,0]` になった結果。
- `keyring-probe.rs` と `keyring-probe.log`: 非秘密のダミー値で、同じ Entry の read は成功し、新しい Entry の read は `NoEntry` になった。`cargo tree -e features -i keyring` で、OS backend が有効でないことを確認した。
- `reconfigure-probe.py` と `reconfigure-probe.json`: 独立した project と config で、floatctl launch、import_media_new_track、wait_revision、state、get_app_settings、set_app_settings（apply_audio=true）、state、shutdown を実行した。48 kHz の素材があり、revision は 1 → 2、project は 44.1 kHz、backend は 48 kHz、reconfigure はエラーになった。
- `ci-job.log`: Linux の失敗の測定値と assert の行。`actions.json` に対象 commit と run の状態。
- `accept/capture.wav`、`accept/capture.json`、`accept/analyze.json`: floatctl capture と float-audio-lab analyze による RT 出力の証跡。
- `layout/layout-mixer.png`、`layout/layout-device.png`、`layout/layout-device-scrolled.png`: 実際の Chromium の描画。汎用の layout gate の対象範囲のみ。

新規 probe のビルドでは、target 内に異なる rustc で作成された rlib が共存しており、初回の rustc リンクが互換性のエラーになった。互換の rlib を選んで実行した結果だけを採用した。既存テストの成功や、現在のビルドの証拠を、他の worktree のバイナリで代替していない。

調査の次の段階は、上の指摘を、データ保持、AI の実データ contract、録音と計測、UI の timebase、platform gate の小さな PR に分割することである。各項目の受け入れ条件を、先に失敗するテストとして書くこと。機能の件数やテストの総数を増やすだけでは、今回見つかった層間の不整合は閉じない。

終了後の点検: 起動したヘッドレスの process は残っていないことを確認した。layout と reconfigure の 2 個の一時 project には discovery が残っていたが、記載の PID は生存していなかった。layout の成功を、clean shutdown の成功の証拠にはしない。通常の acceptance では、discovery の除去まで成功した。残存する metadata は、使い捨ての project に限定して片付けた。layout 側には F60 の cleanup の競合がある。reconfigure 側の残存原因は未切り分けであり、独立した再現済みの不具合には数えていない。
