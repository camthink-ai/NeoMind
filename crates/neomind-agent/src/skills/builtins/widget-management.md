---
id: widget-management
summary: Install and uninstall widgets from the market.
not_for: [writing widget code (widget-development)]
name: Widget Management (Install/Market/List)
aliases: [widget]
description: Use when the user wants to INSTALL or MANAGE existing dashboard widgets — installing from market, listing, getting bundle, uninstalling. Distinct from DEVELOPMENT (that's widget-development). Covers widget install/market/bundle even without saying 'widget' (e.g. '装个仪表盘组件'). Includes 组件安装/卸载/市场.
category: widget
origin: builtin
priority: 90
token_budget: 4500
triggers:
  keywords: [widget list, widget get, widget bundle, widget install, widget uninstall, widget market, widget market-install, widget market-list, dashboard widget, 安装组件, 卸载组件, 组件列表, 组件市场, 市场组件, 获取组件, neomind widget]
  tool_target:
    - tool: shell
      actions: [list, get, bundle, install, uninstall, market-install, market-list]
anti_triggers:
  keywords: [create widget, scaffold widget, IIFE, bundle.js, React, 开发组件, 开发 widget, manifest.json, dashboard component develop]
---

# widget-management

Manage reusable dashboard component packages, not individual dashboard widget instances. Use dashboard-management for a widget placed on a dashboard.
Inspect installed components and package metadata; install/update the requested package and verify component availability.
Respect component schemas and data-source formats. A loaded bundle does not establish that a particular dashboard binding works.
Load package, installation, or troubleshooting reference sections for details.

## Commands
| Command | Purpose |
|---|---|
| `neomind widget list` | List all ready-to-use widgets across built-in types, installed custom/market widgets, and extension-provided components |
| `neomind widget get <id>` | Get manifest, `config_schema`, `default_config`, and a copy-ready `usage_example` (for built-in, custom/market, or extension widgets) |
| `neomind widget bundle <id>` | Get a widget's bundle (JS/CSS) |
| `neomind widget validate <path>` | Validate `manifest.json` + `bundle.js` (or `.zip`) before installing |
| `neomind widget install <path>` | Install from a scaffolded dir or `.zip`. Use DATA-RELATIVE paths (`frontend-components/<id>`) — absolute macOS paths contain a space ("Application Support") and must be quoted; relative sidesteps it. A BARE widget id (`widget install gauge-3832`) also resolves into the store dir |
| `neomind widget uninstall <id>` | Uninstall a widget |
| `neomind widget market-list [filter]` | List marketplace widgets (pass a keyword to filter compactly) |
| `neomind widget market-install <id>` | Install a widget from the marketplace |
| `neomind widget create` | Scaffold a NEW widget (dev — see `widget-development` skill; add `--install` to scaffold+register in one step) |

## Detailed reference
Use skill(action="load", id="widget-management", section="<exact returned title>") only for the needed detail. Section titles are returned with this overview.

<!-- SKILL_REFERENCE -->


# Widget Management (Install / Market / List)

Manage dashboard widgets and the widget marketplace. (For *developing* a widget from scratch, see the `widget-development` skill.)

## CRITICAL Rules

1. **Install from a local scaffold/zip** → `neomind widget install <path>`. **Install from the marketplace** → `neomind widget market-install <id>` — different commands.
2. **`neomind widget bundle <id>`** returns the widget's JS/CSS bundle (for inspection/embedding) — NOT `file_write`/`file_read`/`web_fetch`.
3. **`neomind widget market-list`** lists installable marketplace widgets; **`neomind widget list`** lists all ready-to-use widgets (`builtin_types`, installed custom/market `widgets`, and `extension_widgets`).
4. **`neomind widget get <id>`** works for ANY source (built-in, custom/market, or extension) and includes a copy-ready `usage_example` payload for `neomind dashboard add-components`.
5. RUN the command yourself and report the output — don't narrate.

## Command Cheat-Sheet

| Command | Purpose |
|---|---|
| `neomind widget list` | List all ready-to-use widgets (built-in, installed custom/market, extension) |
| `neomind widget get <id>` | Show manifest, `config_schema`, `default_config`, and copy-ready `usage_example` |
| `neomind widget bundle <id>` | Get a widget's bundle (JS/CSS) |
| `neomind widget validate <path>` | Validate `manifest.json` + `bundle.js` (or `.zip`) before installing |
| `neomind widget install <path>` | Install from a scaffolded dir or `.zip`. Use DATA-RELATIVE paths (`frontend-components/<id>`) — absolute macOS paths contain a space ("Application Support") and must be quoted; relative sidesteps it. A BARE widget id (`widget install gauge-3832`) also resolves into the store dir |
| `neomind widget uninstall <id>` | Uninstall a widget |
| `neomind widget market-list [filter]` | List marketplace widgets (pass a keyword to filter compactly) |
| `neomind widget market-install <id>` | Install a widget from the marketplace |
| `neomind widget create` | Scaffold a NEW widget (dev — see `widget-development` skill; add `--install` to scaffold+register in one step) |

### Examples

```bash
neomind widget list
neomind widget market-list
neomind widget market-install gauge-chart
neomind widget bundle gauge-chart
neomind widget get gauge-chart
neomind widget install ./my-widget/
neomind widget uninstall gauge-chart
```
