import type { ReactNode } from "react";

type RenoaPart = "model" | "loop" | "context" | "tools" | "skills" | "profile";

const renoaParts: readonly { readonly part: RenoaPart; readonly label: string }[] = [
  { part: "model", label: "Model" },
  { part: "loop", label: "Workflow" },
  { part: "context", label: "Context" },
  { part: "tools", label: "Tools" },
  { part: "skills", label: "Skills" },
  { part: "profile", label: "Profile" },
];

/** A compact part label. The pigment marks the edge and dot; text stays ink for contrast. */
export function TonePill({ part, children, className = "" }: {
  readonly part: RenoaPart; readonly children: ReactNode; readonly className?: string;
}) {
  return <span className={`host-part-pill ${className}`.trim()} data-part={part}>
    <span className="host-part-dot" aria-hidden="true" />
    <span>{children}</span>
  </span>;
}

export function PartPalette() {
  return <ul className="host-part-palette" aria-label="System parts">
    {renoaParts.map(({ part, label }) => <li key={part}><TonePill part={part}>{label}</TonePill></li>)}
  </ul>;
}
