import type React from "react";
import { Chevron } from "./Chevron";
import styles from "./Tree.module.css";

function cx(...classes: (string | false | null | undefined)[]): string {
  return classes.filter(Boolean).join(" ");
}

export interface TreeListProps
  extends Omit<React.ComponentPropsWithoutRef<"ul">, "children"> {
  children?: React.ReactNode;
}

export const TreeList: React.FC<TreeListProps> = ({ className, ...props }) => (
  <ul className={cx(styles.list, className)} {...props} />
);

export interface TreeBranchProps
  extends Omit<React.ComponentPropsWithoutRef<"ul">, "children"> {
  active?: boolean;
  children?: React.ReactNode;
}

export const TreeBranch: React.FC<TreeBranchProps> = ({
  active = false,
  className,
  ...props
}) => (
  <ul
    className={cx(styles.branch, active && styles.branchActive, className)}
    {...props}
  />
);

export interface TreeItemProps
  extends Omit<React.ComponentPropsWithoutRef<"li">, "children"> {
  depth?: number;
  children?: React.ReactNode;
}

export const TreeItem: React.FC<TreeItemProps> = ({
  depth = 0,
  className,
  style,
  ...props
}) => {
  const itemStyle =
    depth > 0
      ? ({ ...style, "--tree-depth": depth } as React.CSSProperties)
      : style;

  return (
    <li className={cx(styles.item, className)} style={itemStyle} {...props} />
  );
};

export interface TreeSectionProps
  extends Omit<React.ComponentPropsWithoutRef<"section">, "children"> {
  children?: React.ReactNode;
}

export const TreeSection: React.FC<TreeSectionProps> = ({
  className,
  ...props
}) => <section className={cx(styles.section, className)} {...props} />;

export type TreeHeaderVariant = "section" | "item";

export interface TreeHeaderProps {
  label: React.ReactNode;
  open: boolean;
  onToggle: () => void;
  onSelect?: () => void;
  selected?: boolean;
  containsSelected?: boolean;
  variant?: TreeHeaderVariant;
  toggleLabel?: string;
  selectTitle?: string;
  className?: string;
}

export const TreeHeader: React.FC<TreeHeaderProps> = ({
  label,
  open,
  onToggle,
  onSelect,
  selected = false,
  containsSelected = false,
  variant = "section",
  toggleLabel,
  selectTitle,
  className,
}) => {
  const headerLabel = <span className={styles.headerLabel}>{label}</span>;
  const itemClass = variant === "item" ? styles.headerItem : undefined;

  if (onSelect) {
    return (
      <div
        className={cx(
          styles.headerRow,
          itemClass,
          selected && styles.headerRowSelected,
          className,
        )}
      >
        <button
          type="button"
          className={styles.headerChevron}
          onClick={onToggle}
          aria-label={toggleLabel}
          aria-expanded={open}
        >
          <Chevron open={open} />
        </button>
        <button
          type="button"
          className={cx(
            styles.headerSelect,
            containsSelected && styles.headerContainsSelected,
          )}
          onClick={onSelect}
          title={selectTitle}
        >
          {headerLabel}
        </button>
      </div>
    );
  }

  return (
    <button
      type="button"
      className={cx(
        styles.headerButton,
        itemClass,
        selected && styles.headerButtonSelected,
        containsSelected && styles.headerContainsSelected,
        className,
      )}
      onClick={onToggle}
      aria-label={toggleLabel}
      aria-expanded={open}
    >
      <Chevron open={open} />
      {headerLabel}
    </button>
  );
};

export interface TreeRowProps
  extends Omit<React.ComponentPropsWithoutRef<"button">, "type" | "children"> {
  leading?: React.ReactNode;
  icon?: React.ReactNode;
  label: React.ReactNode;
  secondary?: React.ReactNode;
  trailing?: React.ReactNode;
  selected?: boolean;
  containsSelected?: boolean;
}

export const TreeRow: React.FC<TreeRowProps> = ({
  leading,
  icon,
  label,
  secondary,
  trailing,
  selected = false,
  containsSelected = false,
  className,
  ...props
}) => (
  <button
    type="button"
    className={cx(
      styles.row,
      selected && styles.rowSelected,
      containsSelected && styles.rowContainsSelected,
      className,
    )}
    {...props}
  >
    <span className={styles.content}>
      <span className={styles.main}>
        {leading && <span className={styles.leading}>{leading}</span>}
        {icon && <span className={styles.icon}>{icon}</span>}
        <span className={styles.label}>{label}</span>
        {trailing && <span className={styles.trailing}>{trailing}</span>}
      </span>
      {secondary && <span className={styles.secondary}>{secondary}</span>}
    </span>
  </button>
);

export type TreeStatusTone = "muted" | "error";

export interface TreeStatusProps
  extends Omit<React.ComponentPropsWithoutRef<"div">, "children"> {
  tone?: TreeStatusTone;
  children?: React.ReactNode;
}

export const TreeStatus: React.FC<TreeStatusProps> = ({
  tone = "muted",
  className,
  ...props
}) => (
  <div
    className={cx(
      styles.status,
      tone === "error" && styles.statusError,
      className,
    )}
    {...props}
  />
);
