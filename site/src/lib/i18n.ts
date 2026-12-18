export type Lang = 'en' | 'vi';

const en = {
  title: 'Serenya & Resonare Benchmarks',
  description: 'CPU, memory, response time and sound of the Discord music bot Serenya and its library Resonare, next to other bots and audio servers.',
  skip: 'Skip to content', nav: 'Sections', menu: 'Menu', here: 'On this page',
  overview: 'Overview', bots: 'Music bots', engines: 'Audio servers', resolvers: 'Finding music', quality: 'Sound quality', dave: 'Encryption', reliability: 'Failures', tuning: 'Versions', method: 'Method', glossary: 'Glossary', data: 'Data', archive: 'All runs', report: 'Issues', by: 'By', updated: 'Updated', top: 'Back to top',
  language: 'Language', theme: 'Theme', light: 'Light', dark: 'Dark',
  lower: 'Lower is better', higher: 'Higher is better', none: 'Neither is better', chart: 'Chart', table: 'Table', view: 'Show as',
  more: 'Chart options', log: 'Logarithmic axis', logNote: 'Logarithmic axis: each step multiplies the value.', relative: 'Show as a multiple of', absolute: 'Off', times: '×', save: 'Download this chart',
  workload: 'Test', metric: 'Metric', lookup: 'Lookup', players: 'Players', project: 'Project', median: 'Median', highest: 'Highest', command: 'Command', condition: 'What went wrong',
  failed: 'Failed', worked: 'worked', runs: 'runs', run: 'run', heard: 'of the music heard', delivered: 'of the packets delivered', unranked: 'not ranked', rank: 'rank', ranking: 'Ranking', values: 'Values',
  overlap: 'First and second place had overlapping runs, so the order could change.', beyond: 'With more players, at most one program still kept up.',
  tableNote: 'Medals and numbers show the rank.', chartHint: 'The same values are in the ranking and in the table.', selected: 'Showing', axisFrom: 'The axis starts at', about: 'About this measurement',
  measured: 'Measured', builds: 'Versions', tool: 'Test tool', repeats: 'Runs', counted: 'Counted as delivered', machine: 'Machine', note: 'Note', all: 'More', next: 'Next',
  several: 'Differs by test', middle: 'the chart shows the median', absent: 'Not tested', reading: 'How to read the charts', resources: 'Resources', copy: 'Copy', copied: 'Copied', profile: 'Herzchens on GitHub', audio: 'Music, without silence put in', packets: 'Packets, the sound inside was not checked', nothing: 'Not part of this test',
  machineName: 'Ryzen 5 7535HS laptop, 32 GB RAM. Test machine WSL2 with 4 vCPU and 16 GB.',
};
const vi: typeof en = {
  title: 'Benchmark Serenya và Resonare',
  description: 'CPU, RAM, tốc độ phản hồi và âm thanh của bot nhạc Discord Serenya và thư viện Resonare, đặt cạnh các bot và audio server khác.',
  skip: 'Tới nội dung', nav: 'Các phần', menu: 'Mục lục', here: 'Trong trang này',
  overview: 'Tổng quan', bots: 'Bot nhạc', engines: 'Audio server', resolvers: 'Tìm nhạc', quality: 'Chất lượng âm', dave: 'Mã hóa', reliability: 'Sự cố', tuning: 'Trước và sau', method: 'Cách đo', glossary: 'Giải nghĩa từ', data: 'Dữ liệu', archive: 'Các lần đo', report: 'Báo lỗi', by: 'Bởi', updated: 'Cập nhật', top: 'Lên đầu trang',
  language: 'Ngôn ngữ', theme: 'Giao diện', light: 'Sáng', dark: 'Tối',
  lower: 'Thấp hơn là tốt', higher: 'Cao hơn là tốt', none: 'Không phân hơn kém', chart: 'Biểu đồ', table: 'Bảng', view: 'Xem dạng',
  more: 'Tùy chọn biểu đồ', log: 'Trục logarit', logNote: 'Trục logarit: mỗi nấc là nhân lên, không phải cộng thêm.', relative: 'Hiện theo số lần của', absolute: 'Tắt', times: '×', save: 'Tải biểu đồ này',
  workload: 'Bài đo', metric: 'Chỉ số', lookup: 'Loại tra cứu', players: 'Player', project: 'Dự án', median: 'Trung vị', highest: 'Cao nhất', command: 'Lệnh', condition: 'Sự cố',
  failed: 'Hỏng', worked: 'thành công', runs: 'lượt', run: 'lượt', heard: 'nhạc nghe được', delivered: 'gói tới nơi', unranked: 'không xếp hạng', rank: 'hạng', ranking: 'Xếp hạng', values: 'Kết quả',
  overlap: 'Kết quả các lượt của hạng nhất và hạng nhì chồng lên nhau, nên thứ tự có thể đổi.', beyond: 'Nếu tăng thêm player, chỉ còn nhiều nhất một chương trình theo kịp.',
  tableNote: 'Huy chương và số trong ô là thứ hạng.', chartHint: 'Phần xếp hạng và bảng có cùng các số này.', selected: 'Đang hiện', axisFrom: 'Trục bắt đầu từ', about: 'Về lần đo này',
  measured: 'Ngày đo', builds: 'Phiên bản', tool: 'Công cụ đo', repeats: 'Số lượt', counted: 'Tính tới nơi theo', machine: 'Máy', note: 'Ghi chú', all: 'Xem thêm', next: 'Tiếp theo',
  several: 'Khác nhau theo bài đo', middle: 'biểu đồ lấy trung vị', absent: 'Không đo', reading: 'Cách đọc biểu đồ', resources: 'Tài nguyên', copy: 'Sao chép', copied: 'Đã sao chép', profile: 'Herzchens trên GitHub', audio: 'Nhạc, không tính phần im lặng được chèn vào', packets: 'Gói, không kiểm tra âm thanh bên trong', nothing: 'Không thuộc bài đo này',
  machineName: 'Laptop Ryzen 5 7535HS, RAM 32 GB. Máy ảo đo WSL2 có 4 vCPU và 16 GB.',
};
export const strings = { en, vi };

/** One way to write numbers in both languages: a point for decimals and nothing between thousands. Making a format is slow, so each one is made once. */
const formats: Intl.NumberFormat[] = [];
export const number = (_: Lang, value: number, digits: number) =>
  (formats[digits] ??= new Intl.NumberFormat('en-US', { minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: false })).format(value);
export const date = (lang: Lang, iso: string) => iso.split('/').map((d) => new Date(`${d}T00:00:00Z`).toLocaleDateString(lang === 'vi' ? 'vi-VN' : 'en-GB', { day: 'numeric', month: lang === 'vi' ? 'numeric' : 'long', year: 'numeric', timeZone: 'UTC' })).join(lang === 'vi' ? ' và ' : ' and ');

/** Names that are words, not products. */
export const translated: Record<string, Record<Lang, string>> = {
  before: { en: 'Before', vi: 'Trước' }, after: { en: 'After', vi: 'Sau' }, 'resonare-paced': { en: 'Resonare, old limit', vi: 'Resonare, giới hạn cũ' },
};
export const tools: Record<string, Record<Lang, string>> = {
  'whole-system': { en: 'Serenya benchmark suite, the whole program', vi: 'Công cụ đo của Serenya, cả chương trình' },
  'playback-only': { en: 'Serenya benchmark suite, only the playback part', vi: 'Công cụ đo của Serenya, chỉ phần phát nhạc' },
  'rl-tools': { en: 'rl-tools from RezaletLink, modified copy, simulated Discord', vi: 'rl-tools của RezaletLink, bản có sửa, Discord giả' },
  quality: { en: 'Comparison of the received sound with the source file', vi: 'So sánh âm thanh nhận được với file gốc' },
  resolvers: { en: 'Serenya benchmark suite, lookups', vi: 'Công cụ đo của Serenya, phần tra cứu' },
};
