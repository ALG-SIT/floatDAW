/**
 * Space による再生/停止ショートカットの判定を一箇所に集約する。
 *
 * メインウィンドウ(App)、独立プラグインeditor webview(PluginEditorPage)、
 * 将来のnative転送が同じ判定と同じ要求イベントを使い、二重トグルや
 * 文字入力のSpace横取りを避ける。
 */


const TEXT_ENTRY_SELECTOR =
  "input:not([type='range']), textarea, select, [contenteditable]:not([contenteditable='false']), [role='textbox'], [role='combobox'], [role='searchbox']";

/** 文字入力・選択を行う要素か。Spaceはそこで本来の意味を持つため奪わない。 */
export function isTextEntryTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return target.closest(TEXT_ENTRY_SELECTOR) !== null;
}

/** 判定に必要なKeyboardEventの最小サブセット。 */
export interface TransportKeyEventLike {
  code: string;
  key: string;
  keyCode?: number;
  repeat: boolean;
  isComposing: boolean;
  defaultPrevented: boolean;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
  target: EventTarget | null;
}

/**
 * このキーイベントが「再生/停止トグル」として所有されるべきか。
 *
 * - 修飾キー付き、repeat、IME composing(keyCode 229含む)は対象外。
 * - 先に他のハンドラーが consumed(defaultPrevented) にした入力は対象外。
 * - 文字入力要素上のSpaceは絶対に奪わない。
 */
export function shouldToggleTransportOnKey(event: TransportKeyEventLike): boolean {
  const isSpace = event.code === "Space" || event.key === " ";
  if (!isSpace) return false;
  if (event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return false;
  if (event.repeat) return false;
  if (event.isComposing || event.keyCode === 229) return false;
  if (event.defaultPrevented) return false;
  if (isTextEntryTarget(event.target)) return false;
  return true;
}

/** この要素(または祖先)がSpaceを自分で使う場合に付ける属性。transportは奪わない。 */
export const SPACE_OWNER_ATTRIBUTE = "data-space-owner";

/**
 * Spaceの所有者を window に capture で据える(同期・タイマー無し)。
 *
 * capture は子要素の `stopPropagation()` より先に届くため取りこぼさない。物理キー1回(keydown 1つ)が
 * ちょうど1回のトグルになり、時間窓の重複排除は使わない。Space自体を使う要素は
 * `data-space-owner` で明示的に所有を宣言する(text入力・IME・repeat・修飾キー・モーダルは常に対象外)。
 * 自分が所有した押下は keydown の既定動作(フォーカス中ボタンの起動やスクロール)と、対応する keyup を止める。
 * 状態は keyup 用の1フラグだけで、cleanup 後に残る保留処理は無い。
 */
export function installTransportSpaceOwner(
  target: Window,
  toggle: () => void,
  isBlocked: (event: KeyboardEvent) => boolean = () => false,
): () => void {
  let ownedDown = false;
  const isSpace = (event: KeyboardEvent) => event.code === "Space" || event.key === " ";
  const ownedByElement = (event: KeyboardEvent) =>
    event.target instanceof Element && event.target.closest(`[${SPACE_OWNER_ATTRIBUTE}]`) !== null;
  const onKeyDown = (event: KeyboardEvent) => {
    if (!isSpace(event) || event.defaultPrevented) return;
    if (isBlocked(event) || ownedByElement(event) || isTextEntryTarget(event.target)) return;
    if (event.isComposing || event.keyCode === 229 || event.metaKey || event.ctrlKey || event.altKey) return;
    // 押しっぱなしでフォーカス中のコントロールを連打させない。トグルはしない。
    if (event.repeat) { event.preventDefault(); return; }
    if (!shouldToggleTransportOnKey(event)) return;
    event.preventDefault();
    ownedDown = true;
    toggle();
  };
  const onKeyUp = (event: KeyboardEvent) => {
    if (!isSpace(event) || !ownedDown) return;
    ownedDown = false;
    event.preventDefault();
  };
  target.addEventListener("keydown", onKeyDown, true);
  target.addEventListener("keyup", onKeyUp, true);
  return () => {
    target.removeEventListener("keydown", onKeyDown, true);
    target.removeEventListener("keyup", onKeyUp, true);
    ownedDown = false;
  };
}
