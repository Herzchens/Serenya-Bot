import type { Text } from './views';

/** One line per experiment for the data page. */
export const tested: Record<string, Text> = {
  'engines': { en: 'Serenya and three audio servers: load, commands, start, faults', vi: 'Serenya và ba audio server: tải, lệnh, khởi động, sự cố' },
  'bots': { en: 'Four music bots: load, commands, start', vi: 'Bốn bot nhạc: tải, lệnh, khởi động' },
  'engines-top': { en: 'The same servers with 800 and 1000 players', vi: 'Vẫn các server đó, với 800 và 1000 player' },
  'engines-equal': { en: 'Re-encoding with the same bitrate for everyone', vi: 'Mã hóa lại, mọi bên cùng bitrate' },
  'harness-own': { en: 'Cross-check, our tool', vi: 'Kiểm chéo, công cụ đo của Serenya' },
  'harness-rl': { en: 'Cross-check, rl-tools', vi: 'Kiểm chéo, rl-tools' },
  'dave': { en: 'Cost of encryption', vi: 'Chi phí mã hóa DAVE' },
  'quality': { en: 'Sound after re-encoding', vi: 'Âm thanh sau khi mã hóa lại' },
  'resolvers': { en: 'YouTube and SoundCloud lookups', vi: 'Tra cứu YouTube và SoundCloud' },
  'bandcamp': { en: 'Bandcamp lookups', vi: 'Tra cứu Bandcamp' },
  'bandcamp-first': { en: 'Bandcamp lookups, earlier session', vi: 'Tra cứu Bandcamp, buổi trước' },
  'local-lookup': { en: 'Direct links from a local server', vi: 'Link trực tiếp từ server cục bộ' },
  'memory-fix': { en: 'Giving memory back after everyone left', vi: 'Trả RAM sau khi mọi người rời phòng' },
  'dependencies': { en: 'Fewer dependencies', vi: 'Cắt bớt thư viện phụ thuộc' },
  'tuning': { en: 'Playback before and after tuning', vi: 'Phát nhạc trước và sau tối ưu' },
  'tuning-codecs': { en: 'The same, by source format', vi: 'Như trên, theo định dạng nguồn' },
  'tuning-commands': { en: 'Commands before and after tuning', vi: 'Lệnh trước và sau tối ưu' },
  'mix': { en: 'Some players re-encode, some do not', vi: 'Một phần player phải mã hóa lại' },
  'complexity-6': { en: 'Re-encoding at complexity 6', vi: 'Mã hóa lại ở complexity 6' },
  'mixers': { en: 'Mixers per thread', vi: 'Số mixer trên mỗi luồng' },
  'outage': { en: 'Sources that hang', vi: 'Nguồn nhạc bị treo' },
};
