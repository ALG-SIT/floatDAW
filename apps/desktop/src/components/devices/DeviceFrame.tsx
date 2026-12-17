import { createContext, useContext, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useI18n } from "../../i18n";
import { LevelMeter } from "./DeviceControls";
import type { DeviceMeters } from "./useEditorMeters";
import { useUndistortedSvgs } from "./undistortSvg";
import "./device-frame.css";

const HeaderSlot = createContext<HTMLDivElement | null>(null);

export function DeviceHeaderControls({ children }: { children: ReactNode }) {
  const slot = useContext(HeaderSlot);
  return slot ? createPortal(children, slot) : children;
}

export function DeviceFrame({ instrument, enabled, meters, children, hasOwnOutputMeter = false }: {
  instrument: boolean;
  enabled: boolean;
  meters: DeviceMeters;
  children: ReactNode;
  hasOwnOutputMeter?: boolean;
}) {
  const { t } = useI18n();
  const [slot, setSlot] = useState<HTMLDivElement | null>(null);

  const content = useRef<HTMLDivElement>(null);
  useUndistortedSvgs(content);
  return <div className={`device-host device-frame ${enabled ? "" : "bypassed"}`} data-testid="builtin-device">
    <div className="device-frame-actions" ref={setSlot} />
    <div className="device-frame-content" ref={content}>
      <HeaderSlot.Provider value={slot}>{children}</HeaderSlot.Provider>
      {!hasOwnOutputMeter && <aside className="device-frame-meters">
        {!instrument && <LevelMeter label={t("device.input")} db={meters.inputDb} holdDb={meters.inputHoldDb} />}
        <LevelMeter label={t("device.output")} db={meters.outputDb} holdDb={meters.outputHoldDb} />
      </aside>}
    </div>
  </div>;
}