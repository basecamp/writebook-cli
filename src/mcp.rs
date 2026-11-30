//! `writebook mcp`: Writebook books as MCP tools.
//!
//! On stdio it serves every instance in the inventory, with the person's own
//! sign-ins, to an MCP client on the same machine. `mcp serve` serves one
//! instance over HTTP, and every request to /mcp has to include a Writebook
//! token. The server sends that token only to that instance and uses no
//! stored login, so a request without a token can't use anyone else's.

mod log;
mod tools;

use anyhow::{Context, Result, bail};
use axum::extract::Request;
use axum::http::{StatusCode, header, request::Parts};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use sha2::Digest;
use std::time::Instant;

use crate::inventory::{self, Inventory};
use crate::web::Web;
use crate::{api, creds};

const ACCEPTED_FOR: std::time::Duration = std::time::Duration::from_secs(60);

pub fn run(read_only: bool) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    log::start();

    runtime.block_on(serve_stdio(read_only))
}

pub fn serve(instance: Option<&str>, read_only: bool, bind: &str, public_url: Option<&str>) -> Result<()> {
    let host = inventory::host(instance)?;
    creds::ensure_private_connection(&host)?;
    let public_url = match public_url {
        Some(url) => Some(origin(url).context(
            "--public-url takes the address clients reach the server at, with no path, like https://mcp.example.com",
        )?),
        None => None,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    log::start();

    runtime.block_on(serve_http(host, read_only, bind, public_url))
}

fn origin(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .filter(|it| {
            matches!(it.scheme(), "http" | "https")
                && it.host().is_some()
                && it.path() == "/"
                && it.query().is_none()
                && it.fragment().is_none()
                && it.username().is_empty()
        })
        .map(|it| it.origin().ascii_serialization())
}

async fn serve_stdio(read_only: bool) -> Result<()> {
    let writebook = tokio::task::spawn_blocking(move || -> Result<Writebook> {
        let inventory = Inventory::load()?;

        if inventory.instances.is_empty() {
            bail!("there are no instances to serve. Add one with `writebook instance add <url>`");
        }

        let mut can_write = false;
        for instance in inventory.instances.values() {
            can_write |= creds::can_write(&instance.url)?;
        }

        Ok(Writebook {
            origin: Origin::Inventory,
            read_only: read_only || !can_write,
        })
    })
    .await??;

    log::serving("inventory", "stdio", None, writebook.read_only);
    writebook.serve(rmcp::transport::stdio()).await?.waiting().await?;
    Ok(())
}

async fn serve_http(host: String, read_only: bool, address: &str, public_url: Option<String>) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .with_context(|| format!("could not listen on {address}"))?;
    let gate = Gate {
        writebook: host.clone(),
        public_url,
        accepted: Default::default(),
    };
    let logged = host.clone();
    let writebook = Writebook {
        origin: Origin::Served { host },
        read_only,
    };

    log::serving(
        &logged,
        "http",
        Some(format!("http://{}/mcp", listener.local_addr()?)),
        read_only,
    );
    if logged.starts_with("http://") {
        log::unencrypted_instance();
    }

    // Allow any Host header. Host checks stop a web page from using a local
    // server's stored login, and this server doesn't store one.
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(Vec::<String>::new())
        .with_legacy_session_mode(false)
        .with_json_response(true);
    let service: StreamableHttpService<Writebook, NeverSessionManager> =
        StreamableHttpService::new(move || Ok(writebook.clone()), Default::default(), config);
    let root = gate.clone();
    let mcp = gate.clone();
    let router = axum::Router::new()
        .route_service("/mcp", service)
        .route_layer(middleware::from_fn_with_state(gate, require_token))
        .route("/up", axum::routing::get(|| async { "ok\n" }))
        .route(
            "/.well-known/oauth-protected-resource",
            axum::routing::get(
                move |headers: axum::http::HeaderMap| async move { root.resource_metadata(&headers, "") },
            ),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            axum::routing::get(
                move |headers: axum::http::HeaderMap| async move { mcp.resource_metadata(&headers, "/mcp") },
            ),
        )
        .layer(middleware::from_fn(log_request));

    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            if let Err(error) = tokio::signal::ctrl_c().await {
                eprintln!("could not listen for ctrl-c, shutting down: {error}");
            }
        })
        .await?;
    Ok(())
}

async fn log_request(request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    let response = next.run(request).await;

    log::http_request(&method, response.status().as_u16(), started.elapsed());
    response
}

async fn require_token(
    axum::extract::State(gate): axum::extract::State<Gate>,
    request: Request,
    next: Next,
) -> Response {
    match bearer(request.headers()) {
        None => gate.challenge(request.headers(), None, "a Writebook token is required\n"),
        Some(token) => match gate.check(token).await {
            Check::Accepted => next.run(request).await,
            Check::Rejected => gate.challenge(
                request.headers(),
                Some("invalid_token"),
                "Writebook did not accept this token\n",
            ),
            Check::Failed => (StatusCode::BAD_GATEWAY, "could not check the token with Writebook\n").into_response(),
        },
    }
}

enum Check {
    Accepted,
    Rejected,
    Failed,
}

#[derive(Clone)]
struct Gate {
    writebook: String,
    public_url: Option<String>,
    accepted: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<[u8; 32], Instant>>>,
}

impl Gate {
    async fn check(&self, token: String) -> Check {
        let digest: [u8; 32] = sha2::Sha256::digest(token.as_bytes()).into();

        if self.recently_accepted(&digest) {
            Check::Accepted
        } else {
            let writebook = self.writebook.clone();
            let answer = tokio::task::spawn_blocking(move || {
                api::agent()
                    .get(&format!("{writebook}/books.json"))
                    .header("Authorization", &format!("Bearer {token}"))
                    .header("Accept", "application/json")
                    .call()
                    .map(|it| it.status().as_u16())
            })
            .await;

            match answer {
                Ok(Ok(401)) => Check::Rejected,
                Ok(Ok(status)) if (200..300).contains(&status) => {
                    self.remember(digest);
                    Check::Accepted
                }
                _ => Check::Failed,
            }
        }
    }

    fn recently_accepted(&self, digest: &[u8; 32]) -> bool {
        match self.accepted.lock() {
            Ok(accepted) => accepted.get(digest).is_some_and(|it| it.elapsed() < ACCEPTED_FOR),
            Err(_) => false,
        }
    }

    fn remember(&self, digest: [u8; 32]) {
        if let Ok(mut accepted) = self.accepted.lock() {
            accepted.retain(|_, at| at.elapsed() < ACCEPTED_FOR);
            accepted.insert(digest, Instant::now());
        }
    }

    // https://www.rfc-editor.org/rfc/rfc9728#section-5.1
    fn challenge(&self, headers: &axum::http::HeaderMap, error: Option<&str>, message: &'static str) -> Response {
        let error = error.map(|it| format!(r#"error="{it}", "#)).unwrap_or_default();
        let challenge = match self.public_url(headers) {
            Some(url) => format!(r#"Bearer {error}resource_metadata="{url}/.well-known/oauth-protected-resource/mcp""#),
            None => format!("Bearer {error}").trim_end_matches([',', ' ']).to_string(),
        };

        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, challenge)],
            message,
        )
            .into_response()
    }

    // The resource is the path the metadata was asked for under, so the bare
    // well-known path describes the server's root.
    // https://www.rfc-editor.org/rfc/rfc9728#section-3.3
    fn resource_metadata(&self, headers: &axum::http::HeaderMap, path: &str) -> Response {
        match self.public_url(headers) {
            Some(url) => {
                let metadata = serde_json::json!({
                    "resource": format!("{url}{path}"),
                    "resource_name": "Writebook",
                    "authorization_servers": [self.writebook],
                    "scopes_supported": ["read", "write"],
                    "bearer_methods_supported": ["header"],
                });

                ([(header::CONTENT_TYPE, "application/json")], metadata.to_string()).into_response()
            }
            None => (StatusCode::BAD_REQUEST, "a Host header is required\n").into_response(),
        }
    }

    fn public_url(&self, headers: &axum::http::HeaderMap) -> Option<String> {
        match &self.public_url {
            Some(url) => Some(url.clone()),
            None => {
                let forwarded = headers.get("x-forwarded-proto").and_then(|it| it.to_str().ok());
                let scheme = match forwarded.and_then(|it| it.split(',').next()).map(str::trim) {
                    Some("https") => "https",
                    _ => "http",
                };
                let host = headers.get(header::HOST)?.to_str().ok()?;

                origin(&format!("{scheme}://{host}"))
            }
        }
    }
}

fn bearer(headers: &axum::http::HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?
        .trim();
    Some(token.to_string()).filter(|it| !it.is_empty())
}

#[derive(Clone)]
struct Writebook {
    origin: Origin,
    read_only: bool,
}

#[derive(Clone)]
enum Origin {
    Inventory,
    Served { host: String },
}

/// What a tool needs to talk to an instance as the caller.
/// Reads always send a token, so a lost sign-in is an error rather than an
/// answer as an anonymous reader.
pub struct Connection {
    host: String,
    caller_token: Option<String>,
}

impl Connection {
    fn to_instance(instance: Option<&str>) -> Result<Connection> {
        let inventory = Inventory::load()?;
        let host = inventory.find(instance)?.1.url.clone();
        Ok(Connection {
            host,
            caller_token: None,
        })
    }

    fn ensure_can_write(&self) -> Result<()> {
        match self.caller_token {
            Some(_) => Ok(()),
            None => creds::ensure_can_write(&self.host),
        }
    }

    fn web(&self) -> Result<Web> {
        let token = match &self.caller_token {
            Some(token) => token.clone(),
            None => match creds::signed_in_token(&self.host)? {
                Some(token) => token.value,
                None => bail!(
                    "you're not signed in to {}. Sign in with `{}`",
                    self.host,
                    inventory::sign_in_command(&self.host, &inventory::profile_for(&self.host)?)
                ),
            },
        };

        Ok(Web::new(&self.host, Some(token)))
    }

    fn client(&self) -> Result<api::Client> {
        match &self.caller_token {
            Some(token) => Ok(api::Client::with_token(&self.host, creds::Token::given(token.clone()))),
            None => api::Client::connect(&self.host),
        }
    }
}

impl ServerHandler for Writebook {
    fn get_info(&self) -> ServerConfig {
        let books = match &self.origin {
            Origin::Inventory => "Books on your Writebook instances. list_instances lists them, and every other tool \
                                  takes one as instance, or uses the default one."
                .to_string(),
            Origin::Served { host } => format!("Books on the Writebook at {host}."),
        };
        let changes = if self.read_only {
            "Nothing here can change a book."
        } else {
            "To change a page, read it first: update_page needs the fingerprint read_page gave, so it never \
             overwrites a change made in between."
        };

        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("writebook", env!("CARGO_PKG_VERSION")))
            .with_instructions(format!(
                "{books} Find a book with list_books or search, see its pages with book_contents, and read them with \
                 read_page or read_book. {changes}"
            ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools::list(
            self.read_only,
            matches!(self.origin, Origin::Inventory),
        )))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let served = match &self.origin {
            Origin::Inventory => None,
            Origin::Served { host } => match context
                .extensions
                .get::<Parts>()
                .and_then(|parts| bearer(&parts.headers))
            {
                Some(token) => Some(Connection {
                    host: host.clone(),
                    caller_token: Some(token),
                }),
                None => return Ok(failure("a Writebook token is required").into()),
            },
        };

        let read_only = self.read_only;
        let name = request.name.to_string();
        let arguments = request.arguments.unwrap_or_default();

        let started = Instant::now();
        let outcome = tokio::task::spawn_blocking(move || {
            let outcome = tools::call(&name, &arguments, served, read_only);
            log::tool_call(&name, &outcome, started.elapsed());
            outcome
        })
        .await
        .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;

        Ok(match (outcome, &self.origin) {
            (Ok(value), _) => CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string_pretty(&value).expect("a JSON value always serializes"),
            )]),
            // The CLI's message for a rejected token tells you to sign in
            // again, which doesn't apply to a token sent over HTTP.
            (Err(error), Origin::Served { host }) if error.downcast_ref::<api::TokenRejected>().is_some() => {
                failure(&format!("{host} did not accept your Writebook token"))
            }
            (Err(error), Origin::Served { .. }) => match error.downcast_ref::<api::ScopeTooNarrow>() {
                Some(refusal) if refusal.missing == api::MissingScope::Write => failure(
                    "Writebook says this connection can only read. Reconnect the app and choose \"Read and change books\"",
                ),
                Some(_) => failure(
                    "Writebook says this connection doesn't have the access to do that. Reconnect the app and approve the access it needs",
                ),
                None => failure(&format!("{error:#}")),
            },
            (Err(error), _) => failure(&format!("{error:#}")),
        }
        .into())
    }
}

fn failure(message: &str) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.to_string())])
}
