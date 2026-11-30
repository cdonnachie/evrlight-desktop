import type { Progress, StepStatus } from "../lib/labels";
import { CheckIcon } from "./icons";
import { Badge } from "./ui";

const STATUS_TEXT: Record<StepStatus, string> = {
  done: "Done",
  current: "Now",
  upcoming: "Not yet",
  stopped: "Stopped here",
  not_reached: "Not reached",
};

/**
 * Where a purchase or sale stands. Each step carries its status as text
 * ("Done", "Now", "Not reached"), so nothing depends on colour. `hideEnding`
 * is for screens that show the off-path status themselves.
 */
export function Stepper({ progress, label, hideEnding }: { progress: Progress; label: string; hideEnding?: boolean }) {
  return (
    <div className="stack-sm">
      <ol className="stepper" aria-label={label}>
        {progress.steps.map((step, i) => (
          <li
            key={step.label}
            className={`step step-${step.status}`}
            aria-current={step.status === "current" ? "step" : undefined}
          >
            <span className="step-marker" aria-hidden="true">
              {step.status === "done" ? <CheckIcon /> : i + 1}
            </span>
            <span>
              <span className="step-label">{step.label}</span>
              {step.detail ? <span className="step-detail">{step.detail}</span> : null}
              <span className={`step-status${step.status === "upcoming" ? " sr-only" : ""}`}>
                {STATUS_TEXT[step.status]}
              </span>
            </span>
          </li>
        ))}
      </ol>
      {progress.ending && !hideEnding ? (
        <p className="ending">
          <span>This did not follow the usual steps. Current status:</span>
          <Badge tone={progress.ending.tone}>{progress.ending.label}</Badge>
        </p>
      ) : null}
    </div>
  );
}
