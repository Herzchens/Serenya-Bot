using System.Text.Json;
using YoutubeExplode;
using YoutubeExplode.Common;
using YoutubeExplode.Videos.Streams;

var youtube = new YoutubeClient();

async Task<object> Ask(string op, JsonElement arg)
{
    switch (op)
    {
        case "video": return new { title = (await youtube.Videos.GetAsync(arg.GetString()!)).Title };
        case "audio":
            var manifest = await youtube.Videos.Streams.GetManifestAsync(arg.GetString()!);
            return new { url = manifest.GetAudioOnlyStreams().GetWithHighestBitrate().Url, headers = new { } };
        case "search":
            var n = 0;
            await foreach (var _ in youtube.Search.GetVideosAsync(arg[1].GetString()!)) if (++n == 10) break;
            return new { n };
        default: return new { n = (await youtube.Playlists.GetVideosAsync(arg.GetString()!)).Count };
    }
}

Console.WriteLine("{\"ready\":\"6.6.4\"}");
while (Console.ReadLine() is { } line)
{
    var q = JsonDocument.Parse(line).RootElement;
    object a;
    try { a = await Ask(q.GetProperty("op").GetString()!, q.GetProperty("arg")); }
    catch (Exception e) { a = new { error = e.Message[..Math.Min(300, e.Message.Length)] }; }
    Console.WriteLine(JsonSerializer.Serialize(a));
}
