import * as specs from './figures';
import type { Spec, Text } from './views';

/** `source` goes into saved pictures. `extra` is what the table about a measurement does not already say. */
type Entry = {
  id: string;
  spec: Spec;
  title: Text;
  context?: Text;
  notes?: { mark: string; text: Text }[];
  source: Text;
  extra?: Text;
  method?: string;
};
const T = (en: string, vi: string): Text => ({ en, vi });
const THREE = T('Median of 3 runs, no DAVE.', 'Trung vị của 3 lượt đo, không bật DAVE.');
const DAYS = T(
  'Median of 3 runs, no DAVE. Serenya was measured on 31 December, the others on 29 December on the same machine.',
  'Trung vị của 3 lượt đo, không bật DAVE. Serenya đo ngày 31/12, các chương trình khác đo ngày 29/12 trên cùng máy.',
);
const EARLIER = T(
  'Median of 3 runs, playback engine alone. Serenya was the pre-release build of 28 December (46aaa0f).',
  'Trung vị của 3 lượt đo, chỉ đo phần phát nhạc. Serenya là bản thử ngày 28/12 (46aaa0f).',
);

export const captions = {
  engineLoad: {
    extra: T(
      'The 800 and 1000 player runs were made separately, with the pre-release build of 28 December (46aaa0f), so they are not joined to the other lines.',
      'Hai mức 800 và 1000 player được đo riêng, với bản thử ngày 28/12 (46aaa0f), nên không nối chung vào các đường còn lại.',
    ),
    id: 'engine-load',
    spec: specs.engineLoad,
    title: T('Load by number of players', 'Mức tải theo số player'),
    context: T(
      'When re-encoding, each program used its own default bitrate. It is in the metric menu.',
      'Khi mã hóa lại, mỗi chương trình dùng bitrate mặc định của mình. Bạn có thể xem bitrate đó trong danh sách chỉ số.',
    ),
    notes: [
      {
        mark: '**',
        text: T(
          'The 10 player runs come right after the start, while the code that started Serenya is still in memory. In a separate check with the same 10 players it fell from 18.8 to 8.7 MiB within 90 seconds, while RezaletLink stayed at about 17 MiB (median of 3 runs).',
          'Mức 10 player được đo ngay sau khi bật, lúc phần mã khởi động của Serenya vẫn còn chiếm RAM. Trong một bài đo riêng, vẫn với 10 player đó, sau 90 giây Serenya giảm từ 18.8 xuống 8.7 MiB, còn RezaletLink vẫn ở khoảng 17 MiB (trung vị của 3 lượt).',
        ),
      },
    ],
    source: T(
      'Median of 3 runs, no DAVE. Serenya was measured on 31 December, the others on 29 December. The 800 and 1000 player runs used the pre-release build of 28 December (46aaa0f).',
      'Trung vị của 3 lượt đo, không bật DAVE. Serenya đo ngày 31/12, các chương trình khác đo ngày 29/12. Mức 800 và 1000 player dùng bản thử ngày 28/12 (46aaa0f).',
    ),
  },
  engineEqual: {
    id: 'engine-equal',
    spec: specs.engineEqual,
    title: T('Re-encoding at the same bitrate', 'Mã hóa lại ở cùng bitrate'),
    context: T(
      "Lavalink has no bitrate setting, so every program was set to Lavalink's level. NodeLink was set to 99 kbps but sent less.",
      'Lavalink không cho chỉnh bitrate, nên các chương trình khác được chỉnh theo mức của Lavalink. NodeLink được đặt 99 kbps nhưng thực tế gửi ít hơn.',
    ),
    source: THREE,
  },
  engineCommands: {
    extra: T('Times until heard use all samples of the 3 runs together.', 'Độ trễ âm thanh được tính trên toàn bộ mẫu của cả 3 lượt đo.'),
    id: 'engine-commands',
    spec: specs.engineCommands,
    title: T('Time from a command to the sound', 'Thời gian từ lúc gõ lệnh tới khi nghe thấy'),
    context: T(
      '"Until heard" stops at the first packet that sounds different. "Until answered" stops at the reply.',
      '"Độ trễ âm thanh" tính tới gói đầu tiên mà tiếng đã thay đổi. "Độ trễ phản hồi" tính tới khi chương trình báo đã nhận lệnh.',
    ),
    notes: [
      {
        mark: '*',
        text: T(
          'Serenya answers play once it has asked for the voice channel, read the song and queued it. RezaletLink is given a voice connection and answers when the command arrives, so those two answers do not measure the same work.',
          'Với lệnh play, Serenya chỉ phản hồi sau khi đã xin vào phòng, đọc thông tin bài và xếp bài vào hàng đợi. RezaletLink thì có sẵn kết nối thoại và phản hồi ngay khi nhận lệnh, nên hai con số này không đo cùng một việc.',
        ),
      },
    ],
    source: T(
      'Heard times come from all samples of 3 runs together, answers are the median of the runs. Of 150 tries each, NodeLink missed 51 seeks and 2 resumes. Serenya was measured on 31 December, the others on 29 December.',
      'Độ trễ âm thanh được tính trên toàn bộ mẫu của cả 3 lượt đo, độ trễ phản hồi là trung vị của các lượt. Mỗi lệnh thử 150 lần, NodeLink có 51 lần seek và 2 lần resume không thành công. Serenya đo ngày 31/12, các chương trình khác đo ngày 29/12.',
    ),
  },
  engineStart: {
    id: 'engine-start',
    spec: specs.engineStart,
    title: T('Start and idle', 'Khởi động và khi không phát nhạc'),
    source: DAYS,
  },
  engineLeft: {
    id: 'engine-left',
    spec: specs.engineLeft,
    title: T('Memory kept after everyone left', 'RAM còn chiếm sau khi mọi người rời phòng'),
    source: DAYS,
  },
  engineLimits: {
    extra: T('Nothing was killed for lack of memory.', 'Không chương trình nào bị hệ thống tắt vì thiếu RAM.'),
    id: 'engine-limits',
    spec: specs.engineLimits,
    title: T('On a small server', 'Trên máy cấu hình thấp'),
    context: T(
      'The container got only this much CPU and memory. Opus sent as is.',
      'Container chỉ được cấp đúng lượng CPU và RAM ghi ở đây. Nhạc là Opus, phát thẳng.',
    ),
    source: T(
      'Median of 3 runs. No program was killed for lack of memory. Serenya was measured on 31 December, the others on 29 December.',
      'Trung vị của 3 lượt đo. Không chương trình nào bị hệ thống tắt vì thiếu RAM. Serenya đo ngày 31/12, các chương trình khác đo ngày 29/12.',
    ),
  },
  botLoad: {
    id: 'bot-load',
    spec: specs.botLoad,
    title: T('Load by number of players', 'Mức tải theo số player'),
    context: T(
      'When re-encoding, each bot used its own default bitrate. It is in the metric menu.',
      'Khi mã hóa lại, mỗi bot dùng bitrate mặc định của mình. Bạn có thể xem bitrate đó trong danh sách chỉ số.',
    ),
    source: T(
      'Median of 3 runs, no DAVE. Serenya was measured on 31 December, the others on 29 December. Bitrates differ between the bots and are in the metric menu.',
      'Trung vị của 3 lượt đo, không bật DAVE. Serenya đo ngày 31/12, các bot khác đo ngày 29/12. Mỗi bot dùng một mức bitrate khác nhau, xem trong danh sách chỉ số.',
    ),
  },
  botCommands: {
    extra: T('Times until heard use all samples of the 3 runs together.', 'Độ trễ âm thanh được tính trên toàn bộ mẫu của cả 3 lượt đo.'),
    id: 'bot-commands',
    spec: specs.botCommands,
    title: T('Time from a command to the sound', 'Thời gian từ lúc gõ lệnh tới khi nghe thấy'),
    context: T(
      'Bots that lack a command are not shown for it. MusicBot has no stop or filter, Muse has no filter. The sound never changed after a replay on MusicBot or a seek on Muse.',
      'Bot nào không có lệnh thì không xuất hiện trong kết quả của lệnh đó: MusicBot không có stop và filter, Muse không có filter. Lệnh replay của MusicBot và lệnh seek của Muse không làm âm thanh thay đổi.',
    ),
    source: T(
      'Heard times come from all samples of 3 runs together, answers are the median of the runs. Serenya was measured on 31 December, the others on 29 December.',
      'Độ trễ âm thanh được tính trên toàn bộ mẫu của cả 3 lượt đo, độ trễ phản hồi là trung vị của các lượt. Serenya đo ngày 31/12, các bot khác đo ngày 29/12.',
    ),
  },
  botStart: { id: 'bot-start', spec: specs.botStart, title: T('Start and idle', 'Khởi động và khi không phát nhạc'), source: DAYS },
  dave: {
    extra: T('Not tested on live Discord.', 'Chưa thử trên Discord thật.'),
    id: 'dave-cost',
    spec: specs.dave,
    title: T('With and without DAVE', 'Bật và tắt DAVE'),
    method: 'dave',
    context: T(
      'This tool counts packets and does not check the sound inside them. Compare only within this chart: this tool reports higher CPU than the main one, and the reason is not known.',
      'Công cụ này chỉ đếm gói, không kiểm tra âm thanh bên trong. Bạn chỉ nên so các số trong cùng biểu đồ này, vì nó cho kết quả CPU cao hơn công cụ đo chính mà chưa rõ lý do.',
    ),
    source: T(
      'Median of 3 runs. Measured with a modified copy of rl-tools, the test tool published by RezaletLink, against a simulated Discord. Not tested on live Discord.',
      'Trung vị của 3 lượt đo. Đo bằng rl-tools, công cụ do RezaletLink công bố, có chỉnh sửa, trên Discord giả lập. Chưa thử trên Discord thật.',
    ),
  },
  daveOwn: {
    id: 'dave-own',
    spec: specs.daveOwn,
    title: T('Driven by rl-tools itself', 'Để rl-tools tự điều khiển'),
    method: 'dave',
    context: T(
      "rl-tools can only drive servers with the Lavalink API, so Serenya is not here. It counts one of NodeLink's processes only, so that CPU value is left out.",
      'rl-tools chỉ điều khiển được server có API kiểu Lavalink, nên ở đây không có Serenya. Với NodeLink, nó chỉ đếm được một tiến trình, nên số CPU của NodeLink không được đưa vào.',
    ),
    source: T('Median of 3 runs.', 'Trung vị của 3 lượt đo.'),
  },
  resolver: {
    extra: T('Times depend on the network and the hour.', 'Kết quả phụ thuộc vào mạng và thời điểm đo.'),
    id: 'resolver-lookup',
    spec: specs.resolver,
    title: T('Lookups on the real services', 'Tra cứu trên các dịch vụ thật'),
    method: 'resolvers',
    context: T(
      'Tools that cannot do a lookup are not shown for it. Resonare kept its connections warm, as it does inside Serenya. The others ran with their defaults.',
      'Công cụ nào không hỗ trợ một loại tra cứu thì không xuất hiện trong kết quả của loại đó. Resonare giữ sẵn kết nối, giống như khi chạy trong Serenya. Các công cụ khác chạy với cấu hình mặc định.',
    ),
    source: T(
      'Median of the successful lookups over 5 rounds. Times depend on the network and the hour.',
      'Trung vị của các lần tra thành công trong 5 vòng đo. Kết quả phụ thuộc vào mạng và thời điểm đo.',
    ),
  },
  resolverStart: {
    id: 'resolver-start',
    spec: specs.resolverStart,
    title: T('Start and memory of the lookup tools', 'Khởi động và RAM của các công cụ tìm nhạc'),
    method: 'resolvers',
    source: T('Median of 5 rounds.', 'Trung vị của 5 vòng đo.'),
  },
  bandcamp: {
    id: 'bandcamp',
    spec: specs.bandcamp,
    title: T('Bandcamp', 'Bandcamp'),
    method: 'resolvers',
    context: T(
      'From this network, yt-dlp was stopped by a bot check on every try. For one search term, no program found anything.',
      'Trên mạng dùng để đo, yt-dlp lần nào cũng bị trang chống bot chặn. Có một từ khóa mà không chương trình nào tìm ra kết quả.',
    ),
    source: T('Median of the successful lookups over 5 rounds.', 'Trung vị của các lần tra thành công trong 5 vòng đo.'),
  },
  local: {
    id: 'local-lookup',
    spec: specs.local,
    title: T('Direct links without the internet', 'Link trực tiếp, không qua Internet'),
    method: 'resolvers',
    context: T(
      'Resonare ran behind a minimal HTTP server and the others as full audio servers, which favours Resonare.',
      'Resonare chỉ chạy sau một server HTTP tối giản, còn các chương trình khác là audio server đầy đủ, nên phép so sánh này có lợi cho Resonare.',
    ),
    source: T('Median of 3 runs.', 'Trung vị của 3 lượt đo.'),
  },
  quality: {
    extra: T('The music was MP3, re-encoded to Opus.', 'Nhạc nguồn là MP3, được mã hóa lại sang Opus.'),
    id: 'quality',
    spec: specs.quality,
    title: T('Compared with the original file', 'So với file gốc'),
    context: T(
      'A program compared the sound that arrived with the original. Nobody listened to it.',
      'Phần mềm so âm thanh nhận được với file gốc, không có người nghe thử.',
    ),
    source: T('Median of 3 runs, MP3 re-encoded to Opus.', 'Trung vị của 3 lượt đo, MP3 mã hóa lại sang Opus.'),
  },
  tuning: {
    id: 'tuning',
    spec: specs.tuning,
    title: T('Load before and after', 'Mức tải trước và sau'),
    context: T(
      'The two versions were measured on different days, which moves CPU by several percent. In 6 more runs in turns on one evening, both used 0.44 cores with 1000 players.',
      'Hai bản được đo khác ngày, nên CPU có thể lệch vài phần trăm. Trong 6 lượt đo thêm, chạy xen kẽ cùng một buổi tối, cả hai đều dùng 0.44 nhân ở 1000 player.',
    ),
    source: T(
      'Serenya 2.0.0 before, measured on 29 December, and 2.1.0 after, measured on 31 December. Playback engine alone, without Discord commands.',
      'Cột "Trước" là Serenya 2.0.0, đo ngày 29/12. Cột "Sau" là 2.1.0, đo ngày 31/12. Chỉ đo phần phát nhạc, không qua lệnh Discord.',
    ),
    method: 'tuning',
  },
  tuningCommands: {
    extra: T('600 tries per command, 1600 with every room at once.', 'Mỗi lệnh thử 600 lần, riêng khi mọi phòng bấm cùng lúc là 1600 lần.'),
    id: 'tuning-commands',
    spec: specs.tuningCommands,
    title: T('Commands before and after', 'Tốc độ lệnh trước và sau'),
    source: T(
      '600 tries per command, 1600 with every room at once. Serenya 2.0.0 before and 2.1.0 after, the whole bot, run in turns.',
      'Mỗi lệnh thử 600 lần, riêng khi mọi phòng bấm cùng lúc là 1600 lần. Đo trên cả bot, chạy xen kẽ. Cột "Trước" là Serenya 2.0.0, cột "Sau" là 2.1.0.',
    ),
    method: 'tuning',
  },
  codecs: {
    id: 'codecs',
    spec: specs.codecs,
    title: T('By source format', 'Theo định dạng nguồn'),
    source: T(
      'Serenya 2.0.0 before and the pre-release build of 28 December (46aaa0f) after. Playback engine alone, without Discord commands.',
      'Cột "Trước" là Serenya 2.0.0, cột "Sau" là bản thử ngày 28/12 (46aaa0f). Chỉ đo phần phát nhạc, không qua lệnh Discord.',
    ),
    method: 'tuning',
  },
  mix: {
    id: 'mix',
    spec: specs.mix,
    title: T('Mixed workloads', 'Vừa phát thẳng vừa mã hóa lại'),
    source: EARLIER,
    method: 'tuning',
  },
  complexity: {
    id: 'complexity',
    spec: specs.complexity,
    title: T('Re-encoding at lower complexity', 'Mã hóa lại với complexity thấp hơn'),
    source: EARLIER,
    method: 'tuning',
  },
  mixers: {
    id: 'mixers',
    spec: specs.mixers,
    title: T('Mixers per thread', 'Số mixer trên mỗi luồng'),
    context: T(
      'Serenya uses 16 mixers per thread. More was not tried with re-encoding, so the default stays.',
      'Mặc định Serenya chạy 16 mixer trên mỗi luồng. Mức cao hơn chưa được thử với nhạc phải mã hóa lại, nên mặc định vẫn giữ nguyên.',
    ),
    source: EARLIER,
    method: 'tuning',
  },
} satisfies Record<string, Entry>;

export type Name = keyof typeof captions;
export const entry = (name: Name): Entry => captions[name];

/** The pages of a snapshot, in the order of the menu. */
export const sections = {
  'music-bots': { key: 'bots', figures: ['botLoad', 'botCommands', 'botStart'] },
  'audio-engines': { key: 'engines', figures: ['engineLoad', 'engineEqual', 'engineCommands', 'engineStart', 'engineLeft'] },
  resolvers: { key: 'resolvers', figures: ['resolver', 'bandcamp', 'local', 'resolverStart'] },
  'audio-quality': { key: 'quality', figures: ['quality'] },
  'dave-validation': { key: 'dave', figures: ['dave', 'daveOwn'] },
  reliability: { key: 'reliability', figures: ['engineLimits'] },
  'optimization-history': { key: 'tuning', figures: ['tuning', 'tuningCommands', 'codecs', 'mix', 'complexity', 'mixers'] },
} as const satisfies Record<string, { key: string; figures: Name[] }>;
export type Section = keyof typeof sections;
