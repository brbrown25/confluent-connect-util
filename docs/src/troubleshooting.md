# Troubleshooting

Set `RUST_LOG=info` to print logs to stderr.

**`command not found: connect-util`**
The binary is not in a directory on your `PATH`.

**`Failed to parse Terraform file`**
The message has the line and column. The line itself is not shown, because it can contain a secret.

**`no connector configurations found`**
The file has no `confluent_connector` resource and no module with `config_nonsensitive`. If that is fine,
add `--skip-unrelated`. For JSON from self-managed workers, add `--platform oss`.

**`Unknown connector`**
The class is not in the catalog. Use `connect-util list-plugins` to see all classes. Confluent Cloud and
self-managed workers use different names for the same connector.

**A connector was not checked**
Its class or all of its settings are only known to Terraform. Write `connector.class` as plain text, and
define shared settings in `locals` in the same file.

**An option that exists is reported as not documented**
This is only a warning, so it does not fail `--strict`. If it is in the Confluent documentation, please
[open an issue](https://github.com/brbrown25/confluent-connect-util/issues).
