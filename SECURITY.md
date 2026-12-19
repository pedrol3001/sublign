# Security

Please report vulnerabilities in private, through [GitHub's form](https://github.com/pedrol3001/sublign/security/advisories/new), and not in an issue. Never include your own keys or links to files.

Only the latest commit on `main` is supported.

## What Sublign protects against

- **Use by others.** With `ACCESS_TOKEN`, the addon only answers under a secret path, which is compared in constant time. Links to subtitles are signed (HMAC-SHA256) and only work for what was offered.
- **Being sent to other servers.** Every adapter has a list of hosts, checked for each request and each redirect, and only HTTPS is used.
- **Hostile files.** Sizes are limited for answers, downloads, unpacked files and videos. Archives are read in memory, so names inside them never become paths.
- **Leaks of keys.** Keys have a type that does not print, addresses are left out of error messages, and dependencies only log warnings.

## What it does not protect against

- Anyone who has your access token can use your server, and with it your daily quotas.
- Without HTTPS, everyone on the way can read the token and the subtitles.
- Subtitles come from strangers. Sublign removes all tags but italic, bold and underline, but your player still has to parse them.
