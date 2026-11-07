# Musicプロファイルの内蔵processor bypass

## この実装単位の契約

`SemanticMusicMaking` は内蔵processorのbypassを受け付ける。旧strictプロファイルと既定コンストラクタの選択は変更しない。foreign processorのbypassは引き続き拒否する。既存のMusicループ条件（内蔵processor、非looped audio clip、own-fader automation等）は、processorのenabled状態を理由には拒否しない。他の制約は維持する。

bypassはchainからの削除ではない。内蔵DSPへ音声を渡さず、その信号履歴を保持する。宣言済みlatencyはsemantic IRとPDCに残し、同じ位置のdry delayが実際の音声にも加える。これによりAudio、Bus、Masterでの到着時刻と下流automationのcontent timeが一致する。従来のchain末尾の補償だけでは、Masterのbypassとchain内のcontent timeを満たせない。

## 所有権と切り替え

- dry delayは非RTのcompileで確保し、graph audio payload予算とdelay上限を検査する。callback内で確保・lockを追加しない。
- active時もdry delayに入力を渡し、切り替え直前のdry履歴を保持する。bypass時はDSP自体へ音声を渡さない。
- poolが同じDSP instanceをadoptした場合だけdry delayも共有する。共有状態は既存のrendering state leaseに従う。proposalの不採用がlive DSPやdry履歴を書き換えることはない。
- Musicのbypass変更では、同一DSPと固定latencyを持つ既存PDC履歴を保持できる。公開graphの切り替えには従来のde-clickが適用される。瞬時切り替えやclick-freeな任意foreign processor切り替えを保証するものではない。
- 保存は既存のstate capture経路を利用する。内蔵EQのbypass保存、再読込、再enableを検証する。メディアはテスト内の同じ`PlaybackMedia`を再利用しており、disk media再hydrationの検証ではない。DSPの過渡的な音声履歴を永続化する契約は追加しない。

## 検証範囲と残る依存

public `EngineService`からAudio/Bus/Masterの非ゼロlatency bypass、fader content time、EQのactive/bypass/re-enableと保持state、保存・再読込、Music混合ループのdry参照比較、unsupported foreign bypassを含むBatchのatomic拒否を検証する。callback比較にはallocation gateを付ける。

この単位は新engine移行全体、多core性能、実device、foreign bypassの認定ではない。次の独立した単位はforeign processorのdry-path / latency / MIDI / sandbox state契約とpublic service回帰の実装である。Masterを含むMusic graphとworker poolの適合は別途必要であり、boot/default選択を変更しない。
