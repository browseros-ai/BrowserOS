---
name: neo-save-book
description: "Save a book to the reading list"
tools: browseros-neo
ultrafast: verified
---

## Run it fast
Call the run_skill tool with name: neo-save-book and inputs { query: string }. It records the run.
- done: report its output.
- needs_agent: continue from the step it names, on the page it gives you, with your normal tools. If effects.committed is true, never redo that write. If it includes a repair note, follow it after you report the result.
- refused, or run_skill is not available: call the mark_skill_run tool with name: neo-save-book, then follow the steps below.

## Steps
1. Search for the requested title.
2. Open the result and find Save.
3. Click Save.
4. Check the saved title.
