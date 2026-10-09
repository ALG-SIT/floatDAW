# ADR-0026: バックエンドに依存しないプラグインパラメーター address

- 状態: 採用
- 日付: 2026-06-19
- 担当: Float DAWの保守担当者

## 背景

0016と0017では、RT plug-in イベントがenum variantで表す内蔵パラメーターしか指定できなかった。VST3とCLAPは、コールバック経路でメモリ確保せずにバックエンド固有の数値パラメーター IDを指定する必要がある。

## 決定

既存の内蔵パラメーター variantを残したまま、`RtPluginParameter`へ数値型の`ClapParamId(u32)`と`Vst3ParamId(u32)`を追加する。overflow mailboxでは、上位bitにバックエンド namespace、下位bitにネイティブ パラメーター IDを格納した64-bit値でaddressを表す。

`CompiledGraph`は、内蔵variantを既存のstring IDへ解決し、`ClapParamId`を保持中のCLAP chainへ、`Vst3ParamId`をsandbox VST3経路へ送る。

## 理由

バックエンドごとのパラメーター IDを共通イベント addressに保持すれば、既存の内蔵automationを維持しながら、コールバック内のheap メモリ確保なしにネイティブ パラメーターを指定できる。

## 影響

サンプル offset付きイベントからバックエンド固有IDを駆動できる。内蔵automationとoverflow時のcoalescing動作を維持し、将来のSDK-backed VST3も同じイベント address形式を使える。
