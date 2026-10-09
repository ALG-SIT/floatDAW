# ADR-0090: Samplerのmedia参照をプロジェクト modelで管理する

- 状態: 採用
- 日付: 2026-09-19
- 実装日: 2026-09-19（Phase 0090）
- 担当: Float DAWの保守担当者

## 背景

Phase 0090で、scalar パラメーターだけを状態として持つ合成drum kit `float.drums`を追加した。次に追加するinstrumentはサンプルを再生するdrum machineで、その後に汎用samplerが続く。これらは、プロジェクト所有audioへの参照を必要とする最初のbuilt-in instrumentである。既存プラグイン modelでは、そのmedia参照をどこに置くか定義していなかった。

関係する制約は次のとおり。

- 現在状態の正は`project.json`である（v3 §2）。`Project::validate`は、audio クリップの`media_id`がpoolに存在しない場合に既に拒否する（`crates/float-core/src/project.rs`）。参照切れはランタイムで初めて現れる問題ではなく、プロジェクト modelの検証 エラーである。
- プラグインの保存状態はBLAKE3 ハッシュで参照する内部が観測できない blobである（`PluginInstance::state_ref`から`StateBlobRef`）。`float-core`はblobの中を調べず、`float-persist`はハッシュ検証だけを行う。
- 遅延GC（`crates/float-persist/src/gc.rs`）はmedia pool内の各`MediaAsset::proxy_ref`とプラグインの`state_ref` ハッシュからlivenessを判定する。現状、pool内assetを削除する処理はないため、pool内assetは回収されない一方、blobに隠れたmedia IDも検出できない。
- グラフ compilerはaudio クリップ再生用の`PlaybackMedia`（`HashMap<MediaId, MediaBuffer>`）を既に受け取る。Sampler用バッファーも非RT側でcompile時に解決できる。
- UI、AI、MCPはCommand経由以外でプロジェクト 状態を変更しない（v3 §4）。Batchはall-or-nothingである。

## 決定

Built-in instrumentが参照するmediaは、プラグイン インスタンスに属するプロジェクト modelの型付きfieldとして保存し、専用Commandで設定する。内部が観測できない 状態 blobには、`float-core`が理解する必要のないscalar パラメーターとDSP 状態だけを保存する。

1. `PluginInstance`に順序付きで検証可能なmedia reference一覧を追加する。各padまたはzoneは既存`MediaId`を一つ参照する。この一覧をプロジェクトへシリアライズし、`schema_version`の管理対象にする。
2. `Project::validate`は、audio クリップと同様に、プラグイン media referenceがpool内にない場合に拒否する。
3. referenceの設定・解除Commandを追加する。他のCommandと同じく検証、diff、権限、Undoを備え、pad assignmentを書き換える別経路を設けない。
4. `GraphCompiler`は既に受け取っている`PlaybackMedia`から各referenceを解決し、compiled プロセッサーを公開する前にバッファーを設定する。mapで解決できない場合は`plugin_media_missing`の`GraphCompileWarning`を出し、そのpadを合成voiceで鳴らす。グラフ全体を失敗させない。

   実装では、当初の「padをsilenceへ機能制限する」という記述より改善した。`float.drums`は全padに合成voiceを持つため、mediaなしでプロジェクトを開いてもkitを鳴らせる。代替処理を持たないinstrumentではsilenceが適切な機能制限である。
5. メディアバッファーは非RT側で作った変更不可の共有データとしてRTプロセッサーへ渡す。サンプラーのパッドにはメモリへ読み込み済みのバッファーを使う。アンダーランが起こり得るストリーミングプロキシは使わない（`MediaBuffer::is_resident`）。
6. Media pool assetにはimport元のファイル名`MediaAsset::display_name`を保存する。二つの参照先はいずれもcontent ハッシュであるため、表示名がなければslotにハッシュしか表示できない。

## 理由

プロジェクト modelに参照を置けば、既存の`Project::validate`とGCが参照を認識できる。内部が観測できない プラグイン 状態を解析する別機構や、パスでmediaを直接参照する仕組みを増やさずに済む。

## 影響

- dangling referenceをレンダリング時の無音として残さず、クリップと同じmodel層で検証 エラーにできる。
- Pad assignmentはスキーマ付きのfirst-class CommandとしてAIとTool APIから扱える。内部が観測できない blobを書き換える必要がない。
- `float-persist`にinstrument 状態のparserを追加せず、既存のプロジェクト model走査でGC livenessを保てる。
- 汎用samplerも同じmedia reference機構を使う。
- `schema_version`を上げ、referenceなしの旧プロジェクトを読み込むmigrationとsave/load round-trip テストを追加する。
- `RtPluginProcessor::builtin`はID、サンプル レート、パラメーターしか受け取らないため、resolved バッファーを渡す別構築経路が必要である。プロセッサー poolのadoption判定ではmedia referenceの変更もプロセッサー変更として扱う。
- Kitのバッファーでcompiled グラフ メモリが増えるため、プラグイン インスタンスはバッファーをコピーせずshared 所有権する。
- `MediaAsset::display_name`も同じスキーマ更新に含める。更新前にimportしたassetは短いハッシュ prefixを表示する。
- Import形式はWAVに限らない。`MediaImportService`はWAV、AIFF、FLAC、MP3、M4A familyをdecodeする。したがって同梱kitはCC0のFLAC原本を加工せず含める（WAVなのはproxyだけ）。以前の「WAVのみ」という説明は誤りだった。

## 検討した代替案

- **内部が観測できない 状態 blob内にmedia IDを保存する:** スキーマ変更や新Commandが不要で実装は簡単だが、Coreが参照切れを拒否できず、GCも参照を認識できない。AIも許可されていないblob編集を必要とするため採用しない。
- **Pool assetでなくファイル パスをサンプルに使う:** media poolのハッシュ、proxy変換、relink機能を迂回し、poolが防ぐプロジェクト非portable状態を作るため採用しない。
- **Media poolとは別にサンプル poolを設ける:** 所有権、ハッシュ、proxy、storage mode、relinkを既に扱うmedia poolと同じ機構を重複させるため採用しない。
