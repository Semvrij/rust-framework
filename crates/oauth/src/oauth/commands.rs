//! The `oauth:client` and `oauth:prune` commands.

use jiff::SignedDuration;

use super::client::{Client, Registration};
use super::{grant, token};
use crate::console::{Commands, Console, clap};
use crate::db::{self, col, values};
use crate::error::Result;

/// How long an app that registered itself stays a client without users.
const UNUSED: SignedDuration = SignedDuration::from_hours(30 * 24);

/// How long a grant stays without tokens. An approval can be storing its code while `oauth:prune` runs.
const APPROVING: SignedDuration = SignedDuration::from_hours(1);

#[doc(hidden)]
pub fn __register_commands(commands: &mut Commands) {
    commands.add::<CreateClient>().add::<Prune>();
}

/// Create an OAuth client for an app you know.
#[derive(clap::Parser)]
#[command(name = "oauth:client")]
struct CreateClient {
    /// The name that users see, such as `Acme iOS`.
    #[arg(value_name = "NAME")]
    name: String,
    /// Where users return to with a code. Repeat it for more than one.
    #[arg(long, required = true, value_name = "URI")]
    redirect: Vec<String>,
    /// Create the client without a secret, for an app that can't keep one.
    #[arg(long)]
    public: bool,
}

#[crate::console::command]
impl CreateClient {
    async fn handle(self, console: &mut Console) -> Result<()> {
        let mut pending = Client::create(self.name);
        for uri in self.redirect {
            pending = pending.redirect_uri(uri);
        }
        if self.public {
            pending = pending.public();
        }
        let created = pending.await?;

        console.success(format!("Client `{}` created.", created.client().name));
        console.line(format!("Client ID: {}", created.client().id));
        if let Some(secret) = created.plain_secret() {
            console.line(format!("Client secret: {secret}"));
            console.warn("Copy the secret now. It isn't shown again.");
        }

        Ok(())
    }
}

/// Delete expired OAuth tokens and unused apps.
#[derive(clap::Parser)]
#[command(name = "oauth:prune")]
struct Prune;

#[crate::console::command]
impl Prune {
    async fn handle(self, console: &mut Console) -> Result<()> {
        let now = crate::now().timestamp();
        let tokens = db::table(token::TABLE)
            .filter(col("expires_at").lt(now))
            .delete()
            .await?;
        let unused = grant::table()
            .filter(col("updated_at").lt(now - APPROVING))
            .filter(!col("id").is_in(db::table(token::TABLE).select(["grant_id"])));
        Client::query()
            .filter(col("id").is_in(unused.clone().select(["client_id"])))
            .update(values! { updated_at: now })
            .await?;
        let grants = unused.delete().await?;
        let clients = Client::query()
            .filter(col("registration").ne(Registration::App.as_str()))
            .filter(col("revoked_at").is_null())
            .filter(col("updated_at").lt(now - UNUSED))
            .filter(!col("id").is_in(db::table(grant::TABLE).select(["client_id"])))
            .delete()
            .await?;

        console.success(format!(
            "Deleted {tokens} expired tokens, {grants} unused grants, and {clients} unused clients."
        ));

        Ok(())
    }
}
