import {
  ArrowDown,
  ArrowUp,
  Download,
  GitBranch,
  GitCommit,
  ListChecks,
  Loader2,
  RefreshCw,
  Upload,
  X,
} from "lucide-react";
import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  applyGitStash,
  type CreatedConsoleSession,
  commitGitChanges,
  deleteConsoleSession,
  fetchGitBranches,
  fetchGitInfo,
  fetchGitStatus,
  type GitBranches,
  type GitBranchInfo,
  type GitStatusFile,
  stageGitFiles,
  startGitFetch,
  startGitPull,
  startGitPullBranch,
  startGitPush,
  stashGitChanges,
  switchGitBranch,
} from "../../client";
import { AnchoredPopover } from "../../primitives/AnchoredPopover";
import { Button } from "../../primitives/Button";
import { ErrorBanner } from "../../primitives/ErrorBanner";
import { Input } from "../../primitives/Input";
import { Popover } from "../../primitives/Popover";
import { ICON_SIZE } from "../../tokens";
import styles from "./GitActions.module.css";
import { GitCommandTerminal } from "./GitCommandTerminal";

type OpenPopover = "staging" | "commit" | "branch" | "pull" | null;
type TerminalAction = "push" | "fetch" | "pull";
type BusyAction = "stash" | "apply" | null;

export interface GitActionsProps {
  repo: string | null;
  disabled?: boolean;
}

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : "Git operation failed";
}

export const GitActions: React.FC<GitActionsProps> = ({
  repo,
  disabled = false,
}) => {
  const rootRef = useRef<HTMLFieldSetElement | null>(null);
  const commandRequestRef = useRef(0);

  const [open, setOpen] = useState<OpenPopover>(null);
  const [terminalAction, setTerminalAction] = useState<TerminalAction | null>(
    null,
  );
  const [terminalTitle, setTerminalTitle] = useState("");
  const [busy, setBusy] = useState<BusyAction>(null);
  const [error, setError] = useState<string | null>(null);

  const [files, setFiles] = useState<GitStatusFile[]>([]);
  const [statusLoading, setStatusLoading] = useState(false);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [stageBusy, setStageBusy] = useState(false);

  const [commitMessage, setCommitMessage] = useState("");
  const [commitError, setCommitError] = useState<string | null>(null);
  const [commitBusy, setCommitBusy] = useState(false);

  const [commandSession, setCommandSession] =
    useState<CreatedConsoleSession | null>(null);
  const [commandStarting, setCommandStarting] = useState(false);
  const [commandError, setCommandError] = useState<string | null>(null);

  const [branchInfo, setBranchInfo] = useState<GitBranchInfo | null>(null);
  const [branchError, setBranchError] = useState<string | null>(null);
  const [branches, setBranches] = useState<GitBranches | null>(null);
  const [branchesLoading, setBranchesLoading] = useState(false);
  const [branchesError, setBranchesError] = useState<string | null>(null);
  const [switchBusy, setSwitchBusy] = useState<string | null>(null);

  const closePopover = useCallback(() => {
    commandRequestRef.current += 1;
    setCommandStarting(false);
    setCommandSession(null);
    setTerminalAction(null);
    setTerminalTitle("");
    setOpen(null);
    setCommitError(null);
    setStatusError(null);
    setCommandError(null);
    setBranchesError(null);
  }, []);

  // Invalidate an in-flight command start if this component unmounts before the
  // request resolves so its newly created session gets deleted.
  useEffect(() => {
    return () => {
      commandRequestRef.current += 1;
    };
  }, []);

  // A command session is an external resource owned by this component; deleting it
  // when the popover closes or the component unmounts keeps it from leaking.
  useEffect(() => {
    if (!commandSession) return;
    return () => {
      void deleteConsoleSession(commandSession.id).catch(() => undefined);
    };
  }, [commandSession]);

  useEffect(() => {
    if (!open) return;
    const onMouseDown = (event: MouseEvent) => {
      if (
        rootRef.current &&
        event.target instanceof Node &&
        !rootRef.current.contains(event.target)
      ) {
        closePopover();
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        closePopover();
      }
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, closePopover]);

  const loadStatus = useCallback(async () => {
    if (!repo) return;
    setStatusLoading(true);
    setStatusError(null);
    try {
      setFiles(await fetchGitStatus(repo));
    } catch (err) {
      setStatusError(errorMessage(err));
    } finally {
      setStatusLoading(false);
    }
  }, [repo]);

  const loadBranchInfo = useCallback(async () => {
    if (!repo) return;
    try {
      setBranchInfo(await fetchGitInfo(repo));
      setBranchError(null);
    } catch (err) {
      setBranchError(errorMessage(err));
    }
  }, [repo]);

  const loadBranches = useCallback(async () => {
    if (!repo) return;
    setBranchesLoading(true);
    setBranchesError(null);
    setBranches(null);
    try {
      setBranches(await fetchGitBranches(repo));
    } catch (err) {
      setBranchesError(errorMessage(err));
    } finally {
      setBranchesLoading(false);
    }
  }, [repo]);

  useEffect(() => {
    setBranchInfo(null);
    setBranches(null);
    setBranchError(null);
    setBranchesError(null);
    void loadBranchInfo();
  }, [loadBranchInfo]);

  useEffect(() => {
    const onFocus = () => {
      void loadBranchInfo();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [loadBranchInfo]);

  const allStaged = files.length > 0 && files.every((file) => file.staged);
  const someStaged = files.some((file) => file.staged);
  const stagedCount = files.filter((file) => file.staged).length;
  const setSelectAllRef = useCallback(
    (element: HTMLInputElement | null) => {
      if (element) {
        element.indeterminate = someStaged && !allStaged;
      }
    },
    [someStaged, allStaged],
  );

  const updateStaged = async (paths: string[], staged: boolean) => {
    if (!repo || stageBusy) return;
    const pathSet = new Set(paths);
    const previous = new Map(
      files
        .filter((file) => pathSet.has(file.path))
        .map((file) => [file.path, file.staged]),
    );
    setStageBusy(true);
    setStatusError(null);
    // Reflect the click immediately; the server response below reconciles with
    // the authoritative status once git finishes.
    setFiles((current) =>
      current.map((file) =>
        pathSet.has(file.path) ? { ...file, staged } : file,
      ),
    );
    try {
      setFiles(await stageGitFiles(repo, paths, staged));
    } catch (err) {
      setFiles((current) =>
        current.map((file) => {
          const stagedBefore = previous.get(file.path);
          return stagedBefore === undefined
            ? file
            : { ...file, staged: stagedBefore };
        }),
      );
      setStatusError(errorMessage(err));
    } finally {
      setStageBusy(false);
    }
  };

  const handleStash = async (action: "stash" | "apply") => {
    if (!repo || disabled || busy || stageBusy) return;
    setOpen(null);
    setError(null);
    setBusy(action);
    try {
      if (action === "stash") {
        await stashGitChanges(repo);
      } else {
        await applyGitStash(repo);
      }
    } catch (err) {
      setError(errorMessage(err));
    } finally {
      setBusy(null);
    }
  };

  const handleCommit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!repo || disabled || commitBusy || stageBusy || !commitMessage.trim())
      return;
    setCommitBusy(true);
    setCommitError(null);
    try {
      await commitGitChanges(repo, commitMessage);
      setCommitMessage("");
      setOpen(null);
    } catch (err) {
      setCommitError(errorMessage(err));
    } finally {
      setCommitBusy(false);
    }
  };

  const startCommandSession = async (
    action: TerminalAction,
    title: string,
    start: () => Promise<CreatedConsoleSession>,
  ) => {
    if (!repo || disabled || busy || stageBusy || commandStarting) return;
    const requestId = commandRequestRef.current + 1;
    commandRequestRef.current = requestId;
    setError(null);
    setCommandError(null);
    setCommandSession(null);
    setCommandStarting(true);
    setTerminalAction(action);
    setTerminalTitle(title);
    setOpen(null);
    try {
      const session = await start();
      if (commandRequestRef.current !== requestId) {
        void deleteConsoleSession(session.id).catch(() => undefined);
        return;
      }
      setCommandSession(session);
    } catch (err) {
      if (commandRequestRef.current === requestId) {
        setCommandError(errorMessage(err));
      }
    } finally {
      if (commandRequestRef.current === requestId) {
        setCommandStarting(false);
      }
    }
  };

  const handleStartPush = () => {
    if (!repo) return;
    void startCommandSession("push", "git push", () => startGitPush(repo));
  };

  const handleStartFetch = () => {
    if (!repo) return;
    void startCommandSession("fetch", "git fetch", () => startGitFetch(repo));
  };

  const handleStartPull = () => {
    if (!repo) return;
    void startCommandSession("pull", "git pull", () => startGitPull(repo));
  };

  const handleStartPullBranch = (remote: string, branch: string) => {
    if (!repo) return;
    void startCommandSession("pull", `git pull ${remote} ${branch}`, () =>
      startGitPullBranch(repo, remote, branch),
    );
  };

  const handleSwitchBranch = async (branch: string) => {
    if (!repo || disabled || switchBusy || stageBusy) return;
    setSwitchBusy(branch);
    setBranchesError(null);
    try {
      await switchGitBranch(repo, branch);
      setOpen(null);
      await loadBranchInfo();
    } catch (err) {
      setBranchesError(errorMessage(err));
    } finally {
      setSwitchBusy(null);
    }
  };

  const handleCommandExit = useCallback(() => {
    void loadBranchInfo();
  }, [loadBranchInfo]);

  const noRepo = !repo;
  const terminalOpen = terminalAction !== null;
  const toolbarDisabled =
    noRepo ||
    disabled ||
    busy !== null ||
    commitBusy ||
    commandStarting ||
    terminalOpen ||
    switchBusy !== null;

  const disabledTitle = noRepo
    ? "No repository loaded"
    : disabled
      ? "Save or close unsaved files to use git actions"
      : undefined;
  const title = (enabledTitle: string) => disabledTitle ?? enabledTitle;

  const toggleOpen = (target: Exclude<OpenPopover, null>) => {
    if (open === target) {
      closePopover();
    } else {
      setError(null);
      if (target === "staging") {
        setStatusError(null);
        void loadStatus();
      }
      if (target === "commit") {
        setCommitError(null);
        setStatusError(null);
        void loadStatus();
      }
      if (target === "branch" || target === "pull") {
        setBranchesError(null);
        void loadBranches();
        void loadBranchInfo();
      }
      setOpen(target);
    }
  };

  const branchLabel = branchInfo
    ? branchInfo.detached
      ? `detached @ ${branchInfo.head_oid?.slice(0, 7) ?? "HEAD"}`
      : (branchInfo.branch ?? "HEAD")
    : "…";
  const branchTooltip = branchInfo
    ? branchInfo.detached
      ? "Detached HEAD"
      : `Branch: ${branchInfo.branch ?? "HEAD"}${branchInfo.upstream ? ` → ${branchInfo.upstream}` : ""}`
    : "Current branch";
  const canPullCurrent =
    !!branchInfo && !branchInfo.detached && !!branchInfo.upstream;
  const pullCurrentReason = branchError
    ? branchError
    : !branchInfo
      ? "Loading branch information…"
      : branchInfo.detached
        ? "Detached HEAD"
        : branchInfo.upstream
          ? `git pull (${branchInfo.upstream})`
          : "No upstream configured";

  return (
    <fieldset
      ref={rootRef}
      className={styles.gitActions}
      aria-label="Git actions"
      title={disabledTitle}
    >
      <AnchoredPopover
        open={open === "branch"}
        placement="bottom-end"
        className={styles.branchPopover}
        role="dialog"
        aria-label="Switch branch"
        heading="Switch branch"
        anchor={
          <Button
            size="xs"
            variant={open === "branch" ? "active" : "ghost"}
            className={styles.branchButton}
            onClick={() => toggleOpen("branch")}
            disabled={toolbarDisabled}
            title={title(branchTooltip)}
            aria-label="Switch branch"
            aria-haspopup="dialog"
            aria-expanded={open === "branch"}
          >
            <GitBranch size={ICON_SIZE.sm} aria-hidden="true" />
            <span className={styles.branchName}>{branchLabel}</span>
          </Button>
        }
      >
        <div className={styles.branchList}>
          {branchesLoading && (
            <div className={styles.popoverStatus}>Loading branches…</div>
          )}
          {!branchesLoading &&
            !branchesError &&
            branches &&
            branches.local.length === 0 && (
              <div className={styles.popoverStatus}>No local branches</div>
            )}
          {!branchesLoading &&
            branches?.local.map((branch) => {
              const isCurrent = branch === branches.current;
              const isSwitching = switchBusy === branch;
              return (
                <button
                  key={branch}
                  type="button"
                  className={styles.branchRow}
                  onClick={() => void handleSwitchBranch(branch)}
                  disabled={switchBusy !== null || isCurrent}
                  title={isCurrent ? "Current branch" : `Switch to ${branch}`}
                >
                  <GitBranch size={ICON_SIZE.xs} aria-hidden="true" />
                  <span className={styles.branchRowName}>{branch}</span>
                  {isCurrent && (
                    <span className={styles.branchCurrentTag}>current</span>
                  )}
                  {isSwitching && (
                    <Loader2
                      size={ICON_SIZE.xs}
                      className={styles.spin}
                      aria-hidden="true"
                    />
                  )}
                </button>
              );
            })}
        </div>
        {branchError && !branchesError && (
          <ErrorBanner variant="text" className={styles.inlineError}>
            {branchError}
          </ErrorBanner>
        )}
        {branchesError && (
          <ErrorBanner variant="text" className={styles.inlineError}>
            {branchesError}
          </ErrorBanner>
        )}
      </AnchoredPopover>
      <Button
        size="xs"
        variant="ghost"
        className={styles.iconButton}
        onClick={() => void handleStash("stash")}
        disabled={toolbarDisabled}
        title={title("Stash changes (git stash)")}
        aria-label="Stash changes"
      >
        {busy === "stash" ? (
          <Loader2
            size={ICON_SIZE.sm}
            className={styles.spin}
            aria-hidden="true"
          />
        ) : (
          <ArrowUp size={ICON_SIZE.sm} aria-hidden="true" />
        )}
      </Button>
      <Button
        size="xs"
        variant="ghost"
        className={styles.iconButton}
        onClick={() => void handleStash("apply")}
        disabled={toolbarDisabled}
        title={title("Apply latest stash (git stash apply)")}
        aria-label="Apply latest stash"
      >
        {busy === "apply" ? (
          <Loader2
            size={ICON_SIZE.sm}
            className={styles.spin}
            aria-hidden="true"
          />
        ) : (
          <ArrowDown size={ICON_SIZE.sm} aria-hidden="true" />
        )}
      </Button>
      <AnchoredPopover
        open={open === "staging"}
        placement="bottom-end"
        className={styles.stagePopover}
        role="dialog"
        aria-label="Stage changes"
        heading="Stage changes"
        anchor={
          <Button
            size="xs"
            variant={open === "staging" ? "active" : "ghost"}
            onClick={() => toggleOpen("staging")}
            disabled={toolbarDisabled}
            title={title("Stage changes")}
            aria-label="Stage changes"
            aria-haspopup="dialog"
            aria-expanded={open === "staging"}
          >
            <ListChecks size={ICON_SIZE.sm} aria-hidden="true" />
            Stage
          </Button>
        }
      >
        <div className={styles.stageBody}>
          <label className={styles.checkboxRow}>
            <input
              ref={setSelectAllRef}
              type="checkbox"
              checked={allStaged}
              disabled={stageBusy || statusLoading || files.length === 0}
              onChange={() => {
                void updateStaged(
                  files.map((file) => file.path),
                  !allStaged,
                );
              }}
            />
            <span>Select all</span>
          </label>
          <div className={styles.fileList}>
            {statusLoading && (
              <div className={styles.popoverStatus}>Loading changes…</div>
            )}
            {!statusLoading && !statusError && files.length === 0 && (
              <div className={styles.popoverStatus}>No modified files</div>
            )}
            {!statusLoading &&
              files.map((file) => (
                <label key={file.path} className={styles.checkboxRow}>
                  <input
                    type="checkbox"
                    checked={file.staged}
                    disabled={stageBusy}
                    onChange={() => {
                      void updateStaged([file.path], !file.staged);
                    }}
                  />
                  <span className={styles.filePath} title={file.path}>
                    {file.path}
                  </span>
                </label>
              ))}
          </div>
          {statusError && (
            <ErrorBanner variant="text" className={styles.inlineError}>
              {statusError}
            </ErrorBanner>
          )}
        </div>
      </AnchoredPopover>
      <AnchoredPopover
        open={open === "commit"}
        placement="bottom-end"
        className={styles.commitPopover}
        anchor={
          <Button
            size="xs"
            variant={open === "commit" ? "active" : "ghost"}
            onClick={() => toggleOpen("commit")}
            disabled={toolbarDisabled}
            title={title("Commit staged changes")}
            aria-label="Commit staged changes"
            aria-haspopup="dialog"
            aria-expanded={open === "commit"}
          >
            {commitBusy ? (
              <Loader2
                size={ICON_SIZE.sm}
                className={styles.spin}
                aria-hidden="true"
              />
            ) : (
              <GitCommit size={ICON_SIZE.sm} aria-hidden="true" />
            )}
            Commit
          </Button>
        }
      >
        <form className={styles.commitForm} onSubmit={handleCommit}>
          <div className={styles.commitSummary}>
            {stagedCount} changed files staged
          </div>
          <Input
            autoFocus
            size="sm"
            value={commitMessage}
            onChange={(event) => setCommitMessage(event.target.value)}
            placeholder="Commit message"
            aria-label="Commit message"
            disabled={commitBusy}
          />
          {commitError && (
            <ErrorBanner variant="text" className={styles.inlineError}>
              {commitError}
            </ErrorBanner>
          )}
          <div className={styles.commitActions}>
            <Button
              type="submit"
              size="xs"
              variant="primary"
              disabled={commitBusy || !commitMessage.trim()}
            >
              {commitBusy ? (
                <Loader2
                  size={ICON_SIZE.xs}
                  className={styles.spin}
                  aria-hidden="true"
                />
              ) : null}
              Commit
            </Button>
          </div>
        </form>
      </AnchoredPopover>
      <Button
        size="xs"
        variant="ghost"
        onClick={handleStartFetch}
        disabled={toolbarDisabled}
        title={title("Fetch from remote (git fetch --prune)")}
        aria-label="Fetch"
        aria-haspopup="dialog"
        aria-expanded={terminalAction === "fetch"}
      >
        {commandStarting && terminalAction === "fetch" ? (
          <Loader2
            size={ICON_SIZE.sm}
            className={styles.spin}
            aria-hidden="true"
          />
        ) : (
          <RefreshCw size={ICON_SIZE.sm} aria-hidden="true" />
        )}
        Fetch
      </Button>
      <Button
        size="xs"
        variant={open === "pull" ? "active" : "ghost"}
        onClick={() => toggleOpen("pull")}
        disabled={toolbarDisabled}
        title={title("Pull changes from remote")}
        aria-label="Pull"
        aria-haspopup="dialog"
        aria-expanded={open === "pull" || terminalAction === "pull"}
      >
        {commandStarting && terminalAction === "pull" ? (
          <Loader2
            size={ICON_SIZE.sm}
            className={styles.spin}
            aria-hidden="true"
          />
        ) : (
          <Download size={ICON_SIZE.sm} aria-hidden="true" />
        )}
        Pull
      </Button>
      <Button
        size="xs"
        variant={terminalAction === "push" ? "active" : "ghost"}
        onClick={handleStartPush}
        disabled={toolbarDisabled}
        title={title("Push (git push)")}
        aria-label="Push"
        aria-haspopup="dialog"
        aria-expanded={terminalAction === "push"}
      >
        {commandStarting && terminalAction === "push" ? (
          <Loader2
            size={ICON_SIZE.sm}
            className={styles.spin}
            aria-hidden="true"
          />
        ) : (
          <Upload size={ICON_SIZE.sm} aria-hidden="true" />
        )}
        Push
      </Button>

      {open === "pull" && (
        <Popover
          placement="bottom-end"
          className={styles.pullPopover}
          role="dialog"
          aria-label="Pull"
        >
          <div className={styles.popoverHeader}>
            <span>Pull</span>
            <button
              type="button"
              className={styles.popoverClose}
              onClick={closePopover}
              aria-label="Close pull"
              title="Close"
            >
              <X size={ICON_SIZE.sm} aria-hidden="true" />
            </button>
          </div>
          <div className={styles.pullContent}>
            <button
              type="button"
              className={styles.actionRow}
              onClick={handleStartPull}
              disabled={!canPullCurrent || commandStarting}
              title={pullCurrentReason}
            >
              <Download size={ICON_SIZE.xs} aria-hidden="true" />
              <span className={styles.actionText}>
                <span className={styles.actionTitle}>Pull current branch</span>
                <span className={styles.actionSubtitle}>
                  {pullCurrentReason}
                </span>
              </span>
            </button>
            <div className={styles.pullSectionLabel}>
              Pull another branch into current
            </div>
            {branchesLoading && (
              <div className={styles.popoverStatus}>Loading branches…</div>
            )}
            {!branchesLoading && branchesError && (
              <ErrorBanner variant="text" className={styles.inlineError}>
                {branchesError}
              </ErrorBanner>
            )}
            {!branchesLoading &&
              !branchesError &&
              branches &&
              branches.remotes.length === 0 && (
                <div className={styles.popoverStatus}>No remote branches</div>
              )}
            {!branchesLoading && branches && branches.remotes.length > 0 && (
              <div className={styles.branchList}>
                {branches.remotes.map((remoteBranch) => {
                  const label = `${remoteBranch.remote}/${remoteBranch.branch}`;
                  return (
                    <button
                      key={label}
                      type="button"
                      className={styles.branchRow}
                      onClick={() =>
                        handleStartPullBranch(
                          remoteBranch.remote,
                          remoteBranch.branch,
                        )
                      }
                      disabled={
                        commandStarting || (branchInfo?.detached ?? false)
                      }
                      title={`git pull ${remoteBranch.remote} ${remoteBranch.branch}`}
                    >
                      <GitBranch size={ICON_SIZE.xs} aria-hidden="true" />
                      <span className={styles.branchRowName}>{label}</span>
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        </Popover>
      )}

      {terminalAction && (
        <Popover
          placement="bottom-end"
          className={styles.pushPopover}
          role="dialog"
          aria-label={terminalTitle}
        >
          <div className={styles.popoverHeader}>
            <span>{terminalTitle}</span>
            <button
              type="button"
              className={styles.popoverClose}
              onClick={closePopover}
              aria-label={`Close ${terminalTitle}`}
              title="Close"
            >
              <X size={ICON_SIZE.sm} aria-hidden="true" />
            </button>
          </div>
          {commandStarting && (
            <div className={styles.pushStatus}>Starting {terminalTitle}…</div>
          )}
          {!commandStarting && commandError && (
            <ErrorBanner variant="text" className={styles.pushError}>
              {commandError}
            </ErrorBanner>
          )}
          {!commandStarting && !commandError && commandSession && (
            <GitCommandTerminal
              session={commandSession}
              onExit={handleCommandExit}
            />
          )}
        </Popover>
      )}

      {error && (
        <div className={styles.errorToast} role="alert">
          <span>{error}</span>
          <button
            type="button"
            className={styles.popoverClose}
            onClick={() => setError(null)}
            aria-label="Dismiss error"
            title="Dismiss"
          >
            <X size={ICON_SIZE.sm} aria-hidden="true" />
          </button>
        </div>
      )}
    </fieldset>
  );
};
