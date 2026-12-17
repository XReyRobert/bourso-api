//! Read-only export for consumers that need a single, complete JSON response.
use anyhow::{ensure, Context, Result};
use bourso_api::{account::AccountKind, client::BoursoWebClient};
use clap::{Arg, ArgAction, ArgMatches, Command};
use serde_json::json;

pub fn command() -> Command {
    Command::new("history")
        .about("Export banking accounts in one session (JSON, read-only)")
        .arg(
            Arg::new("account")
                .long("account")
                .help("Restrict to a single banking account ID"),
        )
        .arg(
            Arg::new("from")
                .long("from-date")
                .required(true)
                .value_name("DD/MM/YYYY"),
        )
        .arg(
            Arg::new("to")
                .long("to-date")
                .required(true)
                .value_name("DD/MM/YYYY"),
        )
        .arg(
            Arg::new("verify-ofx")
                .long("verify-ofx")
                .action(ArgAction::SetTrue)
                .help("Cross-check signed amounts against a separate OFX export"),
        )
        .arg(
            Arg::new("monthly")
                .long("monthly")
                .action(ArgAction::SetTrue)
                .help("Use non-overlapping calendar months"),
        )
        .arg(
            Arg::new("summary")
                .long("summary")
                .action(ArgAction::SetTrue)
                .help("Print counts only, without account identifiers"),
        )
}

pub fn password() -> Result<String> {
    let path = std::env::var_os("BOURSO_PASSWORD_FILE");
    let env = std::env::var_os("BOURSO_PASSWORD");
    ensure!(
        path.is_none() || env.is_none(),
        "Choose one password source"
    );
    let value = if let Some(file) = path {
        std::fs::read_to_string(file).context("Cannot read password file")?
    } else if let Some(value) = env {
        value
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid password encoding"))?
    } else {
        rpassword::prompt_password("Bank password: ")?
    };
    let value = value.trim();
    ensure!(
        !value.is_empty() && !value.contains(['\n', '\r']),
        "Expected a single, non-empty password"
    );
    Ok(value.to_string())
}

pub fn windows(args: &ArgMatches) -> Result<Vec<(String, String)>> {
    bourso_api::client::transaction::periods(
        args.get_one::<String>("from").unwrap(),
        args.get_one::<String>("to").unwrap(),
        args.get_flag("monthly"),
    )
}

pub async fn export(client: &BoursoWebClient, args: &ArgMatches) -> Result<()> {
    let selected = args.get_one::<String>("account");
    let windows = windows(args)?;
    let accounts = client.get_accounts(Some(AccountKind::Banking)).await?;
    let mut result = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for account in accounts {
        if selected.is_some_and(|id| id != &account.id) {
            continue;
        }
        ensure!(
            seen.insert(account.id.clone()),
            "Duplicate account in bank response"
        );
        let mut rows = Vec::new();
        for (start, end) in &windows {
            let tx = client
                .get_transactions(&account.id, start, end)
                .await
                .with_context(|| {
                    format!(
                        "Account {} export failed for {start} through {end}",
                        result.len() + 1
                    )
                })?;
            if args.get_flag("verify-ofx") {
                client
                    .verify_ofx(&account.id, start, end, &tx)
                    .await
                    .with_context(|| {
                        format!(
                            "OFX verification failed for account {} ({start} through {end})",
                            result.len() + 1
                        )
                    })?;
            }
            rows.extend(tx);
        }
        result.push(if args.get_flag("summary") {
            json!({"index":result.len()+1,"transactions":rows.len()})
        } else {
            json!({"account":account,"transactions":rows})
        });
    }
    ensure!(!result.is_empty(), "No matching banking accounts");
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_options() {
        let args = command()
            .try_get_matches_from([
                "history",
                "--from-date",
                "01/01/2025",
                "--to-date",
                "02/02/2025",
                "--monthly",
                "--summary",
                "--verify-ofx",
            ])
            .unwrap();
        assert_eq!(windows(&args).unwrap().len(), 2);
        assert!(args.get_flag("summary") && args.get_flag("verify-ofx"));
        assert!(args.get_one::<String>("account").is_none());
        assert!(command()
            .try_get_matches_from(["history", "--summary"])
            .is_err());
    }
}
