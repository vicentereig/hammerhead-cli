use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use hammerhead_cli::{Credentials, Dashboard, activities::ActivityWatch, webhooks};
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::Command,
    time::Duration,
};

#[derive(Parser)]
#[command(name = "hammerhead", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Manage the local Hammerhead OAuth session
    #[command(subcommand)]
    Auth(Auth),
    /// Read ride summaries, details and FIT files
    #[command(subcommand)]
    Activities(Activities),
    /// List routes, upload new routes or manage client imports
    #[command(subcommand)]
    Routes(Routes),
    /// Upload and manage planned workouts
    #[command(subcommand)]
    Workouts(Workouts),
    /// Manage training metrics
    #[command(subcommand)]
    Metrics(Metrics),
    /// Receive signed activity notifications
    #[command(subcommand)]
    Webhooks(Webhooks),
}

#[derive(Subcommand)]
enum Webhooks {
    /// Verify POST /webhooks/hammerhead using HAMMERHEAD_WEBHOOK_SECRET or a hidden prompt
    Listen {
        /// Local port on 127.0.0.1 (0 chooses a free port)
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// Print one JSON object per verified delivery
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum Auth {
    /// Sign in using a personal API client and browser consent
    Login {
        /// Print the consent URL for a browser on this machine
        #[arg(long)]
        no_browser: bool,
        /// Request an additional permission. Repeat for multiple permissions
        #[arg(long="scope", value_parser=["route:write","workout:write","metrics:write"])]
        scopes: Vec<String>,
        /// Use the client ID and secret already stored in Keychain
        #[arg(long)]
        reuse_client: bool,
        /// Register http://127.0.0.1:PORT/callback in Dashboard API settings
        #[arg(long, default_value_t = 3001, value_parser = clap::value_parser!(u16).range(1..))]
        port: u16,
    },
    /// Check local session and expiry without making a network request
    Status,
    /// Forget the local session without unlinking or deleting remote data
    Logout,
    /// Unlink this client, revoke tokens and delete its imported routes and workouts
    Deauthorize {
        /// Confirm permanent removal of imported routes and workouts
        #[arg(long, required = true)]
        confirm_delete_imports: bool,
    },
}

#[derive(Args)]
struct Page {
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    page: u32,
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u8).range(1..=100))]
    per_page: u8,
}

#[derive(Subcommand)]
enum Activities {
    /// Poll all pages and print new activities as JSON lines after a silent first scan
    Watch {
        /// Seconds to wait between scans
        #[arg(long, default_value_t = 300, value_parser = clap::value_parser!(u32).range(1..))]
        interval: u32,
    },
    /// Download missing FIT files from all pages without overwriting existing files
    Sync {
        /// Archive directory to create or update
        #[arg(short, long)]
        directory: PathBuf,
    },
    /// Print one page of activities as JSON
    List {
        #[command(flatten)]
        page: Page,
        /// First activity date (YYYY-MM-DD)
        #[arg(long)]
        start_date: Option<String>,
    },
    /// Print a single activity as JSON
    Get { id: String },
    /// Save a ride as a new FIT file
    Download {
        id: String,
        #[arg(short, long)]
        output: PathBuf,
    },
}

#[derive(Subcommand)]
enum Routes {
    /// Print one page of routes as JSON
    List(Page),
    /// Create a saved route from GPX, FIT, TCX, KML or KMZ
    Upload { file: PathBuf },
    /// Replace an existing route with a file
    Update {
        id: String,
        file: PathBuf,
        /// Confirm this change to the account
        #[arg(long, required = true)]
        yes: bool,
    },
    /// Delete a route imported by this client
    Delete {
        id: String,
        /// Confirm this change to the account
        #[arg(long, required = true)]
        yes: bool,
    },
}

#[derive(Args)]
struct WorkoutFile {
    /// FIT or ZWO file
    file: PathBuf,
    /// Scheduled workout date (YYYY-MM-DD)
    #[arg(long)]
    planned_date: Option<String>,
}

#[derive(Subcommand)]
enum Workouts {
    /// Create a workout
    Upload(WorkoutFile),
    /// Replace an existing workout
    Update {
        id: String,
        #[command(flatten)]
        input: WorkoutFile,
        /// Confirm this change to the account
        #[arg(long, required = true)]
        yes: bool,
    },
    /// Delete a workout imported by this client
    Delete {
        id: String,
        /// Confirm this change to the account
        #[arg(long, required = true)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum Metrics {
    /// Push a JSON file of training metrics
    Push {
        file: PathBuf,
        /// Confirm this change to the account
        #[arg(long, required = true)]
        yes: bool,
    },
}

fn secret(name: &str, prompt: &str) -> Result<String> {
    if let Ok(value) = std::env::var(name) {
        return Ok(value);
    }
    ensure!(
        io::stdin().is_terminal(),
        "Set {name} or run in a terminal for the hidden prompt"
    );
    Ok(rpassword::prompt_password(prompt)?)
}

fn credentials(port: u16) -> Result<Credentials> {
    eprintln!(
        "Register http://127.0.0.1:{port}/callback at https://dashboard.hammerhead.io/partner/signup"
    );
    eprintln!("Use API client credentials here. SRAM sign-in happens in the browser.");
    Ok(Credentials {
        client_id: secret("HAMMERHEAD_CLIENT_ID", "Client ID (hidden): ")?
            .trim()
            .to_owned(),
        client_secret: secret("HAMMERHEAD_CLIENT_SECRET", "Client secret (hidden): ")?
            .trim()
            .to_owned(),
    })
}

async fn listen(Webhooks::Listen { port, json }: Webhooks) -> Result<()> {
    let secret = secret("HAMMERHEAD_WEBHOOK_SECRET", "Webhook secret (hidden): ")?;
    let app = webhooks::router(secret.as_bytes(), move |event| {
        let mut out = io::stdout().lock();
        if json {
            writeln!(out, "{}", serde_json::to_string(&event)?)?;
        } else {
            writeln!(
                out,
                "Activity {} for user {}",
                event.activity_id, event.user_id
            )?;
        }
        out.flush()
    })?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .context("Cannot bind webhook listener on loopback")?;
    eprintln!(
        "Listening on http://{}/webhooks/hammerhead",
        listener.local_addr()?
    );
    axum::serve(listener, app).await?;
    Ok(())
}

async fn watch(api: &Dashboard, interval: u32) -> Result<()> {
    let mut watch = ActivityWatch::default();
    eprintln!("Watching for new activities every {interval}s. Press Ctrl-C to stop.");
    loop {
        match watch.poll(api).await {
            Ok(items) => {
                let mut out = io::stdout().lock();
                for item in items {
                    writeln!(out, "{item}")?;
                }
                out.flush()?;
            }
            Err(error) if ActivityWatch::should_retry(&error) => {
                eprintln!("Scan failed. Retrying in {interval}s. {error}")
            }
            Err(error) => return Err(error),
        }
        tokio::time::sleep(Duration::from_secs(interval.into())).await;
    }
}

fn dashboard() -> Result<Dashboard> {
    ensure!(
        cfg!(target_os = "macos"),
        "This build requires macOS Keychain"
    );
    let entry = keyring::Entry::new("io.vicente.hammerhead-cli", "session")
        .context("Could not open Keychain")?;
    Dashboard::new("https://api.hammerhead.io/v1".to_owned(), entry)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args = Cli::parse();
    let value = match args.command {
        Action::Webhooks(command) => return listen(command).await,
        Action::Auth(auth) => {
            let api = dashboard()?;
            match auth {
                Auth::Login {
                    no_browser,
                    port,
                    scopes,
                    reuse_client,
                } => {
                    let client = if reuse_client {
                        api.saved_credentials()?
                    } else {
                        credentials(port)?
                    };
                    api.login_with_scopes(client, port, &scopes, |url| {
                        if no_browser
                            || !Command::new("/usr/bin/open")
                                .env_remove("HAMMERHEAD_CLIENT_ID")
                                .env_remove("HAMMERHEAD_CLIENT_SECRET")
                                .env_remove("HAMMERHEAD_WEBHOOK_SECRET")
                                .arg(url.as_str())
                                .status()
                                .is_ok_and(|s| s.success())
                        {
                            eprintln!("Open in your browser on this computer:\n{url}");
                        } else {
                            eprintln!("Complete sign-in in your browser.");
                        }
                    })
                    .await?;
                    println!("Signed in. Session saved in Keychain.");
                }
                Auth::Status => {
                    let status = api.status()?;
                    println!("{status}");
                    if status != "Signed out" {
                        println!("{}", api.scope_status()?);
                    }
                }
                Auth::Deauthorize { .. } => {
                    api.deauthorize().await?;
                    println!("Client unlinked. Imported routes and workouts removed.");
                }
                Auth::Logout => {
                    api.logout()?;
                    println!("Local session removed.");
                }
            }
            return Ok(());
        }
        Action::Activities(Activities::Watch { interval }) => {
            return watch(&dashboard()?, interval).await;
        }
        Action::Activities(Activities::Sync { directory }) => {
            serde_json::to_value(dashboard()?.sync_activities(&directory).await?)?
        }
        Action::Activities(Activities::List { page, start_date }) => {
            dashboard()?
                .list_activities(page.page, page.per_page, start_date.as_deref())
                .await?
        }
        Action::Routes(Routes::List(page)) => {
            dashboard()?
                .list("routes", page.page, page.per_page)
                .await?
        }
        Action::Routes(Routes::Upload { file }) => dashboard()?.upload_route(&file).await?,
        Action::Routes(Routes::Update { id, file, .. }) => {
            dashboard()?.update_route(&id, &file).await?
        }
        Action::Routes(Routes::Delete { id, .. }) => {
            dashboard()?.delete_route(&id).await?;
            serde_json::json!({"deleted":id})
        }
        Action::Workouts(Workouts::Upload(input)) => {
            dashboard()?
                .upload_workout(&input.file, input.planned_date.as_deref())
                .await?
        }
        Action::Workouts(Workouts::Update { id, input, .. }) => {
            dashboard()?
                .update_workout(&id, &input.file, input.planned_date.as_deref())
                .await?
        }
        Action::Workouts(Workouts::Delete { id, .. }) => {
            dashboard()?.delete_workout(&id).await?;
            serde_json::json!({"deleted":id})
        }
        Action::Metrics(Metrics::Push { file, .. }) => {
            let input = std::fs::File::open(file).context("Cannot open metrics file")?;
            dashboard()?
                .push_metrics(serde_json::from_reader(input).context("Invalid JSON metrics file")?)
                .await?
        }
        Action::Activities(Activities::Get { id }) => dashboard()?.activity(&id).await?,
        Action::Activities(Activities::Download { id, output }) => {
            dashboard()?.download(&id, &output).await?;
            println!("Saved {}", output.display());
            return Ok(());
        }
    };
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
