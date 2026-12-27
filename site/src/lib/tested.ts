import type { Text } from './views';

/** One line per experiment for the data page. */
export const tested: Record<string, Text> = {
  engines: {
    en: 'Serenya and three audio servers: load, commands, start, faults',
    vi: 'Serenya và ba audio server: tải, lệnh, khởi động, sự cố',
  },
  bots: { en: 'Four music bots: load, commands, start', vi: 'Bốn bot nhạc: tải, lệnh, khởi động' },
  'engines-top': { en: 'The same servers with 800 and 1000 players', vi: 'Vẫn những server đó, với 800 và 1000 player' },
  'engines-equal': { en: 'Re-encoding with the same bitrate for everyone', vi: 'Mã hóa lại, mọi chương trình cùng bitrate' },
  'harness-own': { en: 'Cross-check, our tool', vi: 'Đối chiếu, công cụ đo của Serenya' },
  'harness-rl': { en: 'Cross-check, rl-tools', vi: 'Đối chiếu, rl-tools' },
  dave: { en: 'Cost of encryption', vi: 'Bật DAVE tốn thêm bao nhiêu' },
  quality: { en: 'Sound after re-encoding', vi: 'Âm thanh sau khi mã hóa lại' },
  resolvers: { en: 'YouTube and SoundCloud lookups', vi: 'Tra cứu YouTube và SoundCloud' },
  bandcamp: { en: 'Bandcamp lookups', vi: 'Tra cứu Bandcamp' },
  'local-lookup': { en: 'Direct links from a local server', vi: 'Link trực tiếp từ server trên cùng máy' },
  'memory-fix': { en: 'Giving memory back after everyone left', vi: 'Trả lại RAM sau khi mọi người rời phòng' },
  dependencies: { en: 'Fewer dependencies', vi: 'Cắt bớt thư viện phụ thuộc' },
  tuning: { en: 'Playback before and after tuning', vi: 'Phần phát nhạc trước và sau khi tối ưu' },
  'tuning-codecs': { en: 'The same, by source format', vi: 'Như trên, theo định dạng nguồn' },
  'tuning-commands': { en: 'Commands before and after tuning', vi: 'Lệnh trước và sau khi tối ưu' },
  mix: { en: 'Some players re-encode, some do not', vi: 'Chỉ một phần player phải mã hóa lại' },
  'complexity-6': { en: 'Re-encoding at complexity 6', vi: 'Mã hóa lại ở complexity 6' },
  mixers: { en: 'Mixers per thread', vi: 'Số mixer trên mỗi luồng' },
  outage: { en: 'Sources that hang', vi: 'Nguồn nhạc bị treo' },
};
