import type React from "react";
import styles from "./AgentPane.module.css";
import {
  type SurveyPhase,
  type SurveyStationKind,
  TopoSurveyCanvas,
  type TopoSurveyStation,
} from "./TopoSurveyCanvas";
import type { SessionViewState } from "./taskModel";

function classifyToolKind(name: string): SurveyStationKind {
  const lower = name.toLowerCase();
  if (lower === "edit" || lower === "write") return "edit";
  if (lower === "shell") return "shell";
  return "read";
}

export interface DerivedSurveyState {
  phase: SurveyPhase;
  stations: TopoSurveyStation[];
  statusHint: string;
}

export function deriveSurveyState(
  session: SessionViewState | null,
): DerivedSurveyState {
  if (!session) {
    return { phase: "idle", stations: [], statusHint: "" };
  }

  // Scope survey stations to the latest turn (everything after the last user prompt).
  let turnStartIdx = 0;
  for (let i = session.timeline.length - 1; i >= 0; i--) {
    if (session.timeline[i].kind === "user") {
      turnStartIdx = i + 1;
      break;
    }
  }

  const stations: TopoSurveyStation[] = [];
  let runningCount = 0;
  let errorCount = 0;
  for (let i = turnStartIdx; i < session.timeline.length; i++) {
    const item = session.timeline[i];
    if (item.kind !== "tool") continue;
    if (item.running) runningCount++;
    if (item.isError) errorCount++;
    stations.push({
      id: item.id,
      kind: classifyToolKind(item.name),
      running: item.running,
      isError: item.isError,
    });
  }

  let phase: SurveyPhase;
  if (session.status === "error") {
    phase = "error";
  } else if (session.status !== "running") {
    phase = "idle";
  } else if (runningCount > 0) {
    phase = "tool";
  } else {
    const last = session.timeline[session.timeline.length - 1];
    if (
      last &&
      last.kind === "assistant" &&
      session.timeline.length > turnStartIdx &&
      last.text.length > 0
    ) {
      phase = "streaming";
    } else {
      phase = "thinking";
    }
  }

  const hintParts: string[] = [];
  if (phase === "tool") {
    hintParts.push(
      runningCount === 1 ? "1 tool running" : `${runningCount} tools running`,
    );
  } else if (phase === "streaming") {
    hintParts.push("Drafting response");
  } else if (phase === "thinking") {
    hintParts.push("Thinking");
  } else if (phase === "error") {
    hintParts.push("Task encountered an error");
  }
  if (stations.length > 0) {
    hintParts.push(
      stations.length === 1
        ? "1 tool call this turn"
        : `${stations.length} tool calls this turn`,
    );
  }
  if (errorCount > 0) {
    hintParts.push(errorCount === 1 ? "1 error" : `${errorCount} errors`);
  }

  return {
    phase,
    stations,
    statusHint: hintParts.join(" · "),
  };
}

export interface TaskDetailHeaderProps {
  seed: string;
  title: string;
  phase?: SurveyPhase;
  stations?: readonly TopoSurveyStation[];
  showTerrain?: boolean;
  muted?: boolean;
  statusHint?: string;
  meta?: React.ReactNode;
}

export const TaskDetailHeader: React.FC<TaskDetailHeaderProps> = ({
  seed,
  title,
  phase = "idle",
  stations = [],
  showTerrain = true,
  muted = false,
  statusHint,
  meta,
}) => {
  return (
    <header
      className={styles.detailHeader}
      data-phase={phase}
      data-muted={muted ? "true" : undefined}
    >
      <TopoSurveyCanvas
        seed={seed}
        phase={phase}
        stations={stations}
        showTerrain={showTerrain}
        muted={muted}
        className={styles.detailHeaderCanvas}
      />
      <div className={styles.detailHeaderScrim} aria-hidden="true" />
      <div className={styles.detailHeading}>
        <div className={styles.detailTitleRow}>
          <div className={styles.detailTitle} title={title}>
            {title}
          </div>
          {phase === "error" && (
            <div
              className={`${styles.surveyCartouche} ${styles.surveyCartoucheError}`}
              role="status"
              title={statusHint || "Task error"}
            >
              <span className={styles.surveyCartoucheLabel}>Error</span>
            </div>
          )}
        </div>
        <div className={styles.detailMeta}>{meta ?? <span>&nbsp;</span>}</div>
      </div>
    </header>
  );
};
