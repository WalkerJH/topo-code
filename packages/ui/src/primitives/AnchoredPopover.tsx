import type React from "react";
import styles from "./AnchoredPopover.module.css";
import { Popover, type PopoverProps } from "./Popover";

export interface AnchoredPopoverProps extends Omit<PopoverProps, "children"> {
  anchor: React.ReactNode;
  heading?: React.ReactNode;
  open?: boolean;
  anchorClassName?: string;
  children?: React.ReactNode;
}

export const AnchoredPopover: React.FC<AnchoredPopoverProps> = ({
  anchor,
  heading,
  open = true,
  anchorClassName,
  className,
  children,
  ...rest
}) => {
  const anchorClasses = [styles.anchor, anchorClassName]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={anchorClasses}>
      {anchor}
      {open && (
        <Popover className={className} {...rest}>
          {heading != null && <div className={styles.heading}>{heading}</div>}
          {children}
        </Popover>
      )}
    </div>
  );
};
