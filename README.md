# Ziva installer for Godot

[![Install test](https://github.com/ziva-sh/ziva-agent-plugin-installer/actions/workflows/install-test.yml/badge.svg?branch=main)](https://github.com/ziva-sh/ziva-agent-plugin-installer/actions/workflows/install-test.yml)

The Ziva installer is a small app for Windows, macOS and Linux that sets up a Godot project with Ziva, the AI agent for the Godot editor. It finds your copy of Godot or downloads the right one for your computer, opens your project or creates a new one, installs Ziva and opens Godot.

Download it: https://ziva.sh/download

The installer's source code is public in this repository. Every day a test installs the released files on fresh Windows, Mac and Linux machines that don't have Godot. The badge above shows the latest result.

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

The installer runs without administrator rights. It asks ziva.sh which version of Ziva to install and downloads from GitHub: Ziva from https://github.com/ziva-sh/ziva-agent-plugin-godot and Godot from https://github.com/godotengine/godot. It checks Ziva's SHA-256 and Godot's SHA-512 checksum before unpacking and stops if one is wrong. On a Mac it then removes the "downloaded from the internet" mark from the Ziva folder it installed.

## What it sends to us

From version 0.4.9, the window sends an anonymous report when it opens, when an install ends, and when you close it before that. It holds the installer version, your system and processor type, Godot or Unity, new or existing project, the step reached, an error code if there was one, and a random ID that is new each time. It holds no names, emails, file paths or project names. The command line sends no reports, and the window sends none if you turned telemetry down in Ziva's settings in Godot. From version 0.4.10, every install, also from the command line, asks ziva.sh which version of Ziva to install; that request contains the installer version and, like any web request, your IP address. The code is in `src/installer/report.rs` and `src/gui/app.rs`. Details: https://ziva.sh/privacy

## Check your download

- Get it from https://ziva.sh/download or from https://github.com/ziva-sh/ziva-agent-plugin-installer/releases. Copies on other download sites are not from us.
- Windows: right-click the file, then Properties, then Digital Signatures. The signer is Zivash, Inc.
- Mac: the app is signed by Zivash, Inc. and notarized by Apple.
- Every system: compare the file's SHA-256 with the one GitHub shows next to it under Releases.

## Command line, for scripts and AI agents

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
