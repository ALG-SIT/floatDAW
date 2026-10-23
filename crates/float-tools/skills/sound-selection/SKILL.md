---
name: sound-selection
description: トラックの役割と制作条件に合う音源、パッチ、奏法、音の性格を選ぶ。
---

# 音色選び

トラックの楽器、パッチ、奏法、音の性格を変えるときに使う。役割、音域、区間での振る舞い、利用可能な音源とプラグイン、目標の音を確認する。実際のruntimeで使える音を選ぶ。

1. capabilityとoffline/realtimeのレンダー可否を確認し、fidelityと代替処理の制約を記録する。
2. 同じフレーズとvelocity範囲で候補を比較する。全体の中で聴き、必要に応じてsoloも使う。音色の比較ではラウドネスを合わせ、実際のミックス音量は別に評価する。
3. アタック、sustain、release、音域、倍音、ステレオの性格、役割を評価する。音色の交換よりvoicingや奏法の変更が適切かも確認する。
4. 転換と長い音で、クリック、切断、余韻、奏法の不一致を確認する。
5. 選んだ音の識別子と理由、利用できない依存を記録し、全体を再レンダリングする。

バランスは[ミックス](../mixing/SKILL.md)、役割と音域は[編曲](../arrangement/SKILL.md)、比較方法は[評価](../evaluation/SKILL.md)を参照する。

`get_factory_instrument_catalog`と`get_plugin_catalog`で音を取得する。`load_factory_instrument`、`load_factory_drum_kit`、`load_instrument_sample`、`clear_instrument_sample`の前にschemaを取得する。保存するロードには現在のproject revisionを渡す。

`trigger_instrument_note`と`preview_plugin_editor_parameter`は一時的な試聴である。試聴の音符をreleaseし、採用する値はCommandで反映する。音色のロード後は以前の音声測定を使わず、新しいrevisionをレンダー・測定してから完了を報告する。測定結果には`measurement_revision`、対象、`range`、`fidelity`、`truncated`を付け、現在の`observed_revision`と混同しない。部分解析から全曲の音質を推測しない。

## 保存した音とループ

音の検索には`search_sounds`を使う。`query`は文章、`source_id`は既存ループ・保存音色・トラックプリセットの音声であり、どちらか一方を指定する。`kind`は検索先を絞る。類似度は音の良し悪しや正解の確率ではない。モデルが使えない場合は検索方法と理由を読み、名前による一致を音声の一致と説明しない。

ループは`load_loop_into_track`へ検索結果の安定ID、読み込み先、位置、現在のrevisionを渡す。返されたjobを`get_import_status`で完了まで確認し、実際のクリップ位置と音声を確かめる。取り込みの完了でrevisionが進むため、別の編集を並行して送らず、完了後の状態を取得してから次の編集を行う。プラグインは挿入後に音色を読み込み、実際の発音を確認する。`list_plugin_presets`、`search_plugin_sounds`、`load_plugin_preset`、`load_plugin_sound`のschemaを必要に応じて取得する。

## プラグイン画面の確認と編集

1. `inspect_track`で対象の完全なインスタンスUUIDと現在のrevisionを取得し、`open_plugin_editor`へ渡す。desktop shellがない場合や表示に失敗した場合はエラーを読み、表示できたと報告しない。
2. 応答の`kind`と`window_title`を確認する。`native`は`float-plugin-host`プロセスのベンダー画面、`generic`はFloatのパラメーター画面である。汎用画面にはベンダーの音色ブラウザーがない。computer useのアプリ選択には返された`owner.app_path`を使い、必要に応じて`owner.executable`または`owner.process_id`で対象を絞る。`float-plugin-host`という略称をアプリ名として推測しない。同じプラグインが複数あっても、UUIDを含む完全なタイトルで対象を選ぶ。
3. `get_plugin_editor_snapshot`へインスタンスUUIDを渡し、返された画像を実際に確認する。FloatのPartner内で画像を取得でき、接続先独自のcomputer useは不要である。macOS 14.4以降とWindows 10／11のネイティブ画面に対応する。DAW本体のWebView DOM、`get_plugin_editor_state`、パラメーター一覧からベンダー画面の内容を推測しない。
4. `plugin_editor_input`へ画像の`snapshot_id`と`revision`を`expected_revision`として渡す。座標は画像左上を原点とする0以上1未満の比率で指定する。画像は120秒以内の1回の入力に使え、操作後は必ず取得し直す。失敗応答でも`input_dispatched: true`なら再操作の前に新しい画像を確認する。ライセンス、サンプル不足、読み込み中の表示を確認したら、その状態を区別して扱う。
5. transportを停止し、操作が終わった状態を保存する。`save_plugin_preset`でAU／VST3の音色を保存する。チェーン全体には`save_track_preset`を使う。返却された正確な`preset_id`を保存し、`PLACEHOLDER`や`PENDING`をIDとして使わない。AUとVST3は状態形式が異なるため、保存音色は同じバックエンドと同じプラグインへ読み込む。新しい`observed_revision`から状態を読み直して逐次編集し、古いrevisionを次の編集へ使わない。保存成功後は音色を復元し、対象音域内の発音を確認する。復元後は`open_plugin_editor`で新しいプロセッサーの画面を開き直し、画像と、新しくレンダーした音声の有限値・発音を確認する。画面表示、音色選択、状態保存、復元、発音はそれぞれ結果を確認する。

FloatはACPへプラグイン専用の画像取得と入力ツールを提供する。headless、汎用エディター、未対応OSで取得に失敗した場合は、その制約を伝える。保存済みpresetまたは`get_parameter_metadata`と`set_plugin_parameter`を使い、画面を操作したとは報告しない。ブラウザーだけを操作できるツールでは、別プロセスのベンダー画面を扱えない。

再利用する音色は名前を付けて保存する。有用な楽器・エフェクト・SENDバスの組み合わせは`save_track_preset`で保存する。`list_track_presets`と`search_sounds`で検索し、`load_track_preset`で新しいトラックへ呼び出す。保存音の試聴を検索に使う場合は、その試聴範囲とFXの適用範囲を確認する。

## 測定応答と活動表示のフィールド

共通APIの測定応答では、同じ応答の`revision`（または実際に返った`source_revision`）を測定元のrevisionとして使う。`measurement_revision`は活動表示用の名前であり、すべてのAPI応答に存在するとは限らない。`full_project_analysis`も返った場合だけ使い、存在しないfieldを作らない。判定する場合は同一revisionの`range.start_sample == 0`、`range.end_sample >= project_end_sample`、`truncated == false`をすべて確認する。必要な情報が欠ける場合は全曲検証済みと断定しない。範囲の完全性と`fidelity`による音の再現度は別であり、全曲を覆ってもdegradedなら完全な納品検証ではない。

AUの状態復元後の数値検証には`get_plugin_editor_state`へ`read_live_values: true`を明示する。`value_source: live`だけを実プラグインからの読戻しと扱う。`project_override`は保存された編集指定であり実測ではなく、`unobserved`とnullは未観測である。メタデータの`default_value`を復元後の値として報告しない。読戻しは最大128件の順次観測で、複数値の同時性を保証せず、発音やベンダー画面の検証も代替しない。
