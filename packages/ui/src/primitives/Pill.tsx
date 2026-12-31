import type React from "react";
import styles from "./Pill.module.css";

export type PillTone = "neutral" | "accent" | "green" | "amber" | "red";

export interface PillProps extends React.ComponentPropsWithoutRef<"span"> {
  tone?: PillTone;
  bordered?: boolean;
}

const toneClass: Record<PillTone, string | undefined> = {
  neutral: undefined,
  accent: styles.accent,
  green: styles.green,
  amber: styles.amber,
  red: styles.red,
};

export const Pill: React.FC<PillProps> = ({
  tone = "neutral",
  bordered = false,
  className,
  ...rest
}) => {
  const classes = [
    styles.pill,
    toneClass[tone],
    bordered ? styles.bordered : undefined,
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return <span className={classes} {...rest} />;
};
