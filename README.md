# Ziva installer for Godot

[![Install test](https://github.com/ziva-sh/ziva-agent-plugin-installer/actions/workflows/install-test.yml/badge.svg?branch=main)](https://github.com/ziva-sh/ziva-agent-plugin-installer/actions/workflows/install-test.yml)

The Ziva installer sets up Ziva, the AI agent for the Godot editor, on Windows, macOS and Linux. Choose an existing project or create a new one. The installer finds or downloads Godot, installs Ziva and opens the project in Godot.

Download it: https://ziva.sh/download

This repository contains the installer's source code. Every day we test the published downloads on six fresh machines without Godot: Windows, macOS and Linux, each on x64 and ARM64. The badge covers installation, not whether the Ziva panel opens.

<img src=".github/installer-window.png" width="531" alt="The Ziva installer window with a new Godot project filled in">

## What it changes on your computer

| Where | What |
| --- | --- |
| Your project, `addons/ziva_agent` | Ziva. An older copy there is replaced, and put back if the swap fails. Old Ziva folders named `ziva-agent` or `ziva-ai-agent` are removed |
| Your project, `.godot/extension_list.cfg` | One line, so Godot loads Ziva |
| New projects only | A folder with a small `project.godot` |
| Godot's project list | Your project is added |
| `.ziva/engines/godot` in your user folder | Godot, only if no suitable copy was found |
| Start menu, Applications folder or app menu | A Godot shortcut, only for a copy of Godot the installer downloaded |
| Temporary folder | The downloads, deleted afterwards |
| `.ziva/installer.log` in your user folder | A local copy of each window report and whether it was sent |

The installer runs without administrator rights. It asks ziva.sh which version of Ziva to install and downloads from GitHub: Ziva from https://github.com/ziva-sh/ziva-agent-plugin-godot and Godot from https://github.com/godotengine/godot. It checks Ziva's SHA-256 and Godot's SHA-512 before installing the files and stops if either checksum is wrong. On a Mac it then removes the "downloaded from the internet" mark from the Ziva folder it installed.

## What it sends to us

**Window reports.** Since 0.4.9, the installer sends a report when its window opens, when an install ends or if you close the window early. Each report includes the installer version, operating system, processor type, game engine, project type (new or existing), step reached and any error code. A random ID connects reports from the same window. It changes each time you open the installer. Reports contain no names, email addresses, file paths or project names.

**How to opt out.** The command line sends no reports. The window skips reports if it finds **No telemetry** or **Basic system information** in Ziva's **Settings > General**. It checks Godot's usual settings folder and Steam copies. It can miss settings stored elsewhere, including portable copies of Godot.

**Version checks.** Since 0.4.10, both the window and command line ask ziva.sh which version to install, even with telemetry off. The server sees the installer version and your IP address.

You can inspect the reports in `.ziva/installer.log` and the code in `src/installer/report.rs` and `src/gui/app.rs`. Details: https://ziva.sh/privacy

## Check your download

- Get it from https://ziva.sh/download or from https://github.com/ziva-sh/ziva-agent-plugin-installer/releases. Copies on other download sites are not from us.
- Windows: right-click the file, then Properties, then Digital Signatures. The signer is Zivash, Inc.
- Mac: the app is signed by Zivash, Inc. and notarized by Apple.
- Every system: compare the file's SHA-256 with the one GitHub shows next to it under Releases.

## Command line, for scripts and AI agents

Replace `ziva-agent-installer` below with the path to your executable. If you used the install script, run `~/.ziva/bin/ziva-installer` on Linux or macOS, or `& "$env:USERPROFILE\.ziva\bin\ziva-installer.cmd"` in PowerShell.

```
ziva-agent-installer new my-game --dry-run --output json
ziva-agent-installer new my-game
ziva-agent-installer install path/to/project
```

`--dry-run` prints the plan and changes nothing in your project. `--output json` prints one JSON result, with an error code if something fails. More options: `ziva-agent-installer help install`.

## Build it yourself

```
cargo build --release
cargo test
```

You need stable Rust. From version 0.4.8, each release is one commit here with the same version number.

## Which Ziva repository is which

| Repository | What it is |
| --- | --- |
| This one | The Ziva installer: the app that sets up Godot and Ziva |
| https://github.com/ziva-sh/ziva-agent-plugin-godot | Ziva itself, the AI agent in the Godot editor: releases and bug reports |
| https://github.com/ziva-sh/godot-mcp | Ziva Godot MCP: connects Claude Code and Codex to Godot, so your agent can run your game and edit it |

This repository holds the installer's source code only, not the source code of Ziva.

## Help

- Something stopped you: https://ziva.sh/docs/troubleshooting-installation
- Bugs: https://github.com/ziva-sh/ziva-agent-plugin-godot/issues
- What Ziva does with your code: https://ziva.sh/privacy
- Ziva Discord: https://discord.gg/hFAdBdmWxV
- Email: hello@ziva.sh

## License

The installer and Ziva are proprietary software of Zivash, Inc. and are not open source; use is governed by the terms of service at https://ziva.sh/terms.
