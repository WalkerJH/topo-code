import { ArrowLeft, ArrowRight } from "lucide-react";
import type React from "react";
import { Button } from "../../primitives/Button";
import { ICON_SIZE } from "../../tokens";
import styles from "./TrailBar.module.css";
import type { TrailState } from "./trail";

export interface TrailBarProps {
  trail: TrailState;
  onBack: () => void;
  onForward: () => void;
}

export const TrailBar: React.FC<TrailBarProps> = ({
  trail,
  onBack,
  onForward,
}) => {
  const canBack = trail.index > 0;
  const canForward = trail.index >= 0 && trail.index < trail.entries.length - 1;

  if (trail.entries.length === 0) {
    return null;
  }

  return (
    <nav className={styles.trail} aria-label="Navigation trail">
      <div className={styles.navControls}>
        <Button
          variant="ghost"
          disabled={!canBack}
          onClick={onBack}
          title="Back (Alt+←)"
          aria-label="Go back in navigation trail"
        >
          <ArrowLeft size={ICON_SIZE.xs} aria-hidden="true" />
        </Button>
        <Button
          variant="ghost"
          disabled={!canForward}
          onClick={onForward}
          title="Forward (Alt+→)"
          aria-label="Go forward in navigation trail"
        >
          <ArrowRight size={ICON_SIZE.xs} aria-hidden="true" />
        </Button>
      </div>
    </nav>
  );
};
