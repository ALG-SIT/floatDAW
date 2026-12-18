/** AU の表示名は「メーカー: 製品」。最初の「:」で分け、区切りがなければメーカー無し（呼び出し側で「その他」）。 */
export function splitPluginVendor(name: string): { vendor: string | null; product: string } {
  const at = name.indexOf(":");
  if (at < 0) return { vendor: null, product: name.trim() };
  const vendor = name.slice(0, at).trim();
  const product = name.slice(at + 1).trim();
  if (!vendor || !product) return { vendor: null, product: name.replace(/^\s*:\s*|\s*:\s*$/g, "").trim() || name };
  return { vendor, product };
}

/** メーカー階層のグループ名。メーカーが無い場合は `otherLabel`。 */
export function pluginVendorGroup(name: string, otherLabel: string): string {
  return splitPluginVendor(name).vendor ?? otherLabel;
}
