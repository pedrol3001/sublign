# 3. A Matroska reader of our own

**Context.** The reader must fetch as little as possible over HTTP. The crate `matroska-demuxer` was tried: it gives access only to the first track of each index entry and reads blocks by walking through every cluster, which would fetch the whole file.

**Decision.** Write a small reader for what is needed: the header, the index, and subtitle blocks with their compression.

**Consequences.** About a thousandth of a file is read. We maintain some code for a format that is stable and publicly specified. It is tested with files from ffmpeg and mkvmerge, reads into checked buffers, and has limits for sizes, because files are not trusted.
