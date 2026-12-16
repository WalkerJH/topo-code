# Topo Code

Topo Code is an open-source AI coding workspace, built on the Topos codebase-indexing engine.

**Build Faster.** Give your agents precise, powerful tools, allowing them to build fast with minimal cost. Topos protects your context window while enhancing your agents' capabilities.

**Review with Confidence.** See exactly what your agents are building in a UI built to make code review actually intuitive. Your agents get the same tools.

**Build, Review, and Edit, All in One.** Prompt your agents, review changes, and edit code by hand, all in the same interface, with seamless integration.


## Development

See [Guiding Principles](docs/PRINCIPLES.md) for the project direction, and see the [Roadmap](docs/ROADMAP.md) for upcoming feature work.

### Getting Started

First, install these prerequisites:

- [Rust](https://rustup.rs/) - stable version.
- [Node.js](https://nodejs.org/) - v20+ with npm.
- [Tauri v2 Prerequisites](https://v2.tauri.app/start/prerequisites/) - to run the desktop app.

#### Run in Browser

```bash
npm install
npm run dev
```

The app starts with no repository loaded; click **Choose Folder** to pick a git repository.

#### Run Desktop App

```bash
npm install
cargo install tauri-cli --locked
cd apps/topo-code/src-tauri
cargo tauri dev
```

