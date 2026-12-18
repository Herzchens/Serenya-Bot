/** Phosphor Icons, Regular weight, MIT. Written into the page, so nothing is loaded for them. */
import archive from '@phosphor-icons/core/regular/archive.svg?raw';
import arrowRight from '@phosphor-icons/core/regular/arrow-right.svg?raw';
import books from '@phosphor-icons/core/regular/books.svg?raw';
import bookOpen from '@phosphor-icons/core/regular/book-open.svg?raw';
import caretDown from '@phosphor-icons/core/regular/caret-down.svg?raw';
import gitBranch from '@phosphor-icons/core/regular/git-branch.svg?raw';
import check from '@phosphor-icons/core/regular/check.svg?raw';
import copy from '@phosphor-icons/core/regular/copy.svg?raw';
import external from '@phosphor-icons/core/regular/arrow-square-out.svg?raw';
import database from '@phosphor-icons/core/regular/database.svg?raw';
import download from '@phosphor-icons/core/regular/download-simple.svg?raw';
import github from '@phosphor-icons/core/regular/github-logo.svg?raw';
import house from '@phosphor-icons/core/regular/house.svg?raw';
import info from '@phosphor-icons/core/regular/info.svg?raw';
import list from '@phosphor-icons/core/regular/list.svg?raw';
import lock from '@phosphor-icons/core/regular/lock-key.svg?raw';
import search from '@phosphor-icons/core/regular/magnifying-glass.svg?raw';
import minus from '@phosphor-icons/core/regular/minus.svg?raw';
import robot from '@phosphor-icons/core/regular/robot.svg?raw';
import ruler from '@phosphor-icons/core/regular/ruler.svg?raw';
import plugs from '@phosphor-icons/core/regular/plugs.svg?raw';
import sliders from '@phosphor-icons/core/regular/sliders-horizontal.svg?raw';
import speaker from '@phosphor-icons/core/regular/speaker-high.svg?raw';
import stack from '@phosphor-icons/core/regular/hard-drives.svg?raw';
import down from '@phosphor-icons/core/regular/arrow-down.svg?raw';
import up from '@phosphor-icons/core/regular/arrow-up.svg?raw';
import warning from '@phosphor-icons/core/regular/warning.svg?raw';
import failed from '@phosphor-icons/core/regular/x-circle.svg?raw';

const raw = {
  archive,
  github,
  resources: books,
  copy,
  next: arrowRight,
  glossary: bookOpen,
  open: caretDown,
  tuning: gitBranch,
  check,
  data: database,
  download,
  external,
  overview: house,
  info,
  menu: list,
  dave: lock,
  resolvers: search,
  missing: minus,
  bots: robot,
  method: ruler,
  reliability: plugs,
  options: sliders,
  quality: speaker,
  engines: stack,
  lower: down,
  higher: up,
  warning,
  failed,
};
export type Icon = keyof typeof raw;
export const icons = Object.fromEntries(
  Object.entries(raw).map(([k, v]) => [k, v.replace('<svg ', `<svg class="icon${k === 'method' ? ' level' : ''}" aria-hidden="true" `)]),
) as Record<Icon, string>;
