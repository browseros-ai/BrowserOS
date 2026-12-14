---
name: write-docs
description: Write or update a BrowserOS or BrowserOS neo feature page in MDX.
allowed-tools: Read, Grep, Glob, Bash, Task, Write, Edit
disable-model-invocation: true
---

# Write BrowserOS Documentation

## Step 1: Verify the feature

1. Identify the product and feature. Ask the user if either is unclear.
2. Verify the workflow against the relevant UI and server in `packages/browseros-agent/apps/` or the browser tooling in `packages/browseros/`. If the implementation is outside the public tree, confirm the steps in the running product or with the user.
3. Identify the problem the feature solves, how to enable it, and its main use cases.

## Step 2: Gather Screenshots

Find the existing page in `docs/docs.json`. For a new feature, choose a sibling page under `docs/browseros/features/` or `docs/neo/`.

When a step needs a screenshot, follow the page's image references, then check nearby asset folders and `docs/images/`. Reuse a current screenshot if it shows the step. If none fits, ask the user for the specific view, check it for private data, and save the approved image alongside the related assets.

## Step 3: Write the Documentation

Follow the style of a sibling MDX page. Write one page for a first-time user. Show what they can do and how to check the result.

```mdx
---
title: "Feature Name"
description: "One sentence describing what this feature does"
---

[Opening paragraph: 1-2 sentences explaining what the feature does and why it matters]

## How It Works

[Explain the user-visible behavior in up to three short paragraphs.]

## Getting Started

1. [Where to start]
2. [What to choose, using the exact UI label]
3. [How to confirm it worked]
```

## Step 4: Update Navigation

For a new page, add its path relative to `docs/`, without `.mdx`, to the matching `navigation.products[].groups[].pages` array in `docs/docs.json`.

## Step 5: Preview

Run `mint dev` from `docs/` when available. Check that the page opens from its product menu and its images and links resolve. Report any checks you couldn't run.
