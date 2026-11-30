# Writebook CLI

Read, clone and edit books on any Writebook instance.

## Installation

With [mise](https://mise.jdx.dev):

```sh
mise use -g github:basecamp/writebook-cli
```

On Omarchy:

```sh
omarchy-mise-install github:basecamp/writebook-cli writebook
```

To upgrade, run `writebook upgrade`.

## Usage

Sign in to your Writebook. The CLI prints a link to approve in the browser:

```sh
writebook instance add https://books.example.com
```

To manage people and settings from `writebook tui`, an administrator ticks
"Manage people and settings" when approving.

Add `--read-only` if this device only needs to read books. To sign in without
approving anything, use an API token from your Writebook profile instead. It
can only read:

```sh
writebook instance add https://books.example.com --api-token < token.txt
```

Find a book and read it:

```sh
writebook book list
writebook book contents 4
writebook read https://books.example.com/4/field-notes/12/getting-started
writebook search "roll back" --book 4
```

To edit a book, clone it into a folder of Markdown files:

```sh
writebook clone https://books.example.com/4/field-notes
cd field-notes
```

Each page is a Markdown file. `index.md` holds the book's settings and its
table of contents. The order of its lines is the order of the book:

```markdown
---
title: Field Notes
author: Stanko
theme: green
cover: assets/cover.jpg
---

# Part One {theme=blue}               ← a section
[Getting Started](getting-started.md) ← a page
![A sunset](assets/sunset.jpg)        ← a picture
```

Edit the files with any tool, then sync like with git:

```sh
writebook status
writebook pull
writebook push
```

To work with more than one Writebook, add each one under a short name and pick
it with `--instance`:

```sh
writebook instance add https://handbook.example.org --alias handbook
writebook book list --instance handbook
```

There's also an MCP server which allows agents to read and edit books directly
on all configured instances. To give Claude access to it run:

```sh
claude mcp add writebook -- writebook mcp
```

It can also be used as a server to give anyone's agent access to a Writebook
instance using their own logins:

```sh
writebook mcp --instance https://books.example.com --serve 127.0.0.1:8080
```

Or run it with Docker:

```sh
docker run -p 8080:8080 ghcr.io/basecamp/writebook-cli mcp --instance https://books.example.com --serve 0.0.0.0:8080
```

Agents that sign in with OAuth are sent to your Writebook to sign in. Put the
server behind https, with the proxy passing on the original `Host` and sending
`X-Forwarded-Proto: https`. If your proxy can't, pass the server's address with
`--public-url https://mcp.example.com`. Run it yourself, next to your
Writebook: every request's token passes through it.

[doc/mcp-server.md](doc/mcp-server.md) shows how to set it up behind
kamal-proxy, Caddy and Apache, and with ONCE.

To browse your books in the terminal, and add, delete, move and publish
pages, run:

```sh
writebook tui
```

Run `writebook --help` for every command.

## Development

`bin/setup` installs the tools with mise. After that, `bin/dev` runs everything else:

```sh
bin/dev code lint     # Check the formatting, clippy and the style rules
bin/dev code review   # Lint, then review the branch against doc/review.md
bin/dev test run      # Run the tests
```

`tests/live.rs` runs against a real Writebook:

```sh
docker run -d --name writebook -p 3000:80 -e SECRET_KEY_BASE=$(openssl rand -hex 64) -e DISABLE_SSL=1 ghcr.io/basecamp/writebook:main
docker exec -i writebook bin/rails runner - < tests/support/seed.rb
WRITEBOOK_LIVE_URL=http://localhost:3000 bin/dev test run
```

To publish a release, see [RELEASING.md](RELEASING.md).
