# 0067 設計 — トラック gain/pan オートメーション + カーブ形状

作成: Claude (主任開発者, Fable 自身の設計)。対象 HEAD=fbe2e93。
本書は Fable が最終設計責任を持つ。Codex は本設計を忠実に実装する。

## 1. 問題

Phase 6 完了時点で以下2つの語彙欠落が残る。

1. `AutomationTarget` (project.rs:761) は `instance_id / stable_slot_id / plugin_id /
   param_id` の**プラグインパラメータ専用**。トラックの gain(フェーダー)/pan を指す
   表現が構造的に無い。エンジンも automation を processor param にのみバインドする
   (graph.rs:376-417)。→ ミックスの音量/定位の時間変化を人間もAIも書けない。
2. `AutomationPoint` は `at / value` のみ。`SetAutomationCurve` は `point_count` の
   Phase 0 プレースホルダで、カーブ形状 (linear/step/bezier) がデータモデルに無い。
   エンジン `value_at` (graph.rs:2023) は線形補間固定。

いずれも「人間とAIが同じ編集言語を共有する」理念の中核に対する矛盾。

## 2. データモデル設計

### 2.1 AutomationTarget を enum 化

```rust
// project.rs
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutomationTarget {
    /// 既存: プラグインパラメータ。旧構造をこのバリアントへ移行。
    Plugin {
        instance_id: InstanceId,
        stable_slot_id: String,
        plugin_id: PluginId,
        param_id: String,
    },
    /// 新規: トラックのフェーダー(gain, dB ドメイン)。
    TrackFader { track: TrackId },
    /// 新規: トラックのパン (-1.0..=1.0)。
    TrackPan { track: TrackId },
}
```

**後方互換**: 旧プロジェクトの `AutomationTarget` は tag 無しのフラット構造で保存
されている。`#[serde(tag = "kind")]` へ変更すると旧データが読めなくなる。→ カスタム
`Deserialize` (または `#[serde(untagged)]` + 中間表現) を実装し、`kind` フィールドが
無い旧 JSON は `Plugin` バリアントとして読む。schema_version の bump と移行テストで担保。
Default 実装は `Plugin { .. nil .. }` を維持 (既存 Default 呼出し箇所の互換)。

### 2.2 カーブ形状を AutomationPoint へ付与

```rust
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "curve", rename_all = "snake_case")]
pub enum CurveShape {
    /// 既定。この点から次の点まで線形補間。
    Linear,
    /// この点の値を次の点まで保持 (ステップ)。
    Hold,
    /// 3次ベジェ的な緩急。tension: -1.0(緩)..=1.0(急)、0=線形近似。
    Bezier { tension: f64 },
}

pub struct AutomationPoint {
    pub at: ClipPlacement,
    pub value: f64,
    #[serde(default)] // 旧データ(フィールド無し)は Linear
    pub curve: CurveShape,
}
```

`CurveShape` の意味論は「**その点から次の点への区間**の補間方法」。最終点の curve は
無視 (右点が無いため)。`Default for CurveShape = Linear`。

### 2.3 SetAutomationCurve の実体化

現 `SetAutomationCurve { target, point_count }` を廃し、区間カーブ設定コマンドへ:

```rust
pub struct SetAutomationCurve {
    pub target: String,          // 既存の provider-defined target 参照を踏襲
    pub point_index: usize,      // 対象点(この点→次点の区間形状を設定)
    pub curve: CurveShape,
}
```

undo は旧 `curve` 値の復元。`point_count` を参照している箇所 (MCP schema/テスト/UI)
は全て追随。プレースホルダ扱いだったため実利用箇所は限定的な想定 (要確認・全置換)。

## 3. Command 層設計

- `AddAutomationPoint` は `curve: Option<CurveShape>` (default Linear) を任意追加。
  既存呼出し互換のため省略時 Linear。
- **target 文字列の解決**: 既存は `resolve_*` (command.rs:3321-3389) が
  provider-defined `target: String` を `AutomationTarget(Plugin)` へ解決する。
  トラックネイティブ target 用に文字列規約を追加:
  - `"track:<uuid>:fader"` → `AutomationTarget::TrackFader { track }`
  - `"track:<uuid>:pan"`   → `AutomationTarget::TrackPan { track }`
  - 既存のプラグイン target 文字列規約は不変 (後方互換)。
- `AddAutomationPoint` 適用時、track ネイティブ target ではレーン作成時の
  `timebase` は Musical 既定。lane 作成/検索は既存ロジックを再利用しつつ、
  target 一致判定を enum 対応に拡張。
- capability/diff/undo: 既存 automation コマンドと同一クラス。RoutingViolation 等の
  新規エラーは不要。`InvalidAutomationTarget` を track uuid 不正時にも流用。

## 4. エンジン設計 (graph.rs)

### 4.1 カーブ補間 (value_at)

`CompiledAutomationPoint` に `curve: CurveShape` を追加。`value_at` の区間補間を差替え:

```rust
let amount = position as f64 / span as f64; // 0..=1
let v = match left.curve {
    CurveShape::Hold   => left.value,
    CurveShape::Linear => left.value + (right.value - left.value) * amount,
    CurveShape::Bezier { tension } => {
        // tension を制御点に写像した 1D 3次ベジェ (単調, RT安全, 分岐/割算のみ)
        let t = amount;
        let k = tension.clamp(-1.0, 1.0);
        let shaped = cubic_ease(t, k); // 下記
        left.value + (right.value - left.value) * shaped
    }
};
```

`cubic_ease(t,k)`: `k=0` で `t` (線形)、`k>0` で ease-in 寄り、`k<0` で ease-out 寄りの
単調写像。実装は `t*t*(3-2*t)` (smoothstep) と `t` の線形ブレンド等、**RT で alloc/
分岐最小・NaN 不生成**であること。数値テストで単調性と端点(0→0,1→1)を検証。

### 4.2 トラックネイティブ target のバインド

現状 compile (graph.rs:376) は lane を processor param にのみ結ぶ。enum 対応で分岐:

- `AutomationTarget::Plugin{..}` → 現行どおり processor param に `CompiledAutomation`。
- `AutomationTarget::TrackFader{track}` / `TrackPan{track}` → **新しい束縛先**
  `CompiledTrackParam { kind: Fader|Pan, points, write_state, manual_value }` を
  当該 CompiledTrack に格納。ミキサーのフェーダー/パン適用点 (graph.rs:1752
  `apply_gain(*left, gain*left_pan)` / `apply_gain(*right, gain*right_pan)`) で、
  静的 gain/pan の代わりに **サンプル位置の rendered_value を用いる**。
  - Fader は dB→gain 変換 (`db_to_gain`) をパン適用前に行う。
  - Pan は等パワー則 (既存のパン計算則に一致させる。現行 left_pan/right_pan 算出を再利用)。
  - automation 非設定トラックは従来の静的値 (ゼロ alloc, 追加コスト無し)。

RT 制約: 既存 automation と同じ atomic (write_state/manual_value) 機構を踏襲。
per-sample の値取得は既存 `rendered_value(sample)` と同形。**alloc 0 を維持**。

### 4.3 タッチ/ラッチ書込み

トラック target でも既存 AutomationWrite (Touch/Latch/…) 経路を通せるようにする
(UI フェーダー操作の write automation)。今バッチでは最低限 read 再生を必須とし、
write は既存機構の配線のみ (UI 側 write トリガは 0067 UI 範囲で任意)。

## 5. schema / MCP / 永続化

- `float-persist` `SCHEMA_VERSION` を +1。移行: `curve` 欠落点→Linear、旧
  `AutomationTarget`(tag無し)→`Plugin`。既存の schema 1..N 移行テスト群に追加。
- `float-tools` `COMMAND_SCHEMA_VERSION` を 8→9。`SetAutomationCurve` の JSON schema と
  `AddAutomationPoint`/target 文字列規約の記述を更新。MCP スキーマ回帰テスト追随。
- `JsonSchema` 導出は enum 化で自動更新されるが、生成スナップショットテストがあれば更新。

## 6. UI (apps/desktop) — 0067 の UI 範囲

0062 のオートメーションレーン機構を流用し、パラメータピッカに
「トラック: Volume / Pan」を追加 (エフェクトパラメータと並ぶ選択肢)。target 文字列は
`track:<uuid>:fader` / `track:<uuid>:pan` を生成。点の右クリック等でカーブ形状
(Linear/Hold/Bezier) を選択し `SetAutomationCurve` を発行。描画は区間ごとに
選択カーブでポリラインを近似 (Bezier は数点サンプルした折れ線で可)。

※ 0067 の core/engine は Codex Sol、UI 追加は Codex 完了・マージ後に Fable が判断
(小さければ Fable 直接、量が出れば Antigravity へ分離)。

## 7. 受け入れ条件 (acceptance)

**中核(必須, これが閉じないと partial=失敗):**
1. トラックの Volume と Pan に対しオートメーション点を追加でき、**エンジン再生で実際に
   音量/定位が時間変化する**こと (数値/レンダリングテストで検証)。
2. カーブ形状 Linear/Hold/Bezier が `value_at` に反映され、区間補間が形状どおりに
   変わること (単調性・端点・Hold のステップを数値テスト)。
3. 旧プロジェクト (curve 無し・旧 AutomationTarget) が **後方互換でロード**でき、
   Linear/Plugin として正しく解釈される移行テストが緑。

**周辺(必須):**
4. `cargo build / clippy --workspace -D warnings / fmt --check / test` 全緑、RT alloc 0 維持。
5. `tsc -b / npm run build / vitest` 全緑。
6. MCP COMMAND_SCHEMA_VERSION=9、schema 回帰テスト更新済み。

## 8. 変更禁止 / 対象外

- 0068(MIDI CC/PB)・0069(クロスフェード)・0070(拍子)・0071(メーター)・0072(D&D) の領域。
- ルーティング/センド (0065)・サイクル(0064) のロジック変更禁止 (呼出しは可)。
- write automation の UI トリガ整備は任意 (read 再生が必須)。
- App.tsx の大規模分割は行わない (最小限の追加のみ)。

## 9. 想定リスクと Fable の判断

- enum 化の serde 後方互換が最大リスク → カスタム Deserialize + 移行テスト必須。
  Codex が untagged で楽をして旧データを壊す事故を防ぐため、移行テストを acceptance に固定。
- Bezier の RT 安全性 (割算/NaN) → 実装を smoothstep ブレンドに限定し数値テストで担保。
- パン則の二重定義 → 既存ミキサーのパン算出を**再利用**し新規則を作らない。
