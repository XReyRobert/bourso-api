use super::*;

pub(super) fn download_url(base: &reqwest::Url, location: &str) -> Result<reqwest::Url> {
    let url = base.join(location)?;
    ensure!(
        url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && matches!(
                url.host_str(),
                Some("clients.boursobank.com" | "api.boursobank.com")
            ),
        "Untrusted bank redirect"
    );
    Ok(url)
}

pub(super) fn bounds(from: &str, to: &str) -> Result<(NaiveDate, NaiveDate)> {
    let parse = |s| NaiveDate::parse_from_str(s, "%d/%m/%Y");
    let (a, b) = (parse(from)?, parse(to)?);
    ensure!(a <= b, "Reversed date range");
    Ok((a, b))
}

fn iso(raw: &str) -> Result<String> {
    for fmt in ["%Y-%m-%d", "%d/%m/%Y", "%d-%m-%Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(raw, fmt) {
            return Ok(d.to_string());
        }
    }
    bail!("Invalid movement date")
}

pub(super) fn parse_amount(s: &str) -> Result<f64> {
    let value = s
        .trim()
        .replace([' ', '\u{a0}', '\u{202f}'], "")
        .replace('−', "-")
        .replace(',', ".");
    let parts = value.trim_start_matches(['+', '-']);
    let (whole, frac) = parts.split_once('.').unwrap_or((parts, ""));
    ensure!(
        !whole.is_empty()
            && whole.bytes().all(|c| c.is_ascii_digit())
            && frac.len() <= 2
            && frac.bytes().all(|c| c.is_ascii_digit()),
        "Malformed amount"
    );
    let n = value.parse::<f64>()?;
    ensure!(
        n.is_finite() && n.abs() < 1e13,
        "Amount outside supported range"
    );
    Ok(n)
}

pub(super) fn verify_amounts(ofx: &str, rows: &[Transaction]) -> Result<()> {
    ensure!(
        ofx.to_ascii_uppercase().contains("<OFX>"),
        "Expected OFX data"
    );
    let pattern = Regex::new(r"(?i)<TRNAMT>\s*([^<\r\n]+)")?;
    let cents = |v: f64| (v * 100.).round() as i64;
    let mut actual = pattern
        .captures_iter(ofx)
        .map(|c| parse_amount(&c[1]).map(cents))
        .collect::<Result<Vec<_>>>()?;
    let mut expected = rows.iter().map(|t| cents(t.amount)).collect::<Vec<_>>();
    ensure!(
        ofx.to_ascii_uppercase().matches("<STMTTRN>").count() == actual.len(),
        "Incomplete OFX transactions"
    );
    actual.sort_unstable();
    expected.sort_unstable();
    ensure!(
        actual == expected,
        "CSV and OFX amounts differ ({} and {} records)",
        expected.len(),
        actual.len()
    );
    Ok(())
}

pub(super) fn extract_transactions(content: &str) -> Result<Vec<Transaction>> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(b';')
        .trim(csv::Trim::All)
        .from_reader(content.as_bytes());
    let mut headers = reader
        .headers()?
        .iter()
        .map(|s| {
            s.to_lowercase()
                .replace(['é', 'è', 'ê'], "e")
                .replace([' ', '_', '’', '\''], "")
        })
        .collect::<Vec<_>>();
    // Only this known French schema uses 'Solde' for both amount and closing balance.
    if headers.iter().filter(|v| *v == "solde").count() > 1 {
        let layout = headers
            .iter()
            .filter(|s| *s != "tags")
            .map(String::as_str)
            .collect::<Vec<_>>();
        ensure!(
            layout
                == [
                    "dateoperation",
                    "datevaleur",
                    "libelle",
                    "libellesuggere",
                    "categorie",
                    "categorieparente",
                    "solde",
                    "commentaire",
                    "numerocompte",
                    "libellecompte",
                    "solde",
                    "pointage"
                ],
            "Ambiguous Solde columns"
        );
        let index = headers.iter().position(|v| v == "solde").unwrap();
        headers[index] = "montant".into();
    }
    let col = |names: &[&str]| headers.iter().position(|v| names.contains(&v.as_str()));
    let unique = |names: &[&str]| -> Result<usize> {
        ensure!(
            headers
                .iter()
                .filter(|v| names.contains(&v.as_str()))
                .count()
                == 1,
            "Missing or ambiguous {} column",
            names[0]
        );
        col(names).context("Missing required column")
    };
    let date = unique(&["dateop", "dateoperation"])?;
    let label = unique(&["label", "libelle"])?;
    let amount = unique(&["amount", "montant"])?;
    let balance = unique(&["accountbalance", "solde"])?;
    reader
        .records()
        .enumerate()
        .map(|(i, record)| {
            let record = record.context("Invalid CSV record")?;
            let field = |names: &[&str]| {
                col(names)
                    .and_then(|n| record.get(n))
                    .unwrap_or("")
                    .to_owned()
            };
            let val = field(&["dateval", "datevaleur"]);
            let row = Transaction {
                date_op: iso(&record[date])?,
                date_val: if val.is_empty() { val } else { iso(&val)? },
                label: record[label].to_string(),
                category: field(&["category", "categorie"]),
                category_parent: field(&["categoryparent", "categorieparente"]),
                supplier_found: field(&["suggestedlabel", "supplierfound", "libellesuggere"]),
                amount: parse_amount(&record[amount])
                    .with_context(|| format!("Amount on row {}", i + 2))?,
                comment: field(&["comment", "commentaire"]),
                account_num: field(&["accountnum", "numerocompte"]),
                account_label: field(&["accountlabel", "libellecompte"]),
                account_balance: parse_amount(&record[balance])
                    .with_context(|| format!("Balance on row {}", i + 2))?,
            };
            Ok(row)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn months_are_inclusive_without_overlap() {
        let w = periods("31/01/2024", "01/03/2024", true).unwrap();
        assert_eq!(
            w,
            vec![
                ("31/01/2024".into(), "31/01/2024".into()),
                ("01/02/2024".into(), "29/02/2024".into()),
                ("01/03/2024".into(), "01/03/2024".into())
            ]
        );
        assert!(periods("01/03/2024", "29/02/2024", false).is_err());
        assert!(periods("29/02/2023", "01/03/2023", true).is_err());
    }
    #[test]
    fn french_layout_with_or_without_tags() {
        for (tag, value) in [("Tags;", "tag;"), ("", "")] {
            let data=format!("Date Opération;Date Valeur;Libellé;{tag}Libellé Suggéré;Catégorie;Catégorie Parente;Solde;Commentaire;Numéro Compte;Libellé Compte;Solde;Pointage\n2025-01-03;03/01/2025;\"Item; example\";{value}Shop;Misc;Other;-15,25;;test;demo;10,10;\n");
            let tx = extract_transactions(&data).unwrap();
            assert_eq!(tx[0].amount, -15.25);
            assert_eq!(tx[0].account_balance, 10.10);
            assert_eq!(tx[0].label, "Item; example");
            assert_eq!(tx[0].supplier_found, "Shop");
            assert_eq!(tx[0].date_val, "2025-01-03");
        }
    }
    #[test]
    fn reject_ambiguous_or_damaged_records() {
        for bad in [
            "<html>error</html>",
            "dateOp;label;Solde;Solde",
            "dateOp;label;amount;amount;accountBalance",
            "dateOp;label;amount;accountbalance\n2025-01-01;Item;;10",
            "dateOp;label;amount;accountbalance\n2025-01-01;Item;NaN;10",
            "dateOp;label;amount;accountbalance\n2025-01-01;Item;1",
        ] {
            assert!(extract_transactions(bad).is_err());
        }
    }
    #[test]
    fn ofx_matches_sign_and_multiplicity() {
        let tx=extract_transactions("amount;label;dateOp;accountbalance;tags\n-1,01;item;2025-01-01;10;demo\n-1,01;item;2025-01-01;11,01;demo").unwrap();
        let ofx="<OFX><STMTTRN><TRNAMT>-1.01</TRNAMT></STMTTRN><STMTTRN><TRNAMT>-1.01\n</STMTTRN></OFX>";
        verify_amounts(ofx, &tx).unwrap();
        assert!(verify_amounts(&ofx.replacen("-1.01", "1.01", 1), &tx).is_err());
        assert!(verify_amounts(ofx, &tx[0..1]).is_err());
    }
    #[test]
    fn restrict_download_urls() {
        let base = reqwest::Url::parse(BASE_URL).unwrap();
        for target in ["/download", "https://api.boursobank.com/download"] {
            assert!(download_url(&base, target).is_ok());
        }
        for target in [
            "//example.org/file",
            "http://api.boursobank.com",
            "https://api.boursobank.com.example.org",
            "https://user@api.boursobank.com/",
        ] {
            assert!(download_url(&base, target).is_err());
        }
    }
}
