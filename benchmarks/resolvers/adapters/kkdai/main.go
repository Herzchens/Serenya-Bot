package main

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"os"

	"github.com/kkdai/youtube/v2"
)

var client youtube.Client

func ask(op string, arg string) (map[string]any, error) {
	switch op {
	case "playlist":
		p, err := client.GetPlaylist(arg)
		if err != nil {
			return nil, err
		}
		return map[string]any{"n": len(p.Videos)}, nil
	case "video", "audio":
		v, err := client.GetVideo(arg)
		if err != nil || op == "video" {
			if err != nil {
				return nil, err
			}
			return map[string]any{"title": v.Title}, nil
		}
		formats := v.Formats.Type("audio")
		if len(formats) == 0 {
			return nil, errors.New("no audio format")
		}
		formats.Sort()
		url, err := client.GetStreamURL(v, &formats[0])
		if err != nil {
			return nil, err
		}
		return map[string]any{"title": v.Title, "url": url, "headers": map[string]string{}}, nil
	}
	return nil, errors.New("not supported")
}

func main() {
	fmt.Println(`{"ready":"2.10.8"}`)
	in := bufio.NewScanner(os.Stdin)
	for in.Scan() {
		var q struct {
			Op  string `json:"op"`
			Arg any    `json:"arg"`
		}
		_ = json.Unmarshal(in.Bytes(), &q)
		arg, _ := q.Arg.(string)
		answer, err := ask(q.Op, arg)
		if err != nil {
			answer = map[string]any{"error": err.Error()}
		}
		out, _ := json.Marshal(answer)
		fmt.Println(string(out))
	}
}
