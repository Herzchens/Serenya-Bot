import { eligibility, experiments, find, rows, type Direction, type Row } from './data';
import { number, strings, translated, type Lang } from './i18n';
import { COUNTS_FAILURE, metric as describe, type Metric } from './metrics';
import { bars, caution, title, type Cell, type Kind, type Status, type View } from './render';

export { link, place, remarks, type Cell, type View } from './render';

export type Option = { id: string; label: string };
export type Figure = { a: { label: string; options: Option[] }; b: { label: string; options: Option[] }; views: View[] };

export type Text = Record<Lang, string>;
export type Case = { id: string; name: Text };
/**
 * One entry of the first menu of a figure.
 * rows 'x': one row per number on the axis. 'systems': one row per system. 'cases': one row per workload. 'pairs': one row per system, one column per workload.
 */
export type Load = {
  id: string;
  name: Text;
  experiment: string;
  rows: 'x' | 'systems' | 'cases' | 'pairs';
  kind?: Kind;
  workload?: string;
  cases?: Case[];
  systems: string[];
  counts?: boolean;
};
export type Spec = {
  menu: 'workload' | 'command' | 'lookup';
  loads: Load[];
  metrics: Metric[];
  digits?: Partial<Record<Metric, number>>;
  runs: number | null;
  head?: Text;
};

const blank = (text: string, status: Status = 'missing'): Cell => ({
  v: null,
  lo: null,
  hi: null,
  text,
  range: '',
  notes: [],
  status,
  rank: null,
});

/** The name of a project with the version that was tested. */
export function named(lang: Lang, id: string, experiment: string): string {
  const name = title(lang, id);
  const version = experiments[experiment].versions[id]?.split(', ')[0];
  if (!version) return name;
  if (id in translated) return `${name} (${version})`;
  // Versions that start with a year and commits are written without the letter.
  return `${name} ${/^\d{1,3}\.\d/.test(version) ? 'v' : ''}${version}`;
}

/** Values that the text under their figure explains, with the sign that leads there: experiment, system, workload, step, metric. */
const EXPLAINED: Record<string, string> = {
  'engines serenya play null ack_p50': '*',
  'engines serenya play null ack_p99': '*',
  'engines serenya pass 10 pss': '**',
};

/** The share that decides whether a run did its work: music where music was checked, packets where only packets were counted. */
const share = (experiment: string, system: string, workload: string, x: number | null) =>
  find(experiment, system, workload, x, 'audio_delivered') ?? find(experiment, system, workload, x, 'packets_delivered');

export function cell(
  lang: Lang,
  r: Row | undefined,
  digits: number,
  usualRuns: number | null,
  done = r && share(r.experiment, r.system, r.workload, r.x),
): Cell {
  const t = strings[lang];
  if (!r) return blank('-');
  if (r.median === null) return { ...blank(t.failed, 'failed'), notes: [`0/${r.attempts} ${t.worked}`] };
  const f = (x: number) => number(lang, x, digits);
  const notes: string[] = [];
  let status: Status = 'ok';
  if (done && done.median !== null && done.median <= eligibility.deliveredMoreThanPercent) {
    status = 'short';
    if (done !== r) notes.push(`${number(lang, done.median, 1)}% ${done.metric === 'audio_delivered' ? t.heard : t.delivered}`);
  }
  if (r.samples < r.attempts) {
    status = status === 'ok' ? 'partial' : status;
    notes.push(`${r.samples}/${r.attempts} ${t.worked}`);
  } else if (usualRuns !== null && r.min !== null && r.samples !== usualRuns)
    notes.push(`${r.samples} ${r.samples === 1 ? t.run : t.runs}`);
  const range = r.min === null || f(r.min) === f(r.max!) ? '' : `${f(r.min)} - ${f(r.max!)}`;
  return { v: r.median, lo: r.min, hi: r.max, text: f(r.median), range, notes, status, rank: null };
}

/** Ranks the values as they are shown, at the published precision. Equal values share a rank. */
export function rank(cells: Cell[], direction: Direction, digits: number, all = false): void {
  if (direction === 'none') return;
  const in_ = cells.filter((c) => c.v !== null && (all || c.status === 'ok'));
  if (in_.length < 2) return;
  const shown = (c: Cell) => Number(number('en', c.v!, digits)) * (direction === 'lower' ? 1 : -1);
  for (const c of in_) c.rank = 1 + in_.filter((o) => shown(o) < shown(c)).length;
}

/** The order of a list: ranked first, then what is left by value, then what did not work. */
const order = (direction: Direction) => (p: Cell, q: Cell) =>
  (p.rank ?? 99) - (q.rank ?? 99) ||
  (p.v === null ? 1 : 0) - (q.v === null ? 1 : 0) ||
  ((p.v ?? 0) - (q.v ?? 0)) * (direction === 'higher' ? -1 : 1);

/** True when the runs of the first place reach into the runs of the next one. */
export function overlaps(cells: Cell[], direction: Direction): boolean {
  const first = cells.filter((c) => c.rank === 1),
    next = cells.filter((c) => c.rank !== null && c.rank > 1).sort(order(direction))[0];
  if (!next || next.lo === null) return false;
  return first.some((c) => c.lo !== null && (direction === 'lower' ? c.hi! >= next.lo! : c.lo <= next.hi!));
}

/** What the three shapes of a view have in common. */
function context(lang: Lang, spec: Spec, load: Load, metric: Metric) {
  const t = strings[lang];
  const m = describe(metric);
  const digits = spec.digits?.[metric] ?? m.digits;
  const all = COUNTS_FAILURE.has(metric);
  const { experiment, systems } = load;
  const get = (system: string, workload: string, x: number | null) => {
    const c = cell(lang, find(experiment, system, workload, x, metric), digits, load.counts ? null : spec.runs);
    const mark = EXPLAINED[`${experiment} ${system} ${workload} ${x} ${metric}`];
    if (mark) c.mark = mark;
    return c;
  };
  const base = {
    a: load.id,
    b: metric,
    label: m.name[lang],
    help: m.help[lang],
    direction: m.direction,
    floor: 0,
    full: m.unit === '%' ? 100 : null,
    counts: false,
  };
  const columns = systems.map((id) => ({ id, name: named(lang, id, experiment) }));
  const workload = load.workload ?? load.id;
  const cases = load.cases ?? [];
  const list = (heading: string, items: { id: string; name: string; mark: number; cell: Cell }[], more = ''): View['ranking'] => {
    const cells = items.map((i) => i.cell);
    const note = [overlaps(cells, m.direction) ? t.overlap : '', more].filter(Boolean).join(' ');
    return { title: heading, note, items: [...items].sort((p, q) => order(m.direction)(p.cell, q.cell)) };
  };
  return { lang, spec, load, metric, t, m, digits, all, experiment, systems, get, base, columns, workload, cases, list };
}
type Context = ReturnType<typeof context>;

/** The load steps that were measured, or the commands. */
function steps({
  load,
  cases,
  systems,
  get,
  experiment,
  workload,
  lang,
}: Context): { id: string; label: string; x: number | null; cells: Cell[] }[] {
  if (load.rows === 'cases')
    return cases.map((c) => ({ id: c.id, label: c.name[lang], x: null, cells: systems.map((s) => get(s, c.id, null)) }));
  const measured = rows.filter((r) => r.experiment === experiment && r.workload === workload && r.x !== null && systems.includes(r.system));
  return [...new Set(measured.map((r) => r.x!))]
    .sort((p, q) => p - q)
    .map((x) => ({ id: String(x), label: number(lang, x, 0), x, cells: systems.map((s) => get(s, workload, x)) }));
}

/** One line of the table per load step or command. */
function stepped(shared: Context): View | null {
  const { base, spec, t, m, digits, all, columns, list, lang, load } = shared;
  const lines = steps(shared);
  if (!lines.some((r) => r.cells.some((c) => c.v !== null))) return null;
  const kind = load.kind ?? (load.rows === 'x' ? 'line' : 'group');
  for (const r of lines) rank(r.cells, m.direction, digits, all);
  const lowest = Math.min(...lines.flatMap((r) => r.cells.map((c) => c.lo ?? c.v ?? Infinity)));
  const floor = m.unit === '%' && kind === 'line' ? Math.min(90, Math.floor(lowest / 10) * 10) : 0;
  const head = spec.head?.[lang] ?? (load.rows === 'x' ? t.players : t.command);
  // The heaviest load that at least two systems finished says more than one that nobody did.
  const at = lines.findLast((r) => r.cells.filter((c) => c.rank !== null).length > 1) ?? lines.at(-1)!;
  const ranking =
    load.rows === 'cases' || columns.length < 2
      ? null
      : list(
          `${head}: ${at.label}`,
          columns.map((c, i) => ({ ...c, mark: i, cell: at.cells[i] })),
          at !== lines.at(-1) && at.cells.some((c) => c.rank !== null) ? t.beyond : '',
        );
  return { ...base, kind, floor, head, cols: columns, rows: lines, ranking };
}

/** One line per program, one column per case. */
function paired(shared: Context): View | null {
  const { base, t, m, digits, all, experiment, systems, get, cases, list, lang } = shared;
  const body = systems.map((s) => ({
    id: s,
    label: named(lang, s, experiment),
    x: null,
    cells: cases.map((c) => get(s, c.id, rows.find((r) => r.experiment === experiment && r.workload === c.id)?.x ?? null)),
  }));
  if (!body.some((r) => r.cells.some((c) => c.v !== null))) return null;
  cases.forEach((_, i) =>
    rank(
      body.map((r) => r.cells[i]),
      m.direction,
      digits,
      all,
    ),
  );
  const last = cases.length - 1;
  return {
    ...base,
    kind: 'group',
    head: t.project,
    cols: cases.map((c) => ({ id: c.id, name: c.name[lang] })),
    rows: body,
    ranking: list(
      cases[last].name[lang],
      body.map((r, i) => ({ id: r.id, name: r.label, mark: i, cell: r.cells[last] })),
    ),
  };
}

/** One value per program. */
function listed(shared: Context): View | null {
  const { base, metric, t, m, digits, all, experiment, systems, get, workload, list, lang, load } = shared;
  const x = rows.find((r) => r.experiment === experiment && r.workload === workload)?.x ?? null;
  const found = systems.flatMap((s) => {
    const r = find(experiment, s, workload, x, metric);
    return r ? [{ s, r }] : [];
  });
  if (!found.length) return null;
  const body = found.map(({ s, r }) => {
    const first = get(s, workload, x);
    const row = { id: s, label: named(lang, s, experiment), x: null, cells: [first] };
    if (load.counts) {
      first.range = '';
      if (first.status === 'ok') first.notes.push(`${r.samples}/${r.attempts} ${t.worked}`);
      row.cells.push(blank(r.max === null ? '-' : number(lang, r.max, digits)));
    }
    return row;
  });
  rank(
    body.map((r) => r.cells[0]),
    m.direction,
    digits,
    all,
  );
  body.sort((p, q) => order(m.direction)(p.cells[0], q.cells[0]));
  const cols = [{ id: 'median', name: t.median }, ...(load.counts ? [{ id: 'max', name: t.highest }] : [])];
  return {
    ...base,
    kind: 'bar',
    counts: load.counts ?? false,
    head: t.project,
    cols,
    rows: body,
    ranking: list(
      '',
      body.map((r) => ({ id: r.id, name: r.label, mark: 1, cell: r.cells[0] })),
    ),
  };
}

function view(lang: Lang, spec: Spec, load: Load, metric: Metric): View | null {
  const shared = context(lang, spec, load, metric);
  if (load.rows === 'pairs') return paired(shared);
  return load.rows === 'systems' ? listed(shared) : stepped(shared);
}

export function build(lang: Lang, spec: Spec): Figure {
  const t = strings[lang];
  const views = spec.loads.flatMap((l) => spec.metrics.flatMap((m) => view(lang, spec, l, m) ?? []));
  const label = { workload: t.workload, command: t.command, lookup: t.lookup }[spec.menu];
  return {
    a: { label, options: spec.loads.map((l) => ({ id: l.id, label: l.name[lang] })) },
    b: {
      label: t.metric,
      options: spec.metrics.filter((m) => views.some((v) => v.b === m)).map((id) => ({ id, label: describe(id).name[lang] })),
    },
    views,
  };
}

export type Line = {
  experiment: string;
  label: Text;
  digits: number;
  direction: Direction;
  all?: boolean;
  get: (column: string) => Row | undefined;
};
/** A plain table whose lines each have their own unit. */
export function plain(lang: Lang, columns: string[], lines: Line[], usualRuns: number | null = null): { label: string; cells: Cell[] }[] {
  return lines.map((l) => {
    const cells = columns.map((c) => cell(lang, l.get(c), l.digits, usualRuns));
    rank(cells, l.direction, l.digits, l.all);
    return { label: l.label[lang], cells };
  });
}

/** One ranked list for a page that shows it without any controls. */
export function single(
  lang: Lang,
  experiment: string,
  systems: string[],
  workload: string,
  x: number | null,
  id: Metric,
  counts = false,
): { name: string; help: string; direction: Direction; html: string } {
  const m = describe(id);
  const items = systems.flatMap((s) => {
    const r = find(experiment, s, workload, x, id);
    if (!r) return [];
    const c = cell(lang, r, m.digits, counts ? null : 3);
    if (counts) {
      c.range = '';
      if (c.status === 'ok') c.notes.push(`${r.samples}/${r.attempts} ${strings[lang].worked}`);
    }
    return [{ id: s, name: named(lang, s, experiment), mark: 0, cell: c }];
  });
  const cells = items.map((i) => i.cell);
  rank(cells, m.direction, m.digits, COUNTS_FAILURE.has(id));
  items.sort((p, q) => order(m.direction)(p.cell, q.cell));
  return {
    name: m.name[lang],
    help: m.help[lang],
    direction: m.direction,
    html: bars(lang, items, counts, null, m.unit === '%' ? 100 : null) + caution(overlaps(cells, m.direction) ? strings[lang].overlap : ''),
  };
}
