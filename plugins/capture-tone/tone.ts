import type { FilterSpec, SettingValues } from "@marin/host";

export interface Tone {
  brightness: number;
  contrast: number;
  saturation: number;
  gamma: number;
  sharpness: number;
}

export const NEUTRAL: Tone = { brightness: 0, contrast: 100, saturation: 100, gamma: 1, sharpness: 0 };

export function toneOf(settings: SettingValues): Tone {
  const read = (key: keyof Tone) => (typeof settings[key] === "number" ? (settings[key] as number) : NEUTRAL[key]);
  return { brightness: read("brightness"), contrast: read("contrast"), saturation: read("saturation"), gamma: read("gamma"), sharpness: read("sharpness") };
}

/** The capture-only filters for `tone`; a neutral part adds none. */
export function filtersOf(tone: Tone): FilterSpec[] {
  const filters: FilterSpec[] = [];
  const { brightness, contrast, saturation, gamma, sharpness } = tone;
  if (brightness !== 0 || contrast !== 100 || saturation !== 100 || gamma !== 1) {
    filters.push({ name: "color", params: { brightness, contrast, saturation, gamma }, scope: "capture" });
  }
  if (sharpness > 0) filters.push({ name: "sharpen", params: { amount: sharpness }, scope: "capture" });
  return filters;
}
