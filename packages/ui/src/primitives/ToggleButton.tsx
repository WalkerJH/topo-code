import type React from "react";
import styles from "./ToggleButton.module.css";

export type ToggleButtonTone = "neutral" | "task";
export type ToggleButtonSize = "md" | "xs";

export interface ToggleButtonProps
  extends Omit<React.ComponentPropsWithoutRef<"button">, "type" | "onChange"> {
  pressed: boolean;
  onPressedChange?: (pressed: boolean) => void;
  tone?: ToggleButtonTone;
  size?: ToggleButtonSize;
  type?: React.ComponentPropsWithoutRef<"button">["type"];
}

const toneClass: Record<ToggleButtonTone, string | undefined> = {
  neutral: undefined,
  task: styles.task,
};

const sizeClass: Record<ToggleButtonSize, string | undefined> = {
  md: undefined,
  xs: styles.xs,
};

export const ToggleButton: React.FC<ToggleButtonProps> = ({
  pressed,
  onPressedChange,
  tone = "neutral",
  size = "md",
  type = "button",
  className,
  onClick,
  ...rest
}) => {
  const classes = [styles.toggle, toneClass[tone], sizeClass[size], className]
    .filter(Boolean)
    .join(" ");

  const handleClick = (event: React.MouseEvent<HTMLButtonElement>) => {
    onClick?.(event);
    if (!event.defaultPrevented) {
      onPressedChange?.(!pressed);
    }
  };

  return (
    <button
      type={type}
      aria-pressed={pressed}
      className={classes}
      onClick={handleClick}
      {...rest}
    />
  );
};
