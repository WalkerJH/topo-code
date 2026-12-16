import React from "react";
import styles from "./Pill.module.css";

export type PillTone =
  | "neutral"
  | "accent"
  | "green"
  | "red"
  | "amber"
  | "purple";

export interface PillProps
  extends React.ComponentPropsWithoutRef<"span"> {
  tone?: PillTone;
  bordered?: boolean;
}

const toneClass: Record<PillTone, string | undefined> = {
  neutral: undefined,
  accent: styles.accent,
  green: styles.green,
  red: styles.red,
  amber: styles.amber,
  purple: styles.purple,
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
