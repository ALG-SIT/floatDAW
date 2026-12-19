---
name: sound-selection
description: トラックの役割と制作条件に合う音源、パッチ、登録サンプル、奏法、音の性格を選ぶ。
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

## 外部音源の優先

楽器パートの作成や音源選びでは、外部音源（AU・VST3・CLAP）が入っていれば、内蔵音源よりまず外部音源を選ぶ。内蔵音源は、合う外部音源がないとき、または利用者が内蔵音源を名指ししたときだけ使う。

`list_sounds` は、登録済みの外部音色がある外部音源を先頭、次に未登録だが入っている外部音源（`sound_status: "unregistered"`）、最後に内蔵音源を並べる。続きは `next_offset`、外部候補が少ないときは `plugin_scan` を確認する。登録済みの音色は `list_plugin_presets` や `search_plugin_sounds` で探し、`get_plugin_sound` で解析値と試聴条件を読んで `load_plugin_sound` または `load_plugin_preset` で同じプラグインのインスタンスへ読み込む。類似度は検索の順位であり、音質の採点ではない。

外部音源が鳴らない、または音色が未登録のときは、内蔵音源へ逃げたり「音色を選んでください」と利用者に頼んで止まったりせず、次の手順で自分で進める。

1. `open_plugin_editor` で対象インスタンスのプラグイン画面を開く（`kind: "native"` を確認する）。
2. `get_plugin_editor_snapshot` で画面の画像を取得して実際に確認する。
3. `plugin_editor_input` でベンダーの音色ブラウザーを操作し、依頼に合う音色を選ぶ。操作のたびに画像を取り直して確認する。
4. 鳴ることを確かめる（発音・試聴・レンダー確認）。`retry_hint` が返る場合は少し待って測り直す。
5. 再生を止め、`save_plugin_preset`（AU・VST3）でその音色をFloatの音色として名前を付けて登録する。
6. 登録した音色を使ってトラックを作り（または復元し）、発音を確認する。

名指しされた外部プラグインは無断で差し替えない。保存済みの試聴音は、現在の環境でサンプルやライセンスを復元できた証拠にはならない。候補を試すためだけのトラックは作らない。

捕獲に失敗した音色の状態データだけを探す場合は `include_unready: true` を使う。プラグイン画面で音色を選んだ直後は、再生を止めて保存または画面を閉じ、`get_plugin_sound_capture_status` が `pending: 0, active: false` になるまで捕獲を待つ。ベンダーのプリセットファイルには `list_plugin_presets` と `load_plugin_preset` を使う。この読み込み経路はVST3を対象にする。マスターでは `save_track_preset` の代わりに、対応する各プラグインで `save_plugin_preset` を使う。

パラメーターを編集するときは `get_parameter_metadata` の値域を使う。`set_plugin_parameter` に正確な `parameter_id`、または `instance_id` と完全一致の `name` を渡す。同名候補が返った場合は正確なIDを選び、現在のrevisionで編集する。

`trigger_instrument_note`と`preview_plugin_editor_parameter`は一時的な試聴である。試聴の音符をreleaseし、採用する値はCommandで反映する。音色のロード後は以前の音声測定を使わず、新しいrevisionをレンダー・測定してから完了を報告する。測定結果には`measurement_revision`、対象、`range`、`fidelity`、`truncated`を付け、現在の`observed_revision`と混同しない。部分解析から全曲の音質を推測しない。

## 保存した音とループ

作曲・編曲・音色選びでループやワンショットが役割に合う場合は、検索指示を待たず登録サンプルも検討する。単純なゲイン・パラメーター変更に検索を足さず、サンプル禁止と指定音源・プラグインを優先する。Partnerでは`find_tools`の`query: "registered samples"`で操作を発見し、共通APIではツール一覧とschemaを取得する。

登録フォルダーには`search_loop_library`を使い、役割・音の性格・ループ／ワンショットを短いqueryにする。既知のプロジェクトのテンポ・調性は、取得したschemaが対応する条件へ渡す。未確認の調性や解析値を捏造しない。候補は`inspect_loop_library_item`で長さ・形式・レベルと利用できるテンポ／調性の根拠を確認する。類似度、ファイル名、推定テンポ／調性は適合の保証ではない。検索方法とモデルの利用可否を読み、名前によるfallbackを音声の一致や試聴と説明しない。候補なし・不確実・未利用なら理由を伝え、適した別素材か許可されたMIDIへ進む。最上位という理由だけで取り込まない。適合のためのテンポ変更やピッチ補正を自動で行わない。

`search_sounds`は登録ループに加え保存音色・トラックプリセットを横断する検索に使う。`query`は文章、`source_id`は既存ループ・保存音色・トラックプリセットの音声であり、どちらか一方を指定する。`kind`は検索先を絞る。類似度は音の良し悪しや正解の確率ではない。モデルが使えない場合は検索方法と理由を読み、名前による一致を音声の一致と説明しない。

ループは`load_loop_into_track`へ検索結果の安定ID、読み込み先、位置、現在のrevisionを渡す。返されたjobを`get_import_status`で完了まで確認し、実際のクリップ位置と音声を確かめる。取り込みの完了でrevisionが進むため、別の編集を並行して送らず、完了後の状態を取得してから次の編集を行う。プラグインは挿入後に音色を読み込み、実際の発音を確認する。`list_plugin_presets`、`search_plugin_sounds`、`load_plugin_preset`、`load_plugin_sound`のschemaを必要に応じて取得する。

## プラグイン画面の確認と編集

1. `inspect_track`で対象の完全なインスタンスUUIDと現在のrevisionを取得し、`open_plugin_editor`へ渡す。desktop shellがない場合や表示に失敗した場合はエラーを読み、表示できたと報告しない。
2. 応答の`kind`と`window_title`を確認する。`native`は`float-plugin-host`プロセスのベンダー画面、`generic`はFloatのパラメーター画面である。汎用画面にはベンダーの音色ブラウザーがない。computer useのアプリ選択には返された`owner.app_path`を使い、必要に応じて`owner.executable`または`owner.process_id`で対象を絞る。`float-plugin-host`という略称をアプリ名として推測しない。同じプラグインが複数あっても、UUIDを含む完全なタイトルで対象を選ぶ。
3. `get_plugin_editor_snapshot`へインスタンスUUIDを渡し、返された画像を実際に確認する。FloatのPartner内で画像を取得でき、接続先独自のcomputer useは不要である。macOS 14.4以降とWindows 10／11のネイティブ画面に対応する。DAW本体のWebView DOM、`get_plugin_editor_state`、パラメーター一覧からベンダー画面の内容を推測しない。
4. `plugin_editor_input`へ画像の`snapshot_id`と`revision`を`expected_revision`として渡す。座標は画像左上を原点とする0以上1未満の比率で指定する。画像は120秒以内の1回の入力に使え、操作後は必ず取得し直す。失敗応答でも`input_dispatched: true`なら再操作の前に新しい画像を確認する。ライセンス、サンプル不足、読み込み中の表示を確認したら、その状態を区別して扱う。
5. transportを停止し、操作が終わった状態を保存する。`save_plugin_preset`でAU／VST3の音色を保存する。チェーン全体には`save_track_preset`を使う。返却された正確な`preset_id`を保存し、`PLACEHOLDER`や`PENDING`をIDとして使わない。AUとVST3は状態形式が異なるため、保存音色は同じバックエンドと同じプラグインへ読み込む。新しい`observed_revision`から状態を読み直して逐次編集し、古いrevisionを次の編集へ使わない。保存成功後は音色を復元し、対象音域内の発音を確認する。復元後は`open_plugin_editor`で新しいプロセッサーの画面を開き直し、画像と、新しくレンダーした音声の有限値・発音を確認する。画面表示、音色選択、状態保存、復元、発音はそれぞれ結果を確認する。

FloatはACPおよびPartnerへプラグイン専用の画像取得と入力ツール（`get_plugin_editor_snapshot` / `plugin_editor_input`）を提供する。headless、汎用エディター、未対応OS、またはネイティブ画面・状態保存が未対応の形式（CLAP等）で取得・保存に失敗した場合は、その制約を伝える。保存済みpresetまたは`get_parameter_metadata`と`set_plugin_parameter`を使い、画面を操作したとは報告しない。ブラウザーだけを操作できるツールでは、別プロセスのベンダー画面を扱えない。

再利用する音色は名前を付けて保存する。有用な楽器・エフェクト・SENDバスの組み合わせは`save_track_preset`で保存する。`list_track_presets`と`search_sounds`で検索し、`load_track_preset`で新しいトラックへ呼び出す。保存音の試聴を検索に使う場合は、その試聴範囲とFXの適用範囲を確認する。

## 測定応答と活動表示のフィールド

共通APIの測定応答では、同じ応答の`revision`（または実際に返った`source_revision`）を測定元のrevisionとして使う。`measurement_revision`は活動表示用の名前であり、すべてのAPI応答に存在するとは限らない。`full_project_analysis`も返った場合だけ使い、存在しないfieldを作らない。判定する場合は同一revisionの`range.start_sample == 0`、`range.end_sample >= project_end_sample`、`truncated == false`をすべて確認する。必要な情報が欠ける場合は全曲検証済みと断定しない。範囲の完全性と`fidelity`による音の再現度は別であり、全曲を覆ってもdegradedなら完全な納品検証ではない。

AUの状態復元後の数値検証には`get_plugin_editor_state`へ`read_live_values: true`を明示する。`value_source: live`だけを実プラグインからの読戻しと扱う。`project_override`は保存された編集指定であり実測ではなく、`unobserved`とnullは未観測である。メタデータの`default_value`を復元後の値として報告しない。読戻しは最大128件の順次観測で、複数値の同時性を保証せず、発音やベンダー画面の検証も代替しない。
