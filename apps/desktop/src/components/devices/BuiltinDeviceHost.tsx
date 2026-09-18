import type { ComponentType } from "react";
import type { PluginEditorParameter } from "../../types";
import { EQ_PARAMS, EqDevice } from "./EqDevice";
import { COMPRESSOR_PARAMS, CompressorDevice, GATE_PARAMS, GateDevice, LIMITER_PARAMS, LimiterDevice } from "./DynamicsDevices";
import { CHORUS_PARAMS, ChorusDevice, SATURATOR_PARAMS, SaturatorDevice } from "./ToneDevices";
import { DELAY_PARAMS, DelayDevice, REVERB_PARAMS, ReverbDevice } from "./SpaceDevices";
import { SynthEditorDevice } from "./SynthEditorDevice";
import { useDeviceController, type ParamValues, type DeviceController } from "./useDeviceController";
import { useEditorMeters, type DeviceMeters } from "./useEditorMeters";
import "./devices.css";

type DeviceComponent = ComponentType<{ ctl: DeviceController; meters: DeviceMeters }>;

interface DeviceEntry {
  /** Parameters the graphical layout depends on; missing ones fall back to the generic grid. */
  required: readonly string[];
  component: DeviceComponent;
}

const DEVICES: Record<string, DeviceEntry> = {
  "float.eq": { required: EQ_PARAMS, component: EqDevice },
  "float.comp": { required: COMPRESSOR_PARAMS, component: CompressorDevice },
  "float.limiter": { required: LIMITER_PARAMS, component: LimiterDevice },
  "float.gate": { required: GATE_PARAMS, component: GateDevice },
  "float.saturator": { required: SATURATOR_PARAMS, component: SaturatorDevice },
  "float.chorus": { required: CHORUS_PARAMS, component: ChorusDevice },
  "float.delay": { required: DELAY_PARAMS, component: DelayDevice },
  "float.reverb": { required: REVERB_PARAMS, component: ReverbDevice },
  // The synth editor supplies documented defaults for anything not reported.
  "float.synth": { required: [], component: SynthEditorDevice },
};

/**
 * Returns the graphical device for an exact built-in plug-in, or null when the
 * instance is foreign, unknown, or does not report the parameters the layout needs.
 */
export function resolveBuiltinDevice(backend: string, pluginId: string, parameters: readonly PluginEditorParameter[]): DeviceComponent | null {
  const lower = (backend || "").toLowerCase();
  if (lower !== "builtin" && lower !== "built_in") return null;
  const entry = DEVICES[(pluginId || "").toLowerCase().replace(/^builtin:/, "")];
  if (!entry) return null;
  const reported = new Set(parameters.map((parameter) => parameter.id));
  return entry.required.every((id) => reported.has(id)) ? entry.component : null;
}

export interface BuiltinDeviceHostProps {
  instanceId: string;
  device: DeviceComponent;
  enabled: boolean;
  parameters: readonly PluginEditorParameter[];
  onCommit: (values: ParamValues) => Promise<boolean>;
  onPreview: (id: string, value: number) => Promise<unknown>;
  /** Poll interval for live meters; tests may disable polling with 0. */
  meterIntervalMs?: number;
}

export function BuiltinDeviceHost({ instanceId, device: Device, enabled, parameters, onCommit, onPreview, meterIntervalMs = 50 }: BuiltinDeviceHostProps) {
  const ctl = useDeviceController({ parameters, onCommit, onPreview });
  const meters = useEditorMeters(instanceId, meterIntervalMs > 0, meterIntervalMs);
  return (
    <div className={`device-host ${enabled ? "" : "bypassed"}`} data-testid="builtin-device">
      <Device ctl={ctl} meters={meters} />
    </div>
  );
}
