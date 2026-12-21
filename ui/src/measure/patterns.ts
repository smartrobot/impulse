// Measurement point patterns modeled after Audyssey MultEQ (Single Point, 3, 6, 8 positions).

export type PatternId = "single" | "multi3" | "multi6" | "multi8";

export interface PatternPoint {
  index: number; // 0-based
  label: string;
  shortLabel: string;
  /** SVG coordinates inside the 640x430 room viewBox */
  x: number;
  y: number;
  /** Clear physical placement/movement instruction */
  instruction: string;
  offsetNote: string;
}

export interface MeasurementPattern {
  id: PatternId;
  name: string;
  count: number;
  tagline: string;
  points: PatternPoint[];
}

const ALL_POINTS: PatternPoint[] = [
  {
    index: 0,
    label: "Main Listening Position",
    shortLabel: "MLP",
    x: 320,
    y: 274,
    instruction: "Place the mic at the center of the main seat, at ear height, pointing straight up (90°).",
    offsetNote: "Center · ear height · 90° up",
  },
  {
    index: 1,
    label: "Right Seat",
    shortLabel: "Right",
    x: 410,
    y: 274,
    instruction: "Move the mic 45–60 cm to the right of Position 1, keeping the same ear height.",
    offsetNote: "+50 cm right of MLP",
  },
  {
    index: 2,
    label: "Left Seat",
    shortLabel: "Left",
    x: 230,
    y: 274,
    instruction: "Move the mic 45–60 cm to the left of Position 1, keeping the same ear height.",
    offsetNote: "+50 cm left of MLP",
  },
  {
    index: 3,
    label: "Front Right",
    shortLabel: "Front R",
    x: 396,
    y: 214,
    instruction: "Move the mic 45–60 cm forward and right of Position 1 (front edge of the seating area).",
    offsetNote: "+45 cm forward-right",
  },
  {
    index: 4,
    label: "Front Left",
    shortLabel: "Front L",
    x: 244,
    y: 214,
    instruction: "Move the mic 45–60 cm forward and left of Position 1 (front edge of the seating area).",
    offsetNote: "+45 cm forward-left",
  },
  {
    index: 5,
    label: "Front Center",
    shortLabel: "Front C",
    x: 320,
    y: 214,
    instruction: "Move the mic 45–60 cm directly in front of Position 1, centered between L and R.",
    offsetNote: "+45 cm forward of MLP",
  },
  {
    index: 6,
    label: "Rear Right",
    shortLabel: "Rear R",
    x: 396,
    y: 330,
    instruction: "Move the mic 30–50 cm behind and right of Position 1, staying at least 50 cm from the back wall.",
    offsetNote: "+40 cm behind-right",
  },
  {
    index: 7,
    label: "Rear Left",
    shortLabel: "Rear L",
    x: 244,
    y: 330,
    instruction: "Move the mic 30–50 cm behind and left of Position 1, staying at least 50 cm from the back wall.",
    offsetNote: "+40 cm behind-left",
  },
];

export const PATTERNS: MeasurementPattern[] = [
  {
    id: "single",
    name: "1 Point",
    count: 1,
    tagline: "Main listening position only",
    points: ALL_POINTS.slice(0, 1),
  },
  {
    id: "multi3",
    name: "3 Points",
    count: 3,
    tagline: "Center, left, and right seats",
    points: ALL_POINTS.slice(0, 3),
  },
  {
    id: "multi6",
    name: "6 Points",
    count: 6,
    tagline: "Main seats plus front row",
    points: ALL_POINTS.slice(0, 6),
  },
  {
    id: "multi8",
    name: "8 Points",
    count: 8,
    tagline: "Full 8-position spatial grid",
    points: ALL_POINTS.slice(0, 8),
  },
];

export function patternById(id: PatternId): MeasurementPattern {
  return PATTERNS.find((p) => p.id === id) ?? PATTERNS[0];
}
