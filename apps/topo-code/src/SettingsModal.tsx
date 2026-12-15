import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  activateModelProvider,
  activateSearchProvider,
  deactivateModelProviders,
  deactivateSearchProviders,
  deleteMappedRepo,
  deleteModelProvider,
  deleteSearchProvider,
  fetchAgentModels,
  fetchAgentSettings,
  fetchMappedRepos,
  fetchModelProviders,
  fetchSearchProviders,
  updateAgentSettings,
  upsertModelProvider,
  upsertSearchProvider,
  type MappedRepoInfo,
  type ModelInfo,
  type ModelProvider,
  type SearchProvider,
} from "./client";
import { ModelSelect } from "./ModelSelect";
import styles from "./SettingsModal.module.css";

interface MappedReposMenuProps {
  currentRepo: string;
  onSelectRepo: (repoPath: string) => void;
}

function repoBasename(repoKey: string): string {
  const trimmed = repoKey.replace(/[\\/]+$/, "");
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx >= 0 ? trimmed.slice(idx + 1) || repoKey : repoKey;
}

const MappedReposMenu: React.FC<MappedReposMenuProps> = ({
  currentRepo,
  onSelectRepo,
}) => {
  const [open, setOpen] = useState(false);
  const [items, setItems] = useState<MappedRepoInfo[]>([]);
  const [listLoading, setListLoading] = useState(false);
  const [listError, setListError] = useState<string | null>(null);
  const [deletingKey, setDeletingKey] = useState<string | null>(null);
  const wrapRef = useRef<HTMLDivElement | null>(null);

  const loadRepos = useCallback(async () => {
    setListLoading(true);
    setListError(null);
    try {
      const repos = await fetchMappedRepos();
      setItems(repos);
    } catch (e) {
      setListError(e instanceof Error ? e.message : String(e));
    } finally {
      setListLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!open) return;
    void loadRepos();
  }, [open, loadRepos]);

  useEffect(() => {
    if (!open) return;
    const onMouseDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const handleDelete = async (e: React.MouseEvent, repoKey: string) => {
    e.stopPropagation();
    if (deletingKey) return;
    setDeletingKey(repoKey);
    setListError(null);
    try {
      await deleteMappedRepo(repoKey);
      setItems((prev) => prev.filter((item) => item.repo_key !== repoKey));
    } catch (err) {
      setListError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingKey(null);
    }
  };

  return (
    <div className={styles.dropdownWrap} ref={wrapRef}>
      <button
        type="button"
        className={styles.btn}
        onClick={() => setOpen((v) => !v)}
        aria-haspopup="menu"
        aria-expanded={open}
        title="View or delete repo indexes saved to disk"
      >
        Mapped Repos <span className={styles.caret}>▾</span>
      </button>

      {open && (
        <div className={styles.dropdownMenu} role="menu" aria-label="Mapped Repos">
          {listError && <div className={styles.dropdownError}>{listError}</div>}
          {listLoading && items.length === 0 ? (
            <div className={styles.dropdownEmpty}>Loading…</div>
          ) : items.length === 0 ? (
            <div className={styles.dropdownEmpty}>No mapped repos saved to disk</div>
          ) : (
            <div className={styles.dropdownList}>
              {items.map((item) => {
                const isCurrent = item.repo_key === currentRepo;
                const isDeleting = deletingKey === item.repo_key;
                return (
                  <div
                    key={item.repo_key}
                    role="menuitem"
                    tabIndex={0}
                    className={`${styles.dropdownItem} ${isCurrent ? styles.dropdownItemActive : ""}`}
                    onClick={() => {
                      onSelectRepo(item.repo_key);
                      setOpen(false);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        onSelectRepo(item.repo_key);
                        setOpen(false);
                      }
                    }}
                    title={item.repo_key}
                  >
                    <div className={styles.dropdownItemInfo}>
                      <div className={styles.dropdownItemHeader}>
                        <span className={styles.dropdownItemName}>
                          {repoBasename(item.repo_key)}
                        </span>
                        <span className={styles.dropdownItemMeta}>
                          {item.file_count.toLocaleString()} files
                          {!item.complete ? " · partial" : ""}
                        </span>
                      </div>
                      <div className={styles.dropdownItemPath}>{item.repo_key}</div>
                    </div>
                    <button
                      type="button"
                      className={styles.dropdownDeleteBtn}
                      disabled={isDeleting}
                      onClick={(e) => void handleDelete(e, item.repo_key)}
                      aria-label={`Delete ${item.repo_key}`}
                      title="Delete saved repo index"
                    >
                      ×
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </div>
  );
};

interface SettingsModalProps {
  open: boolean;
  onClose: () => void;
  injectRepoOutline: boolean;
  onChangeInjectRepoOutline: (next: boolean) => void;
  onSettingsChanged: () => void;
  currentRepo: string;
  onSelectRepo: (repoPath: string) => void;
}

export function SettingsModal({
  open,
  onClose,
  injectRepoOutline,
  onChangeInjectRepoOutline,
  onSettingsChanged,
  currentRepo,
  onSelectRepo,
}: SettingsModalProps) {
  // Model Providers
  const [modelProviders, setModelProviders] = useState<ModelProvider[]>([]);
  const [envFallbackAvailable, setEnvFallbackAvailable] = useState(false);
  const [showModelForm, setShowModelForm] = useState(false);
  const [editingModelId, setEditingModelId] = useState<string | null>(null);
  const [modelName, setModelName] = useState("");
  const [modelApiKey, setModelApiKey] = useState("");
  const [modelBaseUrl, setModelBaseUrl] = useState("");
  const [modelSaving, setModelSaving] = useState(false);
  const [modelError, setModelError] = useState<string | null>(null);

  // Search Providers
  const [searchProviders, setSearchProviders] = useState<SearchProvider[]>([]);
  const [showSearchForm, setShowSearchForm] = useState(false);
  const [editingSearchId, setEditingSearchId] = useState<string | null>(null);
  const [searchName, setSearchName] = useState("");
  const [searchProviderType, setSearchProviderType] = useState("openrouter");
  const [searchApiKey, setSearchApiKey] = useState("");
  const [searchBaseUrl, setSearchBaseUrl] = useState("");
  const [searchMode, setSearchMode] = useState("fast");
  const [searchModel, setSearchModel] = useState("");
  const [searchSaving, setSearchSaving] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [searchModels, setSearchModels] = useState<ModelInfo[]>([]);
  const [searchModelsLoading, setSearchModelsLoading] = useState(false);
  const [searchModelsError, setSearchModelsError] = useState<string | null>(null);

  // General Settings
  const [summaryModel, setSummaryModel] = useState("");
  const [models, setModels] = useState<ModelInfo[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsError, setModelsError] = useState<string | null>(null);

  const activeModelProvider = useMemo(
    () => modelProviders.find((p) => p.is_active) ?? null,
    [modelProviders],
  );
  const activeSearchProvider = useMemo(
    () => searchProviders.find((p) => p.is_active) ?? null,
    [searchProviders],
  );

  const loadModels = async (profileId?: string, refresh = false) => {
    setModelsLoading(true);
    setModelsError(null);
    try {
      const res = await fetchAgentModels({ profileId, refresh });
      setModels(res.models);
    } catch (err) {
      setModelsError(err instanceof Error ? err.message : String(err));
    } finally {
      setModelsLoading(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    (async () => {
      try {
        const [profRes, searchRes, settingsRes] = await Promise.all([
          fetchModelProviders(),
          fetchSearchProviders(),
          fetchAgentSettings(),
        ]);
        if (cancelled) return;
        setModelProviders(profRes.model_providers);
        setEnvFallbackAvailable(profRes.env_fallback_available);
        setSearchProviders(searchRes.search_providers);
        setSummaryModel(settingsRes.summary_model ?? "");
        const active = profRes.model_providers.find((p) => p.is_active);
        void loadModels(active?.id);
      } catch (err) {
        if (!cancelled) {
          setModelError(err instanceof Error ? err.message : String(err));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  // Model Provider handlers
  const openNewModelForm = () => {
    setEditingModelId(null);
    setModelName("");
    setModelApiKey("");
    setModelBaseUrl("");
    setModelError(null);
    setShowModelForm(true);
  };

  const openEditModelForm = (p: ModelProvider) => {
    setEditingModelId(p.id);
    setModelName(p.name);
    setModelApiKey("");
    setModelBaseUrl(p.base_url ?? "");
    setModelError(null);
    setShowModelForm(true);
  };

  const handleSaveModelProvider = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!modelName.trim()) {
      setModelError("Name is required.");
      return;
    }
    setModelSaving(true);
    setModelError(null);
    try {
      const saved = await upsertModelProvider({
        id: editingModelId ?? undefined,
        name: modelName.trim(),
        provider: "openrouter",
        api_key: modelApiKey.trim() || undefined,
        base_url: modelBaseUrl.trim() || undefined,
        activate: editingModelId ? undefined : true,
      });
      const listRes = await fetchModelProviders();
      setModelProviders(listRes.model_providers);
      setEnvFallbackAvailable(listRes.env_fallback_available);
      setShowModelForm(false);
      await loadModels(saved.id, true);
      onSettingsChanged();
    } catch (err) {
      setModelError(err instanceof Error ? err.message : String(err));
    } finally {
      setModelSaving(false);
    }
  };

  const handleSelectModelProvider = async (val: string) => {
    setModelError(null);
    try {
      if (!val) {
        await deactivateModelProviders();
        setModelProviders((prev) => prev.map((p) => ({ ...p, is_active: false })));
      } else {
        const activated = await activateModelProvider(val);
        setModelProviders((prev) =>
          prev.map((p) => ({ ...p, is_active: p.id === activated.id })),
        );
        await loadModels(activated.id);
      }
      onSettingsChanged();
    } catch (err) {
      setModelError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteModelProvider = async (id: string) => {
    setModelError(null);
    try {
      await deleteModelProvider(id);
      const listRes = await fetchModelProviders();
      setModelProviders(listRes.model_providers);
      if (editingModelId === id) {
        setShowModelForm(false);
      }
      const nextActive = listRes.model_providers.find((p) => p.is_active);
      await loadModels(nextActive?.id);
      onSettingsChanged();
    } catch (err) {
      setModelError(err instanceof Error ? err.message : String(err));
    }
  };

  const loadSearchModels = async (
    searchProviderId?: string,
    provider = "openrouter",
    refresh = false,
  ) => {
    if (!searchProviderId || provider !== "openrouter") {
      setSearchModels([]);
      setSearchModelsLoading(false);
      setSearchModelsError(null);
      return;
    }
    setSearchModelsLoading(true);
    setSearchModelsError(null);
    try {
      const res = await fetchAgentModels({
        searchProviderId,
        provider: "openrouter",
        refresh,
      });
      setSearchModels(res.models);
    } catch (err) {
      setSearchModelsError(err instanceof Error ? err.message : String(err));
    } finally {
      setSearchModelsLoading(false);
    }
  };

  // Search Provider handlers
  const openNewSearchForm = () => {
    setEditingSearchId(null);
    setSearchName("");
    setSearchProviderType("openrouter");
    setSearchApiKey("");
    setSearchBaseUrl("");
    setSearchMode("fast");
    setSearchModel("");
    setSearchError(null);
    setSearchModels([]);
    setSearchModelsLoading(false);
    setSearchModelsError(null);
    setShowSearchForm(true);
  };

  const openEditSearchForm = (sp: SearchProvider) => {
    setEditingSearchId(sp.id);
    setSearchName(sp.name);
    setSearchProviderType(sp.provider);
    setSearchApiKey("");
    setSearchBaseUrl(sp.base_url ?? "");
    setSearchMode(sp.config?.mode ?? "fast");
    setSearchModel(sp.config?.model ?? "");
    setSearchError(null);
    setShowSearchForm(true);
    void loadSearchModels(sp.id, sp.provider);
  };

  const handleSaveSearchProvider = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!searchName.trim()) {
      setSearchError("Name is required.");
      return;
    }
    setSearchSaving(true);
    setSearchError(null);
    try {
      await upsertSearchProvider({
        id: editingSearchId ?? undefined,
        name: searchName.trim(),
        provider: searchProviderType,
        api_key: searchApiKey.trim() || undefined,
        base_url: searchBaseUrl.trim() || undefined,
        config: {
          mode: searchMode,
          ...(searchProviderType === "openrouter" && searchModel.trim()
            ? { model: searchModel.trim() }
            : {}),
        },
        activate: editingSearchId ? undefined : true,
      });
      const listRes = await fetchSearchProviders();
      setSearchProviders(listRes.search_providers);
      setShowSearchForm(false);
      onSettingsChanged();
    } catch (err) {
      setSearchError(err instanceof Error ? err.message : String(err));
    } finally {
      setSearchSaving(false);
    }
  };

  const handleSelectSearchProvider = async (val: string) => {
    setSearchError(null);
    try {
      if (!val) {
        await deactivateSearchProviders();
        setSearchProviders((prev) =>
          prev.map((p) => ({ ...p, is_active: false })),
        );
      } else {
        const activated = await activateSearchProvider(val);
        setSearchProviders((prev) =>
          prev.map((p) => ({ ...p, is_active: p.id === activated.id })),
        );
      }
      onSettingsChanged();
    } catch (err) {
      setSearchError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDeleteSearchProvider = async (id: string) => {
    setSearchError(null);
    try {
      await deleteSearchProvider(id);
      const listRes = await fetchSearchProviders();
      setSearchProviders(listRes.search_providers);
      if (editingSearchId === id) {
        setShowSearchForm(false);
      }
      onSettingsChanged();
    } catch (err) {
      setSearchError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSummaryModelChange = async (next: string) => {
    setSummaryModel(next);
    try {
      await updateAgentSettings({ summary_model: next || null });
      onSettingsChanged();
    } catch {
      // keep local state
    }
  };

  return (
    <div
      className={styles.backdrop}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
      role="dialog"
      aria-modal="true"
      aria-label="Settings"
    >
      <div className={styles.modal}>
        <div className={styles.header}>
          <h2 className={styles.title}>Settings</h2>
          <button
            type="button"
            className={styles.closeBtn}
            onClick={onClose}
          >
            Close
          </button>
        </div>

        <div className={styles.body}>
          {/* 1. Model Provider */}
          <section className={styles.section}>
            <div className={styles.sectionHeader}>
              <h3 className={styles.sectionTitle}>Model Provider</h3>
              <button
                type="button"
                className={styles.linkBtn}
                onClick={openNewModelForm}
              >
                + New model provider
              </button>
            </div>

            <div className={styles.selectRow}>
              <select
                className={styles.input}
                value={activeModelProvider?.id ?? ""}
                onChange={(e) => {
                  void handleSelectModelProvider(e.target.value);
                }}
              >
                <option value="">None</option>
                {modelProviders.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                    {p.api_key_preview ? ` (${p.api_key_preview})` : " (env key)"}
                  </option>
                ))}
              </select>
              {activeModelProvider && (
                <>
                  <button
                    type="button"
                    className={styles.btn}
                    onClick={() => openEditModelForm(activeModelProvider)}
                  >
                    Edit
                  </button>
                  <button
                    type="button"
                    className={styles.btn}
                    onClick={() => {
                      void handleDeleteModelProvider(activeModelProvider.id);
                    }}
                  >
                    Delete
                  </button>
                </>
              )}
            </div>

            {!activeModelProvider && (
              <div className={styles.hint}>
                {envFallbackAvailable
                  ? "Model Provider is set to None (OPENROUTER_API_KEY env var is available as fallback)."
                  : "No Model Provider selected. Add and select one to run the coding agent."}
              </div>
            )}

            {modelError && <div className={styles.error}>{modelError}</div>}

            {showModelForm && (
              <form className={styles.form} onSubmit={handleSaveModelProvider}>
                <label className={styles.field}>
                  <span className={styles.label}>Name</span>
                  <input
                    className={styles.input}
                    value={modelName}
                    onChange={(e) => setModelName(e.target.value)}
                    placeholder="Personal OpenRouter"
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>
                    API Key{" "}
                    {editingModelId &&
                    modelProviders.find((p) => p.id === editingModelId)?.api_key_preview
                      ? `(saved: ${modelProviders.find((p) => p.id === editingModelId)?.api_key_preview} — leave blank to keep)`
                      : "(OpenRouter API key)"}
                  </span>
                  <input
                    type="password"
                    className={styles.input}
                    value={modelApiKey}
                    onChange={(e) => setModelApiKey(e.target.value)}
                    placeholder="sk-or-v1-..."
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>Base URL (optional)</span>
                  <input
                    className={styles.input}
                    value={modelBaseUrl}
                    onChange={(e) => setModelBaseUrl(e.target.value)}
                    placeholder="https://openrouter.ai/api/v1"
                  />
                </label>
                <div className={styles.formActions}>
                  <button
                    type="submit"
                    className={`${styles.btn} ${styles.btnPrimary}`}
                    disabled={modelSaving}
                  >
                    {modelSaving ? "Saving…" : "Save Model Provider"}
                  </button>
                  <button
                    type="button"
                    className={styles.btn}
                    onClick={() => setShowModelForm(false)}
                  >
                    Cancel
                  </button>
                </div>
              </form>
            )}
          </section>

          {/* 2. Search Provider */}
          <section className={styles.section}>
            <div className={styles.sectionHeader}>
              <h3 className={styles.sectionTitle}>Search Provider</h3>
              <button
                type="button"
                className={styles.linkBtn}
                onClick={openNewSearchForm}
              >
                + New search provider
              </button>
            </div>

            <div className={styles.selectRow}>
              <select
                className={styles.input}
                value={activeSearchProvider?.id ?? ""}
                onChange={(e) => {
                  void handleSelectSearchProvider(e.target.value);
                }}
              >
                <option value="">None (web search disabled)</option>
                {searchProviders.map((sp) => (
                  <option key={sp.id} value={sp.id}>
                    {sp.name} [{sp.provider}]
                    {sp.api_key_preview ? ` (${sp.api_key_preview})` : " (env key)"}
                  </option>
                ))}
              </select>
              {activeSearchProvider && (
                <>
                  <button
                    type="button"
                    className={styles.btn}
                    onClick={() => openEditSearchForm(activeSearchProvider)}
                  >
                    Edit
                  </button>
                  <button
                    type="button"
                    className={styles.btn}
                    onClick={() => {
                      void handleDeleteSearchProvider(activeSearchProvider.id);
                    }}
                  >
                    Delete
                  </button>
                </>
              )}
            </div>

            {!activeSearchProvider && (
              <div className={styles.hint}>
                Web search and fetch tools are disabled when Search Provider is set to None.
              </div>
            )}

            {searchError && <div className={styles.error}>{searchError}</div>}

            {showSearchForm && (
              <form className={styles.form} onSubmit={handleSaveSearchProvider}>
                <label className={styles.field}>
                  <span className={styles.label}>Name</span>
                  <input
                    className={styles.input}
                    value={searchName}
                    onChange={(e) => setSearchName(e.target.value)}
                    placeholder="OpenRouter Search"
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>Provider</span>
                  <select
                    className={styles.input}
                    value={searchProviderType}
                    onChange={(e) => {
                      const provider = e.target.value;
                      setSearchProviderType(provider);
                      void loadSearchModels(editingSearchId ?? undefined, provider);
                    }}
                  >
                    <option value="openrouter">OpenRouter</option>
                    <option value="exa">Exa</option>
                    <option value="tinyfish">TinyFish (free)</option>
                  </select>
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>
                    API Key{" "}
                    {editingSearchId &&
                    searchProviders.find((p) => p.id === editingSearchId)?.api_key_preview
                      ? `(saved: ${searchProviders.find((p) => p.id === editingSearchId)?.api_key_preview} — leave blank to keep)`
                      : "(or set provider env var)"}
                  </span>
                  <input
                    type="password"
                    className={styles.input}
                    value={searchApiKey}
                    onChange={(e) => setSearchApiKey(e.target.value)}
                    placeholder="sk-or-... / exa-... / TinyFish API key"
                  />
                </label>
                <label className={styles.field}>
                  <span className={styles.label}>Default Mode</span>
                  <select
                    className={styles.input}
                    value={searchMode}
                    onChange={(e) => setSearchMode(e.target.value)}
                  >
                    <option value="fast">Fast (low token cost)</option>
                    <option value="deep">Deep (broader coverage)</option>
                  </select>
                </label>
                {searchProviderType === "openrouter" && (
                  <div className={styles.field}>
                    <span className={styles.label}>Search Model (optional)</span>
                    <ModelSelect
                      value={searchModel}
                      onChange={(next) => setSearchModel(next)}
                      models={searchModels}
                      modelsLoading={searchModelsLoading}
                      modelsError={searchModelsError}
                      onRefresh={() => {
                        void loadSearchModels(editingSearchId ?? undefined, searchProviderType, true);
                      }}
                      allowEmpty
                      emptyLabel="Default"
                      defaultToolsOnly={false}
                      fullWidth
                    />
                  </div>
                )}
                <label className={styles.field}>
                  <span className={styles.label}>Base URL (optional)</span>
                  <input
                    className={styles.input}
                    value={searchBaseUrl}
                    onChange={(e) => setSearchBaseUrl(e.target.value)}
                    placeholder="Leave blank for default endpoint"
                  />
                </label>
                <div className={styles.hint}>
                  Search fees are billed by the provider and included in the Agent cost total.
                </div>
                <div className={styles.formActions}>
                  <button
                    type="submit"
                    className={`${styles.btn} ${styles.btnPrimary}`}
                    disabled={searchSaving}
                  >
                    {searchSaving ? "Saving…" : "Save Search Provider"}
                  </button>
                  <button
                    type="button"
                    className={styles.btn}
                    onClick={() => setShowSearchForm(false)}
                  >
                    Cancel
                  </button>
                </div>
              </form>
            )}
          </section>

          {/* 3. General Settings */}
          <section className={styles.section}>
            <h3 className={styles.sectionTitle}>General</h3>

            <div className={styles.field}>
              <span className={styles.label}>Summary model</span>
              <ModelSelect
                value={summaryModel}
                onChange={(next) => {
                  void handleSummaryModelChange(next);
                }}
                models={models}
                modelsLoading={modelsLoading}
                modelsError={modelsError}
                onRefresh={() => {
                  void loadModels(activeModelProvider?.id, true);
                }}
                allowEmpty
                emptyLabel="None"
                defaultToolsOnly={false}
                fullWidth
              />
            </div>

            <label className={styles.checkboxRow}>
              <input
                type="checkbox"
                checked={injectRepoOutline}
                onChange={(e) => onChangeInjectRepoOutline(e.target.checked)}
              />
              <span>Push &lt;repo_outline&gt; at session start</span>
            </label>
          </section>

          {/* 4. Data */}
          <section className={styles.section}>
            <h3 className={styles.sectionTitle}>Data</h3>
            <MappedReposMenu currentRepo={currentRepo} onSelectRepo={onSelectRepo} />
          </section>
        </div>
      </div>
    </div>
  );
}
