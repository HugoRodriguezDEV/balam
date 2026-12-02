import type { ReactNode } from 'react'

const icon = (children: ReactNode) => () => (
  <svg
    className="icon"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.5"
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    {children}
  </svg>
)

export const PlayIcon = icon(<path d="M4.5 3v10l8-5z" fill="currentColor" />)
export const TableIcon = icon(<path d="M2.5 3.5h11v9h-11zM2.5 6.5h11M6.5 6.5v6" />)
export const RefreshIcon = icon(<path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.5v3h-3" />)
export const UnplugIcon = icon(<path d="M8 2v5M4.6 4.2a5 5 0 1 0 6.8 0" />)

export const Mark = () => (
  <svg className="mark" viewBox="96 96 320 320" aria-hidden="true">
    <path fill="var(--accent)" d="M112 112l90 34h108l90-34-14 118c0 98-58 170-130 170s-130-72-130-170z" />
    <g fill="var(--bg)">
      <path d="M176 232l58 22-14 26c-24 0-40-20-44-48zM336 232l-58 22 14 26c24 0 40-20 44-48zM228 312h56l-28 30z" />
      <circle cx="256" cy="180" r="13" />
      <circle cx="216" cy="192" r="9" />
      <circle cx="296" cy="192" r="9" />
    </g>
  </svg>
)
