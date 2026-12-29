# Validating Configurations

Validate files, or every connector in a directory:

```bash
connect-util validate connector.tf
connect-util validate infrastructure/
cat connector.tf | connect-util validate -
```

Both `.tf` and `.tf.json` files work. In a directory, files without connectors are ignored, as are hidden
directories such as `.terraform`. Give `--skip-unrelated` to ignore single files without connectors too.

The validation checks:
- Connector configuration structure (required fields, sensitive fields)
- Terraform resource structure (environment and kafka_cluster blocks, and both configuration maps)
- Connector-specific configuration requirements
- Single Message Transforms (SMTs) and predicates

Files that cannot be read are always an error. Problems with a connector are printed, but the command still
exits with 0. Add `--strict` to exit with an error instead, for example in CI:

```bash
connect-util validate connector.tf --strict
```

For other tools, use `--format json` or `--format sarif`. Both include line numbers. GitHub and other code
scanning services show SARIF results on pull requests.

Terraform references such as `var.topic` count as set, but their values cannot be checked. Lists
written as `join(",", ["topic1", "topic2"])` are read and checked.

Settings can be spread over `merge(...)` and `locals` in the same file. If part of them is only known to
Terraform, the rest is checked and a warning says so. A connector that cannot be read at all, for example
because `connector.class` is a variable, is listed as not checked, and `--strict` then fails.

Options that the connector does not document give a warning, with a suggestion if it looks like a typo.
So do secrets written into the file instead of referenced with a variable or a config provider.
Numbers and booleans have to fit the documented type, and `<REPLACE_WITH_...>` placeholders have to be
replaced.

Confluent Cloud custom connectors (`confluent.connector.type = "CUSTOM"`) are accepted. The tool does not
know their own options, so only their secrets and transforms are checked.

Transforms and predicates have [their own page](smt.md).
