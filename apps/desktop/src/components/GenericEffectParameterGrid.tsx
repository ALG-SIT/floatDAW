import { useEffect, useMemo, useState } from "react";
import EffectParamSlider from "./EffectParamSlider";
import { Icon } from "./Icon";
import { useI18n } from "../i18n";
import type { EffectInstance, ParameterMetadata } from "../types";
import { cleanParamName, computeParamStepAndFormat } from "./PluginEditorPage";

export interface EffectParameterView {
  paramId: string;
  metadata: {
    name: string;
    unit: string;
    minimum: number;
    maximum: number;
    default_value: number;
    description: string;
  };
  value: number;
}

export function metadataForEffect(
  effect: EffectInstance,
  metadata: ParameterMetadata[],
): EffectParameterView[] {
  const byParam = new Map<string, ParameterMetadata>();
  for (const item of metadata) {
    const prefix = `${effect.id}:`;
    if (item.id.startsWith(prefix)) {
      byParam.set(item.id.slice(prefix.length), {
        ...item,
        name: item.unit.trim().toLowerCase() === "normalized"
          ? `${cleanParamName(item.name)} (0–1)`
          : cleanParamName(item.name),
      });
    }
  }
  for (const [paramId, value] of Object.entries(effect.params)) {
    if (!byParam.has(paramId)) {
      byParam.set(paramId, {
        id: paramId,
        name: cleanParamName(paramId),
        unit: "plain",
        minimum: Math.min(0, value),
        maximum: Math.max(1, value),
        default_value: value,
        description: "",
      });
    }
  }
  return Array.from(byParam.entries()).map(([paramId, item]) => ({
    paramId,
    metadata: item,
    value: effect.params[paramId] ?? item.default_value,
  }));
}

export interface GenericEffectParameterGridProps {
  effect: EffectInstance;
  parameterMetadata: ParameterMetadata[];
  onCommit: (paramId: string, value: number) => Promise<boolean> | boolean | void;
  onPreview: (paramId: string, value: number) => Promise<unknown> | void;
}

export default function GenericEffectParameterGrid({
  effect,
  parameterMetadata,
  onCommit,
  onPreview,
}: GenericEffectParameterGridProps) {
  const { t } = useI18n();
  const [searchQuery, setSearchQuery] = useState("");
  const [parameterPage, setParameterPage] = useState(0);
  const parameters = useMemo(
    () => metadataForEffect(effect, parameterMetadata),
    [effect, parameterMetadata],
  );
  const filteredParameters = useMemo(() => {
    const query = searchQuery.trim().toLowerCase();
    if (!query) return parameters;
    return parameters.filter(({ paramId, metadata }) =>
      metadata.name.toLowerCase().includes(query) || paramId.toLowerCase().includes(query),
    );
  }, [parameters, searchQuery]);
  const pageCount = Math.max(1, Math.ceil(filteredParameters.length / 48));
  const currentPage = Math.min(parameterPage, pageCount - 1);
  const visibleParameters = filteredParameters.slice(currentPage * 48, (currentPage + 1) * 48);

  useEffect(() => {
    setParameterPage(0);
    setSearchQuery("");
  }, [effect.id]);

  return (
    <>
      {parameters.length > 6 && (
        <div className="plugin-editor-search-row">
          <div className="plugin-editor-search-wrapper">
            <Icon name="search" size={14} />
            <input
              type="text"
              className="plugin-editor-search-input"
              value={searchQuery}
              onChange={(event) => {
                setSearchQuery(event.target.value);
                setParameterPage(0);
              }}
              placeholder={t("pluginEditor.searchParameters")}
              aria-label={t("pluginEditor.searchParameters")}
            />
            {searchQuery && (
              <button
                type="button"
                className="plugin-editor-search-clear"
                onClick={() => {
                  setSearchQuery("");
                  setParameterPage(0);
                }}
                aria-label={t("plugins.clearSearch")}
              >
                <Icon name="close" size={12} />
              </button>
            )}
          </div>
          {searchQuery && (
            <span className="plugin-editor-search-count">
              {filteredParameters.length} / {parameters.length}
            </span>
          )}
        </div>
      )}
      {pageCount > 1 && (
        <nav aria-label={t("pluginEditor.parameterPages")} className="plugin-editor-search-row generic-parameter-pagination">
          <button type="button" disabled={currentPage === 0} onClick={() => setParameterPage(currentPage - 1)}>
            {t("pluginEditor.previousPage")}
          </button>
          <span className="plugin-editor-search-count generic-parameter-page-count">
            {currentPage + 1} / {pageCount} · {filteredParameters.length}
          </span>
          <button
            type="button"
            disabled={currentPage + 1 >= pageCount}
            onClick={() => setParameterPage(currentPage + 1)}
          >
            {t("pluginEditor.nextPage")}
          </button>
        </nav>
      )}
      {filteredParameters.length === 0 ? (
        <p className="plugin-editor-no-params">{t("plugins.noMatch")}</p>
      ) : (
        <div className="effect-param-grid">
          {visibleParameters.map(({ paramId, metadata, value }) => {
            const { step, format } = computeParamStepAndFormat({
              id: paramId,
              name: metadata.name,
              unit: metadata.unit,
              minimum: metadata.minimum,
              maximum: metadata.maximum,
              default_value: metadata.default_value,
              value,
            });
            return (
              <EffectParamSlider
                key={paramId}
                name={metadata.name}
                paramId={paramId}
                minimum={metadata.minimum}
                maximum={metadata.maximum}
                defaultValue={metadata.default_value}
                step={step}
                format={format}
                value={value}
                onCommit={onCommit}
                onPreview={onPreview}
              />
            );
          })}
        </div>
      )}
    </>
  );
}
