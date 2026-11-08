# Music: native lane と project loop・MIDI・child 復帰の結合

## 変更範囲

Music の project loop 構造検証で VST3/AU parameter lane を許可する。実インスタンスの catalog、値 domain、writable/read-only flags、静的 latency の既存検証は省略しない。retained CLAP の loop と未資格の self-CLAP mixed chain、AU instrument parameter lane/bypass の拒否は維持する。動的 PDC は追加しない。

native lane の epoch readiness は、実際に native packet に格納する epoch と照合する。Music の timeline epoch は loop wrap で進むが、transport epoch は進まない。この二つを混同すると、最初の wrap 後から lane の送信だけが止まっていた。

## 生成 lane と manual control の区別

停止時の epoch reset は未処理 packet を退役させる。最後の playing packet がまだ Ready の場合、生成 lane の値まで未適用 manual control として扱われ、以後の state capture が失敗していた。owned child pause、lane edit/adoption、復帰、直後の stop/save で到達を確認した。

各 input ring slot に bounded な origin bitset を保持する。生成 lane だけの packet は retained content time から再評価できる。manual、mixed、未分類 origin の退役は従来通り session-bound uncertainty を残す。後の音声 receipt を manual edit の適用証拠とは扱わない。slot 再利用時に provenance を reset する。手動 setter/preview/初期値の経路は manual のままである。追加領域は固定長で、callback の allocation、free、wait を追加しない。同一 source から parent と child helper を再構築して検証する。

## 有限の受け入れ試験

既存の native-public、SDK、foreign-cycle、protocol helpers を用いる。

- Apple LowPass と実 SDK AGain: public command で lane と 460–537 sample の project loop を設定する。128-frame callback を 24 回描画し、全 PCM、128-frame IPC PDC、wrap を含む全 parameter offset/value、callback あたり 1 packet、underrun 0、wet と同じ de-click/PDC を施した dry との差を照合する。未知 ID、範囲外、AGain read-only meter の混合 batch は document/revision を変更せず拒否する。
- BuiltIn synth → Apple LowPass、および既存の実 SDK Note Expression Synth → Apple LowPass: 独立した source PCM と 1-frame AU reference で全 PCM を照合する。RT でも PCM、packet、post-FX の prefix/content-time parameter offsets を照合する。SDK instrument の note on/off と初回 channel setup は packet 内容と完全照合する。SDK synth は既定の brown noise が rand() を使うため、既知の実 Noise Volume parameter (ID 1) のみ 0 にして独立 instance の PCM oracle を決定的にする。
- owned protocol child を記録済み PID だけ STOP/CONT し、active native lane の edit/adoption と復帰を確認する。callback は 100 ms 未満、allocation/free 違反 0、復帰後は source と transport が進み、lane 値と全 stereo PCM が一致する。document は変わらず、stop 後の保存に incomplete/deferred が残らない。
- sandbox の provenance test は generated-only と manual mixed を区別し、slot 再利用後の manual 拒否も確認する。既存の unknown/manual retirement の負対照は残す。

実行時の即時 exit、raw log、実行前後の source SHA は coordinator の `combined-native` evidence に保持する。元 native automation 試験の SDK 環境不足による失敗も保持し、単件の corrected retry を suite 全体の成功とは扱わない。今回の sandbox suite は required SDK bundle を broad command 自体に指定して再実行する。

## 境界

全 backend/plugin の資格ではない。GUI、実 audio device、installed application/default flow、combined 独立 review と repository full gates は coordinator の受け入れ項目として残す。原本 plugin bundle、app、楽曲、設定、Vault は変更しない。
