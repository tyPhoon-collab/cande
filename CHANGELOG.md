# Changelog

## [0.1.0] - 2027-01-01

First public release of Cande, a read-only terminal browser for understanding
software structure from local source code.

### Added

- Interactive source map with size-weighted treemap tiles, entry candidates,
  interface discovery, and Git change views.
- Keyboard-driven exploration, local dependency graph, and syntax-highlighted
  source preview.
- Static analysis of Rust, JavaScript/TypeScript (including JSX/TSX), Python,
  Swift, Kotlin, Dart, and Go; selected framework evidence for Electron IPC,
  Rust MCP tools, Android launchers, and Flutter entry points.
- JSON output for tooling and offline, deterministic analysis without an LLM.
- MIT-licensed standalone archives and SHA-256 checksums for macOS arm64,
  Linux x64, and Windows x64, with third-party license notices.

Analysis is syntactic and evidence-based. It does not guarantee runtime
reachability or full semantic/type resolution; ambiguous links remain unresolved.
