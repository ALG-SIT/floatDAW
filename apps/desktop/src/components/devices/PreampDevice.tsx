import { DeviceHeaderControls } from "./DeviceFrame";
import { useI18n } from "../../i18n";
import { DeviceKnob, DeviceSegmented } from "./DeviceControls";
import type { DeviceController } from "./useDeviceController";
import { formatDb, linPosition } from "./deviceMath";
import "./preamp.css";

export const PREAMP_PARAMS = ["mode", "input_gain_db", "drive_db", "output_gain_db"] as const;

/** Parameter-position scales, not signal meters. No audio telemetry is inferred. */
function GainScale({ ctl, id, active = true }: { ctl: DeviceController; id: string; active?: boolean }) {
  const spec = ctl.spec(id)!;
  const position = (value: number) => `${linPosition(value, spec.minimum, spec.maximum) * 100}%`;
  return (
    <div className={`preamp-scale ${active ? "" : "inactive"}`} aria-hidden="true">
      <div className="preamp-scale-track">
        <i className="preamp-scale-zero" style={{ left: position(0) }} />
        <i className="preamp-scale-position" style={{ left: position(ctl.value(id)) }} />
      </div>
      <div className="preamp-scale-labels"><span>{spec.minimum}</span><span>dB</span><span>+{spec.maximum}</span></div>
    </div>
  );
}

export function PreampDevice({ ctl }: { ctl: DeviceController }) {
  const { t, th, isAdvanced } = useI18n();
  // Match the DSP threshold without rewriting fractional saved state on mount.
  const analog = ctl.value("mode") >= 0.5;
  return (
    <div className="device-layout device-preamp" data-mode={analog ? "analog" : "clean"}>
      <header className="preamp-header">
        <div><span className="preamp-eyebrow">FLOAT / PREAMP</span>{!isAdvanced && <p>{th("effect.preamp.description")}</p>}</div>
        <DeviceHeaderControls><DeviceSegmented ctl={ctl} id="mode" label={t("effect.preamp.name")} options={[
          { value: 0, label: t("effect.preamp.mode.clean") },
          { value: 1, label: t("effect.preamp.mode.analog") },
        ]} /></DeviceHeaderControls>
      </header>
      <div className="preamp-stages">
        <section className="preamp-section" aria-label={t("device.input")}>
          <h3><span aria-hidden="true">01</span>{t("device.input")}</h3>
          <DeviceKnob ctl={ctl} id="input_gain_db" label={`${t("device.input")} · ${t("device.gain")}`} format={formatDb} size="large" centerSnap step={0.1} />
          <GainScale ctl={ctl} id="input_gain_db" />
        </section>
        <section className={`preamp-section preamp-drive ${analog ? "" : "clean"}`} aria-label={t("device.drive")}>
          <h3><span aria-hidden="true">02</span>{t("device.drive")}<small>{t(analog ? "effect.preamp.mode.analog" : "effect.preamp.mode.clean")}</small></h3>
          <DeviceKnob ctl={ctl} id="drive_db" label={t("device.drive")} format={formatDb} size="large" step={0.1} />
          <GainScale ctl={ctl} id="drive_db" active={analog} />
        </section>
        <section className="preamp-section" aria-label={t("device.output")}>
          <h3><span aria-hidden="true">03</span>{t("device.output")}</h3>
          <DeviceKnob ctl={ctl} id="output_gain_db" label={`${t("device.output")} · ${t("device.gain")}`} format={formatDb} size="large" centerSnap step={0.1} />
          <GainScale ctl={ctl} id="output_gain_db" />
        </section>
      </div>
      {!analog && !isAdvanced && <p className="preamp-clean-hint">{th("effect.preamp.cleanHint")}</p>}
    </div>
  );
}
