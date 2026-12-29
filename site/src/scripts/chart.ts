import type { EChartsCoreOption, EChartsType } from 'echarts/core';
import { number, strings, type Lang } from '../lib/i18n';
import { icons } from '../lib/icons';
import { DASHES, ranking, sign, type Cell, type View } from '../lib/render';
import { save } from './save';

// Colour belongs to the project and comes from --s-<id> in site.css. Marks and dashes tell the lines apart without colour.
const STYLES = ['circle', 'rect', 'triangle', 'diamond'] as const;
const BARS = { barMaxWidth: 44, barGap: '12%', barCategoryGap: '28%' };

export function draw(figure: HTMLElement, views: View[]): void {
  const lang = figure.dataset.lang as Lang;
  const t = strings[lang];
  const find = <T extends Element = HTMLElement>(s: string) => figure.querySelector<T>(s)!;
  const maybe = <T extends Element = HTMLInputElement>(s: string) => figure.querySelector<T>(s);
  const plot = find('.plot');
  const ranks = find('.ranks');
  const help = find('.help');
  const direction = find('.direction');
  const log = maybe('[data-log]');
  const relative = find<HTMLSelectElement>('[data-relative]');
  const tables = [...figure.querySelectorAll<HTMLElement>('[data-view]')];
  const still = matchMedia('(prefers-reduced-motion: reduce)');
  const pick = (key: string) => find<HTMLInputElement | HTMLSelectElement>(`[data-pick="${key}"]`);
  const radio = () => find<HTMLInputElement>('.segments input:checked');
  for (const x of figure.querySelectorAll<HTMLElement>('.controls, .tune, .direction, .help, .plot')) x.hidden = false;
  let chart: EChartsType | null = null;
  let near = false; // The plot is on the screen or close to it.
  let stale = false; // What it shows is out of date.
  let moving = false; // Only a choice of the reader is animated.

  const current = () => views.find((x) => x.a === pick('a').value && x.b === pick('b').value)!;
  const show = (n: number) => String(Number(n.toFixed(n !== 0 && Math.abs(n) < 0.1 ? 4 : 2)));

  /** A logarithmic axis needs lines whose values are all above zero. */
  const loggable = (v: View) => v.kind === 'line' && v.rows.every((r) => r.cells.every((x) => x.v === null || x.v > 0));

  /** What a cell is divided by: the chosen system on the same row, or the chosen row when rows are the systems. */
  function divisor(v: View, row: number): number | null {
    if (!relative.value) return 1;
    const c =
      v.kind === 'bar'
        ? v.rows.find((r) => r.label === relative.value)?.cells[0]
        : v.rows[row].cells[v.cols.findIndex((x) => x.name === relative.value)];
    return c?.v ? c.v : null;
  }

  function options(v: View): EChartsCoreOption {
    const css = getComputedStyle(document.documentElement);
    const c = (name: string) => css.getPropertyValue(`--${name}`).trim();
    const colour = (id: string) => c(`s-${id}`) || c('s-plain');
    const narrow = plot.clientWidth < 640;
    const font = getComputedStyle(document.body).fontFamily.replaceAll('"', "'"); // The saved SVG puts it inside double quotes.
    const text = { color: c('soft'), fontFamily: font, fontSize: narrow ? 12 : 13 };
    const strong = { ...text, color: c('text') };
    const bar = v.kind === 'bar',
      grouped = v.kind === 'group';
    const logged = loggable(v) && !!log?.checked;
    const scaled = (x: number | null, row: number) => {
      const d = divisor(v, row);
      return x === null || d === null ? null : x / d;
    };
    const label = (cell: Cell, row: number) => {
      const x = scaled(cell.v, row);
      return !relative.value ? cell.text : x === null ? '' : `${number(lang, x, 2)}${t.times}`;
    };
    const amount = {
      type: logged ? 'log' : 'value',
      ...(logged ? {} : { min: relative.value ? 0 : v.floor }),
      splitNumber: narrow ? (bar ? 2 : 4) : 5,
      axisLabel: { ...text, formatter: (n: number) => show(n) + (relative.value ? t.times : ''), hideOverlap: true },
      splitLine: { lineStyle: { color: c('rule') } },
      axisLine: { show: false },
      axisTick: { show: false },
    };
    const escape = (s: string) => s.replace(/[&<>]/g, (x) => `&#${x.charCodeAt(0)};`);
    const say = (cell: Cell, row: number) =>
      [
        cell.text,
        cell.rank !== null && `(${t.rank} ${cell.rank})`,
        cell.range && `[${cell.range}]`,
        relative.value && cell.v !== null && label(cell, row),
        ...cell.notes,
      ]
        .filter(Boolean)
        .join(' ');
    const tip = (index: number) => {
      const row = v.rows[index];
      return `<b>${escape(row.x === null ? row.label : `${v.head}: ${row.label}`)}</b><br>${escape(v.label)}<br>${v.cols.map((col, i) => `${escape(col.name)}: ${escape(say(row.cells[i], index))}`).join('<br>')}`;
    };
    const base = {
      animation: moving && !still.matches,
      animationDuration: 280,
      animationDurationUpdate: 280,
      textStyle: { fontFamily: font },
      tooltip: {
        trigger: 'axis',
        confine: true,
        backgroundColor: c('panel'),
        borderColor: c('edge'),
        borderWidth: 1,
        textStyle: strong,
        extraCssText: 'box-shadow:none;border-radius:6px;white-space:normal;max-width:24rem',
        axisPointer: {
          type: v.kind === 'line' ? 'line' : 'shadow',
          lineStyle: { color: c('edge') },
          shadowStyle: { color: c('edge'), opacity: 0.12 },
        },
        formatter: (p: { dataIndex: number }[]) => tip(bar ? v.rows.length - 1 - p[0].dataIndex : p[0].dataIndex),
      },
    };
    const ranked = (cell: Cell) => cell.rank !== null || cell.status === 'ok';
    const look = (id: string, cell: Cell) =>
      ranked(cell) ? { color: colour(id) } : { color: c('panel'), borderColor: colour(id), borderWidth: 2 };
    /** A bar without a rank is striped, so it does not look empty. */
    const fill = (id: string, cell: Cell) =>
      ranked(cell)
        ? { color: colour(id) }
        : {
            color: c('panel'),
            borderColor: colour(id),
            borderWidth: 1,
            decal: { symbol: 'rect', color: colour(id), dashArrayX: [1, 0], dashArrayY: [2, 5], rotation: -Math.PI / 4 },
          };
    const category = {
      type: 'category',
      axisLabel: { ...strong, interval: 0 },
      axisLine: { lineStyle: { color: c('edge') } },
      axisTick: { show: false },
    };

    if (bar) {
      const body = [...v.rows].reverse(),
        real = (i: number) => v.rows.length - 1 - i;
      return {
        ...base,
        grid: { left: 0, right: 72, top: 8, bottom: 0, containLabel: true },
        xAxis: amount,
        yAxis: { ...category, data: body.map((r) => r.label) },
        series: [
          {
            type: 'bar',
            barMaxWidth: 22,
            data: body.map((r, i) => ({
              value: scaled(r.cells[0].v, real(i)),
              itemStyle: { ...fill(r.id, r.cells[0]), borderRadius: [0, 4, 4, 0] },
            })),
            label: {
              show: true,
              position: 'right',
              ...strong,
              formatter: (p: { dataIndex: number }) => label(body[p.dataIndex].cells[0], real(p.dataIndex)),
            },
          },
        ],
      };
    }
    const series = v.cols.map((col, i) =>
      grouped
        ? {
            type: 'bar',
            name: col.name,
            ...BARS,
            data: v.rows.map((r, row) => ({
              value: scaled(r.cells[i].v, row),
              itemStyle: { ...fill(col.id, r.cells[i]), borderRadius: [4, 4, 0, 0] },
            })),
            label: {
              show: !narrow,
              position: 'top',
              ...strong,
              fontSize: 12,
              formatter: (p: { dataIndex: number }) => label(v.rows[p.dataIndex].cells[i], p.dataIndex),
            },
            labelLayout: { hideOverlap: true },
          }
        : {
            type: 'line',
            name: col.name,
            symbol: STYLES[i % 4],
            symbolSize: 9,
            showAllSymbol: true,
            lineStyle: { color: colour(col.id), width: 2, type: DASHES[i % 4] ?? 'solid' },
            itemStyle: { color: colour(col.id) },
            data: v.rows.map((r, row) => {
              const y = scaled(r.cells[i].v, row);
              return { value: [r.x, y], itemStyle: look(col.id, r.cells[i]) };
            }),
            endLabel: { show: !narrow, distance: 6, ...strong, formatter: () => col.name },
            labelLayout: { moveOverlap: 'shiftY' },
          },
    );
    return {
      ...base,
      grid: { left: 0, right: grouped || narrow ? 16 : 128, top: 24, bottom: 24, containLabel: true },
      xAxis: {
        name: v.head === t.project ? '' : v.head,
        nameLocation: 'middle',
        nameGap: 32,
        nameTextStyle: text,
        ...(grouped
          ? { ...category, data: v.rows.map((r) => r.label) }
          : {
              type: 'value',
              min: 0,
              max: v.rows.at(-1)!.x,
              axisLabel: { ...text, formatter: show, hideOverlap: true },
              splitLine: { show: false },
              axisLine: { show: true, lineStyle: { color: c('edge') } },
            }),
      },
      yAxis: amount,
      series,
    };
  }

  /** The menu of baselines follows the view. Zero cannot be a baseline. A choice that is gone is dropped. */
  function baselines(v: View): void {
    const wanted =
      v.kind === 'bar'
        ? v.rows.filter((r) => r.cells[0].v).map((r) => r.label)
        : v.cols.length > 1
          ? v.cols.filter((_, i) => v.rows.some((r) => r.cells[i].v !== null) && v.rows.every((r) => r.cells[i].v !== 0)).map((x) => x.name)
          : [];
    const kept = wanted.includes(relative.value) ? relative.value : '';
    relative.replaceChildren(relative.options[0], ...wanted.map((x) => new Option(x, x)));
    relative.value = kept;
    relative.closest('label')!.hidden = wanted.length === 0;
  }

  /** A metric that a workload does not have is closed in the menu. */
  function metrics(): void {
    const b = pick('b');
    if (!(b instanceof HTMLSelectElement)) return;
    for (const o of b.options) o.disabled = !views.some((v) => v.a === pick('a').value && v.b === o.value);
    if (b.selectedOptions[0].disabled) b.value = [...b.options].find((o) => !o.disabled)!.value;
  }

  async function ready(): Promise<EChartsType> {
    const { create } = await import('./plot');
    return (chart ??= create(plot));
  }
  /** Draws the plot now when it is near, else when it comes near. */
  function refresh(): void {
    stale = true;
    if (!near || plot.hidden) return;
    if (!chart) {
      void ready().then(() => {
        if (stale) refresh();
      });
      return;
    }
    stale = false;
    chart.resize();
    chart.setOption(options(current()), { notMerge: true });
    moving = false;
  }

  function paint(announce: boolean): void {
    metrics();
    const v = current();
    baselines(v);
    const mode = radio().value;
    const table = tables.find((x) => x.dataset.view === `${v.a}/${v.b}`)!;
    const name = table.getAttribute('aria-label')!;
    plot.hidden = mode === 'table' || v.kind === 'bar'; // A ranked list of bars is its own chart.
    ranks.hidden = mode === 'table';
    for (const x of tables) x.hidden = mode === 'chart' || x !== table;
    if (log) log.closest('label')!.hidden = !loggable(v);
    const notes: string[] = [];
    if (mode !== 'table') {
      if (relative.value) notes.push(`${t.relative} ${relative.value}.`);
      if (loggable(v) && log?.checked) notes.push(t.logNote);
      else if (v.floor && !relative.value) notes.push(`${t.axisFrom} ${number(lang, v.floor, 0)}.`);
    }
    direction.innerHTML = `${v.direction === 'none' ? '' : icons[v.direction]}${t[v.direction]}`;
    help.textContent = [v.help, ...notes].join(' ');
    ranks.innerHTML = ranking(lang, v, v.kind === 'bar' && relative.value ? divisor(v, 0) : null);
    if (!plot.hidden) {
      plot.setAttribute('role', 'img');
      plot.setAttribute('aria-label', `${name}. ${t.chartHint}`);
      moving = announce;
      refresh();
    }
    if (announce) find('.status').textContent = `${t.selected}: ${name}. ${direction.textContent}. ${help.textContent}`;
  }

  // The address keeps the state of a figure: ?engine-load=mp3/cores/chart/log/Serenya
  function remember(): void {
    const url = new URL(location.href);
    const flags = log?.checked ? 'log' : '';
    url.searchParams.set(figure.id, [pick('a').value, pick('b').value, radio().value, flags, relative.value].join('/'));
    history.replaceState(history.state, '', url);
  }
  function recall(): void {
    const [a, b, mode, flags = '', baseline = ''] = new URL(location.href).searchParams.get(figure.id)?.split('/') ?? [];
    if (!views.some((v) => v.a === a && v.b === b)) return;
    pick('a').value = a;
    pick('b').value = b;
    const wanted = [...figure.querySelectorAll<HTMLInputElement>('.segments input')].find((x) => x.value === mode);
    if (wanted) wanted.checked = true;
    if (log) log.checked = flags.includes('log');
    baselines(current());
    relative.value = baseline;
    if (relative.selectedIndex < 0) relative.value = '';
    if (log?.checked || relative.value) find<HTMLDetailsElement>('.tune').open = true;
  }

  /** Paints another view. A shorter one at the end of the page must not pull the page down under the reader. */
  function repaint(): void {
    const height = figure.offsetHeight;
    figure.style.minHeight = `${height}px`;
    paint(true);
    const below = document.documentElement.scrollHeight - innerHeight - scrollY;
    const { paddingBottom, borderBottomWidth } = getComputedStyle(figure);
    const content = figure.lastElementChild!.getBoundingClientRect().bottom - figure.getBoundingClientRect().top;
    const natural = content + parseFloat(paddingBottom) + parseFloat(borderBottomWidth);
    const least = height - Math.max(below, 0);
    figure.style.minHeight = natural < least ? `${least}px` : '';
  }

  figure.addEventListener('change', () => {
    repaint();
    remember();
  });
  figure.addEventListener('click', async (e) => {
    const kind = (e.target as Element).closest<HTMLElement>('[data-save]')?.dataset.save;
    if (!kind) return;
    const v = current();
    const workload = tables.find((x) => x.dataset.view === `${v.a}/${v.b}`)!.getAttribute('aria-label')!;
    if (radio().value === 'table') {
      find<HTMLInputElement>('.segments input').checked = true;
      paint(false);
    }
    const chart = await ready();
    if (v.kind === 'bar') chart.resize({ width: 800, height: v.rows.length * 40 + 40 });
    chart.setOption({ ...options(v), animation: false }, { notMerge: true });
    void save(kind, {
      name: `${figure.id}-${v.a}-${v.b}`,
      title: find('h2').textContent!,
      lines: [`${workload}. ${direction.textContent}.`, help.textContent!],
      source: figure.dataset.source!,
      view: v,
      svg: chart.renderToSVGString(),
      width: chart.getWidth(),
      height: chart.getHeight(),
      legend: v.kind === 'bar' || v.cols.length < 2 ? null : v.cols.map((col, i) => ({ name: col.name, mark: sign(v.kind, col.id, i) })),
    });
  });
  document.addEventListener('themechange', refresh);
  let width = plot.clientWidth;
  new ResizeObserver(() => {
    if (plot.hidden || plot.clientWidth === width) return;
    width = plot.clientWidth;
    refresh();
  }).observe(plot);
  recall();
  paint(false);
  new IntersectionObserver(
    ([entry]) => {
      near = entry.isIntersecting;
      if (near && stale) refresh();
    },
    { rootMargin: '600px 0px' },
  ).observe(plot);
  addEventListener('beforeprint', () => {
    near = true;
    refresh();
  });
  if (document.fonts.status === 'loading') void document.fonts.ready.then(refresh);
}
