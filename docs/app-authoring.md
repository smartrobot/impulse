# Authoring & Publishing Impulse Apps

Impulse runs single-file `.html` apps and multi-file `.zip` / folder web bundles natively inside its sandboxed desktop webview and injects `window.impulse` (`/sdk/impulse.js`) automatically.

## TypeScript SDK

TypeScript bindings live in [`sdk/`](../sdk/).

- **Bundled apps (Vite / React / Vue / Svelte):**
  Add `impulse-sdk` from [`sdk/`](../sdk/) and import `impulse`:
  ```ts
  import { impulse, isRunningInImpulse } from "impulse-sdk";

  if (isRunningInImpulse()) {
    const meta = await impulse.measurements.current();
    const fr = await impulse.dsp.fft({
      ir_id: meta?.responses[0]?.ir_id,
      log_grid: [20, 20000, 24],
    });
  }
  ```
- **Single-file HTML apps:**
  `window.impulse` is injected automatically at runtime; type declarations are in [`sdk/src/types.ts`](../sdk/src/types.ts) (also served inside Impulse at `/sdk/impulse.d.ts`).

---

## 1. Local Development Workflow

1. Put an `index.html` and `impulse-app.json` in a folder (for Vite/React/Vue/Svelte apps, run `vite build --watch` into `dist/` and put `impulse-app.json` in `public/`).
2. In Impulse's **Apps** tab, click **Link Folder** (or paste the folder path into the install box).
3. Impulse serves files straight from disk with `Cache-Control: no-store` — edit your code and click **Reload**.
4. Removing a linked app only removes Impulse's metadata; it never touches your source folder.

---

## 2. Manifest (`impulse-app.json`)

Place `impulse-app.json` at the root of your bundle:

```json
{
  "id": "yourname.room-comparator",
  "name": "Before / After Comparator",
  "version": "1.0.0",
  "min_impulse_version": "0.1.0",
  "sdk_api": 1,
  "description": "Overlay raw and validation captures from the Measurement Library.",
  "author": "Your Name",
  "homepage": "https://codeberg.org/yourname/room-comparator",
  "entry": "index.html",
  "permissions": ["dsp", "measurements"],
  "accepts": ["measurement_set"],
  "roles": ["analysis"]
}
```

- **`id`**: Stable identifier (`a-z`, `0-9`, `.`, `-`, `_`). Keeping `id` constant across releases ensures in-place updates preserve per-app `impulse.storage` data and granted permissions.
- **`version`**: SemVer (`1.0.0`, `1.2.3-beta.1`). Matches your Git release tag (`v1.0.0`).
- **`min_impulse_version`**: Impulse checks this before installing or updating and refuses incompatible updates cleanly.
- **`permissions`**: `dsp` (always granted), `measurements` (read/write measurement & calibration libraries), `files` (native pickers & user-chosen files), `avr:read`, `avr:write`. Newly requested permissions on an update are **never** silently auto-granted.

---

## 3. Publishing & Seamless Updates (Multi-Forge)

Users install your app by pasting your repository URL into Impulse's **Apps** tab. Impulse resolves the latest release, verifies SHA-256 when published, and checks for updates using conditional ETags (`If-None-Match`):

| Platform | User pastes | API used |
| --- | --- | --- |
| **GitHub** | `owner/repo` or `https://github.com/owner/repo` | `/repos/{owner}/{repo}/releases/latest` |
| **Forgejo / Gitea / Codeberg** | `https://codeberg.org/owner/repo` or any self-hosted Forgejo/Gitea URL | `/api/v1/repos/{owner}/{repo}/releases/latest` |
| **GitLab** (cloud & self-hosted) | `https://gitlab.com/group/project` or self-hosted GitLab URL | `/api/v4/projects/{encoded}/releases` |
| **Static host / S3 / R2** | `https://example.com/impulse-release.json` | JSON manifest (see below) |
| **Direct file** | `https://example.com/my-app.zip` or `.html` | Direct download |

Impulse automatically selects the release asset in priority order: `impulse*.zip` → `*.zip` → `*.html`.

### GitHub Actions (`.github/workflows/release.yml`)
```yaml
name: Release Impulse App
on:
  push:
    tags: ["v*"]

permissions:
  contents: write

jobs:
  release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-node@v4
        with: { node-version: 22 }
      - run: npm ci && npm run build
      - run: (cd dist && zip -r ../my-app-impulse.zip .)
      - uses: softprops/action-gh-release@v2
        with:
          files: my-app-impulse.zip
```

### Forgejo / Gitea / Codeberg Actions (`.forgejo/workflows/release.yml` or `.gitea/workflows/release.yml`)
```yaml
name: Release Impulse App
on:
  push:
    tags: ["v*"]

jobs:
  release:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: npm ci && npm run build
      - run: (cd dist && zip -r ../my-app-impulse.zip .)
      - uses: https://codeberg.org/forgejo/forgejo-release@v2
        with:
          direction: upload
          release-dir: .
          files: my-app-impulse.zip
          token: ${{ secrets.GITHUB_TOKEN }}
```

### GitLab CI (`.gitlab-ci.yml`)
```yaml
release_impulse_app:
  image: node:22
  rules:
    - if: $CI_COMMIT_TAG =~ /^v/
  script:
    - npm ci && npm run build
    - apt-get update && apt-get install -y zip curl
    - (cd dist && zip -r ../my-app-impulse.zip .)
    - |
      curl --header "JOB-TOKEN: ${CI_JOB_TOKEN}" \
        --upload-file my-app-impulse.zip \
        "${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/impulse-app/${CI_COMMIT_TAG}/my-app-impulse.zip"
  release:
    tag_name: "$CI_COMMIT_TAG"
    description: "Impulse app release $CI_COMMIT_TAG"
    assets:
      links:
        - name: "my-app-impulse.zip"
          url: "${CI_API_V4_URL}/projects/${CI_PROJECT_ID}/packages/generic/impulse-app/${CI_COMMIT_TAG}/my-app-impulse.zip"
```

### Generic Static Manifest (`impulse-release.json`)
For static websites, object storage, or custom servers:
```json
{
  "version": "1.2.0",
  "min_impulse_version": "0.1.0",
  "download_url": "https://example.com/releases/my-app-1.2.0.zip",
  "sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
  "release_url": "https://example.com/changelog#1.2.0",
  "notes": "Added multi-position smoothing."
}
```
