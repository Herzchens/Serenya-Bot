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
const THREE = T('Median of 3 runs, no DAVE.', 'Trung vị của 3 lượt, không có DAVE.');
const BUILDS = T(
  'Serenya 2f0a75a before and 0170da5 after. Playback engine alone, without Discord commands.',
  'Serenya 2f0a75a ở cột trước và 0170da5 ở cột sau. Chỉ riêng phần phát nhạc, không có lệnh Discord.',
);

export const captions = {
  engineLoad: {
    extra: T(
      'The session with 800 and 1000 players was noisier, so its values are not joined to the other lines.',
      'Buổi đo 800 và 1000 player nhiễu hơn, nên không nối vào các đường kia.',
    ),
    id: 'engine-load',
    spec: specs.engineLoad,
    title: T('Load by number of players', 'Tải theo số player'),
    context: T(
      'When re-encoding, each program used its own default bitrate. It is in the metric menu.',
      'Khi mã hóa lại, mỗi chương trình dùng bitrate mặc định của nó, xem trong mục chỉ số.',
    ),
    notes: [
      {
        mark: '**',
        text: T(
          'The 10 player runs come right after the start, while the code that started Serenya is still in memory. In a separate check it fell from 22.6 to 8.8 MiB after 90 seconds, while RezaletLink stayed at about 17 MiB.',
          'Mức 10 player được đo ngay sau khi bật, lúc phần mã khởi động của Serenya vẫn còn chiếm RAM. Trong một lần đo riêng, sau 90 giây Serenya giảm từ 22.6 xuống 8.8 MiB, còn RezaletLink vẫn ở khoảng 17 MiB.',
        ),
      },
    ],
    source: T(
      'Median of 3 runs, no DAVE. Serenya ran a day after the others, on the same machine. The 800 and 1000 player runs used Serenya 3e9c85a in a later, noisier session, so they are not joined to the other lines.',
      'Trung vị của 3 lượt, không có DAVE. Serenya đo sau các bên khác một ngày, trên cùng máy. Mức 800 và 1000 player dùng Serenya 3e9c85a trong buổi đo sau, nhiễu hơn, nên không nối vào các đường kia.',
    ),
  },
  engineEqual: {
    id: 'engine-equal',
    spec: specs.engineEqual,
    title: T('Re-encoding at the same bitrate', 'Mã hóa lại ở cùng bitrate'),
    context: T(
      "Lavalink has no bitrate setting, so every program was set to Lavalink's level. NodeLink was set to 99 kbps but sent less.",
      'Lavalink không cho đặt bitrate, nên mọi chương trình được đặt theo mức của Lavalink. NodeLink được đặt 99 kbps nhưng gửi đi ít hơn.',
    ),
    source: T('Median of 3 runs, Serenya 3e9c85a, no DAVE.', 'Trung vị của 3 lượt, Serenya 3e9c85a, không có DAVE.'),
  },
  engineCommands: {
    extra: T(
      'Times until heard use all samples of the 3 runs together.',
      'Thời gian tới khi nghe thấy tính trên mọi mẫu của 3 lượt gộp lại.',
    ),
    id: 'engine-commands',
    spec: specs.engineCommands,
    title: T('Time from a command to the sound', 'Từ lúc gửi lệnh tới khi nghe thấy'),
    context: T(
      '"Until heard" stops at the first packet that sounds different. "Until answered" stops at the reply.',
      '"Tới khi nghe thấy" dừng ở gói đầu tiên có tiếng đã đổi. "Tới khi có trả lời" dừng khi chương trình đáp lại.',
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
      'Heard times come from all samples of 3 runs together, answers are the median of the runs. Of 150 tries each, NodeLink missed 17 seeks and 5 resumes.',
      'Thời gian nghe thấy tính trên mọi mẫu của 3 lượt gộp lại, thời gian trả lời là trung vị của các lượt. Trong 150 lần thử mỗi lệnh, NodeLink hụt 17 lệnh seek và 5 lệnh resume.',
    ),
  },
  engineStart: { id: 'engine-start', spec: specs.engineStart, title: T('Start and idle', 'Khởi động và lúc rảnh'), source: THREE },
  engineLeft: {
    id: 'engine-left',
    spec: specs.engineLeft,
    title: T('Memory kept after everyone left', 'RAM còn giữ sau khi mọi người rời phòng'),
    source: THREE,
  },
  engineLimits: {
    extra: T('Nothing was killed for lack of memory.', 'Không chương trình nào bị tắt vì thiếu RAM.'),
    id: 'engine-limits',
    spec: specs.engineLimits,
    title: T('On a small server', 'Trên máy yếu'),
    context: T(
      'The container got only this much CPU and memory. Opus sent as is.',
      'Container chỉ được cấp đúng chừng này CPU và RAM. Phát thẳng Opus.',
    ),
    source: T(
      'Median of 3 runs. No program was killed for lack of memory.',
      'Trung vị của 3 lượt. Không chương trình nào bị tắt vì thiếu RAM.',
    ),
  },
  botLoad: {
    id: 'bot-load',
    spec: specs.botLoad,
    title: T('Load by number of players', 'Tải theo số player'),
    context: T(
      'When re-encoding, each bot used its own default bitrate. It is in the metric menu.',
      'Khi mã hóa lại, mỗi bot dùng bitrate mặc định của nó, xem trong mục chỉ số.',
    ),
    source: T(
      'Median of 3 runs, no DAVE. Serenya ran a day after the others, on the same machine. Bitrates differ between the bots and are in the metric menu.',
      'Trung vị của 3 lượt, không có DAVE. Serenya đo sau các bên khác một ngày, trên cùng máy. Bitrate của các bot khác nhau, xem trong mục chỉ số.',
    ),
  },
  botCommands: {
    extra: T(
      'Times until heard use all samples of the 3 runs together.',
      'Thời gian tới khi nghe thấy tính trên mọi mẫu của 3 lượt gộp lại.',
    ),
    id: 'bot-commands',
    spec: specs.botCommands,
    title: T('Time from a command to the sound', 'Từ lúc gửi lệnh tới khi nghe thấy'),
    context: T(
      'Bots that lack a command are not shown for it. MusicBot has no stop or filter, Muse has no filter. The sound never changed after a replay on MusicBot or a seek on Muse.',
      'Bot không có một lệnh thì không xuất hiện trong kết quả của lệnh đó. MusicBot không có stop và filter, Muse không có filter. Sau lệnh replay ở MusicBot và lệnh seek ở Muse, tiếng không hề đổi.',
    ),
    source: T(
      'Heard times come from all samples of 3 runs together, answers are the median of the runs.',
      'Thời gian nghe thấy tính trên mọi mẫu của 3 lượt gộp lại, thời gian trả lời là trung vị của các lượt.',
    ),
  },
  botStart: { id: 'bot-start', spec: specs.botStart, title: T('Start and idle', 'Khởi động và lúc rảnh'), source: THREE },
  dave: {
    extra: T('Not tested on live Discord.', 'Chưa thử trên Discord thật.'),
    id: 'dave-cost',
    spec: specs.dave,
    title: T('With and without DAVE', 'Có và không có DAVE'),
    method: 'dave',
    context: T(
      'This tool counts packets and does not check the sound inside them. Compare only within this chart: this tool reports higher CPU than the main one, and the reason is not known.',
      'Công cụ này đếm gói, không kiểm tra âm thanh bên trong. Chỉ nên so trong biểu đồ này: công cụ này cho số CPU cao hơn công cụ đo chính, chưa rõ lý do.',
    ),
    source: T(
      'Median of 3 runs, Serenya 3e9c85a. Measured with a modified copy of rl-tools, the test tool published by RezaletLink, against a simulated Discord. Not tested on live Discord.',
      'Trung vị của 3 lượt, Serenya 3e9c85a. Đo bằng bản đã sửa của rl-tools, công cụ đo do RezaletLink công bố, với Discord giả. Chưa thử trên Discord thật.',
    ),
  },
  daveOwn: {
    id: 'dave-own',
    spec: specs.daveOwn,
    title: T('Driven by rl-tools itself', 'Khi rl-tools tự điều khiển'),
    method: 'dave',
    context: T(
      "rl-tools can only drive servers with the Lavalink API, so Serenya is not here. It counts one of NodeLink's processes only, so that CPU value is left out.",
      'rl-tools chỉ điều khiển được server có API kiểu Lavalink, nên không có Serenya. Nó chỉ đếm một tiến trình của NodeLink, nên số CPU đó không được đưa vào.',
    ),
    source: T('Median of 3 runs.', 'Trung vị của 3 lượt.'),
  },
  resolver: {
    extra: T('Times depend on the network and the hour.', 'Thời gian phụ thuộc vào mạng và giờ đo.'),
    id: 'resolver-lookup',
    spec: specs.resolver,
    title: T('Lookups on the real services', 'Tra cứu trên dịch vụ thật'),
    method: 'resolvers',
    context: T(
      'Tools that cannot do a lookup are not shown for it. Resonare kept its connections warm, as it does inside Serenya. The others ran with their defaults.',
      'Công cụ không hỗ trợ một loại tra cứu thì không xuất hiện trong kết quả của loại đó. Resonare giữ sẵn kết nối, giống khi chạy trong Serenya. Các bên khác chạy theo mặc định.',
    ),
    source: T(
      'Median of the successful lookups over 5 rounds. Times depend on the network and the hour.',
      'Trung vị của các lượt thành công trong 5 vòng. Thời gian phụ thuộc vào mạng và giờ đo.',
    ),
  },
  resolverStart: {
    id: 'resolver-start',
    spec: specs.resolverStart,
    title: T('Start and memory of the lookup tools', 'Khởi động và RAM của các công cụ tìm nhạc'),
    method: 'resolvers',
    source: T('Median of 5 rounds.', 'Trung vị của 5 vòng.'),
  },
  bandcamp: {
    id: 'bandcamp',
    spec: specs.bandcamp,
    title: T('Bandcamp', 'Bandcamp'),
    method: 'resolvers',
    context: T(
      'From this network, yt-dlp was stopped by a bot check on every try. For one search term, no program found anything.',
      'Từ mạng này, yt-dlp lần nào cũng bị trang chống bot chặn lại. Có một từ khóa mà không chương trình nào tìm ra kết quả.',
    ),
    source: T('Median of the successful lookups over 5 rounds.', 'Trung vị của các lượt thành công trong 5 vòng.'),
  },
  local: {
    id: 'local-lookup',
    spec: specs.local,
    title: T('Direct links without the internet', 'Link trực tiếp, không qua internet'),
    method: 'resolvers',
    context: T(
      'Resonare ran behind a minimal HTTP server and the others as full audio servers, which favours Resonare.',
      'Resonare chạy sau một server HTTP tối giản, các chương trình khác là audio server đầy đủ, nên so sánh này có lợi cho Resonare.',
    ),
    source: T('Median of 3 runs.', 'Trung vị của 3 lượt.'),
  },
  quality: {
    extra: T('The music was MP3, re-encoded to Opus.', 'Nhạc là MP3, mã hóa lại sang Opus.'),
    id: 'quality',
    spec: specs.quality,
    title: T('Compared with the original file', 'So với file gốc'),
    context: T(
      'A program compared the sound that arrived with the original. Nobody listened to it.',
      'Một chương trình so sánh âm thanh nhận được với file gốc. Không có người nghe thử.',
    ),
    source: T(
      'Median of 3 runs, MP3 re-encoded to Opus. Default settings: Serenya 173e980. Equal settings: Serenya 3e9c85a.',
      'Trung vị của 3 lượt, MP3 mã hóa lại sang Opus. Cấu hình mặc định: Serenya 173e980. Cùng mức: Serenya 3e9c85a.',
    ),
  },
  tuning: {
    id: 'tuning',
    spec: specs.tuning,
    title: T('Load before and after', 'Tải trước và sau'),
    context: T(
      'The first and third workload were measured on different days, so small differences there mean nothing.',
      'Loại tải thứ nhất và thứ ba đo ở hai ngày khác nhau, nên chênh lệch nhỏ ở đó không có ý nghĩa.',
    ),
    source: BUILDS,
    method: 'tuning',
  },
  tuningCommands: {
    extra: T('600 tries per command.', '600 lần thử mỗi lệnh.'),
    id: 'tuning-commands',
    spec: specs.tuningCommands,
    title: T('Commands before and after', 'Lệnh trước và sau'),
    context: T(
      'The old build refused commands above 128 at once. The new one lets them wait in line, so its play is slower when everyone presses together.',
      'Bản cũ từ chối lệnh khi vượt 128 lệnh cùng lúc. Bản mới cho lệnh xếp hàng chờ, nên play chậm hơn khi mọi người bấm cùng lúc.',
    ),
    source: T(
      '600 tries per command. Serenya 2f0a75a before and 0170da5 after, the whole bot.',
      '600 lần thử mỗi lệnh. Serenya 2f0a75a ở cột trước và 0170da5 ở cột sau, cả bot.',
    ),
    method: 'tuning',
  },
  codecs: {
    id: 'codecs',
    spec: specs.codecs,
    title: T('By source format', 'Theo định dạng nguồn'),
    source: BUILDS,
    context: T(
      'Two or three runs per value, taken in turns. The number of runs is in the data file.',
      'Hai hoặc ba lượt cho mỗi số, đo xen kẽ. Số lượt của từng số có trong file dữ liệu.',
    ),
    method: 'tuning',
  },
  mix: {
    id: 'mix',
    spec: specs.mix,
    title: T('Mixed workloads', 'Tải hỗn hợp'),
    source: T(
      'Median of 3 runs, Serenya 0170da5, playback engine alone.',
      'Trung vị của 3 lượt, Serenya 0170da5, chỉ riêng phần phát nhạc.',
    ),
    method: 'tuning',
  },
  complexity: {
    id: 'complexity',
    spec: specs.complexity,
    title: T('Re-encoding at lower complexity', 'Mã hóa lại ở complexity thấp hơn'),
    source: T(
      'Median of 3 runs, Serenya 0170da5, playback engine alone.',
      'Trung vị của 3 lượt, Serenya 0170da5, chỉ riêng phần phát nhạc.',
    ),
    method: 'tuning',
  },
  mixers: {
    id: 'mixers',
    spec: specs.mixers,
    title: T('Mixers per thread', 'Số mixer trên mỗi luồng'),
    context: T(
      'Serenya uses 16 mixers per thread. More was not tried with re-encoding, so the default stays.',
      'Serenya dùng 16 mixer trên mỗi luồng. Mức cao hơn chưa được thử khi mã hóa lại, nên mặc định giữ nguyên.',
    ),
    source: T(
      'Median of 3 runs, Serenya 3e9c85a, playback engine alone.',
      'Trung vị của 3 lượt, Serenya 3e9c85a, chỉ riêng phần phát nhạc.',
    ),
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
