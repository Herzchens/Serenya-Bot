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
    `Độ trễ âm thanh, ${q} (ms)`,
    `From sending the command until you hear the change. ${enHelp}`,
    `Tính từ lúc gửi lệnh tới khi nghe thấy âm thanh thay đổi. ${viHelp}`,
  );
const answer = (q: string, enHelp: string, viHelp: string) =>
  w(
    `Until answered, ${q} (ms)`,
    `Độ trễ phản hồi, ${q} (ms)`,
    `From sending the command until the program replies. ${enHelp}`,
    `Tính từ lúc gửi lệnh tới khi chương trình báo đã nhận. ${viHelp}`,
  );
const HALF = ['Half the tries were faster.', 'Một nửa số lần thử nhanh hơn mức này.'] as const;
const P95 = ['95 of 100 tries were faster.', 'Cứ 100 lần thử thì 95 lần nhanh hơn mức này.'] as const;
const P99 = ['99 of 100 tries were faster.', 'Cứ 100 lần thử thì 99 lần nhanh hơn mức này.'] as const;

const WORDS = {
  cores: w('CPU (cores)', 'CPU (nhân)', 'Processor time in use. 1 is one full core.', 'Lượng CPU đang dùng. 1 nghĩa là dùng hết một nhân.'),
  pss: w(
    'Memory (MiB)',
    'RAM (MiB)',
    'Total memory of all processes. Shared parts count once (PSS).',
    'Tổng RAM của mọi tiến trình, phần dùng chung chỉ tính một lần (PSS).',
  ),
  audio_delivered: w(
    'Music heard (%)',
    'Nhạc nghe được (%)',
    'How much of the music arrived. Silence sent to fill a gap does not count.',
    'Tỷ lệ nhạc tới được tai người nghe. Đoạn im lặng chèn vào chỗ thiếu không được tính.',
  ),
  packets_delivered: w(
    'Packets delivered (%)',
    'Gói tới nơi (%)',
    'Share of the sound packets that arrived, whether they held music or silence.',
    'Tỷ lệ gói âm thanh tới nơi, bất kể bên trong là nhạc hay im lặng.',
  ),
  dave_share: w(
    'Encrypted with DAVE (%)',
    'Đã mã hóa bằng DAVE (%)',
    'Share of the arrived packets that were encrypted end to end.',
    'Tỷ lệ gói được mã hóa đầu cuối trong số gói đã tới nơi.',
  ),
  undecryptable: w(
    'Packets that could not be decrypted',
    'Gói không giải mã được',
    'Packets that arrived but could not be opened by the listener.',
    'Gói đã tới nhưng phía người nghe không giải mã được.',
  ),
  lost: w('Lost packets', 'Gói bị mất', 'Packets missing from the number sequence.', 'Gói không tới nơi, phát hiện qua số thứ tự bị nhảy.'),
  interval_p99: w(
    'Time between packets, p99 (ms)',
    'Khoảng cách giữa hai gói, p99 (ms)',
    'A packet should leave every 20 ms. 99 of 100 waits were shorter than this.',
    'Đúng ra cứ 20 ms phải có một gói. Cứ 100 lần chờ thì 99 lần ngắn hơn mức này.',
  ),
  longest_gap: w(
    'Longest gap (ms)',
    'Lần khựng dài nhất (ms)',
    'The longest wait between two packets. Long gaps can be heard as a dropout.',
    'Lần phải chờ gói tiếp theo lâu nhất. Khựng lâu thì người nghe sẽ thấy mất tiếng.',
  ),
  gaps_over_40ms: w(
    'Gaps over 40 ms',
    'Số lần khựng trên 40 ms',
    'How often a packet came 20 ms late or more.',
    'Số lần một gói tới trễ từ 20 ms trở lên.',
  ),
  kbps: w(
    'Bitrate sent (kbps)',
    'Bitrate gửi đi (kbps)',
    'How much sound data was sent per second. More is not better by itself.',
    'Lượng dữ liệu âm thanh gửi đi mỗi giây. Gửi nhiều hơn chưa chắc đã hay hơn.',
  ),
  errors: w('Players that failed', 'Player bị lỗi', 'Players that reported an error.', 'Số player báo lỗi.'),
  underruns: w(
    'Pieces of silence put in',
    'Số đoạn im lặng phải chèn vào',
    'Pieces of 20 ms sent as silence because the music was not ready.',
    'Số đoạn 20 ms phải phát im lặng vì nhạc chưa kịp tới.',
  ),
  damaged: w('Damaged packets', 'Gói hỏng', 'Packets that arrived but could not be read.', 'Gói đã tới nhưng không đọc được.'),
  first_audio_p50: w(
    'First sound, p50 (ms)',
    'Có tiếng sau khi vào phòng, p50 (ms)',
    `From joining the room until the first sound. ${HALF[0]}`,
    `Tính từ lúc vào phòng tới khi có tiếng đầu tiên. ${HALF[1]}`,
  ),
  threads: w('Threads', 'Số luồng', 'How many threads the program runs.', 'Số luồng mà chương trình đang chạy.'),
  wakeups: w(
    'Wakeups per second',
    'Số lần thức dậy mỗi giây',
    'How often the program woke up to do something.',
    'Số lần chương trình đang nghỉ phải thức dậy để làm việc.',
  ),
  ready: w(
    'Ready, files in cache (ms)',
    'Khởi động, file đã có trong cache (ms)',
    'From launch until it accepts commands, with its files already cached.',
    'Tính từ lúc bật tới khi nhận được lệnh, khi các file của chương trình đã có trong cache.',
  ),
  ready_cold: w(
    'Ready, files read from disk (ms)',
    'Khởi động, đọc file từ ổ đĩa (ms)',
    'From launch until it accepts commands, reading its files from disk.',
    'Tính từ lúc bật tới khi nhận được lệnh, khi phải đọc các file của chương trình từ ổ đĩa.',
  ),
  first_play: w(
    'First track after a cold start (ms)',
    'Bài đầu tiên sau khi khởi động (ms)',
    'From the first play command until the sound, after a start that read its files from disk.',
    'Tính từ lệnh play đầu tiên tới khi có tiếng, với chương trình vừa khởi động từ ổ đĩa.',
  ),
  start_cpu: w(
    'CPU time to start (s)',
    'Thời gian CPU để khởi động (giây)',
    'Processor time used until ready.',
    'Tổng thời gian CPU dùng cho việc khởi động.',
  ),
  idle_pss: w(
    'Memory while idle (MiB)',
    'RAM khi không phát nhạc (MiB)',
    'Memory used while nothing plays.',
    'Lượng RAM chiếm khi không phát gì.',
  ),
  idle_cores: w(
    'CPU while idle (cores)',
    'CPU khi không phát nhạc (nhân)',
    'Processor used while nothing plays.',
    'Lượng CPU dùng khi không phát gì.',
  ),
  audible_p50: heard('p50', ...HALF),
  audible_p95: heard('p95', ...P95),
  audible_p99: heard('p99', ...P99),
  ack_p50: answer('p50', ...HALF),
  ack_p99: answer('p99', ...P99),
  refused: w(
    'Commands refused',
    'Số lệnh bị từ chối',
    'Commands that the bot turned down because it was too busy.',
    'Số lệnh mà bot từ chối vì đang quá tải.',
  ),
  lookup_ms: w(
    'Time (ms)',
    'Thời gian (ms)',
    'From asking to getting a result. Failed tries are left out.',
    'Tính từ lúc hỏi tới khi có kết quả, không tính những lần hỏng.',
  ),
  lookup_cpu: w('CPU time (ms)', 'Thời gian CPU (ms)', 'Processor time for one lookup.', 'Thời gian CPU dùng cho một lần tra cứu.'),
  first_byte: w(
    'Until the first byte of music (ms)',
    'Bắt đầu nhận được nhạc (ms)',
    'From asking until music data starts to arrive.',
    'Tính từ lúc hỏi tới khi dữ liệu nhạc bắt đầu về.',
  ),
  after_pss: w(
    'Memory after the lookups (MiB)',
    'RAM sau khi tra cứu (MiB)',
    'Memory used after all lookups of the test.',
    'Lượng RAM chiếm sau khi tra cứu xong hết bài đo.',
  ),
  new_p50: w('New link, p50 (ms)', 'Link mới, p50 (ms)', `A link it has not seen before. ${HALF[0]}`, `Link chưa từng tra. ${HALF[1]}`),
  new_p99: w('New link, p99 (ms)', 'Link mới, p99 (ms)', `A link it has not seen before. ${P99[0]}`, `Link chưa từng tra. ${P99[1]}`),
  again_p50: w(
    'Same link again, p50 (ms)',
    'Link đã tra trước đó, p50 (ms)',
    `A link it has looked up before. ${HALF[0]}`,
    `Link đã từng được tra. ${HALF[1]}`,
  ),
  x16_rate: w(
    '16 at once, lookups per second',
    '16 lượt cùng lúc, số lượt xong mỗi giây',
    'Lookups finished per second with 16 always waiting.',
    'Số lượt tra xong mỗi giây khi lúc nào cũng có 16 lượt chạy cùng nhau.',
  ),
  x16_p99: w(
    '16 at once, p99 (ms)',
    '16 lượt cùng lúc, p99 (ms)',
    `With 16 lookups always waiting. ${P99[0]}`,
    `Khi lúc nào cũng có 16 lượt chạy cùng nhau. ${P99[1]}`,
  ),
  x64_rate: w(
    '64 at once, lookups per second',
    '64 lượt cùng lúc, số lượt xong mỗi giây',
    'Lookups finished per second with 64 always waiting.',
    'Số lượt tra xong mỗi giây khi lúc nào cũng có 64 lượt chạy cùng nhau.',
  ),
  x64_p99: w(
    '64 at once, p99 (ms)',
    '64 lượt cùng lúc, p99 (ms)',
    `With 64 lookups always waiting. ${P99[0]}`,
    `Khi lúc nào cũng có 64 lượt chạy cùng nhau. ${P99[1]}`,
  ),
  x64_cpu: w(
    '64 at once, CPU per lookup (ms)',
    '64 lượt cùng lúc, CPU cho mỗi lượt (ms)',
    'Processor time for each lookup.',
    'Thời gian CPU dùng cho mỗi lượt tra cứu.',
  ),
  x64_pss: w(
    '64 at once, memory afterwards (MiB)',
    '64 lượt cùng lúc, RAM sau khi xong (MiB)',
    'Memory used when the test was over.',
    'Lượng RAM chiếm khi bài đo kết thúc.',
  ),
  snr: w(
    'Likeness to the original (dB)',
    'Độ sát bản gốc (dB)',
    'How close the sound wave is to the original file.',
    'Sóng âm giống với file gốc tới mức nào.',
  ),
  spectral: w(
    'Tone difference (dB)',
    'Độ lệch âm sắc (dB)',
    'How far the mix of low and high tones is from the original file.',
    'Tỷ lệ giữa âm trầm và âm cao lệch bao nhiêu so với file gốc.',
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
