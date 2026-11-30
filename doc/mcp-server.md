# Running the MCP server

`writebook mcp serve` gives agents access to one Writebook instance over HTTP.
Each agent uses its own Writebook sign-in. Agents that sign in with OAuth are
sent to your Writebook to sign in.

Every request's token passes through the server, so run it yourself, on a
machine you control.

Give the server its own host name, like `mcp.example.com`. Don't put it under
a path on another site, because MCP clients look for its sign-in details at
`/.well-known/oauth-protected-resource` on the root of the host.

## With ONCE

ONCE is the easiest way to run the server. It handles TLS and sets the headers
the server needs.

```sh
once deploy ghcr.io/basecamp/writebook-cli --host mcp.example.com \
  --env WRITEBOOK_MCP_INSTANCE=https://books.example.com
```

The Docker image runs the server on port 80 by default. The server reads its
settings from these environment variables:

- `WRITEBOOK_MCP_INSTANCE`: the URL of your Writebook. Required.
- `WRITEBOOK_MCP_READ_ONLY=true`: serve only the tools that read.
- `WRITEBOOK_MCP_PUBLIC_URL`: the server's address, if the proxy in front of
  it doesn't pass on the original `Host` header. ONCE doesn't need it.

## Behind another proxy

The server uses plain HTTP, so put it behind a proxy that handles TLS. The
proxy must:

- pass on the original `Host` header,
- send `X-Forwarded-Proto: https`,
- pass on the `Authorization` header.

If the proxy can't pass on the `Host` header, start the server with
`--public-url https://mcp.example.com`.

`GET /up` returns 200 without a token. Use it for health checks.

### kamal-proxy

kamal-proxy passes on the `Host` header, sends `X-Forwarded-Proto`, and checks
`/up` before it sends traffic to the server. You don't need to change anything.
Don't deploy the server with `--path-prefix`.

### Caddy

Caddy passes on the `Host` header and sends `X-Forwarded-Proto` by default:

```
mcp.example.com {
  reverse_proxy 127.0.0.1:8080
}
```

### Apache

Apache doesn't pass on the `Host` header or send `X-Forwarded-Proto` by
default. Turn on `mod_proxy`, `mod_proxy_http` and `mod_headers`, and set both:

```apache
<VirtualHost *:443>
  ServerName mcp.example.com
  # your TLS settings

  ProxyPreserveHost On
  RequestHeader set X-Forwarded-Proto "https"
  ProxyPass        / http://127.0.0.1:8080/
  ProxyPassReverse / http://127.0.0.1:8080/
</VirtualHost>
```
