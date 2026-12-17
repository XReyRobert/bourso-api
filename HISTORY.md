# Read-only banking history

This fork extends the upstream client. The bank provides all account data.
The history command needs no downstream service, database or API key.

Build and test from the repository root.

~~~sh
cargo build --release --locked
cargo test --locked -p bourso_api -p bourso-cli
~~~

Configure the customer ID with the upstream configuration command. Run a small
check first. Use dates in DD/MM/YYYY format and choose a period with activity.

~~~sh
./target/release/bourso-cli history --from-date 01/01/2025 --to-date 31/01/2025 --summary --verify-ofx
~~~

The client logs in once per invocation. It lists banking accounts and exports
each one sequentially. Use --account ID to restrict the run. The date range
is inclusive. Use --monthly to split a long period into calendar months.
The default is one export per account. Start with a single period to minimize
requests. The bank can require a new approval on a later run.

## Authentication and output

History asks for a hidden password interactively. For automation, mount a
read-only secret file accessible only to the client and set BOURSO_PASSWORD_FILE
to its path. BOURSO_PASSWORD is supported for compatibility. Setting both is
an error. History ignores any password in settings.json and skips the normal
file logger. MFA still applies. Never send QR codes or exports to CI logs.

--summary writes only an array of account indexes and transaction counts.
Indexes reflect listing order and are unsuitable as persistent identifiers.
Omit --summary to receive JSON objects containing account and transactions.
Use account.id to identify an account. Account balance is in cents, transaction
amount and account_balance are in euros. Dates are normalized to YYYY-MM-DD.
Full output includes personal information. Pipe directly to a trusted consumer.
No changes are made to accounts. No importer is bundled.

## Verification

The client accepts the English export and the recognized French layout with
two Solde columns. In that layout the first represents the signed movement
and the second the account balance. Optional Tags can shift both columns.
Tags are ignored by the current transaction model.

--verify-ofx requests another bank export per account and window. It compares
the multiset of signed amounts in cents, including repeated payments. It does
not verify labels, dates, balance values or completeness outside the period.
A mismatch, unexpected HTML, an invalid amount or an ambiguous export stops
the run before JSON is emitted. A genuinely inactive period may return HTML
instead of a header-only CSV. Treat this as unverified, never as proof of
zero activity. Narrow the scope or check the bank's statement in that case.
