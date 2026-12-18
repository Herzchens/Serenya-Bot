import raw from '../data/2026-12-18.json';

export { names, owner, sites } from './projects';

export type Direction = 'lower' | 'higher' | 'none';
export type Experiment = {
  harness: string;
  measured: string;
  runs: number | null;
  delivery: 'audio' | 'packets' | null;
  versions: Record<string, string>;
  notes: string;
};
export type Row = {
  experiment: string;
  system: string;
  workload: string;
  x: number | null;
  metric: string;
  unit: string;
  direction: Direction;
  median: number | null;
  min: number | null;
  max: number | null;
  samples: number;
  attempts: number;
};
export const snapshot: string = raw.snapshot;
export const rows = raw.rows as Row[];
export const metrics = raw.metrics as Record<string, { unit: string; direction: Direction; digits: number }>;
export const experiments = raw.experiments as unknown as Record<string, Experiment>;
export const eligibility = raw.eligibility;

export const engines = ['serenya', 'rezaletlink', 'lavalink', 'nodelink'];
export const bots = ['serenya', 'redbot', 'musicbot', 'muse'];
const index = new Map(rows.map((r) => [[r.experiment, r.system, r.workload, r.x, r.metric].join('|'), r]));
export function find(experiment: string, system: string, workload: string, x: number | null, metric: string): Row | undefined {
  return index.get([experiment, system, workload, x, metric].join('|'));
}
