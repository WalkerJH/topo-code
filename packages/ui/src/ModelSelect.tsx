import { Loader2, RefreshCw } from "lucide-react";
import type React from "react";
import { useEffect, useMemo, useRef, useState } from "react";
import { fetchRecentModels, type ModelInfo, recordRecentModel } from "./client";
import styles from "./ModelSelect.module.css";
import { Chevron } from "./primitives/Chevron";
import { EmptyState } from "./primitives/EmptyState";
import { ErrorBanner } from "./primitives/ErrorBanner";
import { Input } from "./primitives/Input";
import { Popover, type PopoverPlacement } from "./primitives/Popover";
import { ICON_SIZE } from "./tokens";

export interface ModelSelectProps {
  value: string;
  onChange: (nextModel: string) => void;
  models: ModelInfo[];
  scenario?: string;
  modelsLoading?: boolean;
  modelsError?: string | null;
  onRefresh?: () => void;
  disabled?: boolean;
  allowEmpty?: boolean;
  emptyLabel?: string;
  placeholder?: string;
  defaultToolsOnly?: boolean;
  fullWidth?: boolean;
  title?: string;
  placement?: PopoverPlacement;
}

export const ModelSelect: React.FC<ModelSelectProps> = ({
  value,
  onChange,
  models,
  scenario,
  modelsLoading = false,
  modelsError = null,
  onRefresh,
  disabled = false,
  allowEmpty = false,
  emptyLabel = "None",
  placeholder = "",
  defaultToolsOnly = true,
  fullWidth = false,
  title,
  placement = "bottom-start",
}) => {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [toolsOnly, setToolsOnly] = useState(defaultToolsOnly);
  const [recentModels, setRecentModels] = useState<string[]>([]);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    if (!scenario) return;
    let cancelled = false;
    fetchRecentModels(scenario)
      .then((list) => {
        if (!cancelled) setRecentModels(list);
      })
      .catch(() => {
        // Non-fatal: fall back to default model ordering.
      });
    return () => {
      cancelled = true;
    };
  }, [scenario]);

  useEffect(() => {
    if (!open) return;
    searchRef.current?.focus();
    const onMouseDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const recentOrder = useMemo(() => {
    const map = new Map<string, number>();
    if (!scenario) return map;
    recentModels.forEach((id, idx) => {
      if (!map.has(id)) map.set(id, idx);
    });
    return map;
  }, [scenario, recentModels]);

  const filteredModels = useMemo(() => {
    const q = query.trim().toLowerCase();
    const matches = models.filter((m) => {
      if (toolsOnly && !m.supports_tools) return false;
      if (!q) return true;
      return m.id.toLowerCase().includes(q) || m.name.toLowerCase().includes(q);
    });
    if (recentOrder.size === 0) return matches;
    const recent: ModelInfo[] = [];
    const rest: ModelInfo[] = [];
    for (const m of matches) {
      if (recentOrder.has(m.id)) {
        recent.push(m);
      } else {
        rest.push(m);
      }
    }
    recent.sort(
      (a, b) => (recentOrder.get(a.id) ?? 0) - (recentOrder.get(b.id) ?? 0),
    );
    return [...recent, ...rest];
  }, [models, query, toolsOnly, recentOrder]);

  const visibleModels = useMemo(
    () => filteredModels.slice(0, 60),
    [filteredModels],
  );

  const exactMatch = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return true;
    if (allowEmpty && q === emptyLabel.toLowerCase()) return true;
    return models.some((m) => m.id.toLowerCase() === q);
  }, [models, query, allowEmpty, emptyLabel]);

  const showEmptyOption = useMemo(() => {
    if (!allowEmpty) return false;
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return emptyLabel.toLowerCase().includes(q);
  }, [allowEmpty, emptyLabel, query]);

  const handleSelect = (nextValue: string) => {
    onChange(nextValue);
    setOpen(false);
    setQuery("");
    const trimmed = nextValue.trim();
    if (scenario && trimmed) {
      setRecentModels((prev) => [
        trimmed,
        ...prev.filter((id) => id !== trimmed),
      ]);
      recordRecentModel(scenario, trimmed)
        .then((list) => setRecentModels(list))
        .catch(() => {
          // Non-fatal: keep optimistic order.
        });
    }
  };

  const displayLabel = value || (allowEmpty ? emptyLabel : placeholder);

  return (
    <div
      className={`${styles.wrap} ${fullWidth ? styles.wrapFull : ""}`}
      ref={wrapRef}
    >
      <button
        type="button"
        className={`${styles.selectBtn} ${fullWidth ? styles.selectBtnFull : ""}`}
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
        title={
          title ?? (displayLabel ? `Model: ${displayLabel}` : "Select a model")
        }
      >
        <span
          className={`${styles.selectLabel} ${!value && displayLabel ? styles.selectLabelEmpty : ""}`}
        >
          {displayLabel}
        </span>
        <Chevron />
      </button>

      {open && (
        <Popover placement={placement} className={styles.popover}>
          <div className={styles.searchRow}>
            <Input
              ref={searchRef}
              size="sm"
              className={styles.searchInput}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && query.trim()) {
                  e.preventDefault();
                  const first = visibleModels[0];
                  handleSelect(first ? first.id : query.trim());
                }
              }}
              placeholder="Search models"
            />
            {onRefresh && (
              <button
                type="button"
                className={styles.refreshBtn}
                disabled={modelsLoading}
                onClick={onRefresh}
                title="Refresh model list"
              >
                {modelsLoading ? (
                  <Loader2
                    size={ICON_SIZE.md}
                    className={styles.spin}
                    aria-hidden="true"
                  />
                ) : (
                  <RefreshCw size={ICON_SIZE.md} aria-hidden="true" />
                )}
              </button>
            )}
          </div>

          <div className={styles.filterRow}>
            <label className={styles.checkboxRow}>
              <input
                type="checkbox"
                checked={toolsOnly}
                onChange={(e) => setToolsOnly(e.target.checked)}
              />
              <span>Tool-calling models only</span>
            </label>
            <span className={styles.count}>{filteredModels.length} shown</span>
          </div>

          {modelsError && (
            <ErrorBanner tone="warning" variant="strip">
              Using fallback list ({modelsError})
            </ErrorBanner>
          )}

          <div className={styles.list}>
            {showEmptyOption && (
              <button
                type="button"
                className={`${styles.option} ${value === "" ? styles.optionActive : ""}`}
                onClick={() => handleSelect("")}
              >
                <div className={styles.optionTop}>
                  <span className={styles.optionId}>{emptyLabel}</span>
                </div>
                <div className={styles.optionMeta}>
                  <span>Disable</span>
                  <span />
                </div>
              </button>
            )}

            {query.trim() && !exactMatch && (
              <button
                type="button"
                className={styles.option}
                onClick={() => handleSelect(query.trim())}
              >
                <span className={styles.optionId}>
                  Use custom: {query.trim()}
                </span>
              </button>
            )}

            {visibleModels.length === 0 && !showEmptyOption ? (
              <EmptyState compact>
                No matching models. Press Enter to use &ldquo;{query.trim()}
                &rdquo;.
              </EmptyState>
            ) : (
              visibleModels.map((m) => {
                const isSelected = m.id === value;
                return (
                  <button
                    key={m.id}
                    type="button"
                    className={`${styles.option} ${isSelected ? styles.optionActive : ""}`}
                    onClick={() => handleSelect(m.id)}
                  >
                    <div className={styles.optionTop}>
                      <span className={styles.optionId}>{m.id}</span>
                      {!m.supports_tools && (
                        <span className={styles.noToolsBadge}>no tools</span>
                      )}
                    </div>
                    <div className={styles.optionMeta}>
                      <span>{m.name}</span>
                      <span className={styles.optionMetaDetails}>
                        {m.context_length ? (
                          <span>
                            {Math.round(m.context_length / 1000)}k ctx
                          </span>
                        ) : null}
                        {m.pricing?.prompt_per_1m_usd != null &&
                        m.pricing?.completion_per_1m_usd != null ? (
                          <span>
                            ${m.pricing.prompt_per_1m_usd.toFixed(2)}/$
                            {m.pricing.completion_per_1m_usd.toFixed(2)} per 1M
                          </span>
                        ) : null}
                      </span>
                    </div>
                  </button>
                );
              })
            )}

            {filteredModels.length > visibleModels.length && (
              <EmptyState compact>
                Showing first {visibleModels.length} of {filteredModels.length}{" "}
                matches - type to narrow down.
              </EmptyState>
            )}
          </div>
        </Popover>
      )}
    </div>
  );
};
