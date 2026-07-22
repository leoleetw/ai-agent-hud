import React from "react";

interface UsageBarProps {
  value: number;
  label: string;
  level?: "normal" | "warning" | "danger";
}

export function UsageBar({ value, label, level: explicitLevel }: UsageBarProps): React.ReactElement {
  const clamped = Math.min(100, Math.max(0, Math.trunc(value)));

  const inferredLevel: "normal" | "warning" | "danger" =
    clamped >= 90 ? "danger" : clamped >= 70 ? "warning" : "normal";
  const level = explicitLevel ?? inferredLevel;

  return (
    <div
      role="progressbar"
      aria-valuenow={clamped}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-label={label}
      data-testid="usage-bar"
      className="usage-track h-2 w-full overflow-hidden rounded-full"
    >
      <div
        data-level={level}
        className="usage-fill h-full"
        style={{ width: `${clamped}%` }}
      />
    </div>
  );
}
