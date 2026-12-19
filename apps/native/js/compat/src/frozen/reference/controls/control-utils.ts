// @ts-nocheck: v1 reference source, maintained here
import type { PowermoveAPI } from '../kernel/api';

type ControlUtilAPI = Pick<PowermoveAPI, 'model' | 'util'>;

export interface FillStop {
  id: string;
  color: string;
  position: number;
}

export interface FillValue {
  type: 'solid' | 'linear' | 'radial' | 'none';
  angle: number;
  stops: FillStop[];
}

export const clamp = (value: number, min: number, max: number): number => Math.max(min, Math.min(max, value));

export const round = (api: Pick<PowermoveAPI, 'util'>, value: number, precision: number): number =>
  api.util.round(value, precision);

export const fillCss = (fill: FillValue): string => {
  if (fill.type === 'none') return 'transparent';
  if (fill.type === 'solid') return fill.stops[0]?.color ?? '#000000';
  const stops = fill.stops.map((stop) => `${stop.color} ${stop.position}%`).join(',');
  return fill.type === 'radial' ? `radial-gradient(circle,${stops})` : `linear-gradient(${fill.angle}deg,${stops})`;
};

export function normalizeFill(api: ControlUtilAPI, value: unknown, fallback = '#000000'): FillValue {
  return api.model.normalizeFill(value, fallback) as FillValue;
}
