import { metrics } from './data';
import type { Lang } from './i18n';

type Words = Record<Lang, string>;
/** The name of a metric, and one plain sentence for someone who sees it for the first time. Unit, direction and precision come from the data set. */
const w = (en: string, vi: string, enHelp: string, viHelp: string): { name: Words; help: Words } => ({
  name: { en, vi },
  help: { en: enHelp, vi: viHelp },
});
const heard = (q: string, enHelp: string, viHelp: string) =>
  w(
    `Until heard, ${q} (ms)`,
    `Tới khi nghe thấy, ${q} (ms)`,
    `From sending the command until you hear the change. ${enHelp}`,
    `Từ lúc gửi lệnh tới khi nghe thấy thay đổi. ${viHelp}`,
  );
const answer = (q: string, enHelp: string, viHelp: string) =>
  w(
    `Until answered, ${q} (ms)`,
    `Tới khi có trả lời, ${q} (ms)`,
    `From sending the command until the program replies. ${enHelp}`,
    `Từ lúc gửi lệnh tới khi chương trình trả lời. ${viHelp}`,
  );
const HALF = ['Half the tries were faster.', 'Một nửa số lần nhanh hơn số này.'] as const;
const P95 = ['95 of 100 tries were faster.', '95 trên 100 lần nhanh hơn số này.'] as const;
const P99 = ['99 of 100 tries were faster.', '99 trên 100 lần nhanh hơn số này.'] as const;

const WORDS = {
  cores: w('CPU (cores)', 'CPU (nhân)', 'Processor time in use. 1 is one full core.', 'Mức dùng CPU. 1 là dùng trọn một nhân.'),
  pss: w(
    'Memory (MiB)',
    'RAM (MiB)',
    'Total memory of all processes. Shared parts count once (PSS).',
    'Tổng RAM của mọi tiến trình. Phần dùng chung chỉ tính một lần (PSS).',
  ),
  audio_delivered: w(
    'Music heard (%)',
    'Nhạc nghe được (%)',
    'How much of the music arrived. Silence sent to fill a gap does not count.',
    'Tỷ lệ nhạc tới nơi. Phần im lặng chèn vào chỗ thiếu thì không tính.',
  ),
  packets_delivered: w(
    'Packets delivered (%)',
    'Gói tới nơi (%)',
    'Share of the sound packets that arrived, whether they held music or silence.',
    'Tỷ lệ gói âm thanh tới nơi, dù bên trong là nhạc hay im lặng.',
  ),
  dave_share: w(
    'Encrypted with DAVE (%)',
    'Được mã hóa DAVE (%)',
    'Share of the arrived packets that were encrypted end to end.',
    'Tỷ lệ gói được mã hóa đầu cuối, tính trên các gói đã tới nơi.',
  ),
  undecryptable: w(
    'Packets that could not be decrypted',
    'Gói không giải mã được',
    'Packets that arrived but could not be opened by the listener.',
    'Gói đã tới nhưng người nghe không mở được.',
  ),
  lost: w('Lost packets', 'Gói bị mất', 'Packets missing from the number sequence.', 'Gói bị thiếu trong dãy số thứ tự.'),
  interval_p99: w(
    'Time between packets, p99 (ms)',
    'Thời gian giữa hai gói, p99 (ms)',
    'A packet should leave every 20 ms. 99 of 100 waits were shorter than this.',
    'Cứ 20 ms phải có một gói. 99 trên 100 lần chờ ngắn hơn mức này.',
  ),
  longest_gap: w(
    'Longest gap (ms)',
    'Khoảng ngắt dài nhất (ms)',
    'The longest wait between two packets. Long gaps can be heard as a dropout.',
    'Lần chờ lâu nhất giữa hai gói. Khoảng ngắt dài có thể nghe như bị mất tiếng.',
  ),
  gaps_over_40ms: w(
    'Gaps over 40 ms',
    'Số khoảng ngắt trên 40 ms',
    'How often a packet came 20 ms late or more.',
    'Số lần một gói tới trễ từ 20 ms trở lên.',
  ),
  kbps: w(
    'Bitrate sent (kbps)',
    'Bitrate gửi đi (kbps)',
    'How much sound data was sent per second. More is not better by itself.',
    'Lượng dữ liệu âm thanh gửi mỗi giây. Nhiều hơn chưa chắc đã tốt hơn.',
  ),
  errors: w('Players that failed', 'Player bị lỗi', 'Players that reported an error.', 'Số player báo lỗi.'),
  underruns: w(
    'Pieces of silence put in',
    'Số đoạn im lặng phải chèn',
    'Pieces of 20 ms sent as silence because the music was not ready.',
    'Số đoạn 20 ms phải thay bằng im lặng vì nhạc chưa kịp sẵn sàng.',
  ),
  damaged: w('Damaged packets', 'Gói hỏng', 'Packets that arrived but could not be read.', 'Gói đã tới nhưng không đọc được.'),
  first_audio_p50: w(
    'First sound, p50 (ms)',
    'Âm đầu tiên, p50 (ms)',
    `From joining the room until the first sound. ${HALF[0]}`,
    `Từ lúc vào phòng tới âm đầu tiên. ${HALF[1]}`,
  ),
  threads: w('Threads', 'Số luồng', 'How many threads the program runs.', 'Số luồng chương trình đang chạy.'),
  wakeups: w(
    'Wakeups per second',
    'Số lần thức mỗi giây',
    'How often the program woke up to do something.',
    'Số lần chương trình thức dậy để làm việc.',
  ),
  ready: w(
    'Ready, files in cache (ms)',
    'Sẵn sàng, file có sẵn trong cache (ms)',
    'From launch until it accepts commands, with its files already cached.',
    'Từ lúc chạy tới khi nhận được lệnh, file đã có sẵn trong cache.',
  ),
  ready_cold: w(
    'Ready, files read from disk (ms)',
    'Sẵn sàng, phải đọc file từ đĩa (ms)',
    'From launch until it accepts commands, reading its files from disk.',
    'Từ lúc chạy tới khi nhận được lệnh, phải đọc file từ đĩa.',
  ),
  first_play: w(
    'First track after a cold start (ms)',
    'Bài đầu tiên sau khi khởi động (ms)',
    'From the first play command until the sound, after a start that read its files from disk.',
    'Từ lệnh play đầu tiên tới khi có tiếng. Trước đó file phải đọc từ đĩa.',
  ),
  start_cpu: w(
    'CPU time to start (s)',
    'Thời gian CPU để khởi động (giây)',
    'Processor time used until ready.',
    'Thời gian CPU phải làm việc tới khi sẵn sàng.',
  ),
  idle_pss: w('Memory while idle (MiB)', 'RAM lúc rảnh (MiB)', 'Memory used while nothing plays.', 'RAM dùng khi không phát gì.'),
  idle_cores: w('CPU while idle (cores)', 'CPU lúc rảnh (nhân)', 'Processor used while nothing plays.', 'Mức dùng CPU khi không phát gì.'),
  audible_p50: heard('p50', ...HALF),
  audible_p95: heard('p95', ...P95),
  audible_p99: heard('p99', ...P99),
  ack_p50: answer('p50', ...HALF),
  ack_p99: answer('p99', ...P99),
  refused: w(
    'Commands refused',
    'Lệnh bị từ chối',
    'Commands that the bot turned down because it was too busy.',
    'Số lệnh bot từ chối vì quá bận.',
  ),
  lookup_ms: w(
    'Time (ms)',
    'Thời gian (ms)',
    'From asking to getting a result. Failed tries are left out.',
    'Từ lúc hỏi tới khi có kết quả. Không tính lần hỏng.',
  ),
  lookup_cpu: w(
    'CPU time (ms)',
    'Thời gian CPU (ms)',
    'Processor time for one lookup.',
    'Thời gian CPU phải làm việc cho một lượt tra cứu.',
  ),
  first_byte: w(
    'Until the first byte of music (ms)',
    'Tới byte nhạc đầu tiên (ms)',
    'From asking until music data starts to arrive.',
    'Từ lúc hỏi tới khi dữ liệu nhạc bắt đầu về.',
  ),
  after_pss: w(
    'Memory after the lookups (MiB)',
    'RAM sau khi tra cứu (MiB)',
    'Memory used after all lookups of the test.',
    'RAM dùng sau mọi lần tra cứu của bài đo.',
  ),
  new_p50: w('New link, p50 (ms)', 'Link mới, p50 (ms)', `A link it has not seen before. ${HALF[0]}`, `Link chưa gặp lần nào. ${HALF[1]}`),
  new_p99: w('New link, p99 (ms)', 'Link mới, p99 (ms)', `A link it has not seen before. ${P99[0]}`, `Link chưa gặp lần nào. ${P99[1]}`),
  again_p50: w(
    'Same link again, p50 (ms)',
    'Link đã hỏi, p50 (ms)',
    `A link it has looked up before. ${HALF[0]}`,
    `Link đã từng tra cứu. ${HALF[1]}`,
  ),
  x16_rate: w(
    '16 at once, lookups per second',
    '16 cùng lúc, lượt tra cứu mỗi giây',
    'Lookups finished per second with 16 always waiting.',
    'Số lượt tra cứu xong mỗi giây khi luôn có 16 lượt đang chờ.',
  ),
  x16_p99: w(
    '16 at once, p99 (ms)',
    '16 cùng lúc, p99 (ms)',
    `With 16 lookups always waiting. ${P99[0]}`,
    `Khi luôn có 16 lượt tra cứu đang chờ. ${P99[1]}`,
  ),
  x64_rate: w(
    '64 at once, lookups per second',
    '64 cùng lúc, lượt tra cứu mỗi giây',
    'Lookups finished per second with 64 always waiting.',
    'Số lượt tra cứu xong mỗi giây khi luôn có 64 lượt đang chờ.',
  ),
  x64_p99: w(
    '64 at once, p99 (ms)',
    '64 cùng lúc, p99 (ms)',
    `With 64 lookups always waiting. ${P99[0]}`,
    `Khi luôn có 64 lượt tra cứu đang chờ. ${P99[1]}`,
  ),
  x64_cpu: w(
    '64 at once, CPU per lookup (ms)',
    '64 cùng lúc, CPU mỗi lượt tra cứu (ms)',
    'Processor time for each lookup.',
    'Thời gian CPU phải làm việc cho mỗi lượt tra cứu.',
  ),
  x64_pss: w(
    '64 at once, memory afterwards (MiB)',
    '64 cùng lúc, RAM sau đó (MiB)',
    'Memory used when the test was over.',
    'RAM dùng khi bài đo kết thúc.',
  ),
  snr: w(
    'Likeness to the original (dB)',
    'Độ giống bản gốc (dB)',
    'How close the sound wave is to the original file.',
    'Sóng âm gần với file gốc tới mức nào.',
  ),
  spectral: w(
    'Tone difference (dB)',
    'Độ lệch âm sắc (dB)',
    'How far the mix of low and high tones is from the original file.',
    'Cân bằng giữa âm trầm và âm cao lệch bao nhiêu so với file gốc.',
  ),
} as const;
export type Metric = keyof typeof WORDS;
export const metric = (id: Metric) => ({ ...WORDS[id], ...metrics[id] });

/** These count failures or completeness themselves, so an incomplete run still has a fair place. */
export const COUNTS_FAILURE: ReadonlySet<string> = new Set([
  'audio_delivered',
  'packets_delivered',
  'errors',
  'refused',
  'undecryptable',
  'lost',
  'damaged',
  'underruns',
  'dave_share',
]);
