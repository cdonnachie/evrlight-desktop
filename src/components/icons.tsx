// Inline icons. Decorative only: every icon sits next to a text label.

import type { ReactNode } from "react";

function Icon({ children, size = 16 }: { children: ReactNode; size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {children}
    </svg>
  );
}

export const DashboardIcon = () => (
  <Icon>
    <rect x="2" y="2" width="5" height="6" rx="1" />
    <rect x="9" y="2" width="5" height="3.5" rx="1" />
    <rect x="2" y="10.5" width="5" height="3.5" rx="1" />
    <rect x="9" y="8" width="5" height="6" rx="1" />
  </Icon>
);

export const BuyIcon = () => (
  <Icon>
    <path d="M8 2v7.5M5 6.8l3 3 3-3" />
    <path d="M2.5 10v2.5a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1V10" />
  </Icon>
);

export const SellIcon = () => (
  <Icon>
    <path d="M8 9.8V2.3M5 5l3-3 3 3" />
    <path d="M2.5 10v2.5a1 1 0 0 0 1 1h9a1 1 0 0 0 1-1V10" />
  </Icon>
);

export const ActivityIcon = () => (
  <Icon>
    <path d="M5.5 4h8M5.5 8h8M5.5 12h8" />
    <path d="M2.5 4h.01M2.5 8h.01M2.5 12h.01" />
  </Icon>
);

export const SettingsIcon = () => (
  <Icon>
    <path d="M2 4.5h6M11.5 4.5H14M2 11.5h2.5M8 11.5h6" />
    <circle cx="9.75" cy="4.5" r="1.75" />
    <circle cx="6.25" cy="11.5" r="1.75" />
  </Icon>
);

export const CheckIcon = () => (
  <Icon size={14}>
    <path d="M3 8.5l3.2 3.2L13 4.8" strokeWidth="2" />
  </Icon>
);

export const BackIcon = () => (
  <Icon size={14}>
    <path d="M9.5 3.5L5 8l4.5 4.5" />
  </Icon>
);

export const ArrowIcon = () => (
  <Icon size={14}>
    <path d="M3 8h10M9.5 4.5L13 8l-3.500 3.5" />
  </Icon>
);
