import { bots, engines, rows } from './data';
import type { Case, Load, Spec, Text } from './views';

const T = (en: string, vi: string): Text => ({ en, vi });
const C = (id: string, en: string, vi: string): Case => ({ id, name: T(en, vi) });
const builds = ['before', 'after'];
const LOAD = [
  'cores',
  'pss',
  'audio_delivered',
  'packets_delivered',
  'interval_p99',
  'longest_gap',
  'gaps_over_40ms',
  'kbps',
  'errors',
] as const;
const ENGINE = [
  'cores',
  'pss',
  'audio_delivered',
  'packets_delivered',
  'longest_gap',
  'gaps_over_40ms',
  'threads',
  'underruns',
  'damaged',
  'first_audio_p50',
] as const;
const START = ['idle_pss', 'ready', 'ready_cold', 'first_play', 'start_cpu', 'idle_cores', 'wakeups', 'threads'] as const;
const HEARD = ['audible_p50', 'audible_p95', 'audible_p99', 'ack_p50', 'ack_p99'] as const;
const COMMANDS = ['play', 'replay', 'skip', 'seek', 'pause', 'resume', 'filter', 'stop'];
const started = (experiment: string, systems: string[]): Spec => ({
  menu: 'workload',
  runs: 3,
  metrics: [...START],
  loads: [{ id: 'start', name: T('Start and idle', 'Khởi động và lúc rảnh'), experiment, rows: 'systems', systems }],
});
const commands = (experiment: string, systems: string[]): Spec => ({
  menu: 'command',
  runs: 3,
  metrics: [...HEARD],
  loads: COMMANDS.map((id) => ({ id, name: T(id, id), experiment, rows: 'systems', systems })),
});
const pass: Load = {
  id: 'pass',
  name: T('Opus sent as is, 10 to 600 players', 'Phát thẳng Opus, 10 đến 600 player'),
  experiment: 'engines',
  rows: 'x',
  systems: engines,
};
const mp3: Load = {
  id: 'mp3',
  name: T('MP3 re-encoded to Opus, 10 to 300 players', 'Mã hóa lại MP3 sang Opus, 10 đến 300 player'),
  experiment: 'engines',
  rows: 'x',
  systems: engines,
};

export const engineLoad: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: [...LOAD],
  loads: [
    pass,
    mp3,
    {
      id: 'top',
      name: T('Opus sent as is, 800 and 1000 players (later session)', 'Phát thẳng Opus, 800 và 1000 player (buổi đo sau)'),
      experiment: 'engines-top',
      workload: 'pass',
      rows: 'x',
      kind: 'group',
      systems: engines,
    },
  ],
};
export const engineEqual: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: ['cores', 'pss', 'audio_delivered', 'packets_delivered', 'interval_p99', 'longest_gap', 'gaps_over_40ms', 'kbps', 'errors'],
  loads: [
    {
      id: 'c6',
      name: T('99 kbps, complexity 6', '99 kbps, complexity 6'),
      experiment: 'engines-equal',
      rows: 'x',
      kind: 'group',
      systems: engines,
    },
    {
      id: 'c10',
      name: T('99 kbps, complexity 10', '99 kbps, complexity 10'),
      experiment: 'engines-equal',
      rows: 'x',
      kind: 'group',
      systems: engines,
    },
  ],
};
export const engineStart = started('engines', engines);
export const engineCommands = commands('engines', engines);
export const engineLeft: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: ['pss'],
  head: T('Seconds after', 'Số giây sau'),
  loads: [
    {
      id: 'left',
      name: T('After 600 players left', 'Sau khi 600 player rời phòng'),
      experiment: 'engines',
      rows: 'x',
      kind: 'group',
      systems: engines,
    },
  ],
};
export const engineLimits: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: ['ready', 'audio_delivered', 'packets_delivered', 'pss'],
  loads: [
    {
      id: 'half-cpu-512m',
      name: T('Half a CPU and 512 MiB, 25 players', 'Nửa CPU và 512 MiB, 25 player'),
      experiment: 'engines',
      rows: 'systems',
      systems: engines,
    },
    {
      id: 'quarter-cpu-256m',
      name: T('A quarter of a CPU and 256 MiB, 25 players', 'Một phần tư CPU và 256 MiB, 25 player'),
      experiment: 'engines',
      rows: 'systems',
      systems: engines,
    },
  ],
};

export const botLoad: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: [...LOAD],
  loads: [
    { ...pass, name: T('Opus sent as is, 1 to 50 players', 'Phát thẳng Opus, 1 đến 50 player'), experiment: 'bots', systems: bots },
    {
      ...mp3,
      name: T('MP3 re-encoded to Opus, 1 to 50 players', 'Mã hóa lại MP3 sang Opus, 1 đến 50 player'),
      experiment: 'bots',
      systems: bots,
    },
  ],
};
export const botStart = started('bots', bots);
export const botCommands = commands('bots', bots);

export const dave: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: [
    'cores',
    'pss',
    'packets_delivered',
    'dave_share',
    'interval_p99',
    'longest_gap',
    'gaps_over_40ms',
    'undecryptable',
    'lost',
    'wakeups',
    'threads',
  ],
  digits: { interval_p99: 0 },
  loads: [
    {
      id: 'pass',
      name: T('Opus sent as is, 300 players', 'Phát thẳng Opus, 300 player'),
      experiment: 'dave',
      rows: 'pairs',
      systems: engines,
      cases: [C('plain', 'Without DAVE', 'Không DAVE'), C('dave', 'With DAVE', 'Có DAVE')],
    },
  ],
};
export const daveOwn: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: ['cores', 'packets_delivered', 'dave_share', 'interval_p99', 'longest_gap', 'gaps_over_40ms', 'undecryptable', 'lost'],
  digits: { interval_p99: 0 },
  loads: [
    {
      id: 'own_dave',
      name: T('rl-tools drives the server itself, 300 players with DAVE', 'rl-tools tự điều khiển server, 300 player có DAVE'),
      experiment: 'dave',
      rows: 'systems',
      systems: engines.slice(1),
    },
  ],
};

const RESOLVERS = [...new Set(rows.filter((r) => r.experiment === 'resolvers').map((r) => r.system))];
const look = (experiment: string, cases: Case[], systems: string[]): Load[] =>
  cases.map((c) => ({ ...c, experiment, rows: 'systems', systems, counts: true }));
export const resolver: Spec = {
  menu: 'lookup',
  runs: 5,
  metrics: ['lookup_ms', 'first_byte', 'lookup_cpu'],
  loads: look(
    'resolvers',
    [
      C('audio', 'YouTube audio address, first time', 'Địa chỉ nhạc YouTube, lần đầu'),
      C('audio-again', 'YouTube audio address, same track again', 'Địa chỉ nhạc YouTube, hỏi lại cùng bài'),
      C('first-video', 'YouTube video details, first lookup after start', 'Thông tin video YouTube, lần tra đầu tiên sau khi khởi động'),
      C('video', 'YouTube video details', 'Thông tin video YouTube'),
      C('search-youtube', 'YouTube search', 'Tìm kiếm YouTube'),
      C('playlist', 'YouTube playlist', 'Playlist YouTube'),
      C('sc-track', 'SoundCloud track', 'Bài SoundCloud'),
      C('sc-search', 'SoundCloud search', 'Tìm kiếm SoundCloud'),
      C('sc-set', 'SoundCloud set', 'Danh sách SoundCloud'),
    ],
    RESOLVERS,
  ),
};
export const resolverStart: Spec = {
  menu: 'workload',
  runs: 5,
  metrics: ['idle_pss', 'after_pss', 'ready', 'start_cpu'],
  loads: [{ id: 'start', name: T('Start and memory', 'Khởi động và RAM'), experiment: 'resolvers', rows: 'systems', systems: RESOLVERS }],
};
const BANDCAMP = [
  C('bc-track', 'Track', 'Bài hát'),
  C('bc-audio', 'Audio address, first time', 'Địa chỉ nhạc, lần đầu'),
  C('bc-audio-again', 'Audio address, same track again', 'Địa chỉ nhạc, hỏi lại cùng bài'),
  C('bc-album', 'Album', 'Album'),
  C('bc-search', 'Search', 'Tìm kiếm'),
];
const session = (experiment: string, en: string, vi: string): Load[] =>
  look(experiment, BANDCAMP, RESOLVERS).map((l) => ({
    ...l,
    id: `${experiment}.${l.id}`,
    workload: l.id,
    name: T(`${l.name.en}${en}`, `${l.name.vi}${vi}`),
  }));
export const bandcamp: Spec = {
  menu: 'lookup',
  runs: 5,
  metrics: ['lookup_ms', 'lookup_cpu'],
  loads: [
    ...session('bandcamp', '', ''),
    ...session('bandcamp-first', ' (earlier session, slow Bandcamp)', ' (buổi trước, Bandcamp chậm)'),
  ],
};
export const local: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: ['new_p50', 'new_p99', 'again_p50', 'x16_rate', 'x16_p99', 'x64_rate', 'x64_p99', 'x64_cpu', 'x64_pss'],
  loads: [
    {
      id: 'direct',
      name: T('Direct links on a local server', 'Link trực tiếp trên server cục bộ'),
      experiment: 'local-lookup',
      rows: 'systems',
      systems: ['resonare', 'rezaletlink', 'lavalink', 'nodelink', 'resonare-paced'],
    },
  ],
};

export const quality: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: ['snr', 'spectral', 'kbps'],
  loads: [
    {
      id: 'default',
      name: T('Default settings of each program', 'Cấu hình mặc định của từng chương trình'),
      experiment: 'quality',
      rows: 'systems',
      systems: engines,
    },
    { id: 'c6', name: T('99 kbps, complexity 6', '99 kbps, complexity 6'), experiment: 'quality', rows: 'systems', systems: engines },
    { id: 'c10', name: T('99 kbps, complexity 10', '99 kbps, complexity 10'), experiment: 'quality', rows: 'systems', systems: engines },
  ],
};

export const tuning: Spec = {
  menu: 'workload',
  runs: 3,
  metrics: [...ENGINE],
  loads: [
    {
      id: 'pass',
      name: T('Opus sent as is, 1 to 1000 players', 'Phát thẳng Opus, 1 đến 1000 player'),
      experiment: 'tuning',
      rows: 'x',
      systems: builds,
    },
    {
      id: 'limit',
      name: T('Opus re-encoded, 100 to 200 players', 'Mã hóa lại Opus, 100 đến 200 player'),
      experiment: 'tuning',
      rows: 'x',
      kind: 'group',
      systems: builds,
    },
    {
      id: 'hog',
      name: T('Other work takes the CPU for 3 seconds', 'Một tác vụ khác chiếm CPU trong 3 giây'),
      experiment: 'tuning',
      rows: 'x',
      kind: 'group',
      systems: builds,
    },
  ],
};
export const codecs: Spec = {
  menu: 'workload',
  runs: null,
  metrics: [...ENGINE],
  loads: (
    [
      ['opus-reencode', 'Opus'],
      ['aac', 'AAC'],
      ['mp3', 'MP3'],
      ['hls-aac', 'HLS, AAC'],
      ['flac', 'FLAC'],
    ] as const
  )
    .map(([id, name]): Load => ({
      id,
      name: T(`${name}, re-encoded`, `${name}, mã hóa lại`),
      experiment: 'tuning-codecs',
      rows: 'x',
      kind: 'group',
      systems: builds,
    }))
    .concat({
      id: 'opus-dsp',
      name: T('Opus with a filter', 'Opus có bộ lọc'),
      experiment: 'tuning-codecs',
      rows: 'x',
      kind: 'group',
      systems: builds,
    }),
};
const each = (how: string): Case[] => COMMANDS.filter((c) => c !== 'replay').map((c) => C(`${how}-${c}`, c, c));
export const tuningCommands: Spec = {
  menu: 'workload',
  runs: 1,
  metrics: [...HEARD, 'refused'],
  loads: [
    {
      id: 'staggered',
      name: T('200 players, one command every 50 ms', '200 player, cách nhau 50 ms mỗi lệnh'),
      experiment: 'tuning-commands',
      rows: 'cases',
      systems: builds,
      cases: each('staggered'),
    },
    {
      id: 'together',
      name: T('200 players, all at once', '200 player, tất cả cùng lúc'),
      experiment: 'tuning-commands',
      rows: 'cases',
      systems: builds,
      cases: each('together'),
    },
  ],
};
const alone = (experiment: string, workload: string, en: string, vi: string, head: Text): Spec => ({
  menu: 'workload',
  runs: 3,
  metrics: ['cores', 'pss', 'audio_delivered', 'packets_delivered', 'longest_gap', 'threads', 'wakeups'],
  head,
  loads: [{ id: workload, name: T(en, vi), experiment, rows: 'x', kind: 'group', systems: ['after'] }],
});
export const mix = alone(
  'mix',
  'share',
  '100 players, some of them re-encoding',
  '100 player, trong đó một phần phải mã hóa lại',
  T('Re-encoding (%)', 'Mã hóa lại (%)'),
);
export const mixers = alone(
  'mixers',
  'pass',
  '1000 players, Opus sent as is',
  '1000 player, phát thẳng Opus',
  T('Mixers per thread', 'Mixer trên mỗi luồng'),
);
export const complexity = alone(
  'complexity-6',
  'encode',
  'Re-encoding at complexity 6',
  'Mã hóa lại ở complexity 6',
  T('Players', 'Player'),
);
