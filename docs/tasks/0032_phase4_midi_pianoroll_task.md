# タスク0032: Phase 4 MIDI + ピアノロール

担当: **Antigravity(agy)ドラフト → Codex 仕上げ**。設計書 v3 Phase 4「MIDI・ピアノロール」。前提: 既存 `crates/float-core`(Command/CommandBus/Project/Clip モデル)、`crates/float-engine`(RT グラフ・イベント)、`apps/desktop`(WebGL2 タイムライン UI)。

## 0. スコープと境界(厳守)

MIDI ノートの**データモデル・編集 Command・エンジンのノートイベント配線・ピアノロール UI** を追加する。変更してよい crate: `crates/float-core`(MIDI データ + Command)、`crates/float-engine`(ノートイベント → インストゥルメント/内蔵シンセへの配線)、`apps/desktop`(ピアノロール UI)、`crates/float-tools`(**MIDI Command を Tool API/published schema に載せる登録部分と `COMMAND_SCHEMA_VERSION` bump のみ**。0029 が入れた semantic/embedding 経路のロジックは変更しない)。**`crates/float-au`・`crates/float-plugin`・`crates/float-plugin-sandbox`・`crates/float-ml`・`apps/ml-worker` には触れない**(0031 が並行で plugin 系を触る)。

**核:**
1. **MIDI データモデル**: MIDI クリップ / ノート(pitch/velocity/start/duration、musical time)を `float-core` の Project モデルに追加。既存の clip/time モデル(sample/musical)と整合。
2. **編集 Command**(AI/人間同型・CommandBus 5段・undo・注入境界・schema): ノート追加/削除/移動/長さ変更/velocity 変更等。`COMMAND_SCHEMA_VERSION` を bump。既存の Command 規約(availability / policy / StructuredDiff)に完全準拠。
3. **エンジン配線**: MIDI ノート → ブロック内 note-on/off イベントへ変換し、内蔵インストゥルメント(最小の内蔵シンセ or 既存の音源経路)へ流す。**RT callback で alloc/lock しない。allocation-gated を壊さない。** BlockEvent 方式(sample offset)に写像。
4. **ピアノロール UI**(desktop): ノートの表示・追加・移動・長さ変更を Command 発行で行う。既存タイムライン UI と一貫。

## 1. 不変制約(絶対)

- 変更範囲: float-core / float-engine / apps/desktop のみ。plugin 系・意味層・ml に触れない。
- **RT 聖域**: ノートイベントのRT配線で callback 内 alloc/lock/syscall 禁止。既存 allocation-gated テスト(`builtin_effect_callback_path_is_allocation_free` 等)を違反0で維持し、MIDI note イベント経路にも allocation-gated テストを追加。
- **Command 同型規律**: MIDI Command も UI/AI 同一経路・undo・履歴・注入境界(トラック/ノート名にツール風指示を入れても権限昇格しない)を満たす。
- `unsafe` を書かない。workspace lint 尊重。`cargo fmt`/`clippy --workspace --all-targets -- -D warnings` 通過。desktop `npm test`/`tsc -b`/`build` 通過。
- 決定性: 同一 MIDI + 同一グラフで bit-exact レンダ(内蔵シンセが決定的であること)。

## 2. 成果物

- MIDI データモデル + Command + エンジン note 配線 + ピアノロール UI。
- テスト: モデル roundtrip(save/load)/ 各 Command の CommandBus 適用・undo / 注入境界 / note イベント RT allocation-gated / 内蔵シンセ決定性 / desktop ピアノロール UI(npm test)。
- 報告書 `docs/reports/0032_phase4_midi_pianoroll.md`(ステータス・受け入れマトリクス・テスト名・検証結果・未達正直列挙・引き継ぎ)。
- 必要なら ADR(MIDI データモデル / note イベント写像 / 内蔵インストゥルメント方針)。

## 3. 受け入れ条件(テスト名付き)

1. MIDI クリップ/ノートモデルが project.json roundtrip。
2. MIDI 編集 Command が CommandBus 5段・undo・schema(version bump)・注入境界を満たす。
3. note イベントが RT でインストゥルメントへ配線され、allocation-gated 違反0(新規テスト含む)。
4. 内蔵シンセ決定性(bit-exact)。
5. ピアノロール UI が Command 発行で編集できる(desktop npm test)。
6. `cargo build/test/clippy/fmt --workspace` PASS(必要なら `TMPDIR=/private/tmp`)。desktop `npm test`/`tsc -b`/`build` PASS。
7. plugin 系/意味層/ml 未変更(`git status`)。

## 4. 報告書書式

冒頭ステータス。受け入れマトリクス。追加/変更ファイル。RT 不変・Command 同型の担保方法。未達・既知の限界(内蔵シンセの簡素さ等)。引き継ぎ。

作業完了後コミットしないこと。報告書必須。web 調査可。
