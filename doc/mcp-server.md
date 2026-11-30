# Running the MCP server behind a proxy

`writebook mcp serve` speaks plain HTTP, so put it behind a proxy that ends
TLS. MCP clients sign in with OAuth: the server points them at your Writebook,
and builds the addresses it gives them from the request. So the proxy must:

- pass on the original `Host` header,
- send `X-Forwarded-Proto: https`,
- pass on the `Authorization` header.

Run it yourself, next to your Writebook: every request's token passes
through it.

If the proxy can't pass on the `Host`, give the server its address with
`--public-url https://mcp.example.com`.

Give the server a host of its own, like `mcp.example.com`, not a path on
another site. MCP clients look for its sign-in details at
`/.well-known/oauth-protected-resource` at the root of the host.

`GET /up` answers 200 without a token, for health checks.

## kamal-proxy

Deploy it as it is. kamal-proxy passes on the `Host`, sends
`X-Forwarded-Proto`, and waits for `/up` to answer before it sends traffic.
Don't deploy it under `--path-prefix`.

## Caddy

```
mcp.example.com {
  reverse_proxy 127.0.0.1:8080
}
```

Caddy passes on the `Host` and sends `X-Forwarded-Proto` by default.

## ONCE

ONCE can't pass arguments to a container, so the image serves MCP on port 80
by default and reads its settings from environment variables:

```sh
once deploy ghcr.io/basecamp/writebook-cli --host mcp.example.com \
  --env WRITEBOOK_MCP_INSTANCE=https://books.example.com
```

`WRITEBOOK_MCP_READ_ONLY=true` serves only the tools that read, and
`WRITEBOOK_MCP_PUBLIC_URL` sets `--public-url`. ONCE puts the server behind
kamal-proxy, which handles TLS and the headers.

## Apache

Apache doesn't pass on the `Host` or send `X-Forwarded-Proto` by default. It
needs `mod_proxy`, `mod_proxy_http` and `mod_headers`:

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
