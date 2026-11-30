# Running the MCP server

`writebook mcp serve` gives agents access to one Writebook instance over HTTP.
Each agent signs in to your Writebook with OAuth, and Writebook issues it a
token that only this MCP server accepts. The server exchanges that token with
Writebook for a short-lived one, and uses that to read and change books.

Give the server its own host name, like `mcp.example.com`. MCP clients look
for its sign-in details at `/.well-known/oauth-protected-resource/mcp` on that
host.

The server and your Writebook share a secret of at least 32 characters. Make
one with:

```sh
openssl rand -hex 32
```

## With ONCE

ONCE is the easiest way to run the server. It handles TLS for you.

Tell your Writebook about the server. `--env` replaces the app's environment
variables, so include any you already set:

```sh
once update books.example.com \
  --env MCP_SERVER_URL=https://mcp.example.com/mcp \
  --env MCP_SERVER_SECRET=<the secret>
```

Then deploy the server:

```sh
once deploy ghcr.io/basecamp/writebook-cli --host mcp.example.com \
  --env WRITEBOOK_MCP_INSTANCE=https://books.example.com \
  --env WRITEBOOK_MCP_PUBLIC_URL=https://mcp.example.com \
  --env WRITEBOOK_MCP_SECRET=<the secret>
```

The Docker image runs the server on port 80 by default. It reads its settings
from these environment variables:

- `WRITEBOOK_MCP_INSTANCE`: the URL of your Writebook.
- `WRITEBOOK_MCP_PUBLIC_URL`: the server's https address. Your Writebook's
  `MCP_SERVER_URL` is this address followed by `/mcp`.
- `WRITEBOOK_MCP_SECRET`: the secret, the same as your Writebook's
  `MCP_SERVER_SECRET`.
- `WRITEBOOK_MCP_READ_ONLY=true`: serve only the tools that read.

The server checks the secret with your Writebook when it starts, and stops if
Writebook doesn't accept it.

## Behind another proxy

Set `MCP_SERVER_URL` and `MCP_SERVER_SECRET` on your Writebook as above, then
start the server with the same settings, as flags or environment variables:

```sh
WRITEBOOK_MCP_SECRET=<the secret> writebook mcp serve \
  --instance https://books.example.com --public-url https://mcp.example.com
```

The secret can only be set with the environment variable.

The server uses plain HTTP and listens on `127.0.0.1:8080`, so put it behind a
proxy that handles TLS. The proxy must pass on the `Authorization` header.
`GET /up` returns 200 without a token. Use it for health checks.

With kamal-proxy, deploy it as it is, without `--path-prefix`. With Caddy:

```
mcp.example.com {
  reverse_proxy 127.0.0.1:8080
}
```

With Apache, turn on `mod_proxy` and `mod_proxy_http`:

```apache
<VirtualHost *:443>
  ServerName mcp.example.com
  # your TLS settings

  ProxyPass        / http://127.0.0.1:8080/
  ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
