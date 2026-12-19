import { acpConfigs, acpModel, mergeModes, type AcpAgent, type AcpConfig, type AcpModel } from "./acp";

const key = (agent: AcpAgent, setting: string) => `floatdaw.acp.${agent}.${setting}`;
export function preference(agent: AcpAgent, setting: string) {
  try {
    return localStorage.getItem(key(agent, setting));
  } catch {
    return null;
  }
}
export function remember(agent: AcpAgent, setting: string, value: string) {
  try {
    localStorage.setItem(key(agent, setting), value);
  } catch {
    /* session only */
  }
}
export function connectOptions(agent: AcpAgent, policy = preference(agent, "launch")) {
  return agent === "opencode" && policy && ["ask", "edits", "all"].includes(policy)
    ? { opencode_permission: policy }
    : {};
}
export function configRequest(connection: string, config: AcpConfig, value: string) {
  return config.legacyMode
    ? { action: "set_mode", connection, value }
    : { action: "set_config", connection, config_id: config.id, value };
}
export function settingKey(config: AcpConfig) {
  return config.category === "mode" ? "mode" : `config:${config.category}:${config.id}`;
}
export function choices(result: unknown, previous: AcpConfig[] = []) {
  return { model: acpModel(result), configs: mergeModes(previous, acpConfigs(result)) };
}
// A model change may replace every effort option. Re-read the actual response before each write.
export async function restoreChoices(
  agent: AcpAgent,
  connection: string,
  session: unknown,
  request: (payload: object) => Promise<unknown>,
  failed: (error: unknown) => void,
) {
  let state = choices(session);
  const wanted = (item: AcpModel | null, key: string) => {
    const value = preference(agent, key);
    return item && item.current !== value && item.options.some((o) => o.value === value) ? value : null;
  };
  const model = wanted(state.model, "model");
  if (model && state.model) {
    try {
      state = choices(
        await request({ action: "set_model", connection, config_id: state.model.id, value: model }),
        state.configs,
      );
    } catch (error) {
      failed(error);
    }
  }
  for (const key of state.configs.map(settingKey)) {
    const item = state.configs.find((c) => settingKey(c) === key);
    if (!item) continue;
    const value = wanted(item, key);
    if (!value) continue;
    try {
      const result = await request(configRequest(connection, item, value));
      if (item.legacyMode) state.configs = state.configs.map((c) => (c === item ? { ...c, current: value } : c));
      else state = choices(result, state.configs);
    } catch (error) {
      failed(error);
    }
  }
  return state;
}
