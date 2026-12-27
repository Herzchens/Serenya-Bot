import type { Direction } from './data';
import { icons } from './icons';
import { number, strings, translated, type Lang } from './i18n';
import { names, sites } from './projects';

// The page and the browser both use this file. It must not import values from data.ts, or every reader downloads the whole data set.
/** ok: done and comparable. short: not enough music arrived. partial: some tries failed. failed: none worked. missing: not measured or not offered. */
export type Status = 'ok' | 'short' | 'partial' | 'failed' | 'missing';
export type Cell = {
  v: number | null;
  lo: number | null;
  hi: number | null;
  text: string;
  /** Leads to a note under the figure. */
  mark?: string;
  range: string;
  notes: string[];
  status: Status;
  rank: number | null;
};
export type Column = { id: string; name: string };
/** line and group compare columns on each row, bar compares the rows of its first column. */
export type Kind = 'line' | 'group' | 'bar';
export type View = {
  a: string;
  b: string;
  kind: Kind;
  label: string;
  help: string;
  direction: Direction;
  floor: number;
  full: number | null;
  counts: boolean;
  head: string;
  cols: Column[];
  rows: { id: string; label: string; x: number | null; cells: Cell[] }[];
  /** Where the ranking under the chart is taken from. null: every row has its own ranking, which is in the table. */
  ranking: { title: string; note: string; items: { id: string; name: string; mark: number; cell: Cell }[] } | null;
};

export const title = (lang: Lang, id: string) => translated[id]?.[lang] ?? names[id];
/** The name of a project, linked to it. */
export const link = (lang: Lang, id: string, name = title(lang, id)) => (sites[id] ? `<a href="${sites[id]}">${name}</a>` : name);

const MARKS = [
  '<circle cx="16" cy="8" r="5"/>',
  '<rect x="11" y="3" width="10" height="10"/>',
  '<path d="M16 2l6 11H10z"/>',
  '<path d="M16 1l6 7-6 7-6-7z"/>',
];
export const DASHES: (number[] | null)[] = [null, [8, 4], [2, 3], [10, 3, 2, 3]];
/** The colour of a project. A dot would end the name of a CSS variable. */
const tone = (id: string) => `var(--s-${id.replaceAll('.', '')}, var(--s-plain))`;
/** The sign of a project next to its name: the line and mark of the chart, or a plain square. */
export function sign(kind: Kind, id: string, mark: number): string {
  const tint = tone(id);
  const dash = DASHES[mark % 4] ? ` stroke-dasharray="${DASHES[mark % 4]}"` : '';
  return `<svg class="sign" viewBox="0 0 32 16" fill="${tint}" aria-hidden="true">${kind === 'line' ? `<path d="M0 8h32" stroke="${tint}" stroke-width="2"${dash}/>${MARKS[mark % 4]}` : '<rect x="9" y="1" width="14" height="14" rx="3"/>'}</svg>`;
}

const STATUS_ICON = { short: icons.warning, partial: icons.warning, failed: icons.failed, missing: icons.missing } as const;
/** Gold, silver, bronze or iron, with the number on it, so it does not depend on colour. */
export const medal = (n: number) =>
  `<svg viewBox="0 0 28 28"><path class="ribbon" d="M7 1h5l3 9-5 2zM21 1h-5l-3 9 5 2z"/><circle cx="14" cy="18" r="9"/><text x="14" y="22.4" text-anchor="middle">${n}</text></svg>`;
/** The place of a result: a number, or a sign for why it has none. */
export function place(lang: Lang, c: Cell): string {
  const word = `<span class="sr">${strings[lang].rank} </span>`;
  if (c.rank !== null)
    return c.rank < 5 ? `<span class="medal m${c.rank}">${word}${medal(c.rank)}</span>` : `<span class="rank">${word}${c.rank}</span>`;
  return c.status === 'ok' ? '' : `<span class="state ${c.status}">${STATUS_ICON[c.status]}</span>`;
}
/** Why a result has no place, or what to know about it. */
export const remarks = (lang: Lang, c: Cell): string[] => [
  ...c.notes,
  ...(c.rank === null && (c.status === 'short' || c.status === 'partial') ? [strings[lang].unranked] : []),
];

type Item = { id: string; name: string; mark: number; cell: Cell };
/** A ranked list that is its own bar chart. Percentages fill the bar at 100. It needs no script. Hollow bars have no rank. */
export function bars(lang: Lang, items: Item[], counts = false, baseline: number | null = null, full: number | null = null): string {
  const t = strings[lang];
  const top = full ?? (Math.max(...items.map(({ cell: c }) => c.v ?? 0)) || 1);
  const at = (x: number) => `${((x / top) * 100).toFixed(2)}%`;
  return `<ol class="ranking bars">${items
    .map(({ id, name, cell: c }) => {
      const notes = [
        c.range,
        counts && c.hi !== null && c.status !== 'failed' ? `${t.highest.toLowerCase()} ${number(lang, c.hi, 0)}` : '',
        ...remarks(lang, c),
      ]
        .filter(Boolean)
        .join(', ');
      const ratio = baseline && c.v !== null ? `<span class="ratio">${number(lang, c.v / baseline, 2)}${t.times}</span>` : '';
      const bar =
        c.v === null
          ? ''
          : `<span class="bar" aria-hidden="true"><i class="fill${c.rank === null && c.status !== 'ok' ? ' hollow' : ''}" style="width:${at(c.v)};--c:${tone(id)}"></i></span>`;
      return `<li>${place(lang, c)}<span class="who">${link(lang, id, name)}</span>${bar}<span class="value">${shown(c)}${ratio}</span><span class="note">${notes}</span></li>`;
    })
    .join('')}</ol>`;
}
/** The value of a cell with the sign of its note. */
export const shown = (c: Cell) => c.text + (c.mark ? `<sup>${c.mark}</sup>` : '');
export const caution = (note: string) => (note ? `<p class="caution">${icons.info}<span>${note}</span></p>` : '');

/** What stands under a chart: the legend, and the ranking with values, ranges and what failed. */
export function ranking(lang: Lang, v: View, baseline: number | null = null): string {
  const t = strings[lang];
  const legend = () =>
    v.cols.length < 2 ? '' : `<ul class="legend">${v.cols.map((c, i) => `<li>${sign(v.kind, c.id, i)}${c.name}</li>`).join('')}</ul>`;
  if (!v.ranking) return legend();
  const { title: at, note, items } = v.ranking;
  if (v.kind === 'bar') return bars(lang, items, v.counts, baseline, v.full) + caution(note);
  const own = items.every((i) => v.cols.some((c) => c.id === i.id));
  const word = items.some((i) => i.cell.rank !== null) ? t.ranking : t.values;
  return `${own ? '' : legend()}<p class="at">${word}. ${at}</p><ol class="ranking">${items
    .map(
      ({ id, name, mark, cell: c }) =>
        `<li>${place(lang, c)}${own ? sign(v.kind, id, mark) : ''}<span class="who">${link(lang, id, name)}</span><span class="value">${shown(c)}</span><span class="note">${[c.range, ...remarks(lang, c)].filter(Boolean).join(', ')}</span></li>`,
    )
    .join('')}</ol>${caution(note)}`;
}
