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
const BUILDS = T(
  'Serenya 2f0a75a before and 0170da5 after. Playback engine alone, without Discord commands.',
  'Cột "Trước" là Serenya 2f0a75a, cột "Sau" là 0170da5. Chỉ đo phần phát nhạc, không qua lệnh Discord.',
);

export const captions = {
  engineLoad: {
    extra: T(
      'The session with 800 and 1000 players was noisier, so its values are not joined to the other lines.',
      'Hai mức 800 và 1000 player được đo trong một buổi khác, kết quả dao động nhiều hơn, nên không nối chung vào các đường còn lại.',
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
          'The 10 player runs come right after the start, while the code that started Serenya is still in memory. In a separate check it fell from 22.6 to 8.8 MiB after 90 seconds, while RezaletLink stayed at about 17 MiB.',
          'Mức 10 player được đo ngay sau khi bật, lúc phần mã khởi động của Serenya vẫn còn chiếm RAM. Trong một lần đo riêng, sau 90 giây Serenya giảm từ 22.6 xuống 8.8 MiB, còn RezaletLink vẫn ở khoảng 17 MiB.',
        ),
      },
    ],
    source: T(
      'Median of 3 runs, no DAVE. Serenya ran a day after the others, on the same machine. The 800 and 1000 player runs used Serenya 3e9c85a in a later, noisier session, so they are not joined to the other lines.',
      'Trung vị của 3 lượt đo, không bật DAVE. Serenya được đo sau các chương trình khác một ngày, trên cùng một máy. Mức 800 và 1000 player dùng Serenya 3e9c85a, đo trong một buổi khác và dao động nhiều hơn, nên không nối chung vào các đường còn lại.',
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
    source: T('Median of 3 runs, Serenya 3e9c85a, no DAVE.', 'Trung vị của 3 lượt đo, Serenya 3e9c85a, không bật DAVE.'),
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
      'Heard times come from all samples of 3 runs together, answers are the median of the runs. Of 150 tries each, NodeLink missed 17 seeks and 5 resumes.',
      'Độ trễ âm thanh được tính trên toàn bộ mẫu của cả 3 lượt đo, độ trễ phản hồi là trung vị của các lượt. Mỗi lệnh thử 150 lần, NodeLink có 17 lần seek và 5 lần resume không thành công.',
    ),
  },
  engineStart: {
    id: 'engine-start',
    spec: specs.engineStart,
    title: T('Start and idle', 'Khởi động và khi không phát nhạc'),
    source: THREE,
  },
  engineLeft: {
    id: 'engine-left',
    spec: specs.engineLeft,
    title: T('Memory kept after everyone left', 'RAM còn chiếm sau khi mọi người rời phòng'),
    source: THREE,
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
      'Median of 3 runs. No program was killed for lack of memory.',
      'Trung vị của 3 lượt đo. Không chương trình nào bị hệ thống tắt vì thiếu RAM.',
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
      'Median of 3 runs, no DAVE. Serenya ran a day after the others, on the same machine. Bitrates differ between the bots and are in the metric menu.',
      'Trung vị của 3 lượt đo, không bật DAVE. Serenya được đo sau các chương trình khác một ngày, trên cùng một máy. Mỗi bot dùng một mức bitrate khác nhau, xem trong danh sách chỉ số.',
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
      'Heard times come from all samples of 3 runs together, answers are the median of the runs.',
      'Độ trễ âm thanh được tính trên toàn bộ mẫu của cả 3 lượt đo, độ trễ phản hồi là trung vị của các lượt.',
    ),
  },
  botStart: { id: 'bot-start', spec: specs.botStart, title: T('Start and idle', 'Khởi động và khi không phát nhạc'), source: THREE },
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
      'Median of 3 runs, Serenya 3e9c85a. Measured with a modified copy of rl-tools, the test tool published by RezaletLink, against a simulated Discord. Not tested on live Discord.',
      'Trung vị của 3 lượt đo, Serenya 3e9c85a. Đo bằng rl-tools, công cụ do RezaletLink công bố, có chỉnh sửa, trên Discord giả lập. Chưa thử trên Discord thật.',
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
    source: T(
      'Median of 3 runs, MP3 re-encoded to Opus. Default settings: Serenya 173e980. Equal settings: Serenya 3e9c85a.',
      'Trung vị của 3 lượt đo, MP3 mã hóa lại sang Opus. Bài đo cấu hình mặc định dùng Serenya 173e980, bài đo cùng bitrate dùng Serenya 3e9c85a.',
    ),
  },
  tuning: {
    id: 'tuning',
    spec: specs.tuning,
    title: T('Load before and after', 'Mức tải trước và sau'),
    context: T(
      'The first and third workload were measured on different days, so small differences there mean nothing.',
      'Ở bài đo thứ nhất và thứ ba, hai phiên bản được đo khác ngày, nên những chênh lệch nhỏ không nói lên điều gì.',
    ),
    source: BUILDS,
    method: 'tuning',
  },
  tuningCommands: {
    extra: T('600 tries per command.', 'Mỗi lệnh thử 600 lần.'),
    id: 'tuning-commands',
    spec: specs.tuningCommands,
    title: T('Commands before and after', 'Tốc độ lệnh trước và sau'),
    context: T(
      'The old build refused commands above 128 at once. The new one lets them wait in line, so its play is slower when everyone presses together.',
      'Bản cũ từ chối khi có hơn 128 lệnh cùng lúc. Bản mới cho các lệnh xếp hàng chờ, nên play chậm hơn khi mọi người cùng gõ một lúc.',
    ),
    source: T(
      '600 tries per command. Serenya 2f0a75a before and 0170da5 after, the whole bot.',
      'Mỗi lệnh thử 600 lần, đo trên cả bot. Cột "Trước" là Serenya 2f0a75a, cột "Sau" là 0170da5.',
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
      'Mỗi con số lấy từ hai hoặc ba lượt, hai phiên bản đo xen kẽ nhau. Số lượt cụ thể có trong file dữ liệu.',
    ),
    method: 'tuning',
  },
  mix: {
    id: 'mix',
    spec: specs.mix,
    title: T('Mixed workloads', 'Vừa phát thẳng vừa mã hóa lại'),
    source: T(
      'Median of 3 runs, Serenya 0170da5, playback engine alone.',
      'Trung vị của 3 lượt đo, Serenya 0170da5, chỉ đo phần phát nhạc.',
    ),
    method: 'tuning',
  },
  complexity: {
    id: 'complexity',
    spec: specs.complexity,
    title: T('Re-encoding at lower complexity', 'Mã hóa lại với complexity thấp hơn'),
    source: T(
      'Median of 3 runs, Serenya 0170da5, playback engine alone.',
      'Trung vị của 3 lượt đo, Serenya 0170da5, chỉ đo phần phát nhạc.',
    ),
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
    source: T(
      'Median of 3 runs, Serenya 3e9c85a, playback engine alone.',
      'Trung vị của 3 lượt đo, Serenya 3e9c85a, chỉ đo phần phát nhạc.',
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
