import React from "react";

interface UsageBarProps {
  value: number;
  label: string;
}

export function UsageBar({ value, label }: UsageBarProps): React.ReactElement {
  const clamped = Math.min(100, Math.max(0, Math.trunc(value)));

  const level: "normal" | "warning" | "danger" =
    clamped >= 90 ? "danger" : clamped >= 70 ? "warning" : "normal";

  const colorClass =
    level === "danger"
      ? "bg-red-500"
      : level === "warning"
        ? "bg-amber-500"
        : "bg-sky-500";

  return (
    <div
      role="progressbar"
      aria-valuenow={clamped}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-label={label}
      data-testid="usage-bar"
      className="h-1.5 w-full overflow-hidden rounded-full bg-white/20"
    >
      <div
        data-level={level}
        className={`h-full ${colorClass}`}
        style={{ width: `${clamped}%` }}
      />
    </div>
  );
}
