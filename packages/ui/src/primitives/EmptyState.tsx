import type React from "react";
import styles from "./EmptyState.module.css";

export interface EmptyStateProps extends React.ComponentPropsWithoutRef<"div"> {
  as?: "div" | "main";
  fill?: boolean;
  compact?: boolean;
}

export const EmptyState: React.FC<EmptyStateProps> = ({
  as: Tag = "div",
  fill = true,
  compact = false,
  className,
  children,
  ...rest
}) => {
  const classes = [
    styles.empty,
    fill && !compact ? styles.fill : undefined,
    compact ? styles.compact : undefined,
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <Tag className={classes} {...rest}>
      <div>{children}</div>
    </Tag>
  );
};
