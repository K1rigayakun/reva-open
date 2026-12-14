/**
 * Layout numbers in logical (CSS) px. Tokens come from `design/design-tokens.v1.json`;
 * everything tagged [ASUMSI] is a working baseline that still needs host calibration.
 */
export const LAYOUT = {
  /** Distance from the work-area edge to any surface. [ASUMSI] same 8 px the F-01 POC used. */
  safeMargin: 8,
  /** Minimum separation between any two surfaces: `spacing.grid-gap` reused. [ASUMSI] */
  gap: 10,
  /** Row band of the island and of compact satellites: `size.main-compact-height`. */
  rowHeight: 48,
  /** The open Calendar Dock gives up height to alerts, but not below this. [ASUMSI] */
  calendarMinHeight: 120,
  /** Rows a satellite may use: the island row plus rows below the island. [ASUMSI] */
  pillRows: 3,
  /** docs/07: up to six satellites are visible, the rest condenses into More. */
  maxVisiblePills: 6,
  /** The More chip that stands in for condensed items. [ASUMSI] */
  more: { width: 48, height: 36 },
  /** Transparent room below the lowest surface so the liquid filter is not clipped. [ASUMSI] */
  bleed: 32,
  /** Arc menu: item circles on a quarter circle right of the island, focus first. [ASUMSI] */
  arc: { radius: 132, item: 36, stepDeg: 30, labelMin: 48, labelMax: 120, labelHeight: 20, labelGap: 6 },
} as const;
