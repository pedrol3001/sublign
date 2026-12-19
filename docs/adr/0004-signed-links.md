# 4. Links that hold the whole request, signed

**Context.** The list offers several subtitles and the player opens one of them, maybe days later. The server must know what was meant. Storing every offer would fill the database with things nobody opens. Open parameters would let anyone translate anything at the owner's cost.

**Decision.** The link holds the request as JSON, with an HMAC-SHA256 signature. The key is made at the first start and kept in the database.

**Consequences.** Nothing to store or clean up, and links survive restarts. They are long (a few hundred characters), and their content, such as the file name, can be read by whoever has them. Deleting the database makes old links invalid.
