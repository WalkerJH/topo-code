# Topo Code

Topo Code is an open-source AI coding workspace, powered by codebase indexing.

**Build quality projects faster.** Topo Code enriches agent tools with structural information, allowing agents to build more with fewer tokens.

**Retain your understanding.** Use AI to build complex projects you understand with intuitive review and exploration tools.

**Build, review, and edit, all in one.** Build with AI agents, review changes, and edit code by hand, in one integrated interface.

## Documentation

- [Guiding Principles](docs/PRINCIPLES.md) — Project north stars for evaluating changes.
- [Interaction Model](docs/design/INTERACTION_MODEL.md) — Workspace layout, targeting gestures, Task workflows, and navigation.
- [UI Design Direction](docs/design/UI_DESIGN.md) — Visual language, color system, typography, and UX reference (*Optical Functionalism*).
- [Roadmap](docs/ROADMAP.md) — Upcoming backend work and deferred explorations.

## Development

### Prerequisites

First, install these prerequisites:

- [Rust](https://rustup.rs/) - stable version.
- [Node.js](https://nodejs.org/) - v20+ with npm.
- [Tauri v2 Prerequisites](https://v2.tauri.app/start/prerequisites/) - to run the desktop app.

#### Run in Browser

Running the UI in a browser window is the quickest way to get started.
The browser UI is just for testing and is missing some features from the desktop UI.

```bash
npm install
npm run dev
```

#### Run Desktop App

Run the desktop app to test the polished production UI.

```bash
npm install
cargo install tauri-cli --locked
cd apps/topo-code/src-tauri
cargo tauri dev
```

