# Contributing

Contributions are welcome. Pick an unassigned
[issue](https://github.com/brbrown25/confluent-connect-util/issues), or open one first for larger changes.
This project has a [code of conduct](CODE_OF_CONDUCT.md).

Report vulnerabilities privately, as described in [SECURITY.md](SECURITY.md). Never put real credentials in
an issue, a test or an example.

## Making a change

1. Fork the repository and create a branch.
2. Make the change, with tests, and update the pages in `docs/src` if the behavior changes.
3. Run `make ci`. It checks the formatting, runs Clippy and runs the tests.
4. Open a pull request.

You need Rust 1.85 or later. [Development](docs/src/development.md) has the setup and all commands.

## Commit messages

Use [Conventional Commits](https://www.conventionalcommits.org/). Pull requests are merged by rebasing, so
every commit lands on `main` as it is, and the messages decide the next version and the changelog:

- `feat:` for a new feature and `fix:` for a bug fix. Both start a release.
- `docs:`, `ci:`, `test:` and `chore:` for everything else.
- `feat!:` or `fix!:` for a change that breaks existing use.

[Releasing](docs/src/releasing.md) explains the rest.

## The connector catalog

The options of each connector are in `src/connectors/catalog/cloud.json` and `oss.json`. Do not edit these
files: `make sync-catalog` generates them from the public Confluent documentation, and overwrites any change.

- **A connector is wrong or incomplete:** put the correction in `src/connectors/catalog/overrides.json`, then
  run `make sync-catalog`, which applies it on top. Link to the documentation in the pull request.
- **Required options:** the documentation does not mark them, so the sync infers them. An option is required
  if it has high importance and no default, and every complete example sets it.
- **Removed connectors:** the sync writes nothing if a connector has disappeared from the documentation,
  unless it is run with `--allow-removals`.

The `Sync connector catalog` workflow runs the sync every week and opens a pull request with the changes.
