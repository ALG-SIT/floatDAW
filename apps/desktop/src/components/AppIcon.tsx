import appIcon from "../../src-tauri/icons/128x128.png";

/** The same artwork used by the installed application. */
export function AppIcon({ className = "" }: { className?: string }) {
  return <img className={`app-icon ${className}`} src={appIcon} width={32} height={32} alt="" aria-hidden="true" draggable={false} />;
}
