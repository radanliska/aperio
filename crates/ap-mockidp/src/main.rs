use std::net::SocketAddr;

use ap_mockidp::{IdpOptions, MockIdp, SigAlg};
use clap::Parser;
use tracing_subscriber::EnvFilter;

/// Mock OpenID Connect identity provider for tests of the application login. Signs the user in
/// at once (no password page). Control: `POST /__control` with `{"fault":"expired"}` (see the
/// `Fault` type), `POST /__rotate`, `GET /__seen`.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:9800")]
    listen: SocketAddr,
    /// The host name the browser and the application use for this provider (the issuer is
    /// `http://<host>:<port>`). Use another name than the application's (127.0.0.1 versus
    /// localhost) to make the two different sites.
    #[arg(long)]
    public_host: Option<String>,
    #[arg(long, default_value = "aperio")]
    client_id: String,
    /// Client secret; "none" makes it a public client.
    #[arg(long, default_value = "mock-client-secret")]
    client_secret: String,
    /// A redirect URI the client may use (repeatable); none given accepts any.
    #[arg(long)]
    redirect_uri: Vec<String>,
    /// Signature algorithm of the ID tokens.
    #[arg(long, default_value = "ES256")]
    alg: String,
    /// The user who signs in when the request names none.
    #[arg(long, default_value = "alice")]
    default_user: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let args = Args::parse();
    let options = IdpOptions {
        client_id: args.client_id,
        client_secret: (args.client_secret != "none").then_some(args.client_secret),
        redirect_uris: args.redirect_uri,
        alg: SigAlg::parse(&args.alg).ok_or("unknown --alg")?,
        default_user: args.default_user,
        ..IdpOptions::default()
    };
    let idp = MockIdp::start(args.listen, args.public_host.as_deref(), options).await?;
    tracing::info!(issuer = %idp.issuer(), "mock identity provider listening");
    tokio::signal::ctrl_c().await?;
    Ok(())
}
