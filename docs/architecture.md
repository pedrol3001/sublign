# Architecture

Sublign is one program made of four crates. Dependencies only point downwards.

```mermaid
flowchart TD
    server["server: HTTP routes, configuration, putting it together"]
    infrastructure["infrastructure: Real-Debrid, Matroska, subtitle sites, OpenRouter, SQLite, file formats"]
    application["application: the two use cases, and ports"]
    domain["domain: subtitles, videos, alignment"]
    server --> infrastructure --> application --> domain
```

- **`domain`** has the rules and no input or output: cues, languages, release names, and the `Aligner`. Values that exist are valid. A `TimeSpan` never ends before it starts, and a `Cue` is never blank.
- **`application`** has the use cases `ListSubtitles` and `DeliverSubtitle`, and the ports (traits) they need: `SubtitleSource`, `VideoLibrary`, `EmbeddedTrackReader`, `Translator`, `TranslationBudget`, `SubtitleCache`, `AnimeCatalog`.
- **`infrastructure`** has an adapter for each port, and the readers and writers for file formats.
- **`server`** speaks the Stremio protocol. `composition.rs` is the only place that knows which adapters exist.

## A request, step by step

### The list: fast

`GET /subtitles/{type}/{id}/{extras}.json` searches all sites at the same time, with a deadline of 6 seconds for each. One that fails or is late is left out and logged, and the player is told to ask again soon.

Candidates are ranked by how much their release name has in common with the file name. A match by video hash counts most, and machine translations go down. Subtitles for another episode and "forced" ones are removed. The list is cut to two entries with auto-sync and one as uploaded for each language, because long lists are hard to use with a remote control.

### The subtitle: slow, once

The address in the list holds the whole request, signed ([ADR 4](adr/0004-signed-links.md)). Only when the player opens it, the work starts. Two requests for the same thing share one computation, which goes on if the player disconnects. Finished subtitles are kept for 90 days. Results that can get better, such as one where the video could not be found yet, are kept for 5 minutes.

## Labels

The protocol has no way to change a label after the list was sent, and checking every subtitle before would mean downloading all of them, which costs quota. So the label says what will happen: `Auto-sync`, not "synced". The release name after it tells whether the upload was made for a similar file. Whether the correction worked is in the log, with the delay that was found and the confidence.

## Finding the file

Players do not send the address of the video, only its name, size and a hash. `RealDebridLibrary` looks through the names of the newest 1,000 torrents, opens the most similar ones (12 at most), and takes a file only when name and size match. If nothing matches, it does not guess.

The API allows 250 requests per minute and counts refused ones too. Sublign sends 120 at most, waits when told to, and keeps what it found for an hour.

## Reading the video

Matroska files have an index (Cues) that says where in the file there is something for a time. Muxers put subtitles in it, also with the place inside the cluster, so `MatroskaTrackReader` can go directly to the subtitle blocks ([ADR 3](adr/0003-own-matroska-reader.md)).

Measured with `examples/measure_reader.rs`, through a web server that logged every request. The files are 24 minutes of generated 1280x720 video at 8 Mbit/s with 323 subtitles:

| File | Size | For the timing | For the text |
| --- | --- | --- | --- |
| SRT by ffmpeg | 1,465,985,841 B | 90,053 B in 3 requests | 1,319,228 B in 327 requests |
| ASS by mkvmerge, compressed | 1,465,701,456 B | 89,311 B in 3 requests | 1,318,521 B in 327 requests |
| PGS by mkvmerge | 1,465,721,806 B | 1,803,311 B in 637 requests | no text |
| No subtitles in the index | 1,465,681,052 B | 134,298,353 B in 11 requests | refused |

In the first two, the index also has the duration of each subtitle, so the timing needs no block at all. For PGS, the end of a subtitle is a block of its own.

In the last case, only the video is in the index. Reading the text would mean reading the whole file. Instead, eight windows of 16 MiB spread over the film are read and searched for subtitles. In the test this gave 31 subtitles in 128 seconds of film, which is enough to find a delay but not to translate.

## Alignment

Both subtitles become a timeline of when something is on screen, without the text. The `Aligner` then looks for the delay, up to 5 minutes either way, with the most overlap. It does so for the speeds that come from converting between 23.976, 24 and 25 frames per second, and then looks for cuts, where a part has a delay of its own. A more complicated answer has to be clearly better than a simple one.

Finally it decides whether to trust the result. Two unrelated films also overlap somewhat at the best delay, and more so when there is little to compare. The confidence is how far the best delay stands out from all others, in relation to what chance gives for that number of subtitles. Below the limit, the subtitle stays as it was. It also stays as it was when it already fits within 100 ms.

The limits were set with 300 pairs of generated episodes. With *n* subtitles to compare, unrelated ones scored at most 5.2 / √n against a whole film and 4.0 / √n against samples. Matching ones scored at least 13 / √n and 4.8 / √n. The margin for samples is small, so expect a subtitle to stay unchanged now and then when a file has no subtitle index. Real films may behave differently.

## Translation

The model gets numbered texts without any times, 40 to a batch or fewer, with some lines before them as context. The answer must have exactly the same numbers. If some are missing, they are asked for again. What still fails stays in the original language, and when that is more than a tenth of all, the whole translation fails. So a translation can have a wrong word, but never a wrong time. Styles are reduced to italic, bold and underline before, and drawings and karaoke are removed.

Every text is counted against a limit for the day before it is sent.
