import com.google.gson.*;
import java.io.*;
import java.util.*;
import okhttp3.*;
import org.schabi.newpipe.extractor.*;
import org.schabi.newpipe.extractor.downloader.Downloader;
import org.schabi.newpipe.extractor.downloader.Response;
import org.schabi.newpipe.extractor.playlist.*;
import org.schabi.newpipe.extractor.search.SearchInfo;
import org.schabi.newpipe.extractor.stream.*;

/** NewPipeExtractor leaves HTTP to its user; this is the downloader of its own tests without the rate limit. */
public class Adapter extends Downloader {
    static final String AGENT = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:153.0) Gecko/20100101 Firefox/153.0";
    final OkHttpClient client = new OkHttpClient();

    @Override public Response execute(org.schabi.newpipe.extractor.downloader.Request r) throws IOException {
        RequestBody body = r.dataToSend() == null ? null : RequestBody.create(r.dataToSend());
        Request.Builder b = new Request.Builder().method(r.httpMethod(), body).url(r.url()).addHeader("User-Agent", AGENT);
        r.headers().forEach((k, v) -> {
            b.removeHeader(k);
            v.forEach(x -> b.addHeader(k, x));
        });
        try (okhttp3.Response a = client.newCall(b.build()).execute()) {
            return new Response(a.code(), a.message(), a.headers().toMultimap(), a.body() == null ? null : a.body().string(), a.request().url().toString());
        }
    }

    static Map<String, Object> ask(String op, JsonElement arg) throws Exception {
        switch (op) {
            case "video": return Map.of("title", StreamInfo.getInfo(arg.getAsString()).getName());
            case "audio": {
                StreamInfo info = StreamInfo.getInfo(arg.getAsString());
                AudioStream s = info.getAudioStreams().stream().filter(x -> x.isUrl())
                    .max(Comparator.comparingInt(AudioStream::getAverageBitrate)).orElseThrow(() -> new Exception("no audio: " + info.getErrors()));
                return Map.of("title", info.getName(), "url", s.getContent(), "delivery", s.getDeliveryMethod().name(), "headers", Map.of("User-Agent", AGENT));
            }
            case "search": {
                StreamingService s = arg.getAsJsonArray().get(0).getAsString().equals("youtube") ? ServiceList.YouTube : ServiceList.SoundCloud;
                String filter = s == ServiceList.YouTube ? "videos" : "tracks";
                return Map.of("n", SearchInfo.getInfo(s, s.getSearchQHFactory().fromQuery(arg.getAsJsonArray().get(1).getAsString(), List.of(filter), "")).getRelatedItems().size());
            }
            default: {
                StreamingService s = NewPipe.getServiceByUrl(arg.getAsString());
                PlaylistInfo p = PlaylistInfo.getInfo(s, arg.getAsString());
                int n = p.getRelatedItems().size();
                Page next = p.getNextPage();
                while (Page.isValid(next)) {
                    ListExtractor.InfoItemsPage<StreamInfoItem> more = PlaylistInfo.getMoreItems(s, arg.getAsString(), next);
                    n += more.getItems().size();
                    next = more.getNextPage();
                }
                return Map.of("n", n);
            }
        }
    }

    public static void main(String[] args) throws Exception {
        NewPipe.init(new Adapter());
        Gson gson = new GsonBuilder().disableHtmlEscaping().create();
        System.out.println("{\"ready\":\"0.27.1\"}");
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in));
        for (String line; (line = in.readLine()) != null; ) {
            JsonObject q = JsonParser.parseString(line).getAsJsonObject();
            Object a;
            try {
                a = ask(q.get("op").getAsString(), q.get("arg"));
            } catch (Throwable e) {
                String m = String.valueOf(e);
                a = Map.of("error", m.substring(0, Math.min(300, m.length())));
            }
            System.out.println(gson.toJson(a));
        }
    }
}
