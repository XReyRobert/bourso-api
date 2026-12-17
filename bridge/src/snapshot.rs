use anyhow::{ensure, Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
struct Export {
    account: BankAccount,
    transactions: Vec<Entry>,
}
#[derive(Deserialize)]
struct BankAccount {
    id: String,
    name: String,
    balance: i64,
    kind: String,
}
#[derive(Deserialize)]
struct Entry {
    date_op: NaiveDate,
    amount: f64,
    label: String,
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub as_of: i64,
    pub accounts: Vec<Account>,
}
#[derive(Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub balance: String,
    pub transactions: Vec<Transaction>,
}
#[derive(Serialize, Deserialize)]
pub struct Transaction {
    id: String,
    pub posted: i64,
    amount: String,
    description: String,
}
pub fn digest(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn money(cents: i64) -> String {
    let n = cents.unsigned_abs();
    format!(
        "{}{}.{:02}",
        if cents < 0 { "-" } else { "" },
        n / 100,
        n % 100
    )
}
impl Snapshot {
    pub fn from_export(bytes: &[u8], as_of: i64) -> Result<Self> {
        let exports: Vec<Export> = serde_json::from_slice(bytes)
            .map_err(|_| anyhow::anyhow!("Expected a complete history JSON array"))?;
        ensure!(!exports.is_empty(), "No accounts");
        let mut ids = HashSet::new();
        let mut accounts = vec![];
        for export in exports {
            let a = export.account;
            ensure!(
                a.kind == "Banking" && !a.id.trim().is_empty() && !a.name.trim().is_empty(),
                "Invalid banking account"
            );
            let id = digest(format!("bourso-v1:{}", a.id));
            ensure!(ids.insert(id.clone()), "Duplicate banking account");
            let mut transactions = vec![];
            let mut occurrences = HashMap::<String, u32>::new();
            for entry in export.transactions {
                // The bank gives a calendar day. Noon UTC preserves the Paris date through DST.
                let posted = entry
                    .date_op
                    .and_hms_opt(12, 0, 0)
                    .context("Bad date")?
                    .and_utc()
                    .timestamp();
                let scaled = entry.amount * 100.;
                ensure!(
                    scaled.abs() < 1e15 && (scaled.round() / 100.0 - entry.amount).abs() < 1e-8,
                    "Expected a signed EUR amount in cents"
                );
                let cents = scaled.round() as i64;
                let label = entry.label.split_whitespace().collect::<Vec<_>>().join(" ");
                ensure!(!label.is_empty(), "Missing transaction description");
                // Count identical booked movements before any SimpleFIN window is selected.
                let key = digest(serde_json::to_vec(&(&id, posted, cents, &label))?);
                let index = occurrences.entry(key.clone()).or_default();
                *index += 1;
                transactions.push(Transaction {
                    id: format!("{key}-{index}"),
                    posted,
                    amount: money(cents),
                    description: label,
                });
            }
            transactions.sort_by_key(|t| t.posted);
            accounts.push(Account {
                id,
                name: a.name,
                balance: money(a.balance),
                transactions,
            });
        }
        Ok(Self { as_of, accounts })
    }

    pub fn validate_replacement(&self, previous: &Self) -> Result<()> {
        ensure!(self.as_of >= previous.as_of, "Refusing older snapshot");
        for old in &previous.accounts {
            let new = self
                .accounts
                .iter()
                .find(|a| a.id == old.id)
                .context("Missing account in new snapshot")?;
            let ids: HashSet<_> = new.transactions.iter().map(|t| &t.id).collect();
            ensure!(
                old.transactions.iter().all(|tx| ids.contains(&tx.id)),
                "Missing or changed booked movements, refusing partial replacement"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(values: &[f64]) -> Result<Snapshot> {
        let rows: Vec<_> = values
            .iter()
            .map(|v| serde_json::json!({"date_op":"2025-01-02","label":"A","amount":v}))
            .collect();
        let export = serde_json::json!([{"account":{"id":"a","balance":102,"name":"Test","kind":"Banking"},"transactions":rows}]);
        Snapshot::from_export(&serde_json::to_vec(&export)?, 100)
    }
    #[test]
    fn protects_booked_data() {
        let old = sample(&[-1., 2., -1.]).unwrap();
        assert!(sample(&[2., -1.])
            .unwrap()
            .validate_replacement(&old)
            .is_err());
        assert!(sample(&[2., -1., -1., 3.])
            .unwrap()
            .validate_replacement(&old)
            .is_ok());
        assert!(sample(&[1.235]).is_err());
        assert_eq!(money(-1), "-0.01");
        assert_eq!(money(0), "0.00");
    }
}
