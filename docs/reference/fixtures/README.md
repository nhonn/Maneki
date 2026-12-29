---
description: Read before you change the demo's story, which every app's pictures are drawn from.
---

# Shared fixtures

[ui-story.json](ui-story.json) is the desktop demo's made-up story (`apps/desktop/src/renderer/demo/`) as its two hosts say and answer it: each one's `hello`, its events, and the answer to every read a phone makes. The phones' [UI screenshots](../../guides/ui-screenshots.md) are drawn from it, so every app is pictured on the same data. `node tools/ui-story.mjs` in `apps/desktop` writes it; run it with every change to the story, since nothing else notices that the file is behind.
