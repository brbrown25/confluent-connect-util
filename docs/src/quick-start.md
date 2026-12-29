# Quick Start

[Install](install.md) the tool first. It works offline and needs no credentials.

## Check What You Have

Point it at a directory with Terraform files:

```bash
connect-util validate infrastructure
```

It lists every connector, with the line of each problem:

```text
infrastructure/connectors.tf
  ✅ orders (DatagenSource)
  ❌ refunds (PostgresSink)
     line 31: Invalid value 'many' for field 'tasks.max'. It must be a whole number
     ⚠️  line 34: 'inser.mode' is not a documented option of PostgresSink; did you mean 'insert.mode'?

Checked 2 connector(s): 1 invalid, 0 not checked
```

Add `--strict` to make the command fail if there are problems. That is what you want [in CI](ci.md).

## Write a New One

```bash
connect-util generate --output refunds.tf
```

This asks for the connector, its topics and its data formats. Then replace the `<REPLACE_WITH_...>`
placeholders in the file, and check it with `connect-util validate refunds.tf --strict`.

You can also [generate without prompts](generate.md#generate-without-prompts).

## Self-Managed Workers

Add `--platform oss` to any command to work with the JSON that the Kafka Connect REST API takes. See
[Self-Managed Kafka Connect](self-managed.md).
