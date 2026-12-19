# 2. Subtitles inside the video are the reference for timing

**Context.** To correct a subtitle, something has to say when people speak in this exact file. The usual way is to find speech in the audio. Audio is spread over the whole file, so that means downloading gigabytes or a good part of them, and decoding them.

**Decision.** Use the timing of a subtitle track inside the file, in any language.

**Consequences.** Tens of kilobytes instead of gigabytes, no decoder, and a small image. Files without any subtitle track cannot be used as a reference, and get the subtitle as uploaded. Audio can be added later behind the port `EmbeddedTrackReader`.
