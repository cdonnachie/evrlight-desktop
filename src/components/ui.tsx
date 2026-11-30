// Small presentational building blocks shared by every screen.
// Text from the backend is always rendered as text (React escapes it).

import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { HistoryEntry } from "../api/types";
import { formatDateTime, formatRelative, truncateMiddle } from "../lib/format";
import type { Tone } from "../lib/labels";
import { PAGE_NAME } from "../state/route";
import { useApp } from "../state/services";
import { BackIcon } from "./icons";

export function Badge({ tone = "neutral", children }: { tone?: Tone; children: ReactNode }) {
  return <span className={`badge badge-${tone}`}>{children}</span>;
}

interface CalloutProps {
  tone?: "info" | "ok" | "warn" | "danger";
  title?: string;
  children?: ReactNode;
  action?: ReactNode;
  /** Announce to assistive technology when it appears. */
  announce?: boolean;
}

export function Callout({ tone = "info", title, children, action, announce }: CalloutProps) {
  return (
    <div className={`callout callout-${tone}`} role={announce ? (tone === "danger" ? "alert" : "status") : undefined}>
      <div className="callout-body">
        {title ? <p className="callout-title">{title}</p> : null}
        {children}
      </div>
      {action ? <div className="callout-action">{action}</div> : null}
    </div>
  );
}

interface PanelProps {
  title?: string;
  actions?: ReactNode;
  children: ReactNode;
  flush?: boolean;
  id?: string;
  /** Heading level for the title. */
  level?: 2 | 3;
}

export function Panel({ title, actions, children, flush, id, level = 2 }: PanelProps) {
  const Heading = level === 2 ? "h2" : "h3";
  return (
    <section className={`panel${flush ? " panel-flush" : ""}`} id={id}>
      {title ? (
        <div className="panel-head">
          <Heading>{title}</Heading>
          {actions}
        </div>
      ) : null}
      <div className="panel-body">{children}</div>
    </section>
  );
}

interface FieldProps {
  label: string;
  hint?: ReactNode;
  error?: string | null;
  ok?: string | null;
  className?: string;
  /** Receives the id to put on the control and the id of its description. */
  children: (ids: { id: string; describedBy: string | undefined; invalid: boolean }) => ReactNode;
}

export function Field({ label, hint, error, ok, className, children }: FieldProps) {
  const id = useId();
  const hintId = `${id}-hint`;
  const msgId = `${id}-msg`;
  const describedBy = [hint ? hintId : null, error || ok ? msgId : null].filter(Boolean).join(" ") || undefined;
  return (
    <div className={`field${className ? ` ${className}` : ""}`}>
      <label htmlFor={id}>{label}</label>
      {children({ id, describedBy, invalid: Boolean(error) })}
      {error ? (
        <span className="field-error" id={msgId} role="alert">
          {error}
        </span>
      ) : ok ? (
        <span className="field-ok" id={msgId}>
          {ok}
        </span>
      ) : null}
      {hint ? (
        <span className="hint" id={hintId}>
          {hint}
        </span>
      ) : null}
    </div>
  );
}

export function Check({
  checked,
  onChange,
  disabled,
  children,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  children: ReactNode;
}) {
  return (
    <label className="check" aria-disabled={disabled || undefined}>
      <input type="checkbox" checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
      <span>{children}</span>
    </label>
  );
}

export function Facts({ children }: { children: ReactNode }) {
  return <dl className="facts">{children}</dl>;
}

export function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div>
      <dt>{label}</dt>
      <dd>{children}</dd>
    </div>
  );
}

/** Copies on click. The value never leaves the app unless the user presses the button. */
export function CopyButton({ value, label = "Copy", what }: { value: string; label?: string; what?: string }) {
  const [state, setState] = useState<"idle" | "copied" | "failed">("idle");
  const timer = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    },
    [],
  );

  function copy() {
    const done = (next: "copied" | "failed") => {
      setState(next);
      if (timer.current !== null) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => setState("idle"), 1800);
    };
    try {
      navigator.clipboard.writeText(value).then(
        () => done("copied"),
        () => done("failed"),
      );
    } catch {
      done("failed");
    }
  }

  return (
    <button type="button" className="btn btn-small" onClick={copy} aria-label={what ? `${label} ${what}` : undefined}>
      <span aria-live="polite">{state === "copied" ? "Copied" : state === "failed" ? "Could not copy" : label}</span>
    </button>
  );
}

interface CopyableProps {
  value: string;
  /** What this is, for the button's accessible name ("contract address"). */
  what?: string;
  head?: number;
  tail?: number;
  /** Show the whole value instead of truncating the middle. */
  full?: boolean;
}

/** Monospaced, selectable, truncated in the middle for display, copied in full. */
export function Copyable({ value, what, head = 10, tail = 8, full }: CopyableProps) {
  return (
    <span className={`copyable${full ? " copyable-full" : ""}`}>
      <code className="mono" title={value}>
        {full ? value : truncateMiddle(value, head, tail)}
      </code>
      <CopyButton value={value} what={what} />
    </span>
  );
}

export function CodeBlock({ code, what }: { code: string; what?: string }) {
  return (
    <div className="codeblock">
      <code>{code}</code>
      <CopyButton value={code} what={what} />
    </div>
  );
}

/** Local date-time plus how long ago. */
export function When({ at, now }: { at: number | null | undefined; now: number }) {
  if (at === null || at === undefined) return <span className="muted">—</span>;
  return (
    <time dateTime={new Date(at * 1000).toISOString()} className="num">
      {formatDateTime(at)} <span className="muted">({formatRelative(at, now)})</span>
    </time>
  );
}

export function Loading({ what }: { what?: string }) {
  return (
    <p className="empty muted" role="status">
      Loading{what ? ` ${what}` : ""}…
    </p>
  );
}

export function ErrorNote({ error, onRetry, prefix }: { error: string; onRetry?: () => void; prefix?: string }) {
  return (
    <Callout
      tone="danger"
      title={prefix ?? "This could not be loaded"}
      announce
      action={
        onRetry ? (
          <button type="button" className="btn" onClick={onRetry}>
            Try again
          </button>
        ) : undefined
      }
    >
      <p>{error}</p>
    </Callout>
  );
}

interface PageHeaderProps {
  title: string;
  lead?: ReactNode;
  children?: ReactNode;
}

/** Page title. Takes focus when the screen opens so keyboard and screen-reader users land on it. */
export function PageHeader({ title, lead, children }: PageHeaderProps) {
  const { previous, back } = useApp();
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    heading.current?.focus({ preventScroll: true });
  }, []);
  return (
    <>
      {previous ? (
        <button type="button" className="backlink" onClick={back}>
          <BackIcon />
          Back to {PAGE_NAME[previous.page]}
        </button>
      ) : null}
      <header className="page-head">
        <div>
          <h1 ref={heading} tabIndex={-1}>
            {title}
          </h1>
          {lead ? <p className="lead">{lead}</p> : null}
        </div>
        {children ? <div className="page-actions">{children}</div> : null}
      </header>
    </>
  );
}

export function Timeline({ entries }: { entries: HistoryEntry[] }) {
  if (entries.length === 0) return <p className="muted">Nothing recorded yet.</p>;
  return (
    <ol className="timeline">
      {entries.map((entry, i) => (
        <li key={`${entry.at}-${i}`}>
          <time dateTime={new Date(entry.at * 1000).toISOString()}>{formatDateTime(entry.at)}</time>
          <span>{entry.message}</span>
        </li>
      ))}
    </ol>
  );
}

interface ConfirmButtonProps {
  label: string;
  confirmLabel: string;
  cancelLabel?: string;
  /** Shown next to the confirm buttons. */
  question?: string;
  onConfirm: () => void;
  busy?: boolean;
  danger?: boolean;
  small?: boolean;
  disabled?: boolean;
}

/** A button that asks once more, in place, before doing something that matters. */
export function ConfirmButton({
  label,
  confirmLabel,
  cancelLabel = "Cancel",
  question,
  onConfirm,
  busy,
  danger,
  small,
  disabled,
}: ConfirmButtonProps) {
  const [asking, setAsking] = useState(false);
  const size = small ? " btn-small" : "";
  if (!asking) {
    return (
      <button type="button" className={`btn${size}`} disabled={disabled || busy} onClick={() => setAsking(true)}>
        {busy ? "Working…" : label}
      </button>
    );
  }
  return (
    <span className="btn-row" role="group" aria-label={question ?? label}>
      {question ? <span className="small">{question}</span> : null}
      <button
        type="button"
        className={`btn${size}${danger ? " btn-danger" : " btn-primary"}`}
        autoFocus
        onClick={() => {
          setAsking(false);
          onConfirm();
        }}
      >
        {confirmLabel}
      </button>
      <button type="button" className={`btn${size}`} onClick={() => setAsking(false)}>
        {cancelLabel}
      </button>
    </span>
  );
}

/** State badge, plus "Action required" when the record has a message for the user. */
export function StateBadges({ label, tone, attention }: { label: string; tone: Tone; attention: string | null }) {
  const alreadySaysIt = label === "Action required";
  return (
    <span className="badges">
      <Badge tone={tone}>{label}</Badge>
      {attention !== null && !alreadySaysIt ? <Badge tone="danger">Action required</Badge> : null}
    </span>
  );
}

interface SegmentedProps<T extends string> {
  label: string;
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
}

export function Segmented<T extends string>({ label, value, options, onChange }: SegmentedProps<T>) {
  return (
    <div className="field">
      <span className="field-label">{label}</span>
      <div className="segmented" role="group" aria-label={label}>
        {options.map((o) => (
          <button key={o.value} type="button" aria-pressed={o.value === value} onClick={() => onChange(o.value)}>
            {o.label}
          </button>
        ))}
      </div>
    </div>
  );
}
