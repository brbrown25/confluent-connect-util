# connect-util

connect-util checks and writes Kafka Connect connector configurations: Terraform for Confluent Cloud, and
JSON for self-managed Connect workers.

It works offline, from a built-in catalog of about 230 connectors that is synced with the Confluent
documentation every week. So it can check a pull request without a running cluster or credentials.

- **[Validate](validate.md):** missing options, typos, wrong values and types, misplaced or hard-coded
  secrets, leftover placeholders, and [transforms](smt.md)
- **[Generate](generate.md):** a starting configuration for any connector in the catalog, with or without
  prompts
- **[CI](ci.md):** a GitHub Action, pre-commit hooks, and JSON and SARIF output

Start with the [quick start](quick-start.md).

## What It Cannot Check

- Values that only Terraform knows, such as `var.topic`. These count as set
- Whether hosts, credentials, topics and tables exist
- Options that the Confluent documentation leaves out. Unknown options are warnings for this reason
