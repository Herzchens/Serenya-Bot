import type { Section } from './captions';
import type { Text } from './views';

const T = (en: string, vi: string): Text => ({ en, vi });
/** What a page is about and how to read its charts. The results themselves stay in the charts. */
export const guides: Record<Section, { lead: Text; tips: Text[] }> = {
  'music-bots': {
    lead: T(
      'Four bots you can install yourself, measured from the command in Discord to the sound in the room.',
      'Bốn bot bạn có thể tự cài, đo từ lúc gõ lệnh trong Discord tới khi phòng có tiếng.',
    ),
    tips: [
      T(
        'Find the number of voice channels you expect on the bottom axis, then compare the lines above it.',
        'Tìm số kênh thoại bạn dự định dùng ở trục ngang, rồi so các đường ngay phía trên.',
      ),
      T(
        'Check "Music heard" before CPU. A bot that skips music also needs less CPU.',
        'Xem "Nhạc nghe được" trước rồi mới xem CPU. Bot bỏ sót nhạc thì cũng tốn ít CPU hơn.',
      ),
      T(
        'Red starts its own Lavalink server to play. The numbers for Red include that server.',
        'Red tự chạy thêm một server Lavalink để phát nhạc. Số đo của Red gồm cả Lavalink.',
      ),
    ],
  },
  'audio-engines': {
    lead: T(
      'Serenya is a whole bot. The other three only play, and the bot they need in front of them is not counted.',
      'Serenya là cả một bot. Ba bên còn lại chỉ phát nhạc. Chúng cần thêm một bot riêng để nhận lệnh, và bot đó không được tính vào.',
    ),
    tips: [
      T(
        'Choose the test that fits your music. "Opus sent as is" covers tracks that are already Opus, "MP3 re-encoded" covers those that have to be converted.',
        'Chọn bài đo hợp với nhạc của bạn. "Phát thẳng Opus" dành cho nhạc vốn đã là Opus, "Mã hóa lại MP3" dành cho nhạc phải chuyển đổi.',
      ),
      T(
        'Find your number of players on the bottom axis. The order can change as players are added.',
        'Tìm số player của bạn ở trục ngang. Thứ hạng có thể thay đổi theo số player.',
      ),
      T(
        'To compare the encoders themselves, use the chart "Re-encoding at the same bitrate".',
        'Muốn so riêng phần mã hóa thì xem biểu đồ "Mã hóa lại ở cùng bitrate".',
      ),
    ],
  },
  resolvers: {
    lead: T(
      'Before a track can play, a link or a search has to become an audio address. This page times that step.',
      'Trước khi phát được, link hoặc từ khóa phải được đổi thành địa chỉ nhạc, tức là đường dẫn tới file âm thanh thật. Trang này đo bước đó.',
    ),
    tips: [
      T(
        'Look at how many tries worked first. A fast answer that fails half the time is not much use.',
        'Xem số lần thành công trước. Tra nhanh mà hỏng một nửa thì cũng không có ích mấy.',
      ),
      T(
        '"First time" asks the service. "Same track again" shows how well the answer is kept.',
        '"Lần đầu" là hỏi thẳng dịch vụ. "Hỏi lại cùng bài" cho thấy kết quả cũ được giữ lại tốt tới đâu.',
      ),
      T(
        'The direct links use a server on the same machine, so that chart shows the software without the internet.',
        'Link trực tiếp dùng server ngay trên máy đo, nên biểu đồ đó chỉ tính phần mềm, không tính internet.',
      ),
    ],
  },
  'audio-quality': {
    lead: T(
      'Music that is not Opus has to be converted for Discord, and every conversion loses a little. This page measures how much.',
      'Nhạc không phải Opus thì phải chuyển đổi cho Discord, và mỗi lần chuyển đổi lại mất đi một ít chất lượng. Trang này đo phần bị mất đó.',
    ),
    tips: [
      T(
        '"Default settings" is what you hear after installing. The two 99 kbps tests compare the encoders on equal terms.',
        '"Cấu hình mặc định" là âm thanh bạn nghe được ngay sau khi cài. Hai bài đo 99 kbps so sánh các bên trong cùng điều kiện.',
      ),
      T(
        'Look at the bitrate as well. More data usually means closer to the original.',
        'Xem thêm bitrate. Gửi nhiều dữ liệu hơn thì thường gần bản gốc hơn.',
      ),
    ],
  },
  'dave-validation': {
    lead: T(
      "DAVE is Discord's end-to-end encryption for voice. This page shows what it costs.",
      'DAVE là lớp mã hóa đầu cuối cho kênh thoại của Discord. Trang này cho biết nó tốn thêm bao nhiêu.',
    ),
    tips: [
      T(
        'Compare "Without DAVE" and "With DAVE" for the same program. The difference is the cost.',
        'So sánh "Không DAVE" với "Có DAVE" của cùng một chương trình. Phần chênh lệch là cái giá của mã hóa.',
      ),
      T(
        'The last table runs both test tools on the same programs, so you can see where they agree.',
        'Bảng cuối chạy cả hai công cụ đo trên cùng các chương trình, để bạn thấy hai công cụ khớp nhau ở đâu.',
      ),
    ],
  },
  reliability: {
    lead: T(
      'In these tests the music source was broken on purpose, and the servers were given very little CPU and memory.',
      'Trong các bài đo này, nguồn nhạc bị cố ý làm hỏng, và server chỉ được cấp rất ít CPU và RAM.',
    ),
    tips: [
      T(
        'Each row of the table is one fault. The time is how long listeners waited, or how long until the error was reported.',
        'Mỗi dòng trong bảng là một sự cố. Con số là thời gian người nghe phải chờ, hoặc thời gian tới khi có báo lỗi.',
      ),
      T('"Failed" means the music never came.', '"Hỏng" nghĩa là nhạc không bao giờ phát.'),
      T(
        'On a small VPS, start with "On a small server" and pick the size closest to yours.',
        'Nếu bạn dùng VPS nhỏ, xem phần "Trên máy yếu" trước và chọn cấu hình gần với máy của bạn nhất.',
      ),
    ],
  },
  'optimization-history': {
    lead: T(
      'Serenya against its own older builds. Other projects are not part of this page.',
      'Serenya so với các bản cũ của chính nó. Trang này không so với dự án khác.',
    ),
    tips: [
      T(
        'Compare the two colours inside one chart. Each chart uses its own pair of builds.',
        'So sánh hai màu trong cùng một biểu đồ. Mỗi biểu đồ dùng một cặp phiên bản riêng.',
      ),
      T(
        'Most tests ran the playback part alone. For the whole bot, see Music bots.',
        'Phần lớn bài đo chỉ chạy phần phát nhạc. Muốn xem cả bot thì sang trang Bot nhạc.',
      ),
    ],
  },
};
