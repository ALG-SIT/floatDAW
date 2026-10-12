# AIパートナーでの外部プラグイン制作と会話の記録（検証日 2026-10-12）

設計は[ADR-0110](../adr/0110-partner-harness.md)の「検証」「記録と評価」「会話の記録」と、[ADR-0111](../adr/0111-plugin-sounds-without-ui.md)にまとめている。このレポートには、Native Instruments（NI）製品を使ったPartnerの制作で見つかった問題、その修正、実機での確認結果、残る制約を記録する。

## 見つかった問題

利用者が以前にGemini 3.8 FlashでNI製品を指定して依頼した3件のrunの記録と、隔離した新規プロジェクトでの実測から、次の問題を特定した。

| 問題 | 原因 |
| --- | --- |
| 外部音源のトラックの測定が、すべて「測定不可」で終わる | 外部プラグインは[ADR-0098](../adr/0098-offline-foreign-plugin-preparation.md)の`plugin_load_readiness_unverified`警告で常に`degraded`になる。Partnerの検証は`full`以外の測定を使わなかった。 |
| モデルが劣化の理由を知らずに、試験用トラックを作っては消す | `measure_mix`の結果がfidelityの警告を捨てていた。 |
| トラック単独の測定に、別トラックのプラグインの警告が積み上がる | 単独測定はソロで行うが、fidelityはグラフ全体の警告から作っていた。音源を5種類挿したプロジェクトでは、5本目の単独測定に警告が5件付いた。 |
| 外部音源のプログラムチェンジを6回続けて失敗する | `edit_commands`のエラーが「missing field `kind`」だけで、Commandの`kind`か、MIDIイベントの`kind`かが分からなかった。 |
| `load_factory_instrument`に`fx:ef33`を渡すとUUIDの解析で失敗する | 音楽ツールは短いIDを表示するが、共通operationはUUIDしか受け付けない。 |
| 4トラックの制作が途中で止まる | 依頼全体に設定のAIタイムアウト（200秒）を掛けていた。制作には300〜420秒かかる。 |
| 外部音源の音色を選べない | 外部プラグインのパラメータは名前で設定できず、音色はプラグインの画面でしか選べなかった。Kontakt、Komplete Kontrol、Battery 4は音色が空のまま鳴らない。 |
| Float Drumsのキックを「C1」で書いて無音になる | Float DrumsはGeneral MIDIの音程（キックはC2=36）でしか鳴らないが、書き込み時に知らせていなかった。 |
| runの記録で、最終返答と`find_tools`の結果全体が伏せ字になる | 「Bdim7 / A7alt」の単独の「/」や、ツール説明の「mute/solo」をパスと判定していた。 |

会話そのもの（利用者の依頼文と返答）は、画面のメモリにしかなかった。アプリを閉じると消え、runの記録にも依頼文は入っていない。

## NI製品の実測

新規プロジェクトの2小節に和音を置き、トラック単独でオフライン描画した結果を表1に示す。

表1　外部音源のオフライン描画（48 kHz、2小節）

| 音源 | 形式 | true peak |
| --- | --- | --- |
| Float Synth（比較用） | 内蔵 | -3.8 dBTP |
| FM8 | AU | -13.4 dBTP |
| Massive | AU | -3.5 dBTP |
| Vital | AU | -0.6 dBTP |
| Massive X | VST3、AU | 無音 |
| Kontakt 8 | VST3 | 無音 |
| Komplete Kontrol | VST3 | 無音 |
| Battery 4 | AU | 無音 |

Kontakt 8、Komplete Kontrol、Battery 4は、音色を読み込んでいない状態で起動するので無音になる。Massive Xは、同じプロジェクトをリアルタイム再生してキャプチャするとpeak 0.23で鳴った。オフライン描画では8小節（16秒）すべてが無音だった。後述の通しの制作では、Massive Xのベースがオフラインでも-31.7 LUFSで鳴った。Massive Xのオフライン出力は、読み込みの進み具合によって変わる。

## 修正した内容

- **検証**（`partner/verify.rs`）: 劣化の理由が`plugin_load_readiness_unverified`だけの測定を、実際の出力として判定に使う。音が出れば`pass`、無音なら`unavailable`にする。無音を`fail`にすると、Massive Xのように再生では鳴る音源をモデルが差し替えるためである。利用者向けのまとめには「外部音源がオフライン描画では無音」と理由と対処を書く。
- **単独測定のfidelity**（`float-tools`）: ソロで消音した他のAudio/MIDIトラックのプラグインの警告を除く。`analyze_audio`、Draftのpreview、`compare_preview`の単独比較が対象である。
- **`measure_mix`の結果**: 劣化の理由を`fidelity_note`として返す。
- **システムプロンプト**: 指定された外部プラグインを使い続けること、サンプラーは利用者に音色の選択を求めること、試験用トラックを作らないことを指示する。
- **短いID**: 共通operationと`edit_commands`へ渡す前に、`t:`と`fx:`の短いIDをUUIDへ展開する。
- **`edit_commands`のエラー**: 失敗した項目のパスを示す（例：`commands[0].payload.events[0].kind`）。
- **時間の上限**: AIへの依頼から時間の上限をなくし、設定画面の「タイムアウト（秒）」を削除した。止めるときは取り消しを使う。HTTPでは接続の確立にだけ30秒の上限を残した。
- **外部音源の音色**: `list_plugin_presets`、`load_plugin_preset`、`save_plugin_preset`を共通operationとして追加した（[ADR-0111](../adr/0111-plugin-sounds-without-ui.md)）。NKSプリセットとVST3プリセットは、ファイルの中の状態をそのままプラグインへ読み込む。
- **Float Drumsの音程**: どのパッドにも当たらないノートを書き込むと、パッドの音程を添えて警告する。
- **runの記録の伏せ字**: 単独の「/」をパスとみなさない。アプリ固定の文面を返すツールの成功結果は伏せない。

## 会話の記録

AIへの依頼を、アプリのデータディレクトリの`partner-conversations/<UTCの日付>.jsonl`へ1件1行で追記する（`conversation_log.rs`）。macOSのアプリでは`~/Library/Application Support/com.floatdaw.desktop/partner-conversations/`である。チャットパネル、ヘッドレスRPCの`chat_ai`、Draftへの修正依頼のすべてを、経路の判定の前から記録する。時間切れ、取り消し、エラーも残る。

各行には、送ったメッセージの全文、プロバイダとモデル、所要時間、状態、返答、route、Draft、成果物、エラー文、PartnerのrunのIDが入る。run IDは`partner-traces/<run ID>.jsonl`のファイル名と一致する。会話の記録は削除しない。runの記録は直近50件で消えるため、古い会話は返答と成果物までを調べられる。

```bash
tail -n 1 ~/Library/Application\ Support/com.floatdaw.desktop/partner-conversations/$(date -u +%F).jsonl | python3 -m json.tool
```

## 外部音源の音色の読み込み

NKSプリセットは、`PCHK`チャンクの状態をVST3版のプラグインへ読み込む。表2に、この環境で一覧できた主なプリセットを示す（索引の作成は約2.5秒）。

表2　読み込めるプリセットの例

| プラグイン | 件数の例 |
| --- | --- |
| Massive X | 「bass」675件、「pad」384件（Play Seriesの拡張を含む） |
| Super 8、UJAM、Universal Audio、Waves、iZotope | NKSを同梱する製品ごとに数十〜数百件 |

Massive Xの空の状態は無音で、プリセットを読み込むと鳴った（「Acid Routine」-10.8 LUFS、「Abdominal Bounce」-18.2 LUFS）。Massive Xはプリセットを読んだ後にウェーブテーブルを非同期で読み込むため、読み込み直後のオフライン描画は無音になることがある。「Analog Tapestry」はオフライン描画で3回とも無音だったが、リアルタイム再生ではpeak 0.66で鳴った。

Kontaktのライブラリの`.nki`は本体が暗号化されていて、Kontakt自身しか開けない。`.nki`や`.nkm`を状態として渡す方法と、状態の中身を差し替える方法を試したが、Kontaktは拒否するか「コンテンツが見つからない」という警告を出して止まった。そこでKontaktは、Kontakt自身が作った状態を再利用する。利用者のStudio Oneのソングに保存されていたKontakt 8の状態を保存フォルダに置いて試すと、次のとおり動いた。

| 手順 | 結果 |
| --- | --- |
| 空のKontakt 8 | 無音 |
| 保存した音色を`load_plugin_preset`で読み込む | -16.8 LUFS |
| `save_plugin_preset`で別名に保存し、別のKontakt 8へ読み込む | -16.8 LUFS |
| Massive XのプリセットをKontakt 8へ読み込む | 拒否する |

## 読み込み中の音源を待つ

オフライン描画の前の準備（[ADR-0098](../adr/0098-offline-foreign-plugin-preparation.md)）は、新しい外部プロセッサーを一律5秒待っていた。描画用の子プロセスを0.25秒ごとに測ると、Kontakt 8は状態の復元後に0.5秒あたり4〜9MBのサンプルを約13秒読み続け、5秒で描画を始めた回は描画が失敗した。

そこで5秒を下限として残し、子プロセスが毎秒1MiB以上読むか1コアの50%以上を使う間は待ち、1.5秒続けて静かになったら描画を始めるようにした。上限は120秒である。値はmacOS、Linux、Windowsのそれぞれの方法で取得し、取れない場合は5秒だけ待つ。

| 音色 | 変更前 | 変更後 |
| --- | --- | --- |
| Kontakt 8（4MBの状態） | 描画が失敗した | -25.4 LUFSで鳴った |
| Kontakt 8（別の4MBの状態） | 試していない | -19.7 LUFSで鳴った |

Massive Xは、描画中に子プロセスのスタックを採ると、ウェーブテーブルとノイズの読み込みスレッドがすべて待機していた。ディスクとCPUの読み込みは止まっているのに出力は無音なので、待つ時間を延ばしても直らない。

## 書き出しで外部音源が無音になる問題

Massive Xを4トラック使ったプロジェクトをステムで書き出すと、最後に音色を読み込んだトラックだけが無音になった。単独でも、最後に読み込んだトラックは無音だった。原因は、音色を読み込んだ直後の保存が、再生用のMassive Xの古い状態でプロジェクトの状態を上書きしていたことである。書き出しは上書き後の空の状態で描画していた。保存時の取り込みが、子プロセスがまだ反映していない状態と、画面を開いていない復元済みの状態を上書きしないように直した（[ADR-0095](../adr/0095-plugin-state-capture-and-undo.md)の追記）。修正後は、単独のTimeless Warmthの書き出しが鳴った（peak 0.61）。

この問題はMassive Xに限らない。外部プラグインの音色を変えた直後に保存すると、どのプラグインでも起こり得た。

20時40分ごろ以降は、この環境のMassive Xがオフライン描画でもリアルタイム再生でも鳴らなくなった。Logic Proでも鳴らず、Macの再起動で直ったので、Massive XかNI側の状態の問題だった。

再起動の後、今度はVST3のプラグインがすべて「利用不可」になった。VST3のスキャン結果（クラスIDとバンドルの対応表、`float-vst3-scan-cache.json`）がOSの一時フォルダに置かれていて、再起動で消えたためである。プラグイン一覧は設定フォルダにあるので「利用可能」と表示したまま、プロジェクトのVST3プラグインは次のスキャンまで起動できなかった。この状態の書き出しは1秒で終わり、Massive Xの4つのステムは同じ代わりの音になった。スキャン結果とクラッシュ履歴を設定フォルダに置くように直した（`float_plugin::use_vst3_cache_dir`）。一時フォルダに古いキャッシュが残っていれば引き継ぐ。

修正後、プラグインを再スキャンしてから、4トラックのMassive Xを最後の読み込み直後に書き出した。順番を変えて2回行い、4つのステムはすべて鳴った。

| 音色 | 1回目のpeak | 2回目のpeak（読み込み順を変更） |
| --- | --- | --- |
| Acid Routine | 0.619 | 0.626 |
| Analog Tapestry | 0.680 | 0.594（最後に読み込み） |
| Deep Classic | 0.320 | 0.328 |
| Timeless Warmth | 0.634（最後に読み込み） | 0.614 |

## 起動できないプラグインがある書き出し

起動できないプラグインがあると、書き出しはそのトラックに別の代わりの音を入れていた。有効なプラグインが起動できない場合は、ファイルを書き始める前に書き出しを止め、トラック名とプラグイン名を示すようにした（[ADR-0098](../adr/0098-offline-foreign-plugin-preparation.md)の追記）。スキャン前の環境でMassive X入りのプロジェクトを書き出すと、ファイルは作られず、`get_export_status`は止めた理由と対処を返した。

## 実機での通しの確認

Gemini 3.8 Flashへ、ヘッドレスのランタイムから2回依頼した。設定とプラグイン一覧は利用者のものを複製し、新規プロジェクトで実行した。

1回目は音色を選ぶ機能を入れる前で、「FM8、Massive X、Kontakt 8、Float Drumsで95 BPMの8小節」を依頼した。297秒で4トラックができ、Kontakt 8は音色が空なので「判定できない」になった。

2回目は音色の機能と時間の上限の廃止を入れた後で、次の依頼を送った。Kontakt 8には保存した音色「Electric Keys」を1つ置いた。

> Native Instrumentsの音源で、92 BPMの8小節のネオソウルを作ってください。キーボードはKontakt 8、ベースはMassive Xのベース系プリセット、パッドはMassive Xのパッド系プリセット、ドラムはFloat Drumsでお願いします。

Partnerは420秒で、26回のモデル呼び出しと36回のツール呼び出しを行い、`Completed`で終えた。ツールのエラーは0件である。プリセットを5回検索し、Kontakt 8へ「Electric Keys」、Massive Xのベースへ「Deep Classic」、パッドへ「Timeless Warmth」を読み込んだ。最初の`finish`の後、検証がドラムの無音（C1で書いたキック）を見つけ、モデルが音程を直した。最終の検証は次のとおりである。

| 確認 | 結果 |
| --- | --- |
| Keys（Kontakt 8） | pass、-18.8 LUFS |
| Bass（Massive X） | pass、-29.0 LUFS |
| Pad（Massive X） | pass、-24.4 LUFS |
| Drums（Float Drums） | pass、-25.4 LUFS |
| ミックスのtrue peak | pass、-0.1 dBTP |

## テスト

| 対象 | 結果 |
| --- | --- |
| `cargo fmt --all -- --check` | 成功 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 成功 |
| `cargo test --workspace --no-fail-fast` | 1,401件成功、失敗0、16件ignored、113 suites |
| Vitest | 742件成功 |

追加したテストは、単独測定の警告の絞り込み（`float-tools`）、外部プラグインの測定の判定、`edit_commands`のエラーのパス、短いIDの展開、会話の記録、runの記録の伏せ字、NKSとVST3プリセットの読み取りと照合、保存した音色の往復、Float Drumsの音程の警告、時間の上限がないことである。

## 残る制約

- **Kontaktの初回**: Kontakt、Komplete Kontrol、Battery 4の音色は、一度プラグインの画面で選んで保存するまで画面なしでは読み込めない。保存後は、どのプロジェクトでもPartnerが読み込める。
- **Massive Xのオフライン描画**: 読み込みが終わった後も無音のことがある。検証では「判定できない」とし、音源を差し替えない。
- **Windowsでの確認**: Windows向けのビルド環境がないため、Windowsで値を取得するコードはこの環境では動かしていない。APIの名前と型は`windows-sys`のソースで照合した。Linux向けはライブラリのビルドだけを確かめた。
- **AU版**: NKSとVST3プリセットの状態はVST3版にだけ読み込む。
- **Draftモード**: `load_plugin_preset`は使えない。
