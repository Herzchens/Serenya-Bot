import type { View } from '../lib/render';

type Picture = {
  name: string;
  title: string;
  lines: string[];
  source: string;
  view: View;
  svg: string;
  width: number;
  height: number;
  legend: { name: string; mark: string }[] | null;
};

function download(name: string, blob: Blob): void {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 10_000);
}

/** The shown values, one row per cell, at full precision. */
function records(p: Picture) {
  return p.view.rows.flatMap((r) =>
    p.view.cols.map((c, i) => ({
      row: r.label,
      column: c.name,
      median: r.cells[i].v,
      min: r.cells[i].lo,
      max: r.cells[i].hi,
      shown: r.cells[i].text,
      rank: r.cells[i].rank,
      notes: r.cells[i].notes.join('; '),
    })),
  );
}

const escape = (s: string) => s.replace(/[&<>"]/g, (x) => `&#${x.charCodeAt(0)};`);

/** The chart with its title, units, legend and source, so that it stands on its own. */
function compose(p: Picture): { svg: string; width: number; height: number } {
  const css = getComputedStyle(document.documentElement);
  const c = (name: string) => css.getPropertyValue(`--${name}`).trim();
  const pad = 24,
    width = Math.max(p.width, 640),
    room = Math.floor(width / 7.5);
  const out: string[] = [];
  let y = pad;
  const write = (s: string, size: number, weight: number, fill: string) => {
    const rows: string[] = [''];
    for (const word of s.split(' ')) {
      if (rows.at(-1)! && rows.at(-1)!.length + word.length > (room * 12.5) / size) rows.push('');
      rows[rows.length - 1] += `${rows.at(-1) ? ' ' : ''}${word}`;
    }
    for (const row of rows) {
      y += size * 1.5;
      out.push(`<text x="${pad}" y="${y}" font-size="${size}" font-weight="${weight}" fill="${fill}">${escape(row)}</text>`);
    }
  };
  write(p.title, 18, 700, c('text'));
  for (const line of p.lines) write(line, 13, 400, c('soft'));
  y += 12;
  out.push(p.svg.replace(/<svg([^>]*)>/, (_, attributes: string) => `<svg${attributes} x="${pad}" y="${y}">`));
  y += p.height + 8;
  if (p.legend) {
    let x = pad;
    for (const item of p.legend) {
      const { name } = item,
        wide = 48 + name.length * 8 + 16;
      if (x + wide > width + pad && x > pad) {
        x = pad;
        y += 22;
      }
      const mark = item.mark
        .replaceAll(/var\(--(s-[\w-]+)(?:, var\(--s-plain\))?\)/g, (_, id: string) => c(id) || c('s-plain'))
        .replace('<svg', `<svg xmlns="http://www.w3.org/2000/svg" x="${x}" y="${y + 3}" width="32" height="14"`);
      out.push(mark, `<text x="${x + 40}" y="${y + 15}" font-size="13" fill="${c('text')}">${escape(name)}</text>`);
      x += wide;
    }
    y += 22;
  }
  y += 4;
  write(p.source, 12, 400, c('soft'));
  const full = { width: width + pad * 2, height: Math.ceil(y + pad) };
  return {
    ...full,
    svg: `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="${full.width}" height="${full.height}" viewBox="0 0 ${full.width} ${full.height}" font-family="'JetBrains Mono','JetBrains Mono Variable',Consolas,monospace"><rect width="100%" height="100%" fill="${c('panel')}"/>${out.join('')}</svg>`,
  };
}

export async function save(kind: string, p: Picture): Promise<void> {
  if (kind === 'json')
    return download(
      `${p.name}.json`,
      new Blob([JSON.stringify({ title: p.title, scope: p.lines, source: p.source, values: records(p) }, null, 2)], {
        type: 'application/json',
      }),
    );
  if (kind === 'csv') {
    const body = records(p),
      quote = (x: unknown) => `"${String(x ?? '').replaceAll('"', '""')}"`;
    const head = ['scope', ...Object.keys(body[0]), 'source'];
    return download(
      `${p.name}.csv`,
      new Blob(
        [
          '\uFEFF',
          [head, ...body.map((r) => [p.lines.join(' '), ...Object.values(r), p.source])].map((r) => r.map(quote).join(',')).join('\r\n'),
        ],
        { type: 'text/csv' },
      ),
    );
  }
  const { svg, width, height } = compose(p);
  const file = new Blob([svg], { type: 'image/svg+xml' });
  if (kind === 'svg') return download(`${p.name}.svg`, file);
  const image = new Image();
  image.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
  await image.decode();
  const canvas = Object.assign(document.createElement('canvas'), { width: width * 2, height: height * 2 });
  canvas.getContext('2d')!.drawImage(image, 0, 0, canvas.width, canvas.height);
  canvas.toBlob((blob) => {
    if (blob) download(`${p.name}.png`, blob);
  }, 'image/png');
}
