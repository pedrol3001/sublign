# Sublign

A self-hosted [Stremio](https://www.stremio.com/) addon for subtitles. It moves a subtitle to fit the exact video you are playing, and translates one with AI when there is none in your language.

[![CI](https://github.com/pedrol3001/sublign/actions/workflows/ci.yml/badge.svg)](https://github.com/pedrol3001/sublign/actions/workflows/ci.yml)

**Status: first version.** It has been tested against generated video files and mocked sites, not yet against the real services. See [what is tested](#what-is-tested).

## What it does

In the subtitle menu of your player, you get a short list for each of your languages:

| Entry | What happens when you choose it |
| --- | --- |
| `Auto-sync · Show.S01E02.WEB...` | Downloads the subtitle, compares it with your video and corrects its timing |
| `As uploaded · Show.S01E02.WEB...` | The same subtitle without changes |
| `AI translation` | Translates the subtitle track inside your video, or the best download if it has none |

Nothing is downloaded, read or translated before you choose an entry. The label says what will be tried, not that the result is perfect. If Sublign cannot find a timing it trusts, you get the subtitle as it was uploaded, and the log says why.

## How it works

Most video files already have a subtitle track inside, in some language. Its timing shows when people speak, so Sublign uses it as the reference:

1. The player sends the name and size of the file. Sublign finds that file in your Real-Debrid account.
2. It reads only the parts of the file that hold the subtitle track.
3. It compares when the two subtitles are on screen. This does not depend on the language. It finds a delay, a different speed (such as 25 instead of 23.976 frames per second), and cuts where the delay changes.

This is cheap for files with an index for their subtitles. Measured on generated files of 1.47 GB (24 minutes, 323 subtitles):

| File | Read for the timing | Read for all text |
| --- | --- | --- |
| Text subtitles, written by ffmpeg | 90 KB | 1.3 MB |
| Text subtitles, written by mkvmerge | 89 KB | 1.3 MB |
| Picture subtitles (PGS) | 1.8 MB | not possible |
| No index for the subtitles | 134 MB | not possible |

More in [docs/architecture.md](docs/architecture.md).

## Quick start

You need Docker with Compose. There is no ready-made image, so this builds one, which takes a few minutes.

```sh
git clone https://github.com/pedrol3001/sublign.git
cd sublign
cp .env.example .env   # fill in the keys that you have
docker compose up --detach --build
curl http://localhost:7000/manifest.json
```

Without Compose:

```sh
docker build --tag sublign .
docker run --detach --name sublign --publish 7000:7000 --volume sublign:/data \
  --env-file .env --read-only --tmpfs /tmp sublign
```

The container runs as user and group `65532`. If you mount a directory of your own at `/data`, that user must be able to write to it. `/health` answers `ok` while the server runs.

### Add it to Stremio

Open **Addons**, paste the address into the search or **Add addon** field, and install:

- `http://localhost:7000/manifest.json`, or
- `https://sublign.example.com/YOUR_ACCESS_TOKEN/manifest.json` if you set `ACCESS_TOKEN`.

Stremio only accepts `http` for addons on the same computer. For a TV or phone, put a reverse proxy with HTTPS in front, and set `PUBLIC_BASE_URL` to that address.

### Add it to AIOStreams

In the AIOStreams configuration, go to **Addons**, choose **Add by URL** and paste the same address. AIOStreams loads the list, but your player loads the subtitles, so `PUBLIC_BASE_URL` must be an address that the player can reach.

## Configuration

Everything is an environment variable and everything is optional.

| Variable | Secret | Default | Meaning |
| --- | --- | --- | --- |
| `PUBLIC_BASE_URL` | | `http://localhost:PORT` | What links to subtitles start with |
| `ACCESS_TOKEN` | yes | none | At least 16 letters, digits, `-` or `_`. The addon then only exists under `/ACCESS_TOKEN/` |
| `LANGUAGES` | | `pt-BR,en` | Your languages, most wanted first. AI translates to the first one |
| `REAL_DEBRID_API_KEY` | yes | none | Finds and reads the video. From [real-debrid.com/apitoken](https://real-debrid.com/apitoken) |
| `OPENSUBTITLES_API_KEY` | yes | none | Searches opensubtitles.com |
| `OPENSUBTITLES_USERNAME` | | none | Raises the number of downloads per day. Needs the password too |
| `OPENSUBTITLES_PASSWORD` | yes | none | |
| `SUBDL_API_KEY` | yes | none | Searches subdl.com |
| `SUBSOURCE_API_KEY` | yes | none | Searches subsource.net |
| `OPENROUTER_API_KEY` | yes | none | Turns on AI translation |
| `OPENROUTER_MODEL` | | `google/gemini-3.5-flash-lite` | Any model on [openrouter.ai](https://openrouter.ai/models) |
| `TRANSLATION_DAILY_CHARACTER_LIMIT` | | `300000` | Stops translating for the day (UTC) after this much text. An episode has roughly 20,000 to 40,000 characters |
| `MAX_VIDEO_MEGABYTES` | | `160` | The most that is read from a video for one question |
| `KITSU_MAP_FILE` | | none | A JSON file for anime, see [below](#anime) |
| `LOG_LEVEL` | | `info` | `error`, `warn`, `info`, `debug` or `trace` |
| `PORT` | | `7000` | |
| `DATA_DIR` | | `/data` in the image, else `data` | Where `sublign.db` is kept: finished subtitles, the translation count and the key for links |

What you get depends on the keys:

| You have | You get |
| --- | --- |
| Nothing | An empty list |
| A subtitle site | Subtitles as uploaded, best match first |
| A subtitle site and Real-Debrid | Also auto-sync |
| Real-Debrid and OpenRouter | AI translation of the track inside the video |
| A subtitle site and OpenRouter | AI translation of a download, with its original timing |
| All of them | Everything |

Sublign connects to `real-debrid.com` and its subdomains, `opensubtitles.com` and its subdomains, `api.subdl.com`, `dl.subdl.com`, `api.subsource.net` and `openrouter.ai`, each only when its key is set. All over HTTPS.

## Limits

- Auto-sync needs a Matroska (`.mkv`) file from your own Real-Debrid account that has a subtitle track inside, and a player that sends the file name. MP4 files are not supported.
- If the index of the file does not cover its subtitles, Sublign reads samples. That finds a plain delay, but not every cut, and the text cannot be translated without reading the whole file.
- Picture subtitles (PGS, VobSub) only give timing. There is no text recognition.
- Torrents that Real-Debrid packed into a RAR file cannot be read.
- Subtitles are sent as SRT. Positions and styles from ASS files are lost, except italic, bold and underline.
- The first translation of an episode can take a minute or more. If your player gives up, choose the entry again: the work goes on and the result is kept.
- <a id="anime"></a>Anime with a Kitsu ID is not searched unless you say what it is on IMDb, because there is no official list, and a wrong guess gives wrong subtitles. AI translation of the track inside the video works without it. Point `KITSU_MAP_FILE` to a file like this:

  ```json
  {"12345": {"imdb": "tt0903747", "season": 2, "first_episode": 13}}
  ```

  `first_episode` is the number on IMDb of Kitsu's episode 1. Leave `season` out for a film.

## Real-Debrid

The terms of Real-Debrid allow personal use only, and no use from servers in a data centre (VPS, cloud, dedicated). Run Sublign at home, for yourself, with your own account. Do not share your server: everyone who uses it uses your account from your connection.

Sublign stays well below the request limit of the API and keeps what it finds for an hour.

## Privacy and security

There is no telemetry. These services learn something, if you configured them:

- **Subtitle sites** see the IMDb ID, season and episode, and opensubtitles.com also the hash of the video.
- **Real-Debrid** sees that the file is opened from the address of your server.
- **OpenRouter** and the company behind the model see the subtitle text, without the title.

Links to subtitles are signed, so nobody can make up their own. Whoever has a link can read the name of the video in it. Keys never appear in links or in the log. Use `ACCESS_TOKEN` and HTTPS when the server can be reached from outside. A reverse proxy may write the token to its own log.

To report a problem, see [SECURITY.md](SECURITY.md).

## What is tested

The test suite covers the alignment with generated and random dialogue, the video reader with real files from ffmpeg and mkvmerge, and every service with a mocked server, including errors, rate limits and timeouts. End-to-end tests go from the request of the player to the corrected subtitle.

The services themselves have not been called. Their answers may differ from their documentation. In particular, the code for Brazilian Portuguese on SubDL (`BR_PT`) is not confirmed. Please open an issue if something does not match.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

[MIT](LICENSE). Sublign is not affiliated with Stremio, AIOStreams, Real-Debrid or any of the subtitle sites.
