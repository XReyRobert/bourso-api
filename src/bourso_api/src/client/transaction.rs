use crate::account::Transaction;
use crate::constants::BASE_URL;

use super::BoursoWebClient;

use anyhow::{bail, ensure, Context, Result};
use chrono::{Datelike, Months, NaiveDate};
use lazy_static::lazy_static;
use regex::Regex;

lazy_static! {
    static ref EXPORT_TOKEN_REGEX: Regex =
        Regex::new(r#"movementSearch\[_token\]"[^>]*?value="(?P<token>[^"]+)""#)
            .expect("Failed to compile export token regex");
}

/// URL of the page hosting the movement-export form (source of the CSRF token).
const EXPORT_FORM_URL: &str = "/mon-budget/generate";
/// Endpoint the export form POSTs to.
const EXPORT_SUBMIT_PATH: &str = "/budget/exporter-mouvements";

impl BoursoWebClient {
    /// Get the transactions for an account over a date range.
    ///
    /// Uses the BoursoBank CSV export endpoint to retrieve transactions.
    ///
    /// # Arguments
    ///
    /// * `account_id` - The account ID (32-character hex string).
    /// * `from_date` - Start date in DD/MM/YYYY format.
    /// * `to_date` - End date in DD/MM/YYYY format.
    ///
    /// # Returns
    ///
    /// The transactions list as a vector of `Transaction`.
    #[cfg(not(tarpaulin_include))]
    pub async fn get_transactions(
        &self,
        account_id: &str,
        from_date: &str,
        to_date: &str,
    ) -> Result<Vec<Transaction>> {
        let (start, end) = bounds(from_date, to_date)?;
        let content = self.download(account_id, from_date, to_date, "CSV").await?;
        let rows = extract_transactions(&content)?;
        for row in &rows {
            let date = NaiveDate::parse_from_str(&row.date_op, "%Y-%m-%d")?;
            ensure!(
                (start..=end).contains(&date),
                "Movement outside requested dates"
            );
        }
        Ok(rows)
    }

    pub async fn verify_ofx(
        &self,
        id: &str,
        from: &str,
        to: &str,
        transactions: &[Transaction],
    ) -> Result<()> {
        let text = self.download(id, from, to, "OFX").await?;
        verify_amounts(&text, transactions)
    }

    async fn download(
        &self,
        account_id: &str,
        from_date: &str,
        to_date: &str,
        format: &str,
    ) -> Result<String> {
        let token = self.get_export_token().await?;

        let form: Vec<(&str, &str)> = vec![
            ("movementSearch[label]", ""),
            ("movementSearch[selectedAccounts][]", account_id),
            ("movementSearch[fromDate]", from_date),
            ("movementSearch[toDate]", to_date),
            ("movementSearch[format]", format),
            ("movementSearch[filtredBy]", "filtredByCategory"),
            ("movementSearch[category]", ""),
            ("movementSearch[operationTypes]", ""),
            ("movementSearch[myBudgetPage]", "1"),
            ("movementSearch[operationType]", ""),
            ("movementSearch[_token]", token.as_str()),
            ("movementSearch[submit]", ""),
        ];

        let response = self
            .client
            .post(format!("{BASE_URL}{EXPORT_SUBMIT_PATH}"))
            .headers(self.get_headers())
            .form(&form)
            .send()
            .await?;

        let mut response = response;
        for _ in 0..3 {
            if !response.status().is_redirection() {
                break;
            }
            ensure!(
                matches!(response.status().as_u16(), 301 | 302 | 303),
                "Unexpected export redirect"
            );
            let location = response
                .headers()
                .get("location")
                .context("Missing redirect location")?
                .to_str()?;
            let url = download_url(response.url(), location)?;
            response = self
                .client
                .get(url)
                .send()
                .await
                .map_err(|e| e.without_url())?;
        }
        ensure!(
            response.status().is_success(),
            "Export HTTP {}",
            response.status()
        );
        let bytes = response.bytes().await.map_err(|e| e.without_url())?;
        let text = std::str::from_utf8(&bytes)?
            .trim_start_matches('\u{feff}')
            .trim_start();
        ensure!(
            !text.is_empty() && !text.to_lowercase().contains("<html"),
            "Bank returned an empty response or HTML instead of an export"
        );
        Ok(text.to_owned())
    }

    /// Fetch the export form page and scrape its `movementSearch[_token]` CSRF
    /// token, required to POST the movement export.
    #[cfg(not(tarpaulin_include))]
    async fn get_export_token(&self) -> Result<String> {
        let page = self
            .client
            .get(format!("{BASE_URL}{EXPORT_FORM_URL}"))
            .headers(self.get_headers())
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        extract_export_token(&page)
    }
}

/// Extract the `movementSearch[_token]` CSRF token from the export form page.
fn extract_export_token(page: &str) -> Result<String> {
    EXPORT_TOKEN_REGEX
        .captures(page)
        .and_then(|c| c.name("token"))
        .map(|m| m.as_str().to_string())
        .context(
            "Could not find movementSearch[_token] on the export form page — \
             the export form layout may have changed or the session expired.",
        )
}

mod records;
use records::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_export_token() {
        let page = r#"<form name="movementSearch" method="post" action="/budget/exporter-mouvements">
            <input type="hidden" name="movementSearch[myBudgetPage]" value="1" >
            <input id="movementSearch__token" type="hidden" name="movementSearch[_token]" value="test-csrf-token-not-a-real-value.1234abcd.5678efgh" >
            </form>"#;
        let token = extract_export_token(page).unwrap();
        assert_eq!(token, "test-csrf-token-not-a-real-value.1234abcd.5678efgh");
    }

    #[test]
    fn test_extract_export_token_missing() {
        assert!(extract_export_token("<html><body>no form here</body></html>").is_err());
    }

    #[test]
    fn test_parse_amount() {
        assert_eq!(parse_amount("-568,13").unwrap(), -568.13);
        assert_eq!(parse_amount("1 718,70").unwrap(), 1718.70);
        assert_eq!(parse_amount("-8,99").unwrap(), -8.99);
        assert_eq!(parse_amount("37.29").unwrap(), 37.29);
        assert!(parse_amount("").is_err());
        assert!(parse_amount("  ").is_err());
    }

    #[test]
    fn test_extract_transactions() {
        let transactions = extract_transactions(TRANSACTIONS_CSV).unwrap();
        assert_eq!(transactions.len(), 3);
        assert_eq!(transactions[0].date_op, "2026-02-09");
        assert_eq!(transactions[0].label, "VIR SEPA Loyer Villard");
        assert_eq!(transactions[0].amount, -568.13);
        assert_eq!(transactions[0].account_balance, 37.29);
        assert_eq!(transactions[0].category, "Virements émis");
        assert_eq!(transactions[1].date_op, "2026-02-06");
        assert_eq!(
            transactions[1].label,
            "CARTE 05/02/26 AMZN Mktp FR*308J CB*7686"
        );
        assert_eq!(transactions[1].amount, -8.99);
        assert_eq!(transactions[2].label, "VIR SEPA FRANCE TRAVAIL");
        assert_eq!(transactions[2].amount, 1718.70);
        assert_eq!(transactions[2].account_balance, 629.41);
    }

    #[test]
    fn test_extract_transactions_empty_html() {
        let html = "<!DOCTYPE html><html><body>Error</body></html>";
        // HTML content should not be passed to extract_transactions
        // (handled by get_transactions), but let's verify it fails gracefully
        let result = extract_transactions(html);
        assert!(result.is_err() || result.unwrap().is_empty());
    }

    pub const TRANSACTIONS_CSV: &str = r#"dateOp;dateVal;label;category;categoryParent;supplierFound;amount;comment;accountNum;accountLabel;accountbalance
2026-02-09;2026-02-09;"VIR SEPA Loyer Villard";"Virements émis";"Virements émis";"virement loyer villard";-568,13;;00040613484;BoursoBank;37.29
2026-02-06;2026-02-06;"CARTE 05/02/26 AMZN Mktp FR*308J CB*7686";"Livres, CD/DVD, bijoux, jouets…";"Vie quotidienne";amazon;-8,99;;00040613484;BoursoBank;605.42
2026-02-03;2026-02-03;"VIR SEPA FRANCE TRAVAIL";"Virements reçus";"Virements reçus";"virement france travail";1 718,70;;00040613484;BoursoBank;629.41
"#;
}

/// Inclusive calendar partitions with no overlap, formatted for the bank.
pub fn periods(from: &str, to: &str, monthly: bool) -> Result<Vec<(String, String)>> {
    let (mut a, b) = bounds(from, to)?;
    let mut ranges = Vec::new();
    let fmt = |d: NaiveDate| d.format("%d/%m/%Y").to_string();
    loop {
        let end = if monthly {
            let next = a
                .with_day(1)
                .unwrap()
                .checked_add_months(Months::new(1))
                .context("Date overflow")?;
            b.min(next.pred_opt().unwrap())
        } else {
            b
        };
        ranges.push((fmt(a), fmt(end)));
        if end == b {
            return Ok(ranges);
        }
        a = end.succ_opt().context("Date overflow")?;
    }
}
