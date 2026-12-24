import type React from "react";
import { useEffect, useMemo, useState } from "react";
import styles from "./AgentPane.module.css";
import {
  type SurveyPhase,
  type SurveyStationKind,
  TopoSurveyCanvas,
  type TopoSurveyStation,
} from "./TopoSurveyCanvas";
import type { SessionViewState } from "./taskModel";

const SURVEY_VERBS: readonly string[] = [
  "Surveying",
  "Triangulating",
  "Charting",
  "Wayfinding",
  "Contouring",
  "Sighting",
  "Mapping",
  "Traversing",
  "Sounding",
  "Levelling",
  "Plotting",
  "Orienting",
  "Bearing",
];

const VERB_ROTATE_MS = 6800;
const VERB_FADE_MS = 450;

function hashSeed(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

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
  muted?: boolean;
  statusHint?: string;
  meta?: React.ReactNode;
}

export const TaskDetailHeader: React.FC<TaskDetailHeaderProps> = ({
  seed,
  title,
  phase = "idle",
  stations = [],
  muted = false,
  statusHint,
  meta,
}) => {
  const isActive =
    phase === "thinking" || phase === "tool" || phase === "streaming";

  // Rotate starting verb deterministically per task seed.
  const orderedVerbs = useMemo(() => {
    const start = hashSeed(seed.trim() || "topo-default") % SURVEY_VERBS.length;
    return [...SURVEY_VERBS.slice(start), ...SURVEY_VERBS.slice(0, start)];
  }, [seed]);

  const [verbState, setVerbState] = useState<{ seed: string; idx: number }>({
    seed,
    idx: 0,
  });
  const [verbFading, setVerbFading] = useState(false);

  const verbIdx = verbState.seed === seed ? verbState.idx : 0;

  useEffect(() => {
    if (!isActive || phase === "streaming") {
      setVerbFading(false);
      return;
    }
    let fadeTimeoutId = 0;
    const intervalId = window.setInterval(() => {
      setVerbFading(true);
      fadeTimeoutId = window.setTimeout(() => {
        setVerbState((prev) => ({
          seed,
          idx: ((prev.seed === seed ? prev.idx : 0) + 1) % orderedVerbs.length,
        }));
        setVerbFading(false);
      }, VERB_FADE_MS);
    }, VERB_ROTATE_MS);

    return () => {
      window.clearInterval(intervalId);
      window.clearTimeout(fadeTimeoutId);
    };
  }, [isActive, phase, seed, orderedVerbs]);

  const statusLabel =
    phase === "streaming"
      ? "Drafting"
      : (orderedVerbs[verbIdx] ?? SURVEY_VERBS[0]);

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
        muted={muted}
        className={styles.detailHeaderCanvas}
      />
      <div className={styles.detailHeaderScrim} aria-hidden="true" />
      <div className={styles.detailHeading}>
        <div className={styles.detailTitleRow}>
          <div className={styles.detailTitle} title={title}>
            {title}
          </div>
          {isActive && (
            <div
              className={styles.surveyCartouche}
              role="status"
              aria-live="polite"
              title={statusHint || `${statusLabel}…`}
            >
              <span
                className={
                  verbFading
                    ? `${styles.surveyCartoucheLabel} ${styles.surveyCartoucheLabelFading}`
                    : styles.surveyCartoucheLabel
                }
              >
                {statusLabel}…
              </span>
            </div>
          )}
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
