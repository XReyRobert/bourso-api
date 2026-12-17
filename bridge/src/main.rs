mod snapshot;
mod storage;
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Path, RawQuery, State},
    http::{header, HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use chacha20poly1305::{
    aead::{KeyInit, OsRng},
    XChaCha20Poly1305,
};
use chrono::Utc;
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use snapshot::{digest, Snapshot};
use std::{
    fs,
    io::Read,
    net::SocketAddr,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
};
use subtle::ConstantTimeEq;
use url::Url;

#[derive(Parser)]
struct Cli {
    #[arg(long, env = "BRIDGE_STATE")]
    state: PathBuf,
    #[arg(long, env = "BRIDGE_KEY_FILE")]
    key_file: PathBuf,
    #[arg(long, env = "BRIDGE_URL", default_value = "http://127.0.0.1:8787")]
    url: Url,
    #[command(subcommand)]
    command: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Initialize private state and generate a local key unless one already exists.
    Init,
    /// Read one complete history JSON array from stdin.
    Ingest,
    /// Run the read-only CLI with an inclusive date range ending today.
    Refresh {
        #[arg(long)]
        cli: PathBuf,
        #[arg(long)]
        from_date: String,
        #[arg(long)]
        credentials: Option<PathBuf>,
    },
    /// Issue a single-use setup token in a new private file (valid ten minutes).
    Pair {
        #[arg(long)]
        out: PathBuf,
    },
    /// Invalidate the current access URL and any unclaimed token.
    Revoke,
    Serve {
        #[arg(long, default_value = "127.0.0.1:8787")]
        listen: SocketAddr,
        #[arg(long, default_value = "129600")]
        max_age: u64,
    },
}

fn random() -> String {
    URL_SAFE_NO_PAD.encode(XChaCha20Poly1305::generate_key(&mut OsRng))
}
fn now() -> i64 {
    Utc::now().timestamp()
}
fn validate_base(url: &Url) -> Result<()> {
    ensure!(
        url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "Expected a plain origin URL"
    );
    ensure!(
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
        "TLS required outside loopback"
    );
    Ok(())
}
struct Bridge {
    dir: PathBuf,
    key: XChaCha20Poly1305,
    base: Url,
    max_age: u64,
}
type Shared = Arc<Bridge>;
type Http<T> = std::result::Result<T, StatusCode>;
const DENY: StatusCode = StatusCode::FORBIDDEN;
const BAD: StatusCode = StatusCode::BAD_REQUEST;
const DOWN: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

async fn claim(State(b): State<Shared>, Path(token): Path<String>) -> Http<String> {
    let _guard = storage::lock(&b.dir, "pair.lock").map_err(|_| DOWN)?;
    let path = b.dir.join("pending");
    let stored = fs::read_to_string(&path).map_err(|_| DENY)?;
    let (until, hash) = stored.split_once(' ').ok_or(DENY)?;
    if now() >= until.parse().map_err(|_| DENY)?
        || !bool::from(hash.as_bytes().ct_eq(digest(&token).as_bytes()))
    {
        return Err(DENY);
    }
    fs::remove_file(path).map_err(|_| DENY)?;
    let secret = random();
    let mut url = b.base.clone();
    url.set_username("sure").map_err(|_| DOWN)?;
    url.set_password(Some(&secret)).map_err(|_| DOWN)?;
    url.set_path("/simplefin");
    let auth = format!("Basic {}", STANDARD.encode(format!("sure:{secret}")));
    storage::write(&b.dir.join("access"), digest(auth).as_bytes(), true).map_err(|_| DOWN)?;
    Ok(url.to_string())
}

#[derive(Default)]
struct Query {
    start: Option<i64>,
    end: Option<i64>,
    balances: bool,
    accounts: Vec<String>,
}
impl Query {
    fn parse(raw: &str) -> Http<Self> {
        let mut q = Self::default();
        for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
            match k.as_ref() {
                "version" if v != "2" => return Err(BAD),
                "start-date" if q.start.is_none() => q.start = Some(v.parse().map_err(|_| BAD)?),
                "end-date" if q.end.is_none() => q.end = Some(v.parse().map_err(|_| BAD)?),
                "start-date" | "end-date" => return Err(BAD),
                "balances-only" => q.balances = v == "1",
                "account" => q.accounts.push(v.into_owned()),
                _ => {}
            }
        }
        if matches!((q.start,q.end),(Some(a),Some(b)) if a>b) {
            return Err(BAD);
        }
        Ok(q)
    }
}

fn response(b: &Bridge, q: Query) -> Http<Json<Value>> {
    let snap = storage::read(&b.dir.join("snapshot"), &b.key).map_err(|_| DOWN)?;
    let age = now() - snap.as_of;
    if age < 0 || age as u64 > b.max_age {
        return Err(DOWN);
    }
    let mut accounts = vec![];
    for mut a in snap.accounts {
        if !q.accounts.is_empty() && !q.accounts.contains(&a.id) {
            continue;
        }
        let mut obj = json!({"id":a.id,"name":a.name,"conn_id":"bourso","balance":a.balance,"currency":"EUR","balance-date":snap.as_of});
        if !q.balances {
            a.transactions.retain(|tx| {
                tx.posted >= q.start.unwrap_or(i64::MIN) && tx.posted < q.end.unwrap_or(i64::MAX)
            });
            obj["transactions"] = json!(a.transactions);
        }
        accounts.push(obj);
    }
    Ok(Json(
        json!({"errlist":[],"connections":[{"conn_id":"bourso","name":"BoursoBank","org_id":"boursobank.com","org_name":"BoursoBank","org_url":"https://www.boursobank.com","sfin_url":b.base.as_str()}],"accounts":accounts}),
    ))
}
async fn accounts(
    State(b): State<Shared>,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Http<Json<Value>> {
    let auth = headers.get(header::AUTHORIZATION).ok_or(DENY)?;
    let expected = tokio::fs::read(b.dir.join("access"))
        .await
        .map_err(|_| DENY)?;
    if !bool::from(
        expected
            .as_slice()
            .ct_eq(digest(auth.as_bytes()).as_bytes()),
    ) {
        return Err(DENY);
    }
    let q = Query::parse(raw.as_deref().unwrap_or(""))?;
    tokio::task::spawn_blocking(move || response(&b, q))
        .await
        .map_err(|_| DOWN)?
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Cli::parse();
    validate_base(&args.url)?;
    let dir = args.state;
    let snapshot = dir.join("snapshot");
    if dir.try_exists()? {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            dir.is_dir() && fs::metadata(&dir)?.permissions().mode() & 0o077 == 0,
            "State directory must be private (0700)"
        );
    }
    match args.command {
        Action::Init => {
            use std::os::unix::fs::DirBuilderExt;
            if !dir.try_exists()? {
                fs::DirBuilder::new().mode(0o700).create(&dir)?;
            }
            if !args.key_file.try_exists()? {
                ensure!(!snapshot.try_exists()?, "Restore the original key");
                storage::write(
                    &args.key_file,
                    &XChaCha20Poly1305::generate_key(&mut OsRng),
                    false,
                )?;
            }
            storage::cipher(&args.key_file)?;
        }
        Action::Pair { out } => {
            let _guard = storage::lock(&dir, "pair.lock")?;
            let token = random();
            let url = args.url.join(&format!("/claim/{token}"))?;
            let pending = format!("{} {}", now() + 600, digest(token));
            storage::write(&out, STANDARD.encode(url.as_str()).as_bytes(), false)?;
            storage::write(&dir.join("pending"), pending.as_bytes(), true)?;
        }
        Action::Revoke => {
            let _guard = storage::lock(&dir, "pair.lock")?;
            for file in ["pending", "access"] {
                let path = dir.join(file);
                if path.try_exists()? {
                    fs::remove_file(path)?;
                }
            }
        }
        Action::Serve { listen, max_age } => {
            ensure!(
                listen.ip().is_loopback() || args.url.scheme() == "https",
                "Use a private TLS proxy"
            );
            let state = Arc::new(Bridge {
                dir,
                key: storage::cipher(&args.key_file)?,
                base: args.url,
                max_age,
            });
            let info = || async { Json(json!({"versions":["2"]})) };
            let app = Router::new()
                .route("/info", get(info))
                .route("/simplefin/info", get(info))
                .route("/claim/{token}", post(claim))
                .route("/simplefin/accounts", get(accounts))
                .layer(axum::middleware::map_response(
                    |mut res: axum::response::Response| async move {
                        res.headers_mut().insert(
                            header::CACHE_CONTROL,
                            header::HeaderValue::from_static("no-store"),
                        );
                        res
                    },
                ))
                .with_state(state);
            let listener = tokio::net::TcpListener::bind(listen).await?;
            eprintln!("listening {}", listener.local_addr()?);
            axum::serve(listener, app).await?;
        }
        action => {
            let _guard = storage::lock(&dir, "collector.lock")?;
            let key = storage::cipher(&args.key_file)?;
            let timestamp = now();
            let bytes = match action {
                Action::Ingest => {
                    let mut buf = Vec::new();
                    std::io::stdin()
                        .take(64 * 1024 * 1024 + 1)
                        .read_to_end(&mut buf)?;
                    ensure!(buf.len() <= 64 * 1024 * 1024, "Export too large");
                    buf
                }
                Action::Refresh {
                    cli,
                    from_date,
                    credentials,
                } => {
                    let mut cmd = Command::new(cli);
                    if let Some(path) = credentials {
                        cmd.arg("--credentials").arg(path);
                    }
                    let today = chrono::Local::now().format("%d/%m/%Y").to_string();
                    let output = cmd
                        .args([
                            "history",
                            "--verify-ofx",
                            "--from-date",
                            &from_date,
                            "--to-date",
                            &today,
                        ])
                        .stderr(Stdio::inherit())
                        .output()
                        .context("Cannot execute banking CLI")?;
                    ensure!(
                        output.status.success(),
                        "Collection failed, preserving last snapshot"
                    );
                    output.stdout
                }
                _ => unreachable!(),
            };
            let data = Snapshot::from_export(&bytes, timestamp)?;
            storage::publish(&snapshot, &key, &data)?;
            eprintln!("Published {} accounts", data.accounts.len());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusive_end_and_bad_bounds() {
        let q = Query::parse("start-date=0&end-date=10&account=a&account=b").unwrap();
        assert_eq!(q.accounts, ["a", "b"]);
        for bad in [
            "version=1",
            "start-date=x",
            "end-date=2&start-date=3",
            "end-date=0&end-date=1",
        ] {
            assert!(Query::parse(bad).is_err());
        }
    }

    #[test]
    fn no_plaintext_public_origin() {
        for raw in [
            "http://example.org",
            "https://user@example.org",
            "https://example.org/other",
        ] {
            assert!(validate_base(&Url::parse(raw).unwrap()).is_err());
        }
        assert!(validate_base(&Url::parse("https://example.org").unwrap()).is_ok());
    }

    #[test]
    fn expired_snapshot_is_not_an_empty_success() {
        let dir = tempfile::tempdir().unwrap();
        let key = XChaCha20Poly1305::new(&XChaCha20Poly1305::generate_key(&mut OsRng));
        let b = Bridge {
            dir: dir.path().to_owned(),
            key,
            base: Url::parse("http://127.0.0.1").unwrap(),
            max_age: 10,
        };
        let sample=br#"[{"account":{"id":"a","balance":100,"name":"Demo","kind":"Banking"},"transactions":[]}]"#;
        let snap = Snapshot::from_export(sample, now() - 11).unwrap();
        storage::publish(&b.dir.join("snapshot"), &b.key, &snap).unwrap();
        assert_eq!(response(&b, Query::default()).unwrap_err(), DOWN);
    }
}
