# Using It in CI

## GitHub Actions

This checks every connector in the repository, and shows problems on the changed lines of a pull request:

<!-- x-release-please-start-version -->
```yaml
permissions:
  contents: read
  security-events: write # Only for upload-sarif

steps:
  - uses: actions/checkout@v7
  - uses: brbrown25/confluent-connect-util@v0.1.1
    with:
      paths: infrastructure
      sarif-file: connectors.sarif
  - uses: github/codeql-action/upload-sarif@v4
    if: always()
    with:
      sarif_file: connectors.sarif
```
<!-- x-release-please-end-version -->

Set `platform: oss` for self-managed connectors, and `strict: false` to only report problems.

## pre-commit

<!-- x-release-please-start-version -->
```yaml
repos:
  - repo: https://github.com/brbrown25/confluent-connect-util
    rev: v0.1.1
    hooks:
      - id: connect-util # or connect-util-oss for self-managed connectors
```
<!-- x-release-please-end-version -->

## Other CI Systems

Run `connect-util validate --strict` on the directory with your configurations. It exits with 1 if a
connector is invalid or could not be checked, and with 0 otherwise.

`--format json` is for scripts. This lists every problem as `file:line: message`:

```bash
connect-util validate --format json infrastructure |
  jq -r '.files[] | .path as $path | .connectors[] | (.errors + .warnings)[]
         | "\($path):\(.line): \(.message)"'
```

The main fields are:

| Field | Meaning |
| --- | --- |
| `valid` | Whether `--strict` would succeed |
| `summary` | Number of files, connectors, and invalid, skipped and unreadable ones |
| `files[].path` | The file |
| `files[].error` | Why the file could not be read. Left out if it could |
| `files[].connectors[].skipped` | Why the connector was not checked. Left out if it was |
| `files[].connectors[].errors`, `warnings` | Problems, each with `message`, and `option` and `line` if known |
