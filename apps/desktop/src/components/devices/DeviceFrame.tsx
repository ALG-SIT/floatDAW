import { createContext, useContext, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useI18n } from "../../i18n";
import { Icon } from "../Icon";
import { LevelMeter } from "./DeviceControls";
import type { DeviceMeters } from "./useEditorMeters";
import { useUndistortedSvgs } from "./undistortSvg";
import "./device-frame.css";

const HeaderSlot = createContext<HTMLDivElement | null>(null);

export function DeviceHeaderControls({ children }: { children: ReactNode }) {
  const slot = useContext(HeaderSlot);
  return slot ? createPortal(children, slot) : children;
}

export function DeviceFrame({ name, instrument, enabled, powerPending, onSetEnabled, meters, onClose, children, hasOwnOutputMeter = false }: {
  name: string;
  instrument: boolean;
  enabled: boolean;
  powerPending: boolean;
  onSetEnabled: (enabled: boolean) => void;
  meters: DeviceMeters;
  onClose: () => void;
  children: ReactNode;
  hasOwnOutputMeter?: boolean;
}) {
  const { t } = useI18n();
  const [slot, setSlot] = useState<HTMLDivElement | null>(null);
  const [menu, setMenu] = useState(false);
  const content = useRef<HTMLDivElement>(null);
  useUndistortedSvgs(content);
  const action = t(enabled ? "cmd.bypassEffectNamed" : "cmd.enableEffectNamed", { effect: name });
  return <div className={`device-host device-frame ${enabled ? "" : "bypassed"}`} data-testid="builtin-device">
    <header className="device-frame-header">
      <button type="button" className="device-frame-power" aria-label={t("device.enabled")} title={action}
        aria-pressed={enabled} aria-disabled={powerPending} onClick={() => onSetEnabled(!enabled)}><Icon name="power" size={15} /></button>
      <h1 className="plugin-editor-title" title={name}>{name}</h1>
      <span className="device-frame-kind">{t(instrument ? "plugins.roleInstrument" : "plugins.roleEffect")}</span>
      {!enabled && <span className="device-frame-bypass-badge" role="status">{t("device.bypassed")}</span>}
      <div className="device-frame-actions" ref={setSlot} />
      <div className="device-frame-menu" onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) setMenu(false); }} onKeyDown={event => { if (event.key === "Escape" && menu) { event.stopPropagation(); setMenu(false); event.currentTarget.querySelector("button")?.focus(); } }}>
        <button type="button" className="device-frame-more" aria-label={t("track.moreActionsAriaLabel", { name })} aria-expanded={menu} onClick={() => setMenu(open => !open)}><Icon name="more" size={16} /></button>
        {menu && <button type="button" className="device-frame-close" onClick={() => { setMenu(false); onClose(); }}>{t("common.close")}</button>}
      </div>
    </header>
    <div className="device-frame-content" ref={content}>
      <HeaderSlot.Provider value={slot}>{children}</HeaderSlot.Provider>
      {!hasOwnOutputMeter && <aside className="device-frame-meters">
        {!instrument && <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} />}
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </aside>}
    </div>
  </div>;
}
