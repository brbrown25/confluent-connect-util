# Releasing

[release-please](https://github.com/googleapis/release-please) reads the commits on `main` and keeps a pull
request open with the next version and the changelog. Merge that pull request to release. The workflow then
creates the tag and the GitHub release, and adds the binaries, checksums and provenance attestations.

The version follows from the commit messages, which use
[Conventional Commits](https://www.conventionalcommits.org/). Until 1.0, `feat:` and breaking changes
(`feat!:`) raise the minor version, and `fix:` raises the patch version.

The pull request also updates the version in the examples, between the `x-release-please-start-version` and
`x-release-please-end-version` comments. List any other file that needs this under `extra-files` in
`release-please-config.json`.

A GitHub App opens the pull request, so that CI runs on it and a maintainer can approve it. Install the app on
this repository with read and write access to Contents, Issues and Pull requests. Set the repository variable
`RELEASE_APP_CLIENT_ID` to its client ID, and the secret `RELEASE_APP_PRIVATE_KEY` to its private key.

Without the app, the workflow uses `GITHUB_TOKEN`. That needs **Settings > Actions > General > Allow GitHub
Actions to create and approve pull requests**, and GitHub may hold CI on the pull request until you rebase it.

Each release also gets a Scoop manifest, a Homebrew formula and a container image. Two more steps are off
until they are set up:

- **Homebrew:** Create a tap repository, such as `brbrown25/homebrew-tap`. Set the repository variable
  `HOMEBREW_TAP` to its name, and the secret `HOMEBREW_TAP_TOKEN` to a token that can write to it.
- **crates.io:** Publish the first version by hand with `cargo publish`. Add `release-please.yml` of this
  repository as a trusted publisher on crates.io, then set the repository variable `PUBLISH_CRATE` to `true`.

To try a build before a release, push an alpha tag. This creates a pre-release:

```bash
git tag v0.1.0-alpha.3
git push origin v0.1.0-alpha.3
```
