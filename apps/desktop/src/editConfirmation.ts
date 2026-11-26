export interface EditConfirmationRequired {
  code: "confirmation_required";
  unavailable_plugins: string[];
}

export function editConfirmationRequired(error: unknown): EditConfirmationRequired | undefined {
  if (!error || typeof error !== "object" || !("code" in error) || error.code !== "confirmation_required"
    || !("unavailable_plugins" in error) || !Array.isArray(error.unavailable_plugins)) return undefined;
  const plugins = error.unavailable_plugins.filter((name): name is string => typeof name === "string");
  return { code: error.code, unavailable_plugins: plugins };
}
