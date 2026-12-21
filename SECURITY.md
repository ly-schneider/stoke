# Security

Please don't report vulnerabilities in public issues. Email levyn.schneider@leys.ch with a description, steps to reproduce and the affected version or commit. You'll get a reply within a few days, and a fix will be coordinated with you before anything is disclosed.

Only the latest version on `main` receives security fixes.

Reports about the four rules in [`docs/architecture.md`](docs/architecture.md) matter most: remote content reaching the webview, any path that lets the MCP server send mail, secrets outside the Keychain, and MCP or rule changes that skip the activity log.
