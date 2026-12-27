# OAuth Server

- [Introduction](#introduction)
    - [OAuth or personal access tokens](#oauth-or-personal-access-tokens)
- [Getting started](#getting-started)
    - [The OAuth tables](#the-oauth-tables)
    - [Offering scopes](#offering-scopes)
- [Protecting routes](#protecting-routes)
    - [The API](#the-api)
    - [Routes outside the API](#routes-outside-the-api)
    - [Finding out which app is calling](#the-calling-app)
- [Clients](#clients)
    - [Apps that register themselves](#apps-that-register-themselves)
    - [Creating clients](#creating-clients)
    - [Connecting a partner](#connecting-a-partner)
    - [Managing clients](#managing-clients)
- [The approval page](#the-approval-page)
    - [Customizing the page](#customizing-the-page)
    - [When the page is skipped](#when-the-page-is-skipped)
- [Connected apps](#connected-apps)
- [Tokens](#tokens)
    - [Token lifetimes](#token-lifetimes)
    - [Pruning](#pruning)
- [Events](#events)
- [Testing](#testing)
- [Endpoints and standards](#endpoints-and-standards)

<a name="introduction"></a>
## Introduction

An OAuth server lets other apps act for your users without ever seeing their passwords. Suppose one of your users wants Claude to read their orders. Claude sends them to your application, where they log in as usual, see what Claude is asking for, and approve it. Claude receives a token that does only what the user approved, and the user can disconnect it at any time.

Laravel's OAuth server is part of the framework. It uses your existing [login page](authentication.md), [database](database.md), and user provider, and its tokens work with the `Authenticate` and `RequireScopes` middleware you already use. There are no encryption keys to generate and no separate service to run.

<a name="oauth-or-personal-access-tokens"></a>
### OAuth or personal access tokens

If your users only need a token for a script or your own mobile app, [personal access tokens](api-authentication.md) are simpler. Choose OAuth when other people's apps should connect to your application, or when an app such as an AI assistant expects to log in by itself. You may offer both. Every route that accepts one kind of token accepts the other.

To let users log in to your application with their Google or GitHub account, see [social login](social-login.md) instead.

<a name="getting-started"></a>
## Getting started

Enable the `oauth` feature in `Cargo.toml`, along with your database driver:

```toml
laravel-rust = { version = "0.7", features = ["oauth", "database-postgres"] }
```

Then call `app.oauth()` in `src/app.rs`. Your application also needs a [session guard](authentication.md#registering-a-guard) and a login page marked with `#[auth::page(login)]`, since guests log in before they approve an app:

```rust
use laravel::model;

Application::configure()
    .with_auth(|auth, _| {
        auth.session::<model::Users<User>>();
    })
    .with_services(|app| {
        app.oauth()
            .scope("orders:read", "View your orders")
            .scope("orders:create", "Place orders for you");
    })
```

Apps find your server through the `APP_URL` environment variable, so set it to the address that users and apps see. In production, it must start with `https://`. It can't have a path, because apps look for the server at the root of its domain.

<a name="the-oauth-tables"></a>
### The OAuth tables

Create a [migration](migrations.md) for the `oauth_clients`, `oauth_grants`, and `oauth_tokens` tables:

```shell
laravel make:migration create_oauth_tables
```

Replace the contents of the generated file with the following line, then run `laravel migrate`:

```rust
laravel::oauth::tables!();
```

The tables work with integer, UUID, and ULID user IDs. Laravel stores only SHA-256 hashes of secrets, codes, and tokens.

<a name="offering-scopes"></a>
### Offering scopes

Each call to `scope` names something an app may ask for, with the description your users read before they approve it. An app that asks for a scope you don't offer is refused, and an app that asks for no scopes gets a token without any. Laravel ignores OpenID Connect scopes such as `openid` and `profile`, which some apps ask for by default.

A [package](packages.md) may call `app.oauth().scope(..)` too. Its scopes join the ones your application offers.

<a name="protecting-routes"></a>
## Protecting routes

<a name="the-api"></a>
### The API

You protect routes the same way for every kind of token. In `src/routes/api.rs`, `Authenticate` accepts OAuth access tokens, and `RequireScopes` checks what the user approved:

```rust
use laravel::auth::{Authenticate, RequireScopes};
use laravel::prelude::*;

pub fn routes(route: &mut Router) {
    route.middleware(Authenticate).group(|route| {
        route.get("/user", users::show);

        route
            .post("/orders", orders::store)
            .middleware(RequireScopes::all(["orders:create"]));
    });
}
```

In your handlers, `Authenticated<User>`, `Auth<User>`, and `user.token_can("orders:create")` work [as they do for personal access tokens](api-authentication.md#checking-scopes).

<a name="routes-outside-the-api"></a>
### Routes outside the API

A route that you register [without a middleware group](routing.md#the-default-route-files) is a resource of its own. A token that a user approved for `/rpc/orders` works only there. It can't call your API or another such route:

```rust
.with_routing(|routing, _| {
    routing.routes(|route| {
        route
            .post("/rpc/orders", rpc::orders)
            .middleware(RequireScopes::any(["orders:read", "orders:create"]));
    });
})
```

An app that supports OAuth discovery, as MCP clients do, needs only the route's URL. When it calls the route without a token, the `401` response tells it where to read about your server and which scopes to ask for:

```text
WWW-Authenticate: Bearer resource_metadata="https://example.com/.well-known/oauth-protected-resource/rpc/orders", scope="orders:read orders:create"
```

Don't add `Authenticate` to such a route. It would answer guests first, with a challenge that names no scopes, and the app would then ask for none.

From there, the app finds your server, registers, and sends the user to approve it. [MCP servers](mcp.md#authentication) are such routes, so MCP clients log in without any setup. An app without discovery names the route in the `resource` parameter instead, as described in [connecting a partner](#connecting-a-partner).

When the route's URI has parameters, each URL is a resource of its own: a token for `/teams/1/rpc` doesn't work on `/teams/2/rpc`. Routes with their own [domain](routing.md) don't accept OAuth tokens, unless they're in the `api` group.

<a name="the-calling-app"></a>
### Finding out which app is calling

Extract an `AccessToken` to learn which app a request comes from. Use an `Option` if the route also accepts sessions or personal access tokens. Without it, those requests get a `401`:

```rust
use laravel::oauth::AccessToken;
use laravel::prelude::*;

pub async fn store(
    Authenticated(user): Authenticated<User>,
    token: Option<AccessToken>,
    form: Valid<StoreOrder>,
) -> laravel::Result<Json<Order>> {
    let placed_by = match &token {
        Some(token) => token.client().await?.name,
        None => user.name.clone(),
    };

    // ...
}
```

The token also has the `client_id`, `grant_id`, `scopes`, and `expires_at` fields, and `token.can("orders:create")` checks a scope.

<a name="clients"></a>
## Clients

A client is an app that asks your users for access.

<a name="apps-that-register-themselves"></a>
### Apps that register themselves

By default, any app can become a client, in one of two ways:

- It publishes a JSON document about itself, and uses the document's URL as its client ID. Laravel fetches the document when a logged-in user opens the approval page. Claude and other recent MCP clients do this.
- It registers itself at `/oauth/register`, as older MCP clients do.

Registering gives an app no access. A user still has to approve it, and the approval page warns them that nobody verified the app's name. To limit who can register, set `OAUTH_REGISTRATION`:

| `OAUTH_REGISTRATION` | Who can become a client |
| --- | --- |
| `open` | Any app. The default |
| `documents` | Apps that publish a metadata document |
| `closed` | Only the [clients you create](#creating-clients) |

Laravel fetches documents only over HTTPS and only from public addresses, doesn't follow redirects, and reads at most 5 KB.

<a name="creating-clients"></a>
### Creating clients

For an app you know, such as your own mobile app or a partner's service, create the client yourself with the `oauth:client` command:

```shell
laravel oauth:client "Billing sync" --redirect https://billing.example.com/callback

laravel oauth:client "Acme iOS" --redirect acme://callback --public
```

The command prints the client's ID and secret. Use `--public` for an app that runs on your users' devices, which can't keep a secret. You may also create clients in code, such as for a developer portal:

```rust
use laravel::oauth::Client;

let created = Client::create("Billing sync")
    .redirect_uri("https://billing.example.com/callback")
    .await?;

let id = &created.client().id;
let secret = created.plain_secret(); // `None` for a public client

let ios = Client::create("Acme iOS")
    .redirect_uri("acme://callback")
    .public()
    .await?
    .into_client();
```

Show the secret right away, because Laravel stores only its hash. A redirect URI must match exactly. The one exception is the port of a loopback address such as `http://127.0.0.1/callback`, because command-line tools listen on any free port.

<a name="connecting-a-partner"></a>
### Connecting a partner

Any OAuth 2 library can connect. Besides the client ID and secret, a partner may need these values:

| Setting | Value |
| --- | --- |
| Issuer | Your `APP_URL`. Libraries with discovery find the rest |
| Authorization URL | `https://example.com/oauth/authorize` |
| Token URL | `https://example.com/oauth/token` |
| PKCE | On, with `S256`. Some libraries leave it off for clients with a secret |
| Scopes | Separated by spaces |
| `resource` | Only for a [route outside the API](#routes-outside-the-api): its full URL, on the authorization request |

An app must refresh its token from one place at a time, because [each refresh token works once](#token-lifetimes).

<a name="managing-clients"></a>
### Managing clients

`Client::query()` returns a [query builder](queries.md) for an admin page, and `Client::find` looks up one client:

```rust
use laravel::db::col;
use laravel::oauth::Client;
use laravel::prelude::*;

let clients = Client::query()
    .filter(col("registration").eq("app"))
    .order_by("name")
    .paginate::<Client>(20)
    .await?;

let client = Client::find(&id).await?.or_abort(404)?;

client.update().name("Invoices").await?;
client.update().redirect_uris(["https://invoices.example.com/callback"]).await?;

let rotated = client.rotate_secret().await?; // The old secret stops working
let secret = rotated.plain_secret();

client.revoke().await?;                      // Every token of the client stops working
```

A client serializes without its secret, so you may pass it to a page or return it as JSON.

<a name="the-approval-page"></a>
## The approval page

When an app asks for access, Laravel shows a page with the app's name, the scopes it wants, and where the user goes next. A guest logs in first and then returns to the page. For this to work, end your login handler with [`Redirect::intended`](authentication.md).

Each user can open the page 60 times a minute, which limits how many metadata documents they can make your server fetch.

<a name="customizing-the-page"></a>
### Customizing the page

To change the built-in page, copy the framework's `resources/views/oauth/consent.html` to `resources/views/vendor/laravel/oauth/consent.html` in your application and edit it.

To show another page instead, pass a handler to `consent`. The handler takes a `Consent`, along with any other extractor:

```rust
use laravel::inertia::{self, Page, props};
use laravel::oauth::Consent;
use laravel::prelude::*;

app.oauth()
    .scope("orders:read", "View your orders")
    .consent(show_consent);

async fn show_consent(consent: Consent) -> Page {
    inertia::render("OAuth/Consent", props! { consent })
}
```

The page submits a `POST` request to `approve_url` or `deny_url`. The following React page does this with Inertia's `router`:

```jsx
import { router } from "@inertiajs/react";

export default function Consent({ consent }) {
    return (
        <main>
            <h1>{consent.client.name} wants to use your account</h1>

            {consent.warnings.map((warning) => <p key={warning}>{warning}</p>)}

            <ul>
                {consent.scopes.map((scope) => <li key={scope.name}>{scope.description}</li>)}
            </ul>

            <p>You will return to {consent.client.redirect_host}</p>

            <button onClick={() => router.post(consent.deny_url)}>Cancel</button>
            <button onClick={() => router.post(consent.approve_url)}>Approve</button>
        </main>
    );
}
```

With a [view](views.md), use two forms with `{{ csrf_field() }}`.

If your application speaks [other languages](localization.md), `laravel lang:publish es` adds the page's text to your language file. The `warnings` and scope descriptions reach your own page already translated.

> [!WARNING]
> Always show `redirect_host` and the `warnings`. Any app can call itself "Claude", but it can't fake where the user goes next.

<a name="when-the-page-is-skipped"></a>
### When the page is skipped

A user who already approved an app for the same resource and scopes goes straight back to it, but only if:

- You created the app. An app that registered itself, such as Claude, also chose where users go next, so the page shows it every time.
- No other program can pose as the app, because it has a secret or returns to an `https` address. Your own mobile and command-line apps ask every time.

<a name="connected-apps"></a>
## Connected apps

A `Grant` records that a user approved an app. List them on a settings page so users can see and disconnect their apps:

```rust
use laravel::inertia::{self, Page, props};
use laravel::oauth::Grant;
use laravel::prelude::*;

pub async fn index(Authenticated(user): Authenticated<User>) -> laravel::Result<Page> {
    let apps = Grant::of(&user).await?;

    Ok(inertia::render("Settings/Apps", props! { apps }))
}

pub async fn destroy(
    Authenticated(user): Authenticated<User>,
    Params(id): Params<String>,
) -> laravel::Result<Redirect> {
    Grant::find(&user, &id).await?.or_abort(404)?.revoke().await?;

    Ok(Redirect::back())
}
```

Each grant has the `client`, the `resource` it's for (such as `/api`), its `scopes`, and `created_at` and `last_used_at` timestamps. Revoking it stops all its tokens at once. `find` returns `None` for another user's grant.

When you delete a user, revoke their grants too. Otherwise, a new user who gets the same ID, such as a reused username, also gets the old user's connected apps:

```rust
for grant in Grant::of(&user).await? {
    grant.revoke().await?;
}
```

<a name="tokens"></a>
## Tokens

<a name="token-lifetimes"></a>
### Token lifetimes

An access token works for an hour. The app then exchanges its refresh token for a new pair, so users stay connected as long as the app refreshes at least every 30 days. You may change both lifetimes, in minutes:

```ini
OAUTH_ACCESS_TOKEN_TTL=60
OAUTH_REFRESH_TOKEN_TTL=43200
```

Or set the section in code:

```rust
use laravel::config::oauth::{OAuth, Registration};
use laravel::config::{self, Env};

#[config::section]
fn oauth(env: &Env) -> OAuth {
    OAuth {
        registration: Registration::Documents,
        ..OAuth::from_env(env)
    }
}
```

A refresh token works once. If anyone uses it again, even the same app by mistake, Laravel assumes it was stolen and logs that device out. The user's other devices stay connected.

<a name="pruning"></a>
### Pruning

The `oauth:prune` command deletes expired tokens, grants that have no tokens left, and apps that registered themselves but have had no users for 30 days. [Schedule](scheduling.md) it in `src/console/mod.rs`:

```rust
use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.command("oauth:prune").daily();
}
```

<a name="events"></a>
## Events

Laravel dispatches [events](events.md), so you may email a user when an app connects or keep an audit log:

| Event | When |
| --- | --- |
| `ClientRegistered` | A client was created or registered itself |
| `GrantCreated` | A user approved an app for a resource for the first time |
| `AccessTokenIssued` | An app received an access token |
| `GrantRevoked` | A grant was revoked with `Grant::revoke`. Revoking a client removes its grants without this event |

```rust
use laravel::event::Event;
use laravel::oauth::events::GrantCreated;

.with_events(|events, _| {
    events.listen(|event: Event<GrantCreated>| async move {
        if let Some(user) = event.grant.user::<User>().await? {
            mail::to(&user).send(AppConnected { name: event.grant.client.name.clone() }).await?;
        }

        laravel::Result::Ok(())
    });
})
```

<a name="testing"></a>
## Testing

To test a route, issue a token with `oauth::token`:

```rust
use laravel::oauth::{self, Client};
use laravel::testing::prelude::*;

#[laravel::test]
async fn apps_can_list_orders(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let client = Client::create("Acme iOS").redirect_uri("acme://callback").public().await?;

    let token = oauth::token(&user, client.client()).scopes(["orders:read"]).await?;

    app.get("/api/orders").token(token.plain_text()).await.assert_ok();
    app.post("/api/orders").token(token.plain_text()).await.assert_forbidden();

    Ok(())
}
```

Add `.resource("/rpc/orders")` for a [route outside the API](#routes-outside-the-api).

To test the whole login, use `oauth::authorize`. It acts as the app, including the PKCE exchange. For a client with a secret, add `.secret(..)`. `oauth::fake()` serves metadata documents without a network request:

```rust
use laravel::oauth;
use laravel::testing::prelude::*;
use serde_json::json;

const CLAUDE: &str = "https://claude.ai/oauth/mcp-client.json";

#[laravel::test]
async fn claude_can_connect(app: Application) -> laravel::Result<()> {
    let user = User::factory().create().await?;
    let _oauth = oauth::fake().client(CLAUDE, json!({
        "client_name": "Claude",
        "redirect_uris": ["https://claude.ai/api/mcp/auth_callback"],
    }));

    let request = oauth::authorize(CLAUDE).scopes(["orders:read"]).resource("/rpc/orders");

    app.get(request.url())
        .acting_as(&user)
        .await
        .assert_see("Claude wants to use your")
        .assert_see("View your orders");

    let token = request.approve(&app, &user).await?;
    app.post("/rpc/orders").token(token.plain_text()).await.assert_ok();

    Ok(())
}
```

<a name="endpoints-and-standards"></a>
## Endpoints and standards

`app.oauth()` registers these routes:

| Route | Purpose |
| --- | --- |
| `GET /.well-known/oauth-authorization-server` | Describes your server ([RFC 8414](https://www.rfc-editor.org/rfc/rfc8414)) |
| `GET /.well-known/oauth-protected-resource/{path}` | Describes the API or a route outside it ([RFC 9728](https://www.rfc-editor.org/rfc/rfc9728)) |
| `GET /oauth/authorize` | The [approval page](#the-approval-page) |
| `POST /oauth/token` | Exchanges codes and refresh tokens |
| `POST /oauth/revoke` | Revokes a token ([RFC 7009](https://www.rfc-editor.org/rfc/rfc7009)) |
| `POST /oauth/register` | Registers an app ([RFC 7591](https://www.rfc-editor.org/rfc/rfc7591)) |

The server follows [OAuth 2.1](https://datatracker.ietf.org/doc/draft-ietf-oauth-v2-1/). Every app must use PKCE with `S256`, and the implicit and password grants don't exist. It doesn't support the client credentials grant, the device flow, or OpenID Connect ID tokens yet.
