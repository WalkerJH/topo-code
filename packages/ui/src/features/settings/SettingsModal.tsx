import { Check, Copy, X } from "lucide-react";
import type React from "react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  activateModelProvider,
  activateSearchProvider,
  deactivateModelProviders,
  deactivateSearchProviders,
  deleteMappedRepo,
  deleteModelProvider,
  deleteSearchProvider,
  fetchAgentModels,
  fetchLanguagePacks,
  fetchMappedRepos,
  fetchModelProviders,
  fetchSearchProviders,
  installLanguagePack,
  type LanguagePackInfo,
  type MappedRepoInfo,
  type ModelInfo,
  type ModelProvider,
  removeLanguagePack,
  type SearchProvider,
  upsertModelProvider,
  upsertSearchProvider,
} from "../../client";
import { Button } from "../../primitives/Button";
import { Chevron } from "../../primitives/Chevron";
import { EmptyState } from "../../primitives/EmptyState";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { Field } from "../../primitives/Field";
import { Input } from "../../primitives/Input";
import { Modal } from "../../primitives/Modal";
import { ModelSelect } from "../../primitives/ModelSelect";
import { Pill, type PillTone } from "../../primitives/Pill";
import { Select } from "../../primitives/Select";
import { ICON_SIZE } from "../../tokens";
import { formatRelativeTime } from "../agent/taskFormat";
import styles from "./SettingsModal.module.css";

function middleTruncatePath(path: string, maxLen = 58): string {
  if (path.length <= maxLen) return path;
  const keepTail = Math.max(18, Math.floor(maxLen * 0.6));
  const keepHead = Math.max(10, maxLen - keepTail - 1);
  return `${path.slice(0, keepHead)}…${path.slice(-keepTail)}`;
}

function formatFileCount(count: number): string {
  return `${count.toLocaleString()} ${count === 1 ? "file" : "files"}`;
}

interface MappedReposListProps {
  currentRepo: string;
}

function repoBasename(repoKey: string): string {
  const trimmed = repoKey.replace(/[\\/]+$/, "");
  const idx = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return idx >= 0 ? trimmed.slice(idx + 1) || repoKey : repoKey;
}

const MappedReposList: React.FC<MappedReposListProps> = ({ currentRepo }) => {
  const [items, setItems] = useState<MappedRepoInfo[]>([]);
  const [listLoading, setListLoading] = useState(true);
  const [listError, setListError] = useState<string | null>(null);
  const [deletingKey, setDeletingKey] = useState<string | null>(null);
  const [confirmDeleteKey, setConfirmDeleteKey] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      setListLoading(true);
      setListError(null);
      try {
        const repos = await fetchMappedRepos();
        if (!cancelled) {
          setItems(repos);
        }
      } catch (e) {
        if (!cancelled) {
          setListError(e instanceof Error ? e.message : String(e));
        }
      } finally {
        if (!cancelled) {
          setListLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const handleDelete = async (e: React.MouseEvent, repoKey: string) => {
    e.stopPropagation();
    if (deletingKey) return;
    setDeletingKey(repoKey);
    setListError(null);
    try {
      await deleteMappedRepo(repoKey);
      setItems((prev) => prev.filter((item) => item.repo_key !== repoKey));
      setConfirmDeleteKey((prev) => (prev === repoKey ? null : prev));
    } catch (err) {
      setListError(err instanceof Error ? err.message : String(err));
    } finally {
      setDeletingKey(null);
    }
  };

  return (
    <section className={styles.section}>
      <div className={styles.sectionHeader}>
        <h3 className={styles.sectionTitle}>Mapped Repos</h3>
        {!listLoading && items.length > 0 && (
          <span className={styles.sectionMeta}>{items.length} saved</span>
        )}
      </div>
      <div className={styles.hint}>
        Removing an entry deletes only its cached index on disk.
      </div>
      {listError && <ErrorBanner variant="text">{listError}</ErrorBanner>}
      <div className={styles.registry}>
        {listLoading && items.length === 0 ? (
          <div className={styles.registrySpan}>
            <EmptyState compact>Loading…</EmptyState>
          </div>
        ) : items.length === 0 ? (
          <div className={styles.registrySpan}>
            <EmptyState compact>No mapped repos saved to disk</EmptyState>
          </div>
        ) : (
          items.map((item) => {
            const isCurrent = item.repo_key === currentRepo;
            const isDeleting = deletingKey === item.repo_key;
            const isConfirming = confirmDeleteKey === item.repo_key;
            const accessedMs = item.last_accessed_at * 1000;
            return (
              <div key={item.repo_key} className={styles.repoRow}>
                <div
                  className={styles.repoRowIdentity}
                  aria-current={isCurrent ? "true" : undefined}
                  title={item.repo_key}
                >
                  <span className={styles.repoRowName}>
                    {repoBasename(item.repo_key)}
                  </span>
                  <span className={styles.repoRowPath} title={item.repo_key}>
                    {middleTruncatePath(item.repo_key)}
                  </span>
                </div>
                <div className={styles.repoRowTelemetry}>
                  <span className={styles.repoRowFlags}>
                    {isCurrent && <Pill bordered>Current</Pill>}
                    {!item.complete && (
                      <Pill
                        bordered
                        title="Index is incomplete and will finish the next time this repo is opened."
                      >
                        Partial
                      </Pill>
                    )}
                  </span>
                  <span className={styles.repoRowMeta}>
                    <span>{formatFileCount(item.file_count)}</span>
                    <span className={styles.rowSep} aria-hidden="true">
                      ·
                    </span>
                    <span title={new Date(accessedMs).toLocaleString()}>
                      {formatRelativeTime(accessedMs)}
                    </span>
                  </span>
                </div>
                <div className={styles.rowActions}>
                  {isConfirming ? (
                    <>
                      <Button
                        variant="danger"
                        size="xs"
                        disabled={isDeleting}
                        onClick={(e) => void handleDelete(e, item.repo_key)}
                        aria-label={`Confirm remove cached index for ${item.repo_key}`}
                      >
                        {isDeleting ? "Removing…" : "Confirm"}
                      </Button>
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={isDeleting}
                        onClick={(e) => {
                          e.stopPropagation();
                          setConfirmDeleteKey(null);
                        }}
                      >
                        Cancel
                      </Button>
                    </>
                  ) : (
                    <Button
                      size="xs"
                      className={`${styles.rowActionBtn} ${styles.rowRemoveBtn}`}
                      disabled={Boolean(deletingKey)}
                      onClick={(e) => {
                        e.stopPropagation();
                        setConfirmDeleteKey(item.repo_key);
                      }}
                      aria-label={`Remove cached index for ${item.repo_key}`}
                      title={
                        isCurrent
                          ? "Remove cached index for the current repo"
                          : "Remove cached index from disk"
                      }
                    >
                      Remove
                    </Button>
                  )}
                </div>
              </div>
            );
          })
        )}
      </div>
    </section>
  );
};

interface SettingsModalProps {
  onClose: () => void;
  onSettingsChanged: () => void;
  currentRepo: string;
}

export function SettingsModal({
  onClose,
  onSettingsChanged,
  currentRepo,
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
  const [searchModelsError, setSearchModelsError] = useState<string | null>(
    null,
  );

  // Language Servers
  const [languagePacks, setLanguagePacks] = useState<LanguagePackInfo[]>([]);
  const [languagePacksDir, setLanguagePacksDir] = useState("");
  const [dataDirCopied, setDataDirCopied] = useState(false);
  const copyTimerRef = useRef<number | null>(null);
  const [languagePacksError, setLanguagePacksError] = useState<string | null>(
    null,
  );
  const [languagePackBusy, setLanguagePackBusy] = useState<string | null>(null);
  const [openPackDetails, setOpenPackDetails] = useState<
    Record<string, boolean>
  >({});

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const handleCopyDataDir = useCallback(async () => {
    if (!languagePacksDir) return;
    try {
      await navigator.clipboard.writeText(languagePacksDir);
      setDataDirCopied(true);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setDataDirCopied(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch (err) {
      setLanguagePacksError(
        err instanceof Error ? err.message : "Failed to copy data directory",
      );
    }
  }, [languagePacksDir]);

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
    let cancelled = false;
    (async () => {
      try {
        const res = await fetchLanguagePacks(currentRepo || null);
        if (cancelled) return;
        setLanguagePacks(res.packs);
        setLanguagePacksDir(res.data_dir);
        setLanguagePacksError(null);
      } catch (err) {
        if (!cancelled) {
          setLanguagePacksError(
            err instanceof Error ? err.message : String(err),
          );
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [currentRepo]);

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

  const handleRecheckPack = async (id: string) => {
    setLanguagePackBusy(`recheck:${id}`);
    setLanguagePacksError(null);
    try {
      await loadLanguagePacks();
      onSettingsChanged();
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
        return "Error";
      default:
        return "Not installed";
    }
  };

  const packStatusTone = (pack: LanguagePackInfo): PillTone => {
    switch (pack.status) {
      case "ready":
        return "green";
      case "missing_prerequisite":
      case "error":
        return "red";
      default:
        return "neutral";
    }
  };

  const readyPackCount = useMemo(
    () => languagePacks.filter((p) => p.status === "ready").length,
    [languagePacks],
  );

  const activeModelProvider = useMemo(
    () => modelProviders.find((p) => p.is_active) ?? null,
    [modelProviders],
  );
  const activeSearchProvider = useMemo(
    () => searchProviders.find((p) => p.is_active) ?? null,
    [searchProviders],
  );

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const [profRes, searchRes] = await Promise.all([
          fetchModelProviders(),
          fetchSearchProviders(),
        ]);
        if (cancelled) return;
        setModelProviders(profRes.model_providers);
        setEnvFallbackAvailable(profRes.env_fallback_available);
        setSearchProviders(searchRes.search_providers);
      } catch (err) {
        if (!cancelled) {
          setModelError(err instanceof Error ? err.message : String(err));
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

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
      await upsertModelProvider({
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
        setModelProviders((prev) =>
          prev.map((p) => ({ ...p, is_active: false })),
        );
      } else {
        const activated = await activateModelProvider(val);
        setModelProviders((prev) =>
          prev.map((p) => ({ ...p, is_active: p.id === activated.id })),
        );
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
      const res = await fetchAgentModels({ searchProviderId, refresh });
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

  return (
    <Modal
      size="full"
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
                    modelProviders.find((p) => p.id === editingModelId)
                      ?.api_key_preview
                      ? `(saved: ${modelProviders.find((p) => p.id === editingModelId)?.api_key_preview} - leave blank to keep)`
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
              <Field
                label="Base URL (optional)"
                htmlFor="model-provider-base-url"
              >
                <Input
                  id="model-provider-base-url"
                  value={modelBaseUrl}
                  onChange={(e) => setModelBaseUrl(e.target.value)}
                  placeholder="https://openrouter.ai/api/v1"
                />
              </Field>
              <div className={styles.formActions}>
                <Button type="submit" variant="primary" disabled={modelSaving}>
                  {modelSaving ? "Saving…" : "Save Model Provider"}
                </Button>
                <Button onClick={() => setShowModelForm(false)}>Cancel</Button>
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
                  {sp.api_key_preview
                    ? ` (${sp.api_key_preview})`
                    : " (env key)"}
                </option>
              ))}
            </Select>
            {activeSearchProvider && (
              <>
                <Button
                  onClick={() => openEditSearchForm(activeSearchProvider)}
                >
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
              Web search and fetch tools are disabled when Search Provider is
              set to None.
            </div>
          )}

          {searchError && (
            <ErrorBanner variant="text">{searchError}</ErrorBanner>
          )}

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
                    void loadSearchModels(
                      editingSearchId ?? undefined,
                      provider,
                    );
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
                    searchProviders.find((p) => p.id === editingSearchId)
                      ?.api_key_preview
                      ? `(saved: ${searchProviders.find((p) => p.id === editingSearchId)?.api_key_preview} - leave blank to keep)`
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
                      void loadSearchModels(
                        editingSearchId ?? undefined,
                        searchProviderType,
                        true,
                      );
                    }}
                    allowEmpty
                    emptyLabel="Default"
                    defaultToolsOnly={false}
                    fullWidth
                  />
                </Field>
              )}
              <Field
                label="Base URL (optional)"
                htmlFor="search-provider-base-url"
              >
                <Input
                  id="search-provider-base-url"
                  value={searchBaseUrl}
                  onChange={(e) => setSearchBaseUrl(e.target.value)}
                  placeholder="Leave blank for default endpoint"
                />
              </Field>
              <div className={styles.hint}>
                Search fees are billed by the provider and included in the Agent
                cost total.
              </div>
              <div className={styles.formActions}>
                <Button type="submit" variant="primary" disabled={searchSaving}>
                  {searchSaving ? "Saving…" : "Save Search Provider"}
                </Button>
                <Button onClick={() => setShowSearchForm(false)}>Cancel</Button>
              </div>
            </form>
          )}
        </section>

        {/* 3. Language Servers */}
        <section className={styles.section}>
          <div className={styles.sectionHeader}>
            <h3 className={styles.sectionTitle}>Language Servers</h3>
            {languagePacks.length > 0 && (
              <span className={styles.sectionMeta}>
                {readyPackCount}/{languagePacks.length} ready
              </span>
            )}
          </div>
          <div className={styles.hint}>
            Optional language servers for deeper semantic navigation and symbol
            lookup.
          </div>
          {languagePacksError && (
            <ErrorBanner variant="text">{languagePacksError}</ErrorBanner>
          )}
          {languagePacks.length > 0 && (
            <div className={styles.registry}>
              {languagePacks.map((pack) => {
                const isOpen = openPackDetails[pack.id] ?? false;
                const isBusy = languagePackBusy === pack.id;
                const isRechecking = languagePackBusy === `recheck:${pack.id}`;
                const rowBusy = isBusy || isRechecking;
                const missingPrereqs = pack.prerequisites.filter(
                  (prereq) => !prereq.found,
                );
                const detailsId = `language-pack-details-${pack.id}`;
                const needsRecheck =
                  pack.installed && pack.status === "missing_prerequisite";
                return (
                  <div key={pack.id} className={styles.packRow}>
                    <div className={styles.packRowMain}>
                      <button
                        type="button"
                        className={styles.packRowToggle}
                        aria-expanded={isOpen}
                        aria-controls={detailsId}
                        onClick={() =>
                          setOpenPackDetails((prev) => ({
                            ...prev,
                            [pack.id]: !prev[pack.id],
                          }))
                        }
                      >
                        <Chevron open={isOpen} />
                        <span className={styles.packRowIdentity}>
                          <span className={styles.packRowName}>
                            {pack.name}
                          </span>
                          <span className={styles.packRowSub}>
                            <span>{pack.server}</span>
                            {pack.languages.length > 0 && (
                              <>
                                <span
                                  className={styles.rowSep}
                                  aria-hidden="true"
                                >
                                  ·
                                </span>
                                <span>{pack.languages.join(", ")}</span>
                              </>
                            )}
                            {missingPrereqs.length > 0 && (
                              <>
                                <span
                                  className={styles.rowSep}
                                  aria-hidden="true"
                                >
                                  ·
                                </span>
                                <span className={styles.packPrereqWarning}>
                                  Requires{" "}
                                  {missingPrereqs.map((p) => p.name).join(", ")}
                                </span>
                              </>
                            )}
                          </span>
                        </span>
                      </button>
                      <Pill
                        tone={packStatusTone(pack)}
                        bordered
                        className={styles.packStatusPill}
                      >
                        {packStatusLabel(pack)}
                      </Pill>
                      <div className={styles.rowActions}>
                        {needsRecheck && (
                          <Button
                            size="xs"
                            onClick={() => void handleRecheckPack(pack.id)}
                            disabled={rowBusy}
                          >
                            {isRechecking ? "Checking…" : "Recheck"}
                          </Button>
                        )}
                        {pack.installed ? (
                          <Button
                            size="xs"
                            className={`${styles.rowActionBtn} ${styles.rowRemoveBtn}`}
                            onClick={() => void handleRemovePack(pack.id)}
                            disabled={rowBusy}
                          >
                            {isBusy ? "Removing…" : "Remove"}
                          </Button>
                        ) : (
                          <Button
                            size="xs"
                            className={styles.rowActionBtn}
                            onClick={() => void handleInstallPack(pack.id)}
                            disabled={rowBusy || !pack.can_install}
                          >
                            {isBusy ? "Installing…" : "Install"}
                          </Button>
                        )}
                      </div>
                    </div>
                    {isOpen && (
                      <div id={detailsId} className={styles.packDetailsWell}>
                        <dl className={styles.packMetaGrid}>
                          <dt>Binary</dt>
                          <dd className={styles.packMetaCode}>
                            {pack.server_path ?? pack.server}
                          </dd>
                          <dt>Source</dt>
                          <dd>{pack.distribution}</dd>
                          <dt>Tools</dt>
                          <dd>
                            <div className={styles.packPrereqList}>
                              {pack.prerequisites.map((prereq) => (
                                <span
                                  key={prereq.name}
                                  title={prereq.path ?? "Not found on PATH"}
                                  className={`${styles.packPrereqChip} ${
                                    prereq.found
                                      ? styles.packPrereqFound
                                      : styles.packPrereqMissing
                                  }`}
                                >
                                  {prereq.found ? (
                                    <Check
                                      size={ICON_SIZE.xs}
                                      aria-hidden="true"
                                    />
                                  ) : (
                                    <X size={ICON_SIZE.xs} aria-hidden="true" />
                                  )}
                                  <span>{prereq.name}</span>
                                </span>
                              ))}
                            </div>
                          </dd>
                          {pack.diagnostics.length > 0 && (
                            <>
                              <dt>Log</dt>
                              <dd>
                                <pre className={styles.packDiagnostics}>
                                  {pack.diagnostics.join("\n")}
                                </pre>
                              </dd>
                            </>
                          )}
                        </dl>
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
          {languagePacksDir && (
            <div className={styles.dataDirRow}>
              <span className={styles.dataDirLabel}>Data dir</span>
              <span className={styles.dataDirValue} title={languagePacksDir}>
                {middleTruncatePath(languagePacksDir, 68)}
              </span>
              <Button
                size="xs"
                className={styles.dataDirCopyBtn}
                onClick={() => void handleCopyDataDir()}
                aria-label="Copy language server data directory path"
              >
                {dataDirCopied ? (
                  <>
                    <Check size={ICON_SIZE.xs} aria-hidden="true" />
                    Copied
                  </>
                ) : (
                  <>
                    <Copy size={ICON_SIZE.xs} aria-hidden="true" />
                    Copy
                  </>
                )}
              </Button>
            </div>
          )}
        </section>

        {/* 4. Mapped Repos */}
        <MappedReposList currentRepo={currentRepo} />
      </div>
    </Modal>
  );
}
