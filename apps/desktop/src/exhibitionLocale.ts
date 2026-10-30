export type ExhibitionLanguage = "ja" | "en";
export function exhibitionLanguage(value: unknown): ExhibitionLanguage { return value === "en" ? "en" : "ja"; }

export const exhibitionText = {
  ja: {
    welcomeTitle: "音楽が生まれる、\nその瞬間を。", welcomeDescription: "あなたのイメージから、AIとつくる小さな一曲。\n音符が並び、音が重なる。その過程も、楽しもう。",
    begin: "作曲をはじめる ↗", duration: "8小節のオリジナル曲 · 約3〜5分の体験", openDemo: "完成済みデモを開く →", credit: "Claude Opus 5.5が制作", footer: "人とAIが、同じ編集言語で音楽をつくる。",
    choiceTitle: "どんな音楽にしよう？", choiceLead: "おまかせでも、ひとことのイメージからでも。", back: "← 戻る", backChoice: "← 選び方に戻る",
    defaultTitle: "おまかせでつくる", defaultDescription: "AIに最初のアイデアをゆだねる。\n明るいエレクトロポップから始めます。", defaultAction: "このまま作曲する ↗",
    requestChoice: "イメージを伝える", requestDescription: "好きな雰囲気やジャンルをひとこと。\nあなたのリクエストが、曲の出発点に。", requestAction: "リクエストを入力 →",
    requestTitle: "どんな景色が、聴こえる？", requestLead: "ジャンル、気分、思い浮かぶ景色。自由に書いてみてください。", requestLabel: "作りたい曲のリクエスト", placeholder: "たとえば、夜の街を歩きながら聴きたい、落ち着いたジャズ。",
    requestHint: "8小節の短い曲をつくります。\n入力したリクエストは、作曲のためCodexに送信されます。", submit: "このイメージで作曲する ↗", defaultPrefix: "おまかせのイメージ：",
    suggestions: ["星空とエレクトロニカ ＋", "放課後のポップス ＋", "雨のカフェとジャズ ＋"], prompts: ["星空の下で聴く、やさしく幻想的なエレクトロニカ", "放課後に走り出したくなる、明るく爽やかなポップス", "雨のカフェでくつろぐ、落ち着いたジャズ"],
    replay: "もう一度再生", home: "ホームへ戻る", stop: "停止", previous: "前の曲を見る →", inProgress: "進行中の曲を見る →", parts: "パート", preparing: "準備しています", preparingCopy: "デモのコピーを開いています", preparingDescription: "今回だけのプロジェクトを開きます。", preparingPoem: "まっさらな譜面に、最初の一音を。", preparingHint: "Float DAWを準備しています", offline: "展示システムへの接続を確認しています。", connectionError: "展示システムと通信できませんでした。少し待ってもう一度お試しください。",
    steps: ["01 リズムと和音", "02 メロディー", "03 ミックス", "04 測定と再生"],
    defaultPrompt: "明るく前向きなエレクトロポップ。覚えやすいメロディーと、後半に少し変化のある曲。",
    showcaseTitle: "AIが制作した完成済みデモ", showcaseDescription: "再生や編集を自由にお試しください。ホームに戻って開き直すと、元の状態に戻ります。",
  },
  en: {
    welcomeTitle: "Be there when\nmusic begins.", welcomeDescription: "A little idea becomes a piece of music, with AI.\nWatch the notes appear. Hear the layers come together.",
    begin: "Start composing ↗", duration: "An original 8-bar piece · About 3–5 minutes", openDemo: "Explore a finished demo →", credit: "Created by Claude Opus 5.5", footer: "People and AI, making music in the same editing language.",
    choiceTitle: "What shall we make?", choiceLead: "Leave it to AI, or start with a little inspiration.", back: "← Back", backChoice: "← Back to choices",
    defaultTitle: "Surprise me", defaultDescription: "Let AI find the first idea.\nStart with bright, upbeat electropop.", defaultAction: "Start composing ↗",
    requestChoice: "Share an idea", requestDescription: "A mood, a genre, or a scene.\nYour request is where the music begins.", requestAction: "Write a request →",
    requestTitle: "What does your idea sound like?", requestLead: "Describe a genre, a feeling, or a scene. Make it yours.", requestLabel: "Your musical request", placeholder: "For example, calm jazz for a walk through the city at night.",
    requestHint: "We will make a short, 8-bar piece.\nYour request is sent to Codex to compose the music.", submit: "Compose from this idea ↗", defaultPrefix: "Our starting idea: ",
    suggestions: ["Starlit electronica ＋", "After-school pop ＋", "Rainy café jazz ＋"], prompts: ["Gentle, dreamy electronica under a starry sky", "Bright, fresh pop that makes you want to run home after school", "Relaxed jazz for a rainy afternoon in a café"],
    replay: "Play again", home: "Back to home", stop: "Stop", previous: "View the previous piece →", inProgress: "View the session in progress →", parts: " parts", preparing: "Getting things ready", preparingCopy: "Opening a fresh demo copy", preparingDescription: "Opening a project for this session.", preparingPoem: "A blank canvas. The first note awaits.", preparingHint: "Preparing Float DAW", offline: "Checking the exhibition connection.", connectionError: "Could not reach the exhibition. Please wait a moment and try again.",
    steps: ["01 Rhythm & chords", "02 Melody", "03 Mix", "04 Measure & play"],
    defaultPrompt: "Bright, uplifting electropop, with a memorable melody and a little variation in the second half.",
    showcaseTitle: "A finished piece, created with AI", showcaseDescription: "Play and edit freely. Return home and reopen the demo to restore the original.",
  },
} as const;

export function exhibitionStatusText(language: ExhibitionLanguage, status: string, step: number, showcase: boolean): [string, string] | undefined {
  const copy = exhibitionText[language];
  if (showcase && status === "complete") return [copy.showcaseTitle, copy.showcaseDescription];
  if (language === "ja") return undefined;
  const phases: [string, string][] = [
    ["Connecting the AI Partner", "Codex connects through Float DAW’s built-in ACP partner."],
    ["Building rhythm and harmony", "The AI places drums, bass, and chords using the same editing commands as you."],
    ["Adding a melody", "A phrase takes shape as notes appear on the timeline."],
    ["Bringing the mix together", "Adjusting the volume and position of each part."],
  ];
  if (status === "composing") return phases[Math.max(0, Math.min(3, step))];
  if (status === "starting") return [showcase ? copy.preparingCopy : copy.preparing, copy.preparingDescription];
  if (status === "analyzing") return ["Checking the audio", "Measuring the rendered piece before playback."];
  if (status === "playing") return ["Listen to the result", "Playing the piece from the beginning."];
  if (status === "complete") return ["Your piece is ready", "Play it again, or return home for another experience."];
  if (status === "error") return ["The session has stopped", "Please ask a member of staff to check the connection and instruments."];
  if (status === "cancelled") return ["Session stopped", "Return home to choose another experience."];
  return undefined;
}
