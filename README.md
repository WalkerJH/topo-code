# Topo Code

Topo Code is an open-source AI coding workspace, powered by structural codebase indexing.

**Build quality projects faster.** Give your AI agents precise, powerful tools, allowing them to build fast with minimal cost. Topo Code protects your context window while enhancing your AI agents' capabilities.

**Retain your understanding.** Stop feeling overshelmed by AI changes, and start building complex projects you understand with intuitive review and exploration tools.

**Build, review, and edit, all in one.** Build with AI agents, review changes, and edit code by hand, all in the same interface.

## Development

See [Guiding Principles](docs/PRINCIPLES.md) for the project direction, and see the [Roadmap](docs/ROADMAP.md) for upcoming feature work.

### Prerequisites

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

