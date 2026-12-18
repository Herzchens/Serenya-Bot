import { experiments, snapshot } from './data';
import { strings } from './i18n';
import { rules } from './rules';
import { table, type Name } from './tables';

/** The main results in a few kilobytes, for language models and for pasting into an issue. */
const part = (name: Name) => {
  const { caption, head, names, rows } = table('en', name);
  const row = (cells: string[]) => `| ${cells.join(' | ')} |`;
  return [
    caption,
    '',
    row([head, ...names]),
    row([':---', ...names.map(() => '---:')]),
    ...rows.map((r) =>
      row([r.label, ...r.cells.map((c) => [c.text, c.range && `(${c.range})`, c.notes.join(', ')].filter(Boolean).join(' '))]),
    ),
    '',
  ].join('\n');
};
const builds = (id: string) =>
  Object.entries(experiments[id].versions)
    .map(([k, v]) => `${k} ${v}`)
    .join(', ');
export const summary = `# Serenya & Resonare Benchmarks, ${snapshot}, summary

Machine: ${strings.en.machineName} Each program had 2 vCPU and up to 8 GiB.
Values are medians. Lowest and highest run in brackets.

## Before you quote a number

${rules.map((r) => `- ${r.en}`).join('\n')}

## Music bots

Builds: ${builds('bots')}.

${part('bots')}
## Audio servers

Builds: ${builds('engines')}.

${part('summary')}
## Faults

${part('faults')}`;
