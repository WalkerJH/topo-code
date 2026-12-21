import type React from "react";
import styles from "./Form.module.css";

export interface FieldProps extends React.HTMLAttributes<HTMLDivElement> {
  label?: React.ReactNode;
  htmlFor?: string;
  children: React.ReactNode;
}

export const Field: React.FC<FieldProps> = ({
  label,
  htmlFor,
  className,
  children,
  ...rest
}) => {
  const classes = [styles.field, className].filter(Boolean).join(" ");

  return (
    <div className={classes} {...rest}>
      {label &&
        (htmlFor ? (
          <label className={styles.label} htmlFor={htmlFor}>
            {label}
          </label>
        ) : (
          <span className={styles.label}>{label}</span>
        ))}
      {children}
    </div>
  );
};
