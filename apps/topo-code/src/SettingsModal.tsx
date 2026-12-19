import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Trash2 } from "lucide-react";
import {
  Button,
  Chevron,
  EmptyState,
  ErrorBanner,
  Field,
  Input,
  Modal,
  Popover,
  Select,
} from "@topo-code/ui";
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
  fetchLanguagePacks,
  fetchMappedRepos,
  fetchModelProviders,
  fetchSearchProviders,
  installLanguagePack,
  removeLanguagePack,
  updateAgentSettings,
  upsertModelProvider,
  upsertSearchProvider,
  type LanguagePackInfo,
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
      <Button
        onClick={() => setOpen((v) => !v)}
        aria-haspopup="menu"
        aria-expanded={open}
        title="View or delete repo indexes saved to disk"
      >
        Mapped Repos <Chevron />
      </Button>

      {open && (
        <Popover
          placement="top-start"
          className={styles.dropdownMenu}
          role="menu"
          aria-label="Mapped Repos"
        >
          {listError && <ErrorBanner>{listError}</ErrorBanner>}
          {listLoading && items.length === 0 ? (
            <EmptyState compact>Loading…</EmptyState>
          ) : items.length === 0 ? (
            <EmptyState compact>No mapped repos saved to disk</EmptyState>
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
                      <Trash2 size={14} aria-hidden="true" />
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </Popover>
      )}
    </div>
  );
};

interface SettingsModalProps {
  open: boolean;
  onClose: () => void;
  onSettingsChanged: () => void;
  currentRepo: string;
  onSelectRepo: (repoPath: string) => void;
}

export function SettingsModal({
  open,
  onClose,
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

  // Language Packs
  const [languagePacks, setLanguagePacks] = useState<LanguagePackInfo[]>([]);
  const [languagePacksDir, setLanguagePacksDir] = useState("");
  const [languagePacksError, setLanguagePacksError] = useState<string | null>(null);
  const [languagePackBusy, setLanguagePackBusy] = useState<string | null>(null);

  const loadLanguagePacks = useCallback(async () => {
    try {
      const res = await fetchLanguagePacks(currentRepo || null);
      setLanguagePacks(res.packs);
      setLanguagePacksDir(res.data_dir);
      setLanguagePacksError(null);
    } catch (err) {
      setLanguagePacksError(err instanceof Error ? err.message : String(err));
    }
  }, [currentRepo]);

  useEffect(() => {
    if (!open) return;
    void loadLanguagePacks();
  }, [open, loadLanguagePacks]);

  const handleInstallPack = async (id: string) => {
    setLanguagePackBusy(id);
    setLanguagePacksError(null);
    try {
      await installLanguagePack(id);
      await loadLanguagePacks();
      onSettingsChanged();
    } catch (err) {
      setLanguagePacksError(err instanceof Error ? err.message : String(err));
    } finally {
      setLanguagePackBusy(null);
    }
  };

  const handleRemovePack = async (id: string) => {
    setLanguagePackBusy(id);
    setLanguagePacksError(null);
    try {
      await removeLanguagePack(id);
      await loadLanguagePacks();
      onSettingsChanged();
    } catch (err) {
      setLanguagePacksError(err instanceof Error ? err.message : String(err));
    } finally {
      setLanguagePackBusy(null);
    }
  };

  const packStatusLabel = (pack: LanguagePackInfo) => {
    switch (pack.status) {
      case "ready":
        return "Ready";
      case "missing_prerequisite":
        return "Missing tools";
      case "error":
        return "Needs attention";
      default:
        return "Not installed";
    }
  };

  const packStatusColor = (pack: LanguagePackInfo) => {
    switch (pack.status) {
      case "ready":
        return "#16a34a";
      case "missing_prerequisite":
      case "error":
        return "#d97706";
      default:
        return "#64748b";
    }
  };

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

  const handleSaveModelProvider = async (e: React.SubmitEvent) => {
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

  const handleSaveSearchProvider = async (e: React.SubmitEvent) => {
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
    <Modal
      size="lg"
      aria-label="Settings"
      onClose={onClose}
      header={
        <>
          <h2 className={styles.title}>Settings</h2>
          <Button variant="ghost" onClick={onClose}>
            Close
          </Button>
        </>
      }
    >
      <div className={styles.body}>
        {/* 1. Model Provider */}
          <section className={styles.section}>
            <div className={styles.sectionHeader}>
              <h3 className={styles.sectionTitle}>Model Provider</h3>
              <Button variant="link" onClick={openNewModelForm}>
                + New model provider
              </Button>
            </div>

            <div className={styles.selectRow}>
              <Select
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
              </Select>
              {activeModelProvider && (
                <>
                  <Button onClick={() => openEditModelForm(activeModelProvider)}>
                    Edit
                  </Button>
                  <Button
                    onClick={() => {
                      void handleDeleteModelProvider(activeModelProvider.id);
                    }}
                  >
                    Delete
                  </Button>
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

            {modelError && <ErrorBanner variant="text">{modelError}</ErrorBanner>}

            {showModelForm && (
              <form className={styles.form} onSubmit={handleSaveModelProvider}>
                <Field label="Name" htmlFor="model-provider-name">
                  <Input
                    id="model-provider-name"
                    value={modelName}
                    onChange={(e) => setModelName(e.target.value)}
                    placeholder="Personal OpenRouter"
                  />
                </Field>
                <Field
                  htmlFor="model-provider-api-key"
                  label={
                    <>
                      API Key{" "}
                      {editingModelId &&
                      modelProviders.find((p) => p.id === editingModelId)?.api_key_preview
                        ? `(saved: ${modelProviders.find((p) => p.id === editingModelId)?.api_key_preview} — leave blank to keep)`
                        : "(OpenRouter API key)"}
                    </>
                  }
                >
                  <Input
                    id="model-provider-api-key"
                    type="password"
                    value={modelApiKey}
                    onChange={(e) => setModelApiKey(e.target.value)}
                    placeholder="sk-or-v1-..."
                  />
                </Field>
                <Field label="Base URL (optional)" htmlFor="model-provider-base-url">
                  <Input
                    id="model-provider-base-url"
                    value={modelBaseUrl}
                    onChange={(e) => setModelBaseUrl(e.target.value)}
                    placeholder="https://openrouter.ai/api/v1"
                  />
                </Field>
                <div className={styles.formActions}>
                  <Button
                    type="submit"
                    variant="primary"
                    disabled={modelSaving}
                  >
                    {modelSaving ? "Saving…" : "Save Model Provider"}
                  </Button>
                  <Button onClick={() => setShowModelForm(false)}>
                    Cancel
                  </Button>
                </div>
              </form>
            )}
          </section>

          {/* 2. Search Provider */}
          <section className={styles.section}>
            <div className={styles.sectionHeader}>
              <h3 className={styles.sectionTitle}>Search Provider</h3>
              <Button variant="link" onClick={openNewSearchForm}>
                + New search provider
              </Button>
            </div>

            <div className={styles.selectRow}>
              <Select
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
              </Select>
              {activeSearchProvider && (
                <>
                  <Button onClick={() => openEditSearchForm(activeSearchProvider)}>
                    Edit
                  </Button>
                  <Button
                    onClick={() => {
                      void handleDeleteSearchProvider(activeSearchProvider.id);
                    }}
                  >
                    Delete
                  </Button>
                </>
              )}
            </div>

            {!activeSearchProvider && (
              <div className={styles.hint}>
                Web search and fetch tools are disabled when Search Provider is set to None.
              </div>
            )}

            {searchError && <ErrorBanner variant="text">{searchError}</ErrorBanner>}

            {showSearchForm && (
              <form className={styles.form} onSubmit={handleSaveSearchProvider}>
                <Field label="Name" htmlFor="search-provider-name">
                  <Input
                    id="search-provider-name"
                    value={searchName}
                    onChange={(e) => setSearchName(e.target.value)}
                    placeholder="OpenRouter Search"
                  />
                </Field>
                <Field label="Provider" htmlFor="search-provider-type">
                  <Select
                    id="search-provider-type"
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
                  </Select>
                </Field>
                <Field
                  htmlFor="search-provider-api-key"
                  label={
                    <>
                      API Key{" "}
                      {editingSearchId &&
                      searchProviders.find((p) => p.id === editingSearchId)?.api_key_preview
                        ? `(saved: ${searchProviders.find((p) => p.id === editingSearchId)?.api_key_preview} — leave blank to keep)`
                        : "(or set provider env var)"}
                    </>
                  }
                >
                  <Input
                    id="search-provider-api-key"
                    type="password"
                    value={searchApiKey}
                    onChange={(e) => setSearchApiKey(e.target.value)}
                    placeholder="sk-or-... / exa-... / TinyFish API key"
                  />
                </Field>
                <Field label="Default Mode" htmlFor="search-provider-mode">
                  <Select
                    id="search-provider-mode"
                    value={searchMode}
                    onChange={(e) => setSearchMode(e.target.value)}
                  >
                    <option value="fast">Fast (low token cost)</option>
                    <option value="deep">Deep (broader coverage)</option>
                  </Select>
                </Field>
                {searchProviderType === "openrouter" && (
                  <Field label="Search Model (optional)">
                    <ModelSelect
                      scenario="search"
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
                  </Field>
                )}
                <Field label="Base URL (optional)" htmlFor="search-provider-base-url">
                  <Input
                    id="search-provider-base-url"
                    value={searchBaseUrl}
                    onChange={(e) => setSearchBaseUrl(e.target.value)}
                    placeholder="Leave blank for default endpoint"
                  />
                </Field>
                <div className={styles.hint}>
                  Search fees are billed by the provider and included in the Agent cost total.
                </div>
                <div className={styles.formActions}>
                  <Button
                    type="submit"
                    variant="primary"
                    disabled={searchSaving}
                  >
                    {searchSaving ? "Saving…" : "Save Search Provider"}
                  </Button>
                  <Button onClick={() => setShowSearchForm(false)}>
                    Cancel
                  </Button>
                </div>
              </form>
            )}
          </section>

          {/* 3. General Settings */}
          <section className={styles.section}>
            <h3 className={styles.sectionTitle}>General</h3>

            <Field label="Summary model">
              <ModelSelect
                scenario="summary"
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
            </Field>
          </section>

          {/* 4. Language Packs */}
          <section className={styles.section}>
            <h3 className={styles.sectionTitle}>Language Packs</h3>
            <div className={styles.hint}>
              Add deeper code analysis (types, references, definitions) for specific languages.
              Basic navigation already works without these.
            </div>
            {languagePacksError && <ErrorBanner variant="text">{languagePacksError}</ErrorBanner>}
            <div style={{ display: "flex", flexDirection: "column", gap: 10, marginTop: 10 }}>
              {languagePacks.map((pack) => {
                const missingPrereqs = pack.prerequisites.filter((prereq) => !prereq.found);
                return (
                  <div
                    key={pack.id}
                    style={{
                      border: "1px solid rgba(148, 163, 184, 0.25)",
                      borderRadius: 8,
                      padding: 10,
                      display: "flex",
                      flexDirection: "column",
                      gap: 6,
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <strong>{pack.name}</strong>
                        <span
                          style={{
                            fontSize: "0.75rem",
                            fontWeight: 600,
                            color: packStatusColor(pack),
                          }}
                        >
                          {packStatusLabel(pack)}
                        </span>
                      </div>
                      {pack.installed ? (
                        <Button
                          onClick={() => void handleRemovePack(pack.id)}
                          disabled={languagePackBusy === pack.id}
                        >
                          {languagePackBusy === pack.id ? "Removing…" : "Remove"}
                        </Button>
                      ) : (
                        <Button
                          variant="primary"
                          onClick={() => void handleInstallPack(pack.id)}
                          disabled={languagePackBusy === pack.id || !pack.can_install}
                        >
                          {languagePackBusy === pack.id ? "Installing…" : "Install"}
                        </Button>
                      )}
                    </div>
                    {missingPrereqs.length > 0 && (
                      <div style={{ fontSize: "0.75rem", color: "#d97706" }}>
                        Requires: {missingPrereqs.map((p) => p.name).join(", ")}
                      </div>
                    )}
                    <details
                      open={pack.diagnostics.length > 0}
                      style={{ fontSize: "0.75rem", opacity: 0.85 }}
                    >
                      <summary style={{ cursor: "pointer", userSelect: "none" }}>
                        Details
                      </summary>
                      <div
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 6,
                          marginTop: 6,
                        }}
                      >
                        <div>
                          Language server: {pack.indexer}
                          {pack.indexer_path ? ` (${pack.indexer_path})` : ""} · {pack.distribution}
                        </div>
                        <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                          {pack.prerequisites.map((prereq) => (
                            <span
                              key={prereq.name}
                              title={prereq.path ?? "Not found on PATH"}
                              style={{
                                fontSize: "0.72rem",
                                padding: "1px 6px",
                                borderRadius: 999,
                                border: "1px solid rgba(148, 163, 184, 0.35)",
                                color: prereq.found ? "#16a34a" : "#dc2626",
                              }}
                            >
                              {prereq.found ? "✓" : "✗"} {prereq.name}
                            </span>
                          ))}
                        </div>
                        {pack.diagnostics.length > 0 && (
                          <pre
                            style={{
                              margin: 0,
                              padding: 6,
                              borderRadius: 6,
                              background: "rgba(15, 23, 42, 0.45)",
                              fontSize: "0.7rem",
                              overflowX: "auto",
                              maxHeight: 120,
                            }}
                          >
                            {pack.diagnostics.join("\n")}
                          </pre>
                        )}
                      </div>
                    </details>
                  </div>
                );
              })}
            </div>
            {languagePacksDir && (
              <div className={styles.hint} style={{ marginTop: 8, fontSize: "0.72rem", opacity: 0.7 }}>
                Stored in {languagePacksDir}
              </div>
            )}
          </section>

          {/* 5. Data */}
          <section className={styles.section}>
            <h3 className={styles.sectionTitle}>Data</h3>
            <MappedReposMenu currentRepo={currentRepo} onSelectRepo={onSelectRepo} />
          </section>
      </div>
    </Modal>
  );
}
