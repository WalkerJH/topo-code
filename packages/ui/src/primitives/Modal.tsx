import type React from "react";
import { useEffect } from "react";
import styles from "./Modal.module.css";

export type ModalSize = "sm" | "lg" | "full";

export interface ModalProps
  extends Omit<React.ComponentPropsWithoutRef<"div">, "children"> {
  children: React.ReactNode;
  header?: React.ReactNode;
  actions?: React.ReactNode;
  onClose?: () => void;
  size?: ModalSize;
  bodyClassName?: string;
}

export const Modal: React.FC<ModalProps> = ({
  children,
  header,
  actions,
  onClose,
  size = "sm",
  bodyClassName,
  onMouseDown,
  ...rest
}) => {
  useEffect(() => {
    if (!onClose) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onClose]);

  const panelClasses = [
    styles.panel,
    size === "lg" ? styles.lg : size === "full" ? styles.full : undefined,
  ]
    .filter(Boolean)
    .join(" ");
  const bodyClasses = [styles.body, bodyClassName].filter(Boolean).join(" ");

  return (
    <div
      className={styles.backdrop}
      role="dialog"
      aria-modal="true"
      {...rest}
      onMouseDown={(e) => {
        onMouseDown?.(e);
        if (onClose && e.target === e.currentTarget) onClose();
      }}
    >
      <div className={panelClasses}>
        {header && <div className={styles.header}>{header}</div>}
        <div className={bodyClasses}>{children}</div>
        {actions && <div className={styles.actions}>{actions}</div>}
      </div>
    </div>
  );
};
