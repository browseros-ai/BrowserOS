> **This image is retired.** `ghcr.io/browseros-ai/neo` gets no more builds. The last one is `0.52.1.2`, built on 12 November 2026, digest `sha256:9f6302905f4db0d7d58a13e00b74cfc5c4448c5a7517a36700581a48e102d72e`.
>
> - Published versions stay available. Pin the digest rather than `latest`.
> - There are no updates of any kind, including security fixes to the browser inside.
> - The maintained image is `ghcr.io/browseros-ai/neo-sdk`. It is not a drop-in replacement: it serves one tool, `run`; it has no viewer page on port 6080; its agent port is reachable from outside only with `NEO_MCP_REMOTE=true`; it has no `/v1` session record; and it has no `latest` tag.
> - The source of this image is in the repo's history, last present at commit `687501332960f8b0a182f5ccdc1b526660c557a8`.
