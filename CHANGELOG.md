# Changelog

## [0.1.2](https://github.com/brbrown25/confluent-connect-util/compare/v0.1.1...v0.1.2) (2026-12-30)


### Documentation

* keep the version in the examples current ([c3fcd1d](https://github.com/brbrown25/confluent-connect-util/commit/c3fcd1d3d02dbc6142ebbfae2151cafc9c923e08))

## [0.1.1](https://github.com/brbrown25/confluent-connect-util/compare/v0.1.0...v0.1.1) (2026-12-30)


### Documentation

* add the Homebrew and crates.io install commands ([dddd5de](https://github.com/brbrown25/confluent-connect-util/commit/dddd5defd8ecd53a985ebfbb4f51d97aa7d69aa0))

## 0.1.0 (2026-12-29)


### Features

* add a describe command for connector options ([e9831d9](https://github.com/brbrown25/confluent-connect-util/commit/e9831d99ec7f8d71d7ac3862190241450984cf8b)), refs [#61](https://github.com/brbrown25/confluent-connect-util/issues/61)
* add a GitHub Action and pre-commit hooks ([de34d23](https://github.com/brbrown25/confluent-connect-util/commit/de34d23353578858bc24c4f01ad2a7d2815a06e0))
* add SMT validation, self-managed connectors and catalog sync ([3b454e3](https://github.com/brbrown25/confluent-connect-util/commit/3b454e3e59ac127655003f2d243138cf1616e200))
* ask for topics and data formats in generate ([9edc56e](https://github.com/brbrown25/confluent-connect-util/commit/9edc56e00e07ab4c299ad8aa7cfb6857a8b2bc07))
* check option types, warn about hard-coded secrets, accept custom connectors ([b963b54](https://github.com/brbrown25/confluent-connect-util/commit/b963b54f156048770ac74b5f7ae062c83700e11e))
* generate without prompts, with credentials and optional variables ([66e8a99](https://github.com/brbrown25/confluent-connect-util/commit/66e8a998091aa77e196e8e9ef31bab3ca0b34e23))
* **gha:** adding in coverage uploading. NOTICKET. ([3b135c6](https://github.com/brbrown25/confluent-connect-util/commit/3b135c6fb88b76efddccd491ed4d4b58963aa8f2))
* **gha:** adding in github actions for building releases and running pr checks. NOTICKET. ([ceee25f](https://github.com/brbrown25/confluent-connect-util/commit/ceee25f94d273f5d7289d39368216488f7c1312b))
* **gha:** tweaks for cross builds. NOTICKET. ([3031d80](https://github.com/brbrown25/confluent-connect-util/commit/3031d806b92628e7cfa41e01a78369c833d2f4d9))
* package for Scoop, cargo-binstall, containers, Homebrew and crates.io ([46ef46d](https://github.com/brbrown25/confluent-connect-util/commit/46ef46d9d4bf2ea71251afde2052e27027433fe4))
* **src:** adding in the initial source files. NOTICKET. ([0193f92](https://github.com/brbrown25/confluent-connect-util/commit/0193f924b6054cd9ebec2d8d5f37cd9521235b69))
* validate several files and directories, with JSON and SARIF output ([883292d](https://github.com/brbrown25/confluent-connect-util/commit/883292d55abdabee85bd6c2a168bc397747ecb27))


### Bug fixes

* adapt to namespaced function names in hcl-rs 0.20 ([b17a5b9](https://github.com/brbrown25/confluent-connect-util/commit/b17a5b9ebe8626c845e7a602ebbb4ed801cb7b81))
* drop the needless borrow that clippy rejects with dialoguer 0.12 ([59690ba](https://github.com/brbrown25/confluent-connect-util/commit/59690ba4eaf39ce425986503e0041fcc6c6624ee))
* generate only options the connector documents ([#53](https://github.com/brbrown25/confluent-connect-util/issues/53)) ([a136441](https://github.com/brbrown25/confluent-connect-util/commit/a136441e49c02ee85ec7231a6a569d04a699eb5c))
* reject invalid list-plugins --type ([#59](https://github.com/brbrown25/confluent-connect-util/issues/59)) ([7036e6f](https://github.com/brbrown25/confluent-connect-util/commit/7036e6f30a081de81a2fb53ccc64c03c2a9eabd7))
* report leftover placeholders and escape file content in output ([d1fbc60](https://github.com/brbrown25/confluent-connect-util/commit/d1fbc604a4a943d1c8cc014c2700ed5e5d5743d4))
* stop validate from passing files it did not fully check ([58308d3](https://github.com/brbrown25/confluent-connect-util/commit/58308d3e56a803d6f772fb3b0ce0c3b3affb1d0b))


### Documentation

* add a documentation site ([5f44a6c](https://github.com/brbrown25/confluent-connect-util/commit/5f44a6c57f2980fcab617df086baae91b415acde))
* add contributor files ([a96157f](https://github.com/brbrown25/confluent-connect-util/commit/a96157f5759a0bc046c7d74030f140d7c603de3c)), refs [#63](https://github.com/brbrown25/confluent-connect-util/issues/63)
* correct install links and describe what the tool really does ([b43650d](https://github.com/brbrown25/confluent-connect-util/commit/b43650d542cf73ce27d6aab7610bb67e8b526df8))
* say that validate reads join() ([d161458](https://github.com/brbrown25/confluent-connect-util/commit/d1614589720c878c4a6039591321fc75893cea67))


### Dependencies

* **actions:** bump actions/cache from 4 to 6 ([24b5a43](https://github.com/brbrown25/confluent-connect-util/commit/24b5a43e35eee33c1d7c7488a151623e33f15dde))
* **actions:** bump actions/checkout from 4 to 7 ([786b374](https://github.com/brbrown25/confluent-connect-util/commit/786b374eff091248859652599ec1858975152906))
* **actions:** bump actions/download-artifact from 4 to 8 ([d14c03f](https://github.com/brbrown25/confluent-connect-util/commit/d14c03f06bb32df5406bcb1de1ac3c57c2c3933c))
* **actions:** bump actions/upload-artifact from 4 to 7 ([3352250](https://github.com/brbrown25/confluent-connect-util/commit/335225024ac38498e2e4dc2c702e118f93c90822))
* **actions:** bump codecov/codecov-action from 5 to 7 ([523640b](https://github.com/brbrown25/confluent-connect-util/commit/523640be3abc188e5ee7e0330c1d149ab946aa01))
* **cargo:** bump anyhow from 1.0.99 to 1.0.105 ([9d77c43](https://github.com/brbrown25/confluent-connect-util/commit/9d77c4371081cb4a991cb2efe517fcc76a97a020))
* **cargo:** bump async-trait from 0.1.89 to 0.1.92 ([21ff35c](https://github.com/brbrown25/confluent-connect-util/commit/21ff35ca27093b0799fd7a817277782d0277698d))
* **cargo:** bump chrono from 0.4.41 to 0.4.46 ([262993a](https://github.com/brbrown25/confluent-connect-util/commit/262993a4b6040aa19fdebed7d528bbdb4e8c8c5e))
* **cargo:** bump clap from 4.5.47 to 4.5.60 ([9a5adf7](https://github.com/brbrown25/confluent-connect-util/commit/9a5adf767f38d15928ec975c164f1c6369fd2ccf))
* **cargo:** bump console from 0.15.11 to 0.16.8 ([d78a9cc](https://github.com/brbrown25/confluent-connect-util/commit/d78a9cc6656f37e7847dcf22f8aee3a115d43150))
* **cargo:** bump dialoguer from 0.11.0 to 0.12.1 ([0accefa](https://github.com/brbrown25/confluent-connect-util/commit/0accefa04dff352d4d3a9b10874682c451d2f908))
* **cargo:** bump futures from 0.3.31 to 0.3.34 ([30ab519](https://github.com/brbrown25/confluent-connect-util/commit/30ab5195619e0fbdc9b788734b31ada3092bdfe2))
* **cargo:** bump hcl-rs from 0.15.0 to 0.20.2 ([8c5aa49](https://github.com/brbrown25/confluent-connect-util/commit/8c5aa49904cf11142865d44bb3cd35bfb7e911aa))
* **cargo:** bump serde from 1.0.219 to 1.0.230 ([5021beb](https://github.com/brbrown25/confluent-connect-util/commit/5021beb6d490da3b7138b12cabb9002fc353b999))
* **cargo:** bump serde_json from 1.0.143 to 1.0.157 ([8cab200](https://github.com/brbrown25/confluent-connect-util/commit/8cab20045606a1c0a83aa36a11a3d9062bd5ac0f))
* **cargo:** bump tempfile from 3.21.0 to 3.27.0 ([45a24aa](https://github.com/brbrown25/confluent-connect-util/commit/45a24aac877c0a50813181044e8d414732d064b3))
* **cargo:** bump thiserror from 1.0.69 to 2.0.21 ([15968a4](https://github.com/brbrown25/confluent-connect-util/commit/15968a4c9a349067d4b29abf8511848c5991d168))
* **cargo:** bump thiserror from 2.0.21 to 2.0.24 ([a5d4ddc](https://github.com/brbrown25/confluent-connect-util/commit/a5d4ddcfaf324bef52c7b0499cf63216f25c9cd2))
* **cargo:** bump tokio from 1.47.1 to 1.54.2 ([a335077](https://github.com/brbrown25/confluent-connect-util/commit/a3350777a5f17e70f866890f6bf50a4c97c80aac))
* **cargo:** bump tokio from 1.54.2 to 1.55.0 ([121ecd6](https://github.com/brbrown25/confluent-connect-util/commit/121ecd6e26c8b69823b062c954342f033a4df650))
* **cargo:** bump tracing from 0.1.41 to 0.1.45 ([c01bc6e](https://github.com/brbrown25/confluent-connect-util/commit/c01bc6ec2ad449df3d03593c37cf3e424990f2ab))
* **cargo:** bump tracing-subscriber from 0.3.20 to 0.3.24 ([9d7c3e6](https://github.com/brbrown25/confluent-connect-util/commit/9d7c3e611e2301c8cf974905066ea5540b56f6ec))
* **cargo:** bump uuid from 1.18.1 to 1.29.3 ([f894c76](https://github.com/brbrown25/confluent-connect-util/commit/f894c76d3f529e451f374c5df9c937f1e3d2f17c))
