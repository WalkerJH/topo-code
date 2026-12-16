# Topo Code

Topo Code is an open-source AI coding workspace, powered by structural codebase indexing.

**Build Faster.** Give your AI agents precise, powerful tools, allowing them to build fast with minimal cost. Topo Code protects your context window while enhancing your AI agents' capabilities.

**Review with Confidence.** See exactly what your AI agents are building in a UI that makes code review intuitive. Your AI agents get the same tools to review their own work.

**Build, Review, and Edit, All in One.** Build with AI agents, review changes, and edit code by hand, all in the same interface, with seamless integration.


## Development

See [Guiding Principles](docs/PRINCIPLES.md) for the project direction, and see the [Roadmap](docs/ROADMAP.md) for upcoming feature work.

### Getting Started

First, install these prerequisites:

- [Rust](https://rustup.rs/) - stable version.
- [Node.js](https://nodejs.org/) - v20+ with npm.
- [Tauri v2 Prerequisites](https://v2.tauri.app/start/prerequisites/) - to run the desktop app.

#### Run in Browser

Running the UI in a browser window is the quickest way to get started.
The browser UI is just for testing; it's missing some features from the desktop UI.
Production polish is reserved for the desktop UI.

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

