/** The values at which the `color` filter changes nothing. */
export const NEUTRAL = { brightness: 0, contrast: 100, saturation: 100, gamma: 1 };
export type Field = keyof typeof NEUTRAL;
