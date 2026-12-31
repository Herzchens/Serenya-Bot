import { bots, engines, experiments, find, metrics } from './data';
import { date, strings, type Lang } from './i18n';
import { COUNTS_FAILURE } from './metrics';
import { link, named, plain, type Line, type Text } from './views';

const T = (en: string, vi: string): Text => ({ en, vi });
const line = (
  label: Text,
  experiment: string,
  workload: string,
  x: number | null,
  metric: string,
  direction = metrics[metric].direction,
): Line => ({
  experiment,
  label,
  digits: metrics[metric].digits,
  direction,
  all: COUNTS_FAILURE.has(metric),
  get: (system) => find(experiment, system, workload, x, metric),
});
const builds = ['before', 'after'];

type Spec = { caption: Text; columns: string[]; lines: Line[]; head?: 'metric' | 'condition'; runs?: number };
const specs = {
  bots: {
    caption: T('Music bots, Opus sent as is. Lower is better.', 'Bot nhạc, phát thẳng Opus. Càng thấp càng tốt.'),
    columns: bots,
    runs: 3,
    lines: [
      line(T('CPU, 50 players (cores)', 'CPU, 50 player (nhân)'), 'bots', 'pass', 50, 'cores'),
      line(T('Memory, 50 players (MiB)', 'RAM, 50 player (MiB)'), 'bots', 'pass', 50, 'pss'),
      line(T('Memory while idle (MiB)', 'RAM khi không phát nhạc (MiB)'), 'bots', 'start', null, 'idle_pss'),
      line(T('Ready after start (ms)', 'Thời gian khởi động (ms)'), 'bots', 'start', null, 'ready'),
      line(T('Play until heard (ms)', 'Độ trễ âm thanh của play (ms)'), 'bots', 'play', null, 'audible_p50'),
      line(T('Skip until heard (ms)', 'Độ trễ âm thanh của skip (ms)'), 'bots', 'skip', null, 'audible_p50'),
    ],
  },
  summary: {
    caption: T(
      'Serenya and audio servers, Opus sent as is. Lower is better.',
      'Serenya và audio server, phát thẳng Opus. Càng thấp càng tốt.',
    ),
    columns: engines,
    lines: [
      line(T('CPU, 600 players (cores)', 'CPU, 600 player (nhân)'), 'engines', 'pass', 600, 'cores'),
      line(T('Memory, 600 players (MiB)', 'RAM, 600 player (MiB)'), 'engines', 'pass', 600, 'pss'),
      line(T('Memory while idle (MiB)', 'RAM khi không phát nhạc (MiB)'), 'engines', 'start', null, 'idle_pss'),
      line(T('Ready after start (ms)', 'Thời gian khởi động (ms)'), 'engines', 'start', null, 'ready'),
      line(T('Play until heard (ms)', 'Độ trễ âm thanh của play (ms)'), 'engines', 'play', null, 'audible_p50'),
      line(T('Pause until silent (ms)', 'Từ lệnh pause tới khi tắt tiếng (ms)'), 'engines', 'pause', null, 'audible_p50'),
      line(T('Filter until heard (ms)', 'Độ trễ âm thanh của filter (ms)'), 'engines', 'filter', null, 'audible_p50'),
    ],
  },
  faults: {
    caption: T(
      'When the music source breaks. Milliseconds, lower is better. Every track that was cut or went silent was playing again when the test ended.',
      'Khi nguồn nhạc gặp sự cố. Đơn vị là mili giây, càng thấp càng tốt. Mọi bài bị ngắt hoặc im giữa chừng đều phát tiếp được và vẫn đang phát khi bài đo kết thúc.',
    ),
    columns: engines,
    head: 'condition',
    lines: [
      line(
        T('Source silent for 5 s, longest gap', 'Nguồn ngừng gửi 5 giây, lần khựng dài nhất'),
        'engines',
        'silent-5s',
        null,
        'longest_gap',
      ),
      line(T('Connection cut, longest gap', 'Kết nối bị ngắt, lần khựng dài nhất'), 'engines', 'cut', null, 'longest_gap'),
      line(
        T('Source silent for 20 s, longest gap', 'Nguồn ngừng gửi 20 giây, lần khựng dài nhất'),
        'engines',
        'silent-20s',
        null,
        'longest_gap',
      ),
      line(
        T('One 503 error at the start, until heard', 'Gặp một lỗi 503 lúc mở bài, thời gian tới khi có tiếng'),
        'engines',
        'one-503',
        null,
        'recovered_after',
      ),
      line(
        T('Dead link, until the error is reported', 'Link hỏng, thời gian tới khi báo lỗi'),
        'engines',
        'dead-link',
        null,
        'answered_after',
      ),
    ],
  },
  harness: {
    caption: T(
      'The two test tools, run in turns. 300 players, Opus sent as is, no DAVE, median of 3 runs.',
      'Hai công cụ đo chạy xen kẽ. 300 player, phát thẳng Opus, tắt DAVE, trung vị của 3 lượt đo.',
    ),
    columns: engines,
    runs: 3,
    lines: [
      line(T('CPU, main tool (cores)', 'CPU, công cụ chính (nhân)'), 'harness-own', 'pass', 300, 'cores', 'none'),
      line(T('CPU, rl-tools (cores)', 'CPU, rl-tools (nhân)'), 'harness-rl', 'plain', 300, 'cores', 'none'),
      line(T('Memory, main tool (MiB)', 'RAM, công cụ chính (MiB)'), 'harness-own', 'pass', 300, 'pss', 'none'),
      line(T('Memory, rl-tools (MiB)', 'RAM, rl-tools (MiB)'), 'harness-rl', 'plain', 300, 'pss', 'none'),
      line(T('Music heard, main tool (%)', 'Nhạc nghe được, công cụ chính (%)'), 'harness-own', 'pass', 300, 'audio_delivered', 'none'),
      line(T('Packets delivered, rl-tools (%)', 'Gói tới nơi, rl-tools (%)'), 'harness-rl', 'plain', 300, 'packets_delivered', 'none'),
    ],
  },
  outage: {
    caption: T(
      'A limit on decoder threads for sources that hang. Serenya 2.0.0 before, the pre-release build of 28 December (46aaa0f) after. Playback engine alone, 3 runs for opening and 2 for playing. Lower is better, except for music heard.',
      'Giới hạn số luồng giải mã khi nguồn nhạc bị treo. Cột "Trước" là Serenya 2.0.0, cột "Sau" là bản thử ngày 28/12 (46aaa0f). Chỉ đo phần phát nhạc, 3 lượt lúc mở bài và 2 lượt lúc đang phát. Càng thấp càng tốt, trừ dòng nhạc nghe được.',
    ),
    columns: builds,
    lines: [
      line(
        T('200 tracks opened at once, until heard, p50 (ms)', 'Mở 200 bài cùng lúc, thời gian tới khi có tiếng, p50 (ms)'),
        'outage',
        'open',
        200,
        'opened_p50',
      ),
      line(
        T('200 tracks opened at once, until heard, p99 (ms)', 'Mở 200 bài cùng lúc, thời gian tới khi có tiếng, p99 (ms)'),
        'outage',
        'open',
        200,
        'opened_p99',
      ),
      line(T('Decoder threads running at once', 'Số luồng giải mã chạy cùng lúc'), 'outage', 'open', 200, 'decoders_running'),
      line(T('CPU, 1000 players, Opus as is (cores)', 'CPU, 1000 player, phát thẳng Opus (nhân)'), 'outage', 'hold-pass', 1000, 'cores'),
      line(T('CPU, 100 players, re-encoding (cores)', 'CPU, 100 player, mã hóa lại (nhân)'), 'outage', 'hold-encode', 100, 'cores'),
      line(T('Longest gap, 1000 players (ms)', 'Lần khựng dài nhất, 1000 player (ms)'), 'outage', 'hold-pass', 1000, 'longest_gap'),
      line(T('Music heard, 1000 players (%)', 'Nhạc nghe được, 1000 player (%)'), 'outage', 'hold-pass', 1000, 'audio_delivered'),
    ],
  },
} satisfies Record<string, Spec>;

export type Name = keyof typeof specs;
export function table(lang: Lang, name: Name) {
  const { caption, columns, lines, head = 'metric', runs = null }: Omit<Spec, 'runs'> & { runs?: number | null } = specs[name];
  const measured = [...new Set(lines.map((l) => date(lang, experiments[l.experiment].measured)))];
  const versioned = (id: string) => named(lang, id, lines[0].experiment);
  return {
    caption: `${caption[lang]} ${strings[lang].measured}: ${measured.join(', ')}.`,
    head: strings[lang][head],
    columns: columns.map((id) => link(lang, id, versioned(id))),
    names: columns.map(versioned),
    rows: plain(lang, columns, lines, runs),
  };
}
