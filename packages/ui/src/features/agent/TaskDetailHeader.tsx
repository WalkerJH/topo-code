import type React from "react";
import styles from "./AgentPane.module.css";

export type TaskHeaderPhase = "idle" | "error";

export interface TaskDetailHeaderProps {
  title: string;
  phase?: TaskHeaderPhase;
  meta?: React.ReactNode;
}

export const TaskDetailHeader: React.FC<TaskDetailHeaderProps> = ({
  title,
  phase = "idle",
  meta,
}) => {
  return (
    <header className={styles.detailHeader} data-phase={phase}>
      <div className={styles.detailHeading}>
        <div className={styles.detailTitleRow}>
          <div className={styles.detailTitle} title={title}>
            {title}
          </div>
          {phase === "error" && (
            <div
              className={`${styles.surveyCartouche} ${styles.surveyCartoucheError}`}
              role="status"
              title="Task error"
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
